//! Secondary indexes I03–I05 (G03, S3.2): player and colour, typed date,
//! selected metadata. They live in `ix_` tables (FORMAT §4.5), written
//! with each version at import, rebuilt for an older base by
//! [`Base::reindex`].
//!
//! An index is never the source of truth: it only narrows the candidates
//! of a query, whose filter is then evaluated exactly on each candidate
//! (QL02, QL08). It must therefore never miss a version (no false
//! negative). Two rules ensure it:
//! - the manifest declares the coverage ([`IndexCoverage`]); without it
//!   (a base written before S3.2, or by an older writer that dropped the
//!   field) the planner does not use the indexes;
//! - versions rewritten by a purge lose their rows and are listed in
//!   `outside`: they are candidates of every indexed query.
//!
//! Row tables end their key with the version (8 bytes, big-endian):
//!
//! | Table | Key | Value |
//! |---|---|---|
//! | `ix_name` | name hash (16) · colour (1: 0 White, 1 Black) · version | — |
//! | `ix_date` | first day (4) · version | last day (4) |
//! | `ix_result` | result (1) · version | — |
//! | `ix_elo` | colour (1) · rating (2) · version | — |
//! | `ix_tag` | hash of tag name and value (16) · version | — |
//! | `ix_plies` | main-line plies (`u32 BE`) · version | — |
//! | `ix_fact` | version | [`Fact`], 34 bytes |
//!
//! The plies (S4) are those of the stored main line (cut at an illegal
//! move for a partial version, as the `plies` predicate reads them).
//! `ix_plies` narrows a `plies` comparison by key range (coverage
//! `plies`). `ix_fact` holds what a count reads of a version, computed at
//! import (coverage `facts`): a count whose filter reads nothing else
//! reads this small table instead of the versions. A version without a
//! row (rewritten by a purge) is evaluated from its record. `ix_vplies`
//! (version → plies) was written by one S4 build only and is no longer
//! read; its rows go with their versions.
//!
//! Dictionaries, for tolerant (`~`) searches: `ix_names` (name hash →
//! normalised name), `ix_tags` (hash → tag name, NUL, normalised value).
//!
//! I02, moves (S3.3), by trajectory like I01: `ix_move`, key = move
//! signature (3: colour·piece, destination as SAN writes it, promotion) ·
//! trajectory (8) · ply (2), no value. Declared by `moves` in the
//! coverage.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use cozy_chess::{Board, Color, Move, Piece, Square};

use super::segment::Segment;
use super::{Base, StoreError, StoredVersion};
use crate::catalog::VersionId;
use crate::meta::{GameMeta, GameResult, normalize_name};

/// Version of the index layout.
pub const INDEX_VERSION: u32 = 1;

/// Player names by colour (I03).
pub const IX_NAME: &str = "ix_name";
/// Dictionary of names.
pub const IX_NAMES: &str = "ix_names";
/// Typed dates (I04).
pub const IX_DATE: &str = "ix_date";
/// Typed results (I05).
pub const IX_RESULT: &str = "ix_result";
/// Ratings by colour (I05).
pub const IX_ELO: &str = "ix_elo";
/// Selected tags (I05).
pub const IX_TAG: &str = "ix_tag";
/// Main-line plies, by number (S4).
pub const IX_PLIES: &str = "ix_plies";
/// Main-line plies, by version (S4, superseded by `ix_fact`, not read).
pub const IX_VPLIES: &str = "ix_vplies";
/// Pre-computed facts of a version, for counts (S4).
pub const IX_FACT: &str = "ix_fact";
/// Dictionary of tag values.
pub const IX_TAGS: &str = "ix_tags";

/// Moves by signature (I02).
pub const IX_MOVE: &str = "ix_move";

/// Missing data by version (I08, S3.7b): key = code (1) · version
/// (`u64 BE`), no value. A predicate can be unknown on a version only
/// where one of these is set, so the unknown rows of a query are counted
/// without scanning the base. Declared by `absent` in the coverage.
pub const IX_ABSENT: &str = "ix_absent";

/// Codes of `ix_absent`.
pub mod absent {
    /// No mention of White.
    pub const WHITE: u8 = 0;
    /// No mention of Black.
    pub const BLACK: u8 = 1;
    /// No usable date.
    pub const DATE: u8 = 2;
    /// Unknown result.
    pub const RESULT: u8 = 3;
    /// No White rating.
    pub const ELO_WHITE: u8 = 4;
    /// No Black rating.
    pub const ELO_BLACK: u8 = 5;
    /// Main line cut at an illegal move (partial import).
    pub const CUT: u8 = 6;
    /// Indexed tag `INDEXED_TAGS[i]` missing, empty or `?`: `TAG + i`.
    pub const TAG: u8 = 16;
}

/// Tables whose key ends with a version.
pub const ROW_TABLES: [&str; 9] = [
    IX_NAME, IX_DATE, IX_RESULT, IX_ELO, IX_TAG, IX_ABSENT, IX_PLIES, IX_VPLIES, IX_FACT,
];
/// Dictionary tables (their values hold text).
pub const DICT_TABLES: [&str; 2] = [IX_NAMES, IX_TAGS];

/// Tags indexed by I05.
pub const INDEXED_TAGS: [&str; 9] = [
    "Event",
    "Site",
    "Round",
    "ECO",
    "Opening",
    "Variation",
    "TimeControl",
    "Annotator",
    "Termination",
];

/// What the indexes cover, declared in the manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexCoverage {
    /// Layout version, [`INDEX_VERSION`].
    pub version: u32,
    /// Versions whose rows are not exact (rewritten by a purge): always
    /// candidates.
    #[serde(default)]
    pub outside: Vec<u64>,
    /// I02 (`ix_move`) covers every trajectory.
    #[serde(default)]
    pub moves: bool,
    /// I07 (`ix_sig`) covers every trajectory.
    #[serde(default)]
    pub sigs: bool,
    /// I06 (`ix_var`) covers every version.
    #[serde(default)]
    pub vars: bool,
    /// I08 (`ix_absent`) covers every version.
    #[serde(default)]
    pub absent: bool,
    /// `ix_plies` covers every version (S4).
    #[serde(default)]
    pub plies: bool,
    /// `ix_fact` covers every version (S4).
    #[serde(default)]
    pub facts: bool,
    /// The column tables cover every version (K20).
    #[serde(default)]
    pub columns: bool,
    /// Their blocks hold the main-line moves (`ix_cmoves`, K21).
    #[serde(default)]
    pub column_moves: bool,
    /// Their blocks hold the classification and the materials (`ix_cpos`,
    /// K23), computed with this opening library
    /// ([`crate::vql::library::OPENINGS_SOURCE`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_positions: Option<String>,
    /// Pre-aggregated totals, if built (S4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregates: Option<super::aggregate::AggSnapshot>,
    /// Materialised explorer aggregates, if built (EXP01).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explorer: Option<super::explorer::ExplorerSnapshot>,
}

/// Positions reached in analysis variations (I06, G10, S3.5), by version:
/// key = position key (40) · version (`u64 BE`) · variation (`u16 BE`,
/// rank in the record, from 0) · offset in the variation (`u16 BE`, from
/// 1); value = absolute ply of the variation's start (`u16 BE`), then the
/// ranks of its ancestors and its own (`u16 BE` each), outermost first.
pub const IX_VAR: &str = "ix_var";

/// Key width of `ix_var`.
pub const VAR_KEY: usize = 52;

/// One analysis line of a game: where it starts and its positions.
#[derive(Clone, Debug)]
pub struct VarLine {
    /// Rank of the variation in the record (from 0).
    pub rank: u16,
    /// Ranks from the outermost variation to this one.
    pub path: Vec<u16>,
    /// Absolute ply of the starting position.
    pub start_ply: u16,
    /// Positions: the start (offset 0), then one per move played.
    pub boards: Vec<Board>,
    /// Moves (`None`: null move `--`).
    pub moves: Vec<Option<Move>>,
}

/// The analysis lines of a parsed game. A line stops before a null move
/// played in check (no position follows).
#[must_use]
pub fn var_lines(game: &crate::pgn::game::ParsedGame) -> Vec<VarLine> {
    let mut main = vec![game.initial.clone()];
    for mv in &game.moves {
        let mut b = main.last().cloned().unwrap_or_else(|| game.initial.clone());
        b.play_unchecked(*mv);
        main.push(b);
    }
    let mut out: Vec<VarLine> = Vec::with_capacity(game.variations.len());
    for (k, v) in game.variations.iter().enumerate() {
        let (Ok(rank), Ok(start_ply)) = (u16::try_from(k), u16::try_from(v.start_ply)) else {
            break;
        };
        let (start, mut path) = match v.parent {
            None => (main.get(v.replaces).cloned(), Vec::new()),
            Some(p) => match out.get(p) {
                Some(parent) => (parent.boards.get(v.replaces).cloned(), parent.path.clone()),
                None => (None, Vec::new()),
            },
        };
        path.push(rank);
        let Some(start) = start else {
            out.push(VarLine {
                rank,
                path,
                start_ply,
                boards: Vec::new(),
                moves: Vec::new(),
            });
            continue;
        };
        let mut boards = vec![start];
        let mut moves = Vec::new();
        for mv in &v.moves {
            let Some(b) = boards.last() else { break };
            let next = match mv {
                Some(m) => {
                    let mut n = b.clone();
                    n.play_unchecked(*m);
                    Some(n)
                }
                None => b.null_move(),
            };
            let Some(next) = next else { break };
            moves.push(*mv);
            boards.push(next);
        }
        out.push(VarLine {
            rank,
            path,
            start_ply,
            boards,
            moves,
        });
    }
    out
}

/// I06 rows of a version.
pub(crate) fn var_rows(
    game: &crate::pgn::game::ParsedGame,
    version: u64,
    out: &mut BTreeMap<Vec<u8>, Vec<u8>>,
) {
    for line in var_lines(game) {
        let mut value = line.start_ply.to_be_bytes().to_vec();
        for r in &line.path {
            value.extend_from_slice(&r.to_be_bytes());
        }
        for (offset, b) in line.boards.iter().enumerate().skip(1) {
            let Ok(offset) = u16::try_from(offset) else {
                break;
            };
            let mut key = Vec::with_capacity(VAR_KEY);
            key.extend_from_slice(
                crate::position::PositionKey::new(b, crate::position::RuleFamily::Classical)
                    .as_bytes(),
            );
            key.extend_from_slice(&version.to_be_bytes());
            key.extend_from_slice(&line.rank.to_be_bytes());
            key.extend_from_slice(&offset.to_be_bytes());
            out.insert(key, value.clone());
        }
    }
}

/// A located variation occurrence of `ix_var`: version, rank, offset.
#[must_use]
pub fn var_key_at(key: &[u8]) -> Option<(u64, u16, u16)> {
    let v = u64::from_be_bytes(key.get(40..48)?.try_into().ok()?);
    let r = u16::from_be_bytes(key.get(48..50)?.try_into().ok()?);
    let o = u16::from_be_bytes(key.get(50..52)?.try_into().ok()?);
    Some((v, r, o))
}

/// Pawn and material signatures by trajectory (I07, S3.4).
pub const IX_SIG: &str = "ix_sig";

/// Header of a signature: white pawns, black pawns (`u64 BE`, bit = square
/// a1 = 0), then knights, bishops, rooks and queens of white, then of
/// black (`u8` each).
const SIG_HEADER: usize = 24;

/// One state of a signature: pawns by colour, and counts by colour and
/// piece in [`Piece::ALL`] order (pawn, knight, bishop, rook, queen,
/// king).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SigState {
    /// Pawn squares, white then black.
    pub pawns: [u64; 2],
    /// Piece counts, white then black.
    pub counts: [[u8; 6]; 2],
}

/// Signature of a trajectory (I07): its initial pawns and material, then
/// one event per change (pawn leaving or reaching a square, piece taken or
/// promoted), two bytes each: `op` (bit 7: last event of the ply; bit 6:
/// added, else removed; bit 3: black; bits 0–2: piece index), square.
/// Every position of the main line has one of the states it decodes to.
#[must_use]
pub fn sig_value(initial: &Board, moves: &[Move]) -> Vec<u8> {
    let mut out = Vec::with_capacity(SIG_HEADER.saturating_add(moves.len().saturating_mul(3)));
    out.extend_from_slice(
        &initial
            .colored_pieces(Color::White, Piece::Pawn)
            .0
            .to_be_bytes(),
    );
    out.extend_from_slice(
        &initial
            .colored_pieces(Color::Black, Piece::Pawn)
            .0
            .to_be_bytes(),
    );
    for color in [Color::White, Color::Black] {
        for piece in [Piece::Knight, Piece::Bishop, Piece::Rook, Piece::Queen] {
            out.push(u8::try_from(initial.colored_pieces(color, piece).len()).unwrap_or(u8::MAX));
        }
    }
    let mut board = initial.clone();
    let op = |color: Color, piece: Piece, add: bool| -> u8 {
        let c = if color == Color::White { 0 } else { 8 };
        c | piece_index(piece) | if add { 0x40 } else { 0 }
    };
    for mv in moves {
        let us = board.side_to_move();
        let them = !us;
        let start = out.len();
        let moving = board.piece_on(mv.from);
        // Capture: en passant, or an enemy piece on the target square
        // (castling is king takes own rook, not a capture).
        let ep = moving == Some(Piece::Pawn)
            && mv.from.file() != mv.to.file()
            && board.piece_on(mv.to).is_none();
        if ep {
            let sq = Square::new(mv.to.file(), mv.from.rank());
            out.extend_from_slice(&[op(them, Piece::Pawn, false), sq as u8]);
        } else if board.color_on(mv.to) == Some(them)
            && let Some(p) = board.piece_on(mv.to)
        {
            out.extend_from_slice(&[op(them, p, false), mv.to as u8]);
        }
        if moving == Some(Piece::Pawn) {
            out.extend_from_slice(&[op(us, Piece::Pawn, false), mv.from as u8]);
            let arrives = mv.promotion.unwrap_or(Piece::Pawn);
            out.extend_from_slice(&[op(us, arrives, true), mv.to as u8]);
        }
        if out.len() > start
            && let Some(last) = out.len().checked_sub(2).and_then(|i| out.get_mut(i))
        {
            *last |= 0x80;
        }
        board.play_unchecked(*mv);
    }
    out
}

/// Calls `f` on every state of a signature (initial state first), until
/// `f` returns true; returns whether it did. `None`: malformed value.
pub fn sig_any(value: &[u8], mut f: impl FnMut(&SigState) -> bool) -> Option<bool> {
    let head = value.get(..SIG_HEADER)?;
    let word = |i: usize| -> Option<u64> {
        Some(u64::from_be_bytes(
            head.get(i..i.checked_add(8)?)?.try_into().ok()?,
        ))
    };
    let mut st = SigState {
        pawns: [word(0)?, word(8)?],
        counts: [[0; 6]; 2],
    };
    for c in 0..2_usize {
        for k in 0..4_usize {
            let byte = *head.get(
                16_usize
                    .saturating_add(c.saturating_mul(4))
                    .saturating_add(k),
            )?;
            *st.counts.get_mut(c)?.get_mut(k.saturating_add(1))? = byte;
        }
        *st.counts.get_mut(c)?.get_mut(5)? = 1;
        *st.counts.get_mut(c)?.get_mut(0)? =
            u8::try_from(st.pawns.get(c)?.count_ones()).unwrap_or(u8::MAX);
    }
    if f(&st) {
        return Some(true);
    }
    for ev in value.get(SIG_HEADER..)?.chunks(2) {
        let [op, sq] = ev else { return None };
        let c = usize::from((op >> 3) & 1);
        let piece = usize::from(op & 7);
        let add = op & 0x40 != 0;
        let bit = 1_u64.checked_shl(u32::from(*sq))?;
        if piece == 0 {
            let p = st.pawns.get_mut(c)?;
            *p = if add { *p | bit } else { *p & !bit };
        }
        let n = st.counts.get_mut(c)?.get_mut(piece)?;
        *n = if add {
            n.saturating_add(1)
        } else {
            n.saturating_sub(1)
        };
        if op & 0x80 != 0 && f(&st) {
            return Some(true);
        }
    }
    Some(false)
}

fn piece_index(p: Piece) -> u8 {
    Piece::ALL
        .iter()
        .position(|x| *x == p)
        .and_then(|i| u8::try_from(i).ok())
        .unwrap_or(0)
}

/// Signature of a move (I02): colour and piece, destination as SAN writes
/// it, promotion (0 none).
#[must_use]
pub fn move_sig(color: Color, piece: Piece, to: Square, promotion: Option<Piece>) -> [u8; 3] {
    let c = if color == Color::White { 0 } else { 8 };
    [
        c | piece_index(piece),
        to as u8,
        promotion.map_or(0, |p| piece_index(p).saturating_add(1)),
    ]
}

/// Signatures a SAN token may designate (both colours); `None` if the
/// token does not fix the piece (a full origin square without letter).
#[must_use]
pub fn token_sigs(token: &str) -> Option<Vec<[u8; 3]>> {
    let shape = crate::san::shape(token).ok()?;
    let piece = shape.piece?;
    let mut out = Vec::new();
    for color in [Color::White, Color::Black] {
        for to in &shape.to {
            out.push(move_sig(color, piece, *to, shape.promotion));
        }
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

/// I02 rows of a trajectory.
pub(crate) fn move_rows(initial: &Board, moves: &[Move], trajectory: u64, out: &mut Vec<[u8; 13]>) {
    let mut board = initial.clone();
    for (ply, mv) in moves.iter().enumerate() {
        let Ok(ply) = u16::try_from(ply) else {
            break;
        };
        let piece = board.piece_on(mv.from).unwrap_or(Piece::Pawn);
        let to = crate::san::written_destination(&board, *mv);
        let sig = move_sig(board.side_to_move(), piece, to, mv.promotion);
        let mut row = [0_u8; 13];
        row[..3].copy_from_slice(&sig);
        row[3..11].copy_from_slice(&trajectory.to_be_bytes());
        row[11..].copy_from_slice(&ply.to_be_bytes());
        out.push(row);
        board.play_unchecked(*mv);
    }
}

/// Trajectory and ply of an `ix_move` key.
#[must_use]
pub fn move_key_at(key: &[u8]) -> Option<(u64, u16)> {
    let t = u64::from_be_bytes(key.get(3..11)?.try_into().ok()?);
    let p = u16::from_be_bytes(key.get(11..13)?.try_into().ok()?);
    Some((t, p))
}

fn hash16(parts: &[&[u8]]) -> [u8; 16] {
    let mut h = Sha256::new();
    h.update(b"gpv-ix\0");
    for p in parts {
        h.update(p);
        h.update([0]);
    }
    let d: [u8; 32] = h.finalize().into();
    let mut out = [0_u8; 16];
    out.copy_from_slice(d.get(..16).unwrap_or(&[0; 16]));
    out
}

/// Key of a normalised name.
#[must_use]
pub fn name_key(normalized: &str) -> [u8; 16] {
    hash16(&[b"name", normalized.as_bytes()])
}

/// Key of a tag value (normalised).
#[must_use]
pub fn tag_key(tag: &str, normalized: &str) -> [u8; 16] {
    hash16(&[b"tag", tag.as_bytes(), normalized.as_bytes()])
}

/// Code of a typed result; `None` for an unusable one.
#[must_use]
pub const fn result_code(r: GameResult) -> Option<u8> {
    match r {
        GameResult::WhiteWins => Some(1),
        GameResult::BlackWins => Some(2),
        GameResult::Draw => Some(3),
        GameResult::Unfinished => Some(4),
        GameResult::Unknown => None,
    }
}

/// Day number as an index key.
///
/// # Errors
/// A day outside `u32` (impossible for years 1..=9999).
pub fn day_key(day: i64) -> Result<[u8; 4], StoreError> {
    u32::try_from(day)
        .map(u32::to_be_bytes)
        .map_err(|_| StoreError::Invalid(format!("day {day} out of index range")))
}

type Rows = BTreeMap<&'static str, BTreeMap<Vec<u8>, Vec<u8>>>;

fn with_version(mut key: Vec<u8>, v: VersionId) -> Vec<u8> {
    key.extend_from_slice(&v.0.to_be_bytes());
    key
}

/// Adds the index rows of a version to `rows`.
///
/// # Errors
/// A date outside the index range.
pub(crate) fn add_rows(
    rows: &mut Rows,
    v: &StoredVersion,
    meta: &GameMeta,
) -> Result<(), StoreError> {
    for (color, side) in [(0_u8, &meta.white), (1, &meta.black)] {
        for m in &side.mentions {
            if m.normalized.is_empty() {
                continue;
            }
            let h = name_key(&m.normalized);
            let mut k = h.to_vec();
            k.push(color);
            rows.entry(IX_NAME)
                .or_default()
                .insert(with_version(k, v.id), Vec::new());
            rows.entry(IX_NAMES)
                .or_default()
                .insert(h.to_vec(), m.normalized.as_bytes().to_vec());
        }
        if let Some(r) = &side.rating {
            let mut k = vec![color];
            k.extend_from_slice(&r.value.to_be_bytes());
            rows.entry(IX_ELO)
                .or_default()
                .insert(with_version(k, v.id), Vec::new());
        }
    }
    if let Some((a, b)) = meta.date.interval() {
        rows.entry(IX_DATE).or_default().insert(
            with_version(day_key(a)?.to_vec(), v.id),
            day_key(b)?.to_vec(),
        );
    }
    if let Some(c) = result_code(meta.result) {
        rows.entry(IX_RESULT)
            .or_default()
            .insert(with_version(vec![c], v.id), Vec::new());
    }
    add_absent(rows, v, meta);
    for name in INDEXED_TAGS {
        let Some(t) = v.tags.iter().find(|t| t.name == name) else {
            continue;
        };
        if t.value.is_empty() || t.value == "?" {
            continue;
        }
        let norm = normalize_name(&t.value);
        let h = tag_key(name, &norm);
        rows.entry(IX_TAG)
            .or_default()
            .insert(with_version(h.to_vec(), v.id), Vec::new());
        let mut dict = name.as_bytes().to_vec();
        dict.push(0);
        dict.extend_from_slice(norm.as_bytes());
        rows.entry(IX_TAGS).or_default().insert(h.to_vec(), dict);
    }
    Ok(())
}

/// Adds the plies row of a version (S4): `plies` is the number of moves
/// of its stored main line.
pub(crate) fn add_plies(rows: &mut Rows, v: VersionId, plies: usize) {
    let n = u32::try_from(plies).unwrap_or(u32::MAX).to_be_bytes();
    rows.entry(IX_PLIES)
        .or_default()
        .insert(with_version(n.to_vec(), v), Vec::new());
}

/// What a count reads of a version (S4, `ix_fact`), computed at import
/// from the same metadata as the other indexes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fact {
    /// Game of the version.
    pub game: u64,
    /// Main line cut at an illegal move.
    pub partial: bool,
    /// Typed result.
    pub result: GameResult,
    /// Plies of the stored main line.
    pub plies: u32,
    /// White rating.
    pub elo_white: Option<u16>,
    /// Black rating.
    pub elo_black: Option<u16>,
    /// First and last day of the date's period.
    pub date: Option<(i64, i64)>,
}

/// Size of an encoded [`Fact`].
pub const FACT_LEN: usize = 34;

impl Fact {
    /// The facts of `v`, whose metadata is `meta` and main line `plies`
    /// moves long.
    #[must_use]
    pub fn of(v: &StoredVersion, meta: &GameMeta, plies: usize) -> Self {
        Self {
            game: v.game.0,
            partial: v.partial,
            result: meta.result,
            plies: u32::try_from(plies).unwrap_or(u32::MAX),
            elo_white: meta.white.rating.as_ref().map(|r| r.value),
            elo_black: meta.black.rating.as_ref().map(|r| r.value),
            date: meta.date.interval(),
        }
    }

    /// Encoding: game (8) · flags (1: partial 1, White rating 2, Black
    /// rating 4, date 8) · result code (1, 0 unknown) · plies (4) · White
    /// rating (2) · Black rating (2) · first day (8) · last day (8), big
    /// endian.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut flags = 0_u8;
        for (set, bit) in [
            (self.partial, 1),
            (self.elo_white.is_some(), 2),
            (self.elo_black.is_some(), 4),
            (self.date.is_some(), 8),
        ] {
            if set {
                flags |= bit;
            }
        }
        let (a, b) = self.date.unwrap_or((0, 0));
        let mut out = Vec::with_capacity(FACT_LEN);
        out.extend_from_slice(&self.game.to_be_bytes());
        out.push(flags);
        out.push(result_code(self.result).unwrap_or(0));
        out.extend_from_slice(&self.plies.to_be_bytes());
        out.extend_from_slice(&self.elo_white.unwrap_or(0).to_be_bytes());
        out.extend_from_slice(&self.elo_black.unwrap_or(0).to_be_bytes());
        out.extend_from_slice(&a.to_be_bytes());
        out.extend_from_slice(&b.to_be_bytes());
        out
    }

    /// Decodes [`Fact::encode`].
    ///
    /// # Errors
    /// A value of the wrong size or with an unknown result code.
    pub fn decode(b: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::corrupt("ix_fact value");
        if b.len() != FACT_LEN {
            return Err(bad());
        }
        let u64_at = |r: core::ops::Range<usize>| -> Result<[u8; 8], StoreError> {
            b.get(r).and_then(|s| s.try_into().ok()).ok_or_else(bad)
        };
        let u16_at = |r: core::ops::Range<usize>| -> Result<u16, StoreError> {
            b.get(r)
                .and_then(|s| s.try_into().ok())
                .map(u16::from_be_bytes)
                .ok_or_else(bad)
        };
        let flags = *b.get(8).ok_or_else(bad)?;
        let result = match b.get(9).ok_or_else(bad)? {
            0 => GameResult::Unknown,
            1 => GameResult::WhiteWins,
            2 => GameResult::BlackWins,
            3 => GameResult::Draw,
            4 => GameResult::Unfinished,
            _ => return Err(bad()),
        };
        let plies = b
            .get(10..14)
            .and_then(|s| s.try_into().ok())
            .map(u32::from_be_bytes)
            .ok_or_else(bad)?;
        let (w, k) = (u16_at(14..16)?, u16_at(16..18)?);
        let (a, z) = (
            i64::from_be_bytes(u64_at(18..26)?),
            i64::from_be_bytes(u64_at(26..34)?),
        );
        Ok(Self {
            game: u64::from_be_bytes(u64_at(0..8)?),
            partial: flags & 1 != 0,
            result,
            plies,
            elo_white: (flags & 2 != 0).then_some(w),
            elo_black: (flags & 4 != 0).then_some(k),
            date: (flags & 8 != 0).then_some((a, z)),
        })
    }
}

/// Adds the fact row of a version (S4).
pub(crate) fn add_fact(rows: &mut Rows, v: &StoredVersion, meta: &GameMeta, plies: usize) {
    rows.entry(IX_FACT).or_default().insert(
        v.id.0.to_be_bytes().to_vec(),
        Fact::of(v, meta, plies).encode(),
    );
}

/// Codes of the data a version lacks (I08).
#[must_use]
pub fn absent_codes(v: &StoredVersion, meta: &GameMeta) -> Vec<u8> {
    let mut out = Vec::new();
    let mut set = |missing: bool, code: u8| {
        if missing {
            out.push(code);
        }
    };
    set(meta.white.mentions.is_empty(), absent::WHITE);
    set(meta.black.mentions.is_empty(), absent::BLACK);
    set(meta.date.interval().is_none(), absent::DATE);
    set(meta.result == GameResult::Unknown, absent::RESULT);
    set(meta.white.rating.is_none(), absent::ELO_WHITE);
    set(meta.black.rating.is_none(), absent::ELO_BLACK);
    set(v.partial, absent::CUT);
    for (i, name) in (0_u8..).zip(INDEXED_TAGS) {
        let missing = v
            .tags
            .iter()
            .find(|t| t.name == name)
            .is_none_or(|t| t.value.is_empty() || t.value == "?");
        set(missing, absent::TAG.saturating_add(i));
    }
    out
}

fn add_absent(rows: &mut Rows, v: &StoredVersion, meta: &GameMeta) {
    for code in absent_codes(v, meta) {
        rows.entry(IX_ABSENT)
            .or_default()
            .insert(with_version(vec![code], v.id), Vec::new());
    }
}

/// Version at the end of an index key.
#[must_use]
pub fn key_version(key: &[u8]) -> Option<VersionId> {
    let start = key.len().checked_sub(8)?;
    let mut a = [0_u8; 8];
    a.copy_from_slice(key.get(start..)?);
    Some(VersionId(u64::from_be_bytes(a)))
}

/// What a reindex did.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ReindexReport {
    /// Versions indexed (I03–I05).
    pub versions: u64,
    /// Trajectories indexed (I02).
    pub trajectories: u64,
    /// Versions with analysis variations indexed (I06).
    #[serde(default)]
    pub variations: u64,
    /// Generations published.
    pub generations: u64,
}

impl Base {
    /// Whether `ix_fact` covers the base (S4).
    #[must_use]
    pub fn has_facts(&self) -> bool {
        self.index_coverage().is_some_and(|c| c.facts)
    }

    /// Facts of a version from `ix_fact` (S4); `None` when the coverage
    /// does not declare them or the version has no row (rewritten by a
    /// purge): read its record then.
    ///
    /// # Errors
    /// Corruption.
    pub fn fact(&self, v: VersionId) -> Result<Option<Fact>, StoreError> {
        if !self.has_facts() {
            return Ok(None);
        }
        for seg in self.segments.iter().rev() {
            if let Some(b) = seg.get(IX_FACT, &v.0.to_be_bytes())? {
                return Fact::decode(&b).map(Some);
            }
        }
        Ok(None)
    }

    /// Facts of many versions (K13), in increasing identifier order: the
    /// same answers as [`Self::fact`] one by one, each block of `ix_fact`
    /// read once, the segments in parallel (at most one thread per core).
    /// `None` where [`Self::fact`] gives `None`.
    ///
    /// # Errors
    /// Corruption.
    pub fn facts_sorted(&self, vs: &[VersionId]) -> Result<Vec<Option<Fact>>, StoreError> {
        let mut out: Vec<Option<Fact>> = vec![None; vs.len()];
        if !self.has_facts() || vs.is_empty() {
            return Ok(out);
        }
        if !vs.is_sorted() {
            return Err(StoreError::Invalid(
                "facts_sorted: versions out of order".into(),
            ));
        }
        // The column tables first (K23); `ix_fact` for the versions they do
        // not hold (rewritten by a purge, or a base without columns).
        let ids: Vec<u64> = vs.iter().map(|v| v.0).collect();
        let outside: BTreeSet<u64> = self
            .index_coverage()
            .map(|c| c.outside.iter().copied().collect())
            .unwrap_or_default();
        if self.has_columns() {
            self.column_facts(&ids, &mut out)?;
            for (slot, v) in out.iter_mut().zip(&ids) {
                if outside.contains(v) {
                    *slot = None;
                }
            }
        }
        let missing: Vec<usize> = (0..vs.len())
            .filter(|j| out.get(*j).is_some_and(Option::is_none))
            .collect();
        if missing.is_empty() {
            return Ok(out);
        }
        let keys: Vec<[u8; 8]> = missing
            .iter()
            .filter_map(|j| vs.get(*j))
            .map(|v| v.0.to_be_bytes())
            .collect();
        let ks: Vec<&[u8]> = keys.iter().map(<[u8; 8]>::as_slice).collect();
        let lookup = |seg: &Segment| -> Result<Vec<(usize, Fact)>, StoreError> {
            let mut got = Vec::new();
            seg.get_sorted(IX_FACT, &ks, |j, val| {
                got.push((j, Fact::decode(val)?));
                Ok(())
            })?;
            Ok(got)
        };
        // Oldest segment first: a newer one overwrites, as `fact` prefers it.
        for got in self.per_segment(lookup)? {
            for (j, fact) in got {
                if let Some(slot) = missing.get(j).and_then(|j| out.get_mut(*j)) {
                    *slot = Some(fact);
                }
            }
        }
        Ok(out)
    }

    /// Coverage of the indexes, if they cover the base.
    #[must_use]
    pub fn index_coverage(&self) -> Option<&IndexCoverage> {
        self.manifest
            .index
            .as_ref()
            .filter(|c| c.version == INDEX_VERSION)
    }

    /// Calls `f` on every entry of `table`, segment by segment (an
    /// `ix_` key may appear in two segments, with the same value).
    ///
    /// # Errors
    /// Corruption, or an error of `f`.
    pub fn index_scan(
        &self,
        table: &str,
        mut f: impl FnMut(&[u8], &[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        for seg in &self.segments {
            seg.scan(table, &mut f)?;
        }
        Ok(())
    }

    /// Keys (and values) of `table` with `low <= key < high`, from every
    /// segment, deduplicated.
    ///
    /// # Errors
    /// Corruption.
    pub fn index_range(
        &self,
        table: &str,
        low: &[u8],
        high: &[u8],
    ) -> Result<BTreeMap<Vec<u8>, Vec<u8>>, StoreError> {
        let mut out = BTreeMap::new();
        for seg in &self.segments {
            out.extend(seg.range(table, low, high)?);
        }
        Ok(out)
    }

    /// Versions of the keys of `table` in any of `ranges` whose value
    /// satisfies `keep` (K18): the segments are read in parallel, each
    /// for every range.
    ///
    /// # Errors
    /// Corruption.
    pub fn index_versions_in(
        &self,
        table: &str,
        ranges: &[(Vec<u8>, Vec<u8>)],
        keep: impl Fn(&[u8]) -> bool + Sync,
    ) -> Result<BTreeSet<VersionId>, StoreError> {
        let mut out = BTreeSet::new();
        for got in self.per_segment(|seg| {
            let mut got = Vec::new();
            for (low, high) in ranges {
                for (k, v) in seg.range(table, low, high)? {
                    if keep(&v)
                        && let Some(id) = key_version(&k)
                    {
                        got.push(id);
                    }
                }
            }
            Ok(got)
        })? {
            out.extend(got);
        }
        Ok(out)
    }

    /// Upper bound of [`Base::index_range`]'s size, from block indexes.
    #[must_use]
    pub fn index_estimate(&self, table: &str, low: &[u8], high: &[u8]) -> u64 {
        self.segments
            .iter()
            .map(|s| s.estimate(table, low, high))
            .fold(0, u64::saturating_add)
    }

    /// Versions of the keys of `table` with `low <= key < high`.
    ///
    /// # Errors
    /// Corruption.
    pub fn index_versions(
        &self,
        table: &str,
        low: &[u8],
        high: &[u8],
    ) -> Result<BTreeSet<VersionId>, StoreError> {
        let mut out = BTreeSet::new();
        for seg in &self.segments {
            for (k, _) in seg.range(table, low, high)? {
                if let Some(v) = key_version(&k) {
                    out.insert(v);
                }
            }
        }
        Ok(out)
    }

    /// Whole dictionary `table` (hash → text), from every segment.
    ///
    /// # Errors
    /// Corruption.
    pub fn index_dictionary(&self, table: &str) -> Result<BTreeMap<Vec<u8>, Vec<u8>>, StoreError> {
        let mut out = BTreeMap::new();
        for seg in &self.segments {
            seg.scan(table, |k, v| {
                out.insert(k.to_vec(), v.to_vec());
                Ok(())
            })?;
        }
        Ok(out)
    }

    /// Keys of a dictionary table whose text satisfies `keep`, sorted
    /// and deduplicated; the segments are scanned in parallel and only
    /// the matches are kept (K15).
    ///
    /// # Errors
    /// Corruption.
    pub fn dictionary_keys_where(
        &self,
        table: &str,
        keep: impl Fn(&[u8]) -> bool + Sync,
    ) -> Result<Vec<Vec<u8>>, StoreError> {
        let mut out: Vec<Vec<u8>> = Vec::new();
        for got in self.per_segment(|seg| {
            let mut keys = Vec::new();
            seg.scan(table, |k, v| {
                if keep(v) {
                    keys.push(k.to_vec());
                }
                Ok(())
            })?;
            Ok(keys)
        })? {
            out.extend(got);
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// Builds the indexes the manifest does not declare complete (I03–I05
    /// for every version, I02 for every trajectory) and declares them.
    /// Rows are published in batches of `batch_versions` versions or
    /// trajectories; the coverage comes with the last one, so an
    /// interrupted reindex leaves the indexes unused (and is simply run
    /// again).
    ///
    /// # Errors
    /// I/O, corruption, read-only base.
    pub fn reindex(&mut self, batch_versions: usize) -> Result<ReindexReport, StoreError> {
        self.writer()?;
        let batch = batch_versions.max(1);
        let current = self.index_coverage().cloned();
        let need_rows = current.is_none();
        let need_moves = !current.as_ref().is_some_and(|c| c.moves);
        let need_sigs = !current.as_ref().is_some_and(|c| c.sigs);
        let need_vars = !current.as_ref().is_some_and(|c| c.vars);
        let need_absent = !need_rows && !current.as_ref().is_some_and(|c| c.absent);
        let need_plies = !current.as_ref().is_some_and(|c| c.plies);
        let need_facts = !current.as_ref().is_some_and(|c| c.facts);
        let need_columns = !current.as_ref().is_some_and(|c| {
            c.columns
                && c.column_moves
                && c.column_positions.as_deref() == Some(crate::vql::library::OPENINGS_SOURCE)
        });
        let mut report = ReindexReport::default();
        let mut pending = 0_usize;
        if need_rows {
            for id in self.version_ids()? {
                let Some(v) = self.version(id)? else {
                    continue;
                };
                let meta = self.version_meta(&v)?;
                add_rows(&mut self.batch.state, &v, &meta)?;
                report.versions = report.versions.saturating_add(1);
                pending = pending.saturating_add(1);
                if pending >= batch {
                    self.flush()?;
                    report.generations = report.generations.saturating_add(1);
                    pending = 0;
                }
            }
        }
        if need_absent {
            for id in self.version_ids()? {
                let Some(v) = self.version(id)? else {
                    continue;
                };
                let meta = self.version_meta(&v)?;
                add_absent(&mut self.batch.state, &v, &meta);
                self.batch.bytes = self.batch.bytes.saturating_add(24);
                report.versions = report.versions.saturating_add(1);
                pending = pending.saturating_add(1);
                if pending >= batch {
                    self.flush()?;
                    report.generations = report.generations.saturating_add(1);
                    pending = 0;
                }
            }
        }
        if need_plies || need_facts || need_columns {
            // Versions rewritten by a purge stay outside the columns.
            let outside: BTreeSet<u64> = if need_rows {
                BTreeSet::new()
            } else {
                current
                    .as_ref()
                    .map(|c| c.outside.iter().copied().collect())
                    .unwrap_or_default()
            };
            for id in self.version_ids()? {
                let Some(v) = self.version(id)? else {
                    continue;
                };
                let Some(t) = self.trajectory(v.trajectory)? else {
                    return Err(StoreError::corrupt("version without trajectory"));
                };
                if need_plies {
                    add_plies(&mut self.batch.state, id, t.moves.len());
                }
                if need_facts || (need_columns && !outside.contains(&id.0)) {
                    let meta = self.version_meta(&v)?;
                    if need_facts {
                        add_fact(&mut self.batch.state, &v, &meta, t.moves.len());
                    }
                    if need_columns && !outside.contains(&id.0) {
                        let initial = Board::from_fen(&t.initial_fen, false)
                            .map_err(|e| StoreError::corrupt(format!("stored FEN: {e:?}")))?;
                        super::columns::add_colrow(
                            &mut self.batch.state,
                            &v,
                            &meta,
                            &initial,
                            &t.moves,
                        );
                        self.batch.bytes = self.batch.bytes.saturating_add(120 + 6 * t.moves.len());
                    }
                }
                self.batch.bytes = self.batch.bytes.saturating_add(80);
                report.versions = report.versions.saturating_add(1);
                pending = pending.saturating_add(1);
                if pending >= batch {
                    self.flush()?;
                    report.generations = report.generations.saturating_add(1);
                    pending = 0;
                }
            }
        }
        if need_vars {
            for id in self.version_ids()? {
                let Some(v) = self.version(id)? else {
                    continue;
                };
                let bytes = self.version_bytes(&v)?;
                let mut options = crate::catalog::ImportPolicy::default().parse;
                if v.partial {
                    options.illegal = crate::pgn::game::IllegalMovePolicy::KeepPrefix;
                }
                let Ok(game) = crate::pgn::game::parse_record(&bytes, &options) else {
                    return Err(StoreError::corrupt(format!(
                        "version {}: record no longer parses",
                        id.0
                    )));
                };
                if game.variations.is_empty() {
                    continue;
                }
                let rows = self.batch.state.entry(IX_VAR).or_default();
                let before = rows.len();
                var_rows(&game, id.0, rows);
                let added = rows.len().saturating_sub(before);
                self.batch.bytes = self.batch.bytes.saturating_add(added.saturating_mul(60));
                report.variations = report.variations.saturating_add(1);
                pending = pending.saturating_add(1);
                if pending >= batch {
                    self.flush()?;
                    report.generations = report.generations.saturating_add(1);
                    pending = 0;
                }
            }
        }
        if need_moves || need_sigs {
            let mut ids = Vec::new();
            for seg in &self.segments {
                seg.scan("trajectories", |k, _| {
                    ids.push(u64::from_be_bytes(
                        k.try_into()
                            .map_err(|_| StoreError::corrupt("trajectory key"))?,
                    ));
                    Ok(())
                })?;
            }
            ids.sort_unstable();
            ids.dedup();
            for id in ids {
                let Some(t) = self.trajectory(crate::catalog::TrajectoryId(id))? else {
                    continue;
                };
                let board = Board::from_fen(&t.initial_fen, false)
                    .map_err(|e| StoreError::corrupt(format!("stored FEN: {e:?}")))?;
                if need_moves {
                    let mut rows = std::mem::take(&mut self.batch.moves);
                    move_rows(&board, &t.moves, id, &mut rows);
                    self.batch.moves = rows;
                    self.batch.bytes = self
                        .batch
                        .bytes
                        .saturating_add(t.moves.len().saturating_mul(13));
                }
                if need_sigs {
                    let sig = sig_value(&board, &t.moves);
                    self.batch.bytes = self.batch.bytes.saturating_add(sig.len().saturating_add(8));
                    self.batch
                        .state
                        .entry(IX_SIG)
                        .or_default()
                        .insert(id.to_be_bytes().to_vec(), sig);
                }
                report.trajectories = report.trajectories.saturating_add(1);
                pending = pending.saturating_add(1);
                if pending >= batch {
                    self.flush()?;
                    report.generations = report.generations.saturating_add(1);
                    pending = 0;
                }
            }
        }
        self.recount_unpublished()?;
        self.batch.index = Some(IndexCoverage {
            version: INDEX_VERSION,
            outside: if need_rows {
                Vec::new()
            } else {
                current
                    .as_ref()
                    .map(|c| c.outside.clone())
                    .unwrap_or_default()
            },
            moves: true,
            sigs: true,
            vars: true,
            absent: true,
            plies: true,
            facts: true,
            columns: true,
            column_moves: true,
            column_positions: Some(crate::vql::library::OPENINGS_SOURCE.into()),
            aggregates: current.as_ref().and_then(|c| c.aggregates.clone()),
            explorer: current.as_ref().and_then(|c| c.explorer.clone()),
        });
        self.flush()?;
        report.generations = report.generations.saturating_add(1);
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::san::{SanProfile, resolve};

    fn state(b: &Board) -> SigState {
        let mut counts = [[0_u8; 6]; 2];
        for (c, color) in [Color::White, Color::Black].into_iter().enumerate() {
            for (k, piece) in Piece::ALL.into_iter().enumerate() {
                counts[c][k] = u8::try_from(b.colored_pieces(color, piece).len()).unwrap();
            }
        }
        SigState {
            pawns: [
                b.colored_pieces(Color::White, Piece::Pawn).0,
                b.colored_pieces(Color::Black, Piece::Pawn).0,
            ],
            counts,
        }
    }

    /// Every position's pawns and material is a decoded state, and every
    /// decoded state is a position's (no false negative, no phantom).
    #[test]
    fn signatures_decode_to_exactly_the_states_played() {
        let games = [
            (
                "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
                "e4 Nf6 e5 d5 exd6 exd6 Nf3 Be7 Bc4 O-O O-O Bg4 Bxf7+ Rxf7",
            ),
            (
                "4k3/P6p/8/8/8/8/6P1/4K2R w K - 0 1",
                "a8=Q+ Kd7 O-O h5 Qb7+ Ke6 g4 hxg4 Qd5+ Kxd5",
            ),
            (
                "r3k3/1P6/8/8/8/8/8/4K3 w q - 0 1",
                "bxa8=N Kd7 Nb6+ Kc6 Na4 Kb5",
            ),
        ];
        for (fen, line) in games {
            let initial = Board::from_fen(fen, false).unwrap();
            let mut b = initial.clone();
            let mut moves = Vec::new();
            let mut played = vec![state(&b)];
            for tok in line.split_whitespace() {
                let mv = resolve(&b, tok, SanProfile::Strict).unwrap().mv;
                moves.push(mv);
                b.play_unchecked(mv);
                played.push(state(&b));
            }
            let sig = sig_value(&initial, &moves);
            let mut decoded = Vec::new();
            assert_eq!(
                sig_any(&sig, |st| {
                    decoded.push(*st);
                    false
                }),
                Some(false)
            );
            for p in &played {
                assert!(decoded.contains(p), "{line}: missing {p:?}");
            }
            for d in &decoded {
                assert!(played.contains(d), "{line}: phantom {d:?}");
            }
        }
    }
}
