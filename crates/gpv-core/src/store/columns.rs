//! Column tables (K20, `docs/FORMAT.md` §4.6): what a filter on the game
//! data reads, stored by column in blocks of [`BLOCK_ROWS`] versions, so
//! that a filter reads only the columns it needs and skips the blocks
//! whose bounds exclude it.
//!
//! A block is one entry of each column table, under the same key: its
//! first and last versions (`u64 BE` each). Every column value starts with
//! the block's versions, so each value can be checked and rewritten on its
//! own (purge). Values (integers as `varint`, text as `put_str`):
//!
//! | Table | Value after the versions |
//! |---|---|
//! | `ix_czone` | bounds of the block ([`Zone`]) |
//! | `ix_ccore` | per row: game, flags, result, plies, ratings, date |
//! | `ix_cnames` | dictionary of normalised names; per row, White's then Black's mentions as dictionary codes |
//! | `ix_ct0`…`ix_ct8` | one per tag of [`INDEXED_TAGS`]: dictionary of normalised values; per row, a code (0: tag missing, empty or `?`) |
//! | `ix_cpos` | per row, the classification (opening library line + 1, 0 none); dictionary of the materials reached; per row, the materials its main line reaches (K23) |
//! | `ix_cmoves` | per row, whether the game starts from the standard position; dictionary of the moves played ([`MoveFacts`]); per row, its main-line moves as dictionary codes (K21) |
//!
//! Versions: count, first, then increments. Like every `ix_` table, a
//! column table is derived from the records and never their substitute:
//! the coverage declares it (`columns`), versions rewritten by a purge
//! leave it (`outside`), and the evaluation of a filter on the columns is
//! checked against the records on a sample (K01).

use std::collections::{BTreeMap, HashMap};

use super::codec::{Cursor, put_str, put_varint};
use super::index::{Fact, INDEXED_TAGS};
use super::segment::SegmentWriter;
use super::{StoreError, StoredVersion};
use crate::meta::{GameMeta, GameResult, normalize_name};
use crate::san::{MoveFacts, legal_moves};
use cozy_chess::{Board, Move, Piece, Square};

/// Rows of a version waiting for their segment (never written).
pub const IX_COLROW: &str = "ix_colrow";
/// Block bounds.
pub const IX_CZONE: &str = "ix_czone";
/// Facts by column.
pub const IX_CCORE: &str = "ix_ccore";
/// Player names.
pub const IX_CNAMES: &str = "ix_cnames";
/// Main-line moves (K21).
pub const IX_CMOVES: &str = "ix_cmoves";
/// What the main line's positions give (K23): classification, materials.
pub const IX_CPOS: &str = "ix_cpos";
/// Indexed tags, one table each, in the order of [`INDEXED_TAGS`].
pub const IX_CTAGS: [&str; 9] = [
    "ix_ct0", "ix_ct1", "ix_ct2", "ix_ct3", "ix_ct4", "ix_ct5", "ix_ct6", "ix_ct7", "ix_ct8",
];
/// Versions per block.
pub const BLOCK_ROWS: usize = 4096;
/// Key width of the column tables.
pub const KEY: usize = 16;

/// Whether `name` is a column table.
#[must_use]
pub fn is_column_table(name: &str) -> bool {
    name == IX_CZONE
        || name == IX_CCORE
        || name == IX_CNAMES
        || name == IX_CMOVES
        || name == IX_CPOS
        || IX_CTAGS.contains(&name)
}

/// Flags of a row (those of [`Fact`]).
pub mod flag {
    /// Main line cut at an illegal move.
    pub const PARTIAL: u8 = 1;
    /// White rating present.
    pub const ELO_WHITE: u8 = 2;
    /// Black rating present.
    pub const ELO_BLACK: u8 = 4;
    /// Date present.
    pub const DATE: u8 = 8;
}

/// What the columns hold of one version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColRow {
    /// Version.
    pub version: u64,
    /// Its facts.
    pub fact: Fact,
    /// Normalised mentions of White, then Black.
    pub names: [Vec<String>; 2],
    /// Normalised values of the indexed tags (`None`: missing, empty, `?`).
    pub tags: [Option<String>; 9],
    /// The game starts from the standard position.
    pub standard: bool,
    /// Its main-line moves.
    pub moves: Vec<MoveFacts>,
    /// Its classification: the opening library line naming the last named
    /// position of its main line, plus one; 0 none (K23).
    pub class: u16,
    /// The materials its main line reaches ([`material_code`]), each once,
    /// in order of first appearance.
    pub materials: Vec<u64>,
}

/// Pieces of each colour and type: White pawn, knight, bishop, rook,
/// queen, king, then Black in the same order.
#[must_use]
pub fn board_material(board: &Board) -> [u8; 12] {
    let mut m = [0_u8; 12];
    for (c, color) in [cozy_chess::Color::White, cozy_chess::Color::Black]
        .into_iter()
        .enumerate()
    {
        for (p, piece) in Piece::ALL.into_iter().enumerate() {
            let n = (board.colors(color) & board.pieces(piece)).len();
            if let Some(x) = m.get_mut(c.saturating_mul(6).saturating_add(p)) {
                *x = u8::try_from(n).unwrap_or(u8::MAX);
            }
        }
    }
    m
}

/// A material as one number: four bits per count, in the order of
/// [`board_material`] (a legal position has at most 10 of a kind).
#[must_use]
pub fn material_code(m: &[u8; 12]) -> u64 {
    m.iter()
        .enumerate()
        .fold(0, |acc, (i, n)| acc | (u64::from((*n).min(15)) << (4 * i)))
}

/// Classification and materials of a main line (K23).
#[must_use]
pub fn positions_of(initial: &Board, moves: &[Move]) -> (u16, Vec<u64>) {
    let lib = crate::vql::library::openings();
    let mut board = initial.clone();
    let mut class = 0_u16;
    let mut materials: Vec<u64> = Vec::new();
    let see = |b: &Board, class: &mut u16, materials: &mut Vec<u64>| {
        let key = crate::position::PositionKey::new(b, crate::position::RuleFamily::Classical);
        if let Some(i) = lib.by_key.get(&key) {
            *class = u16::try_from(i.saturating_add(1)).unwrap_or(u16::MAX);
        }
        let m = material_code(&board_material(b));
        if !materials.contains(&m) {
            materials.push(m);
        }
    };
    see(&board, &mut class, &mut materials);
    for mv in moves {
        board.play_unchecked(*mv);
        see(&board, &mut class, &mut materials);
    }
    (class, materials)
}

/// The moves of a main line with what a token needs to match them.
#[must_use]
pub fn move_facts(initial: &Board, moves: &[Move]) -> Vec<MoveFacts> {
    let mut board = initial.clone();
    let mut out = Vec::with_capacity(moves.len());
    for mv in moves {
        let legal = legal_moves(&board);
        out.push(MoveFacts::of(&board, &legal, *mv));
        board.play_unchecked(*mv);
    }
    out
}

fn piece_code(p: Piece) -> u32 {
    match p {
        Piece::Pawn => 0,
        Piece::Knight => 1,
        Piece::Bishop => 2,
        Piece::Rook => 3,
        Piece::Queen => 4,
        Piece::King => 5,
    }
}

fn piece_of(c: u32) -> Option<Piece> {
    Some(match c {
        0 => Piece::Pawn,
        1 => Piece::Knight,
        2 => Piece::Bishop,
        3 => Piece::Rook,
        4 => Piece::Queen,
        5 => Piece::King,
        _ => return None,
    })
}

fn square_of(i: u32) -> Option<Square> {
    Square::ALL.get(usize::try_from(i).ok()?).copied()
}

/// Move facts: `varint` code (from · to << 6 · promotion+1 << 12 (0
/// none) · piece << 15 · castling << 18), `varint` rival squares (one bit
/// per square).
fn put_move(out: &mut Vec<u8>, f: &MoveFacts) {
    let code = (f.mv.from as u32)
        | ((f.mv.to as u32) << 6)
        | (f.mv
            .promotion
            .map_or(0, |p| piece_code(p).saturating_add(1))
            << 12)
        | (piece_code(f.piece) << 15)
        | (u32::from(f.castle) << 18);
    put_varint(out, u64::from(code));
    put_varint(out, f.rivals);
}

fn get_move(c: &mut Cursor<'_>) -> Result<MoveFacts, StoreError> {
    let bad = || StoreError::corrupt("move facts");
    let code = u32::try_from(c.varint()?).map_err(|_| bad())?;
    let from = square_of(code & 63).ok_or_else(bad)?;
    let to = square_of((code >> 6) & 63).ok_or_else(bad)?;
    let promotion = match (code >> 12) & 7 {
        0 => None,
        p => Some(piece_of(p.saturating_sub(1)).ok_or_else(bad)?),
    };
    let piece = piece_of((code >> 15) & 7).ok_or_else(bad)?;
    if code >> 19 != 0 {
        return Err(bad());
    }
    let rivals = c.varint()?;
    Ok(MoveFacts {
        mv: Move {
            from,
            to,
            promotion,
        },
        piece,
        castle: (code >> 18) & 1 == 1,
        rivals,
    })
}

impl ColRow {
    /// The row of `v`, whose metadata is `meta` and main line `plies` long.
    #[must_use]
    pub fn of(v: &StoredVersion, meta: &GameMeta, initial: &Board, moves: &[Move]) -> Self {
        let mentions =
            |s: &crate::meta::Side| s.mentions.iter().map(|m| m.normalized.clone()).collect();
        let mut tags: [Option<String>; 9] = Default::default();
        let (class, materials) = positions_of(initial, moves);
        for (slot, name) in tags.iter_mut().zip(INDEXED_TAGS) {
            *slot = v
                .tags
                .iter()
                .find(|t| t.name == name)
                .filter(|t| !t.value.is_empty() && t.value != "?")
                .map(|t| normalize_name(&t.value));
        }
        Self {
            version: v.id.0,
            fact: Fact::of(v, meta, moves.len()),
            names: [mentions(&meta.white), mentions(&meta.black)],
            tags,
            standard: *initial == Board::default(),
            moves: move_facts(initial, moves),
            class,
            materials,
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = self.fact.encode();
        for side in &self.names {
            put_varint(&mut out, side.len() as u64);
            for n in side {
                put_str(&mut out, n);
            }
        }
        for t in &self.tags {
            match t {
                None => out.push(0),
                Some(s) => {
                    out.push(1);
                    put_str(&mut out, s);
                }
            }
        }
        out.push(u8::from(self.standard));
        put_varint(&mut out, self.moves.len() as u64);
        for m in &self.moves {
            put_move(&mut out, m);
        }
        out.extend_from_slice(&self.class.to_le_bytes());
        put_varint(&mut out, self.materials.len() as u64);
        for m in &self.materials {
            put_varint(&mut out, *m);
        }
        out
    }

    fn decode(version: u64, b: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::corrupt("ix_colrow value");
        let fact = Fact::decode(b.get(..super::index::FACT_LEN).ok_or_else(bad)?)?;
        let mut c = Cursor::new(b.get(super::index::FACT_LEN..).ok_or_else(bad)?);
        let mut names: [Vec<String>; 2] = Default::default();
        for side in &mut names {
            let n = c.len()?;
            for _ in 0..n {
                side.push(c.str()?);
            }
        }
        let mut tags: [Option<String>; 9] = Default::default();
        for t in &mut tags {
            *t = match c.u8()? {
                0 => None,
                1 => Some(c.str()?),
                _ => return Err(bad()),
            };
        }
        let standard = c.u8()? != 0;
        let n = c.len()?;
        let mut moves = Vec::with_capacity(n);
        for _ in 0..n {
            moves.push(get_move(&mut c)?);
        }
        let class = u16::from_le_bytes([c.u8()?, c.u8()?]);
        let n = c.len()?;
        let mut materials = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            materials.push(c.varint()?);
        }
        if !c.is_empty() {
            return Err(bad());
        }
        Ok(Self {
            version,
            fact,
            names,
            tags,
            standard,
            moves,
            class,
            materials,
        })
    }
}

/// Queues the column row of a version; [`write`] turns the queue into
/// blocks when the segment is written.
pub(crate) fn add_colrow(
    rows: &mut BTreeMap<&'static str, BTreeMap<Vec<u8>, Vec<u8>>>,
    v: &StoredVersion,
    meta: &GameMeta,
    initial: &Board,
    moves: &[Move],
) {
    let row = ColRow::of(v, meta, initial, moves);
    rows.entry(IX_COLROW)
        .or_default()
        .insert(v.id.0.to_be_bytes().to_vec(), row.encode());
}

/// Bounds of a block: what no row of the block lies outside. A purge that
/// removes rows keeps them (they still bound the rest).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Zone {
    /// Result codes present (bit `1 << code`, code 0 unknown).
    pub results: u8,
    /// Ratings (White, Black): some row lacks one; lowest and highest.
    pub elo: [(bool, Option<(u16, u16)>); 2],
    /// Some row lacks a date.
    pub date_missing: bool,
    /// Lowest and highest first day, lowest and highest last day.
    pub date: Option<((i64, i64), (i64, i64))>,
    /// Some row is cut (partial).
    pub partial: bool,
    /// Lowest and highest plies.
    pub plies: (u32, u32),
    /// Signature of the names of the block (K26); `None` on an older
    /// block, or after a purge: the names column is then read.
    pub names: Option<NameSig>,
}

/// What a block says of its names without reading them (K26): a Bloom
/// filter of its normalised names, and the versions where a side has no
/// name. A name the filter rejects is in no row of the block: on every
/// row a test of it is false, or unknown where the side has no name.
/// A name it accepts may be absent: the names column is read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NameSig {
    /// Filter bits (a power of two of them, at least 64).
    pub bits: Vec<u64>,
    /// Versions without a White name, then without a Black name,
    /// increasing.
    pub missing: [Vec<u64>; 2],
}

/// Probes per name in [`NameSig::bits`]: about 1 % false accepts at
/// 10 bits per name.
const SIG_PROBES: u64 = 7;

fn sig_probes(name: &str, words: usize) -> impl Iterator<Item = (usize, u64)> {
    let h = twox_hash::XxHash3_64::oneshot(name.as_bytes());
    let (h1, h2) = (h & 0xFFFF_FFFF, (h >> 32) | 1);
    let mask = (words as u64).saturating_mul(64).saturating_sub(1);
    (0..SIG_PROBES).map(move |i| {
        let bit = h1.wrapping_add(i.wrapping_mul(h2)) & mask;
        (usize::try_from(bit / 64).unwrap_or(0), 1_u64 << (bit % 64))
    })
}

impl NameSig {
    fn build(rows: &[&ColRow]) -> Self {
        let mut distinct: Vec<&str> = rows
            .iter()
            .flat_map(|r| r.names.iter().flatten().map(String::as_str))
            .collect();
        distinct.sort_unstable();
        distinct.dedup();
        let words = distinct
            .len()
            .saturating_mul(10)
            .div_ceil(64)
            .max(1)
            .next_power_of_two();
        let mut bits = vec![0_u64; words];
        for n in &distinct {
            for (w, b) in sig_probes(n, words) {
                if let Some(x) = bits.get_mut(w) {
                    *x |= b;
                }
            }
        }
        let mut missing: [Vec<u64>; 2] = Default::default();
        for r in rows {
            for (side, list) in missing.iter_mut().zip(&r.names) {
                if list.is_empty() {
                    side.push(r.version);
                }
            }
        }
        Self { bits, missing }
    }

    /// Whether `name` (normalised) may be a name of the block: `false`
    /// is certain.
    #[must_use]
    pub fn may_hold(&self, name: &str) -> bool {
        sig_probes(name, self.bits.len()).all(|(w, b)| self.bits.get(w).is_some_and(|x| x & b != 0))
    }
}

fn zigzag(v: i64) -> u64 {
    // Two's complement reinterpretation, then the usual zigzag mapping.
    let u = u64::from_ne_bytes(v.to_ne_bytes());
    (u << 1) ^ (if v < 0 { u64::MAX } else { 0 })
}

fn unzigzag(u: u64) -> i64 {
    let v = (u >> 1) ^ (if u & 1 == 1 { u64::MAX } else { 0 });
    i64::from_ne_bytes(v.to_ne_bytes())
}

fn put_versions(out: &mut Vec<u8>, versions: &[u64]) {
    put_varint(out, versions.len() as u64);
    let mut last = 0_u64;
    for (i, v) in versions.iter().enumerate() {
        put_varint(out, if i == 0 { *v } else { v.wrapping_sub(last) });
        last = *v;
    }
}

/// Versions of a fixed-width value (K25): the count, the first, then
/// the gaps as a [`put_array`] (nearly always 1 byte each).
fn put_versions_fixed(out: &mut Vec<u8>, versions: &[u64]) {
    put_varint(out, versions.len() as u64);
    put_varint(out, versions.first().copied().unwrap_or(0));
    let gaps: Vec<u32> = versions
        .windows(2)
        .map(|w| match w {
            [a, b] => u32::try_from(b.wrapping_sub(*a)).unwrap_or(0),
            _ => 0,
        })
        .collect();
    if versions
        .windows(2)
        .all(|w| matches!(w, [a, b] if b > a && b - a <= u64::from(u32::MAX)))
    {
        out.push(0);
        put_array(out, &gaps);
    } else {
        // Gaps past 32 bits: one `varint` each.
        out.push(1);
        for w in versions.windows(2) {
            if let [a, b] = w {
                put_varint(out, b.wrapping_sub(*a));
            }
        }
    }
}

fn get_versions_fixed(c: &mut Cursor<'_>) -> Result<Vec<u64>, StoreError> {
    let bad = || StoreError::corrupt("column versions out of order");
    let n = c.len()?;
    let mut out = Vec::with_capacity(n.min(BLOCK_ROWS.saturating_mul(4)));
    let first = c.varint()?;
    if n == 0 {
        return if c.u8()? == 0 && get_array(c, 0)?.is_empty() {
            Ok(out)
        } else {
            Err(bad())
        };
    }
    out.push(first);
    let mut last = first;
    let mut step = |d: u64, out: &mut Vec<u64>| -> Result<(), StoreError> {
        last = last.checked_add(d).filter(|_| d > 0).ok_or_else(bad)?;
        out.push(last);
        Ok(())
    };
    match c.u8()? {
        0 => {
            for d in get_array(c, n.saturating_sub(1))? {
                step(u64::from(d), &mut out)?;
            }
        }
        1 => {
            for _ in 1..n {
                let d = c.varint()?;
                step(d, &mut out)?;
            }
        }
        _ => return Err(bad()),
    }
    Ok(out)
}

/// Signed values at the narrowest width (4 or 8 bytes) that holds them.
fn put_wide(out: &mut Vec<u8>, values: &[i64]) {
    if values.iter().all(|v| i32::try_from(*v).is_ok()) {
        out.push(4);
        for v in values {
            out.extend_from_slice(&i32::try_from(*v).unwrap_or(0).to_le_bytes());
        }
    } else {
        out.push(8);
        for v in values {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

fn get_wide(c: &mut Cursor<'_>, n: usize) -> Result<Vec<i64>, StoreError> {
    let bad = || StoreError::corrupt("column wide array");
    let width = usize::from(c.u8()?);
    let raw = c.bytes(n.checked_mul(width).ok_or_else(bad)?)?;
    Ok(match width {
        4 => raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| i64::from(i32::from_le_bytes(*b)))
            .collect(),
        8 => raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|b| i64::from_le_bytes(*b))
            .collect(),
        _ => return Err(bad()),
    })
}

/// An array of `u32` at the narrowest width (1, 2 or 4 bytes) that
/// holds its largest value: the width, then the values (K25).
fn put_array(out: &mut Vec<u8>, values: &[u32]) {
    let max = values.iter().copied().max().unwrap_or(0);
    if max <= u32::from(u8::MAX) {
        out.push(1);
        out.extend(values.iter().map(|v| u8::try_from(*v).unwrap_or(u8::MAX)));
    } else if max <= u32::from(u16::MAX) {
        out.push(2);
        for v in values {
            out.extend_from_slice(&u16::try_from(*v).unwrap_or(u16::MAX).to_le_bytes());
        }
    } else {
        out.push(4);
        for v in values {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

/// Reads `n` values written by [`put_array`].
fn get_array(c: &mut Cursor<'_>, n: usize) -> Result<Vec<u32>, StoreError> {
    let bad = || StoreError::corrupt("column array");
    let width = usize::from(c.u8()?);
    let raw = c.bytes(n.checked_mul(width).ok_or_else(bad)?)?;
    Ok(match width {
        1 => raw.iter().map(|b| u32::from(*b)).collect(),
        2 => raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u32::from(u16::from_le_bytes(*b)))
            .collect(),
        4 => raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect(),
        _ => return Err(bad()),
    })
}

fn get_versions(c: &mut Cursor<'_>) -> Result<Vec<u64>, StoreError> {
    let n = c.len()?;
    let mut out = Vec::with_capacity(n.min(BLOCK_ROWS.saturating_mul(4)));
    let mut last = 0_u64;
    for i in 0..n {
        let d = c.varint()?;
        last = if i == 0 {
            d
        } else {
            last.checked_add(d)
                .filter(|_| d > 0)
                .ok_or_else(|| StoreError::corrupt("column versions out of order"))?
        };
        out.push(last);
    }
    Ok(out)
}

fn zone_of(rows: &[&ColRow]) -> Zone {
    let mut z = Zone {
        plies: (u32::MAX, 0),
        ..Zone::default()
    };
    for r in rows {
        let f = &r.fact;
        z.results |= 1 << super::index::result_code(f.result).unwrap_or(0);
        for (slot, elo) in z.elo.iter_mut().zip([f.elo_white, f.elo_black]) {
            match elo {
                None => slot.0 = true,
                Some(e) => {
                    slot.1 = Some(slot.1.map_or((e, e), |(lo, hi)| (lo.min(e), hi.max(e))));
                }
            }
        }
        match f.date {
            None => z.date_missing = true,
            Some((a, b)) => {
                z.date = Some(z.date.map_or(((a, a), (b, b)), |((a0, a1), (b0, b1))| {
                    ((a0.min(a), a1.max(a)), (b0.min(b), b1.max(b)))
                }));
            }
        }
        z.partial |= f.partial;
        z.plies = (z.plies.0.min(f.plies), z.plies.1.max(f.plies));
    }
    if rows.is_empty() {
        z.plies = (0, 0);
    }
    z.names = Some(NameSig::build(rows));
    z
}

fn encode_zone(versions: &[u64], z: &Zone) -> Vec<u8> {
    let mut out = Vec::new();
    put_versions(&mut out, versions);
    out.push(z.results);
    for (missing, range) in &z.elo {
        out.push(u8::from(*missing) | (u8::from(range.is_some()) << 1));
        if let Some((lo, hi)) = range {
            put_varint(&mut out, u64::from(*lo));
            put_varint(&mut out, u64::from(*hi));
        }
    }
    out.push(u8::from(z.date_missing) | (u8::from(z.date.is_some()) << 1));
    if let Some(((a0, a1), (b0, b1))) = z.date {
        for d in [a0, a1, b0, b1] {
            put_varint(&mut out, zigzag(d));
        }
    }
    out.push(u8::from(z.partial));
    put_varint(&mut out, u64::from(z.plies.0));
    put_varint(&mut out, u64::from(z.plies.1));
    // K26: the names signature, after the bounds; an older value ends
    // before it.
    if let Some(sig) = &z.names {
        put_varint(&mut out, sig.bits.len() as u64);
        for w in &sig.bits {
            out.extend_from_slice(&w.to_le_bytes());
        }
        for side in &sig.missing {
            put_versions(&mut out, side);
        }
    }
    out
}

/// Decodes a zone value: the block's versions and its bounds.
///
/// # Errors
/// Corruption.
pub fn decode_zone(b: &[u8]) -> Result<(Vec<u64>, Zone), StoreError> {
    let bad = || StoreError::corrupt("ix_czone value");
    let mut c = Cursor::new(b);
    let versions = get_versions(&mut c)?;
    let mut z = Zone {
        results: c.u8()?,
        ..Zone::default()
    };
    for slot in &mut z.elo {
        let f = c.u8()?;
        slot.0 = f & 1 != 0;
        if f & 2 != 0 {
            let lo = u16::try_from(c.varint()?).map_err(|_| bad())?;
            let hi = u16::try_from(c.varint()?).map_err(|_| bad())?;
            slot.1 = Some((lo, hi));
        }
    }
    let f = c.u8()?;
    z.date_missing = f & 1 != 0;
    if f & 2 != 0 {
        let mut d = [0_i64; 4];
        for x in &mut d {
            *x = unzigzag(c.varint()?);
        }
        let [a0, a1, b0, b1] = d;
        z.date = Some(((a0, a1), (b0, b1)));
    }
    z.partial = c.u8()? != 0;
    let lo = u32::try_from(c.varint()?).map_err(|_| bad())?;
    let hi = u32::try_from(c.varint()?).map_err(|_| bad())?;
    z.plies = (lo, hi);
    if !c.is_empty() {
        let words = c.len()?;
        if !words.is_power_of_two() {
            return Err(bad());
        }
        let bits = c
            .bytes(words.checked_mul(8).ok_or_else(bad)?)?
            .as_chunks::<8>()
            .0
            .iter()
            .map(|b| u64::from_le_bytes(*b))
            .collect();
        let missing = [get_versions(&mut c)?, get_versions(&mut c)?];
        z.names = Some(NameSig { bits, missing });
    }
    if !c.is_empty() {
        return Err(bad());
    }
    Ok((versions, z))
}

/// The facts of a block, by column.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Core {
    /// Versions, increasing.
    pub versions: Vec<u64>,
    /// Games.
    pub games: Vec<u64>,
    /// [`flag`]s.
    pub flags: Vec<u8>,
    /// Result codes (0 unknown).
    pub results: Vec<u8>,
    /// Main-line plies.
    pub plies: Vec<u32>,
    /// White ratings (0 when missing).
    pub elo_white: Vec<u16>,
    /// Black ratings (0 when missing).
    pub elo_black: Vec<u16>,
    /// First day (0 when missing).
    pub first_day: Vec<i64>,
    /// Last day (0 when missing).
    pub last_day: Vec<i64>,
}

impl Core {
    /// Number of rows.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.versions.len()
    }

    /// No row.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.versions.is_empty()
    }

    /// The facts of row `i`.
    #[must_use]
    pub fn fact(&self, i: usize) -> Option<Fact> {
        let flags = *self.flags.get(i)?;
        Some(Fact {
            game: *self.games.get(i)?,
            partial: flags & flag::PARTIAL != 0,
            result: result_of(*self.results.get(i)?),
            plies: *self.plies.get(i)?,
            elo_white: (flags & flag::ELO_WHITE != 0).then_some(*self.elo_white.get(i)?),
            elo_black: (flags & flag::ELO_BLACK != 0).then_some(*self.elo_black.get(i)?),
            date: (flags & flag::DATE != 0)
                .then_some((*self.first_day.get(i)?, *self.last_day.get(i)?)),
        })
    }

    fn push(&mut self, version: u64, f: &Fact) {
        let mut flags = 0;
        if f.partial {
            flags |= flag::PARTIAL;
        }
        if f.elo_white.is_some() {
            flags |= flag::ELO_WHITE;
        }
        if f.elo_black.is_some() {
            flags |= flag::ELO_BLACK;
        }
        if f.date.is_some() {
            flags |= flag::DATE;
        }
        self.versions.push(version);
        self.games.push(f.game);
        self.flags.push(flags);
        self.results
            .push(super::index::result_code(f.result).unwrap_or(0));
        self.plies.push(f.plies);
        self.elo_white.push(f.elo_white.unwrap_or(0));
        self.elo_black.push(f.elo_black.unwrap_or(0));
        let (a, b) = f.date.unwrap_or((0, 0));
        self.first_day.push(a);
        self.last_day.push(b);
    }

    /// Fixed-width layout (K25), as for [`Text`]: marker 0, layout 2,
    /// then each field as an array, read without one `varint` per row.
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![0_u8, 2];
        put_versions_fixed(&mut out, &self.versions);
        put_wide(
            &mut out,
            &self
                .games
                .iter()
                .map(|g| i64::try_from(*g).unwrap_or(-1))
                .collect::<Vec<_>>(),
        );
        out.extend_from_slice(&self.flags);
        out.extend_from_slice(&self.results);
        put_array(&mut out, &self.plies);
        for e in self.elo_white.iter().chain(&self.elo_black) {
            out.extend_from_slice(&e.to_le_bytes());
        }
        put_wide(&mut out, &self.first_day);
        put_wide(&mut out, &self.last_day);
        out
    }

    /// Decodes a core value.
    ///
    /// # Errors
    /// Corruption.
    pub fn decode(b: &[u8]) -> Result<Self, StoreError> {
        if let [0, layout, rest @ ..] = b {
            return if *layout == 2 {
                Self::decode_fixed(rest)
            } else {
                Err(StoreError::corrupt("ix_ccore layout"))
            };
        }
        Self::decode_varint(b)
    }

    fn decode_fixed(b: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::corrupt("ix_ccore value");
        let mut c = Cursor::new(b);
        let versions = get_versions_fixed(&mut c)?;
        let n = versions.len();
        let games = get_wide(&mut c, n)?
            .into_iter()
            .map(|g| u64::try_from(g).map_err(|_| bad()))
            .collect::<Result<Vec<_>, _>>()?;
        let flags = c.bytes(n)?.to_vec();
        let results = c.bytes(n)?.to_vec();
        if results.iter().any(|r| *r > 4) {
            return Err(bad());
        }
        let plies = get_array(&mut c, n)?;
        let elos = c.bytes(n.checked_mul(4).ok_or_else(bad)?)?;
        let (white, black) = elos.split_at(n.saturating_mul(2));
        let elo = |x: &[u8]| -> Vec<u16> {
            x.as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes(*b))
                .collect()
        };
        let first_day = get_wide(&mut c, n)?;
        let last_day = get_wide(&mut c, n)?;
        if !c.is_empty() {
            return Err(bad());
        }
        Ok(Self {
            versions,
            games,
            flags,
            results,
            plies,
            elo_white: elo(white),
            elo_black: elo(black),
            first_day,
            last_day,
        })
    }

    fn decode_varint(b: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::corrupt("ix_ccore value");
        let mut c = Cursor::new(b);
        let versions = get_versions(&mut c)?;
        let n = versions.len();
        let mut core = Self {
            versions,
            ..Self::default()
        };
        core.games.reserve(n);
        for _ in 0..n {
            core.games.push(c.varint()?);
        }
        core.flags = c.bytes(n)?.to_vec();
        core.results = c.bytes(n)?.to_vec();
        if core.results.iter().any(|r| *r > 4) {
            return Err(bad());
        }
        core.plies.reserve(n);
        for _ in 0..n {
            core.plies
                .push(u32::try_from(c.varint()?).map_err(|_| bad())?);
        }
        for side in [&mut core.elo_white, &mut core.elo_black] {
            side.reserve(n);
            for _ in 0..n {
                side.push(c.u16()?);
            }
        }
        let mut last = 0_i64;
        core.first_day.reserve(n);
        for _ in 0..n {
            last = last.wrapping_add(unzigzag(c.varint()?));
            core.first_day.push(last);
        }
        core.last_day.reserve(n);
        for i in 0..n {
            let a = *core.first_day.get(i).ok_or_else(bad)?;
            core.last_day.push(a.wrapping_add(unzigzag(c.varint()?)));
        }
        if !c.is_empty() {
            return Err(bad());
        }
        Ok(core)
    }

    fn keep(&self, keep: &impl Fn(u64) -> bool) -> Self {
        let mut out = Self::default();
        for (i, v) in self.versions.iter().enumerate() {
            if keep(*v)
                && let Some(f) = self.fact(i)
            {
                out.push(*v, &f);
            }
        }
        out
    }
}

const fn result_of(code: u8) -> GameResult {
    match code {
        1 => GameResult::WhiteWins,
        2 => GameResult::BlackWins,
        3 => GameResult::Draw,
        4 => GameResult::Unfinished,
        _ => GameResult::Unknown,
    }
}

/// A text column: dictionary, then per row the codes of its values.
/// Names have any number of values per row and side; a tag one or none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text {
    /// Versions, increasing.
    pub versions: Vec<u64>,
    /// Distinct values of the block, one after the other (UTF-8).
    pub dict: Vec<u8>,
    /// Where each value ends in `dict`.
    pub ends: Vec<u32>,
    /// Per list (row, or row and side), where its codes start in `codes`;
    /// one more entry closes the last list.
    pub starts: Vec<u32>,
    /// Dictionary codes.
    pub codes: Vec<u32>,
}

impl Text {
    /// Number of distinct values.
    #[must_use]
    pub const fn values(&self) -> usize {
        self.ends.len()
    }

    /// Distinct value `i` (`None` out of range).
    #[must_use]
    pub fn value(&self, i: usize) -> Option<&str> {
        let end = *self.ends.get(i)? as usize;
        let start = match i.checked_sub(1) {
            None => 0,
            Some(j) => *self.ends.get(j)? as usize,
        };
        std::str::from_utf8(self.dict.get(start..end)?).ok()
    }

    /// The distinct values, in code order.
    pub fn dict_values(&self) -> impl Iterator<Item = &str> {
        (0..self.values()).map(|i| self.value(i).unwrap_or_default())
    }

    /// Codes of list `i`.
    #[must_use]
    pub fn list(&self, i: usize) -> &[u32] {
        let (Some(a), Some(b)) = (self.starts.get(i), self.starts.get(i.saturating_add(1))) else {
            return &[];
        };
        self.codes.get(*a as usize..*b as usize).unwrap_or_default()
    }

    fn build<'a>(versions: Vec<u64>, lists: impl Iterator<Item = Vec<&'a str>>) -> Self {
        let mut index: HashMap<&'a str, u32> = HashMap::new();
        let mut t = Self {
            versions,
            ..Self::default()
        };
        t.starts.push(0);
        for list in lists {
            for s in list {
                let next = u32::try_from(t.ends.len()).unwrap_or(u32::MAX);
                let code = *index.entry(s).or_insert_with(|| {
                    t.dict.extend_from_slice(s.as_bytes());
                    t.ends.push(u32::try_from(t.dict.len()).unwrap_or(u32::MAX));
                    next
                });
                t.codes.push(code);
            }
            t.starts
                .push(u32::try_from(t.codes.len()).unwrap_or(u32::MAX));
        }
        t
    }

    /// Fixed-width layout (K25): a marker byte 0 (an older value starts
    /// with its version count, never 0), the layout (2), the versions,
    /// the value ends (`u32`), the values, then the list lengths and the
    /// codes as arrays of the narrowest width that holds them. A scan
    /// copies these arrays instead of reading one `varint` per name.
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![0_u8, 2];
        put_versions_fixed(&mut out, &self.versions);
        put_varint(&mut out, self.values() as u64);
        for e in &self.ends {
            out.extend_from_slice(&e.to_le_bytes());
        }
        out.extend_from_slice(&self.dict);
        let lists = self.starts.len().saturating_sub(1);
        put_varint(&mut out, lists as u64);
        let lens: Vec<u32> = self
            .starts
            .windows(2)
            .map(|w| match w {
                [a, b] => b.saturating_sub(*a),
                _ => 0,
            })
            .collect();
        put_array(&mut out, &lens);
        put_array(&mut out, &self.codes);
        out
    }

    /// Decodes a text value.
    ///
    /// # Errors
    /// Corruption.
    pub fn decode(b: &[u8]) -> Result<Self, StoreError> {
        if let [0, layout, rest @ ..] = b {
            return if *layout == 2 {
                Self::decode_fixed(rest)
            } else {
                Err(StoreError::corrupt("column text layout"))
            };
        }
        Self::decode_varint(b)
    }

    fn decode_fixed(b: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::corrupt("column text value");
        let mut c = Cursor::new(b);
        let versions = get_versions_fixed(&mut c)?;
        let n = c.len()?;
        let ends: Vec<u32> = c
            .bytes(n.checked_mul(4).ok_or_else(bad)?)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|x| u32::from_le_bytes(*x))
            .collect();
        let size = ends.last().map_or(0, |e| *e as usize);
        let dict = c.bytes(size)?;
        // One UTF-8 check for the whole dictionary, then every end must
        // fall on a character boundary, in order.
        let text = std::str::from_utf8(dict).map_err(|_| StoreError::corrupt("invalid UTF-8"))?;
        let mut last = 0_u32;
        for e in &ends {
            if *e < last || !text.is_char_boundary(*e as usize) {
                return Err(bad());
            }
            last = *e;
        }
        let lists = c.len()?;
        let lens = get_array(&mut c, lists)?;
        let mut starts = Vec::with_capacity(lists.saturating_add(1));
        starts.push(0_u32);
        let mut total = 0_u32;
        for k in &lens {
            total = total.checked_add(*k).ok_or_else(bad)?;
            starts.push(total);
        }
        let codes = get_array(&mut c, total as usize)?;
        if codes.iter().any(|x| *x as usize >= ends.len()) || !c.is_empty() {
            return Err(bad());
        }
        Ok(Self {
            versions,
            dict: dict.to_vec(),
            ends,
            starts,
            codes,
        })
    }

    fn decode_varint(b: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::corrupt("column text value");
        let mut c = Cursor::new(b);
        let versions = get_versions(&mut c)?;
        let n = c.len()?;
        let mut dict = Vec::new();
        let mut ends = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            let len = c.len()?;
            let s = c.bytes(len)?;
            if std::str::from_utf8(s).is_err() {
                return Err(StoreError::corrupt("invalid UTF-8"));
            }
            dict.extend_from_slice(s);
            ends.push(u32::try_from(dict.len()).map_err(|_| bad())?);
        }
        let lists = c.len()?;
        let mut starts = Vec::with_capacity(lists.saturating_add(1).min(1 << 16));
        starts.push(0_u32);
        let mut total = 0_u32;
        for _ in 0..lists {
            let k = u32::try_from(c.varint()?).map_err(|_| bad())?;
            total = total.checked_add(k).ok_or_else(bad)?;
            starts.push(total);
        }
        let mut codes = Vec::with_capacity((total as usize).min(1 << 20));
        for _ in 0..total {
            let code = u32::try_from(c.varint()?).map_err(|_| bad())?;
            if code as usize >= ends.len() {
                return Err(bad());
            }
            codes.push(code);
        }
        if !c.is_empty() {
            return Err(bad());
        }
        Ok(Self {
            versions,
            dict,
            ends,
            starts,
            codes,
        })
    }

    /// Lists per row: 2 for names (White, Black), 1 for a tag.
    fn keep(&self, per_row: usize, keep: &impl Fn(u64) -> bool) -> Self {
        let mut versions = Vec::new();
        let mut lists: Vec<Vec<&str>> = Vec::new();
        for (i, v) in self.versions.iter().enumerate() {
            if !keep(*v) {
                continue;
            }
            versions.push(*v);
            for side in 0..per_row {
                let at = i.saturating_mul(per_row).saturating_add(side);
                lists.push(
                    self.list(at)
                        .iter()
                        .filter_map(|c| self.value(*c as usize))
                        .collect(),
                );
            }
        }
        Self::build(versions, lists.into_iter())
    }
}

/// The main-line moves of a block (K21): a dictionary of the distinct
/// moves played (with their rivals), and per row its codes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Moves {
    /// Versions, increasing.
    pub versions: Vec<u64>,
    /// Per row: the game starts from the standard position.
    pub standard: Vec<bool>,
    /// Distinct moves.
    pub dict: Vec<MoveFacts>,
    /// Per row, where its codes start in `codes`; one more closes the last.
    pub starts: Vec<u32>,
    /// Dictionary codes.
    pub codes: Vec<u32>,
}

impl Moves {
    /// Codes of row `i`.
    #[must_use]
    pub fn row(&self, i: usize) -> &[u32] {
        let (Some(a), Some(b)) = (self.starts.get(i), self.starts.get(i.saturating_add(1))) else {
            return &[];
        };
        self.codes.get(*a as usize..*b as usize).unwrap_or_default()
    }

    fn build<'a>(rows: impl Iterator<Item = (u64, bool, &'a [MoveFacts])>) -> Self {
        let mut index: HashMap<&'a MoveFacts, u32> = HashMap::new();
        let mut m = Self::default();
        m.starts.push(0);
        for (v, standard, moves) in rows {
            m.versions.push(v);
            m.standard.push(standard);
            for f in moves {
                let next = u32::try_from(m.dict.len()).unwrap_or(u32::MAX);
                let code = *index.entry(f).or_insert_with(|| {
                    m.dict.push(f.clone());
                    next
                });
                m.codes.push(code);
            }
            m.starts
                .push(u32::try_from(m.codes.len()).unwrap_or(u32::MAX));
        }
        m
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_versions(&mut out, &self.versions);
        out.extend(self.standard.iter().map(|b| u8::from(*b)));
        put_varint(&mut out, self.dict.len() as u64);
        for f in &self.dict {
            put_move(&mut out, f);
        }
        for w in self.starts.windows(2) {
            if let [a, b] = w {
                put_varint(&mut out, u64::from(b.saturating_sub(*a)));
            }
        }
        // Codes in fixed width: 2 bytes while the dictionary allows it,
        // else 4.
        if self.dict.len() <= 1 << 16 {
            out.push(2);
            for c in &self.codes {
                out.extend_from_slice(&u16::try_from(*c).unwrap_or(u16::MAX).to_le_bytes());
            }
        } else {
            out.push(4);
            for c in &self.codes {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out
    }

    /// Decodes a moves value.
    ///
    /// # Errors
    /// Corruption.
    pub fn decode(b: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::corrupt("ix_cmoves value");
        let mut c = Cursor::new(b);
        let versions = get_versions(&mut c)?;
        let n = versions.len();
        let standard = c.bytes(n)?.iter().map(|x| *x != 0).collect();
        let k = c.len()?;
        let mut dict = Vec::with_capacity(k.min(1 << 16));
        for _ in 0..k {
            dict.push(get_move(&mut c)?);
        }
        let mut starts = Vec::with_capacity(n.saturating_add(1));
        starts.push(0_u32);
        let mut total = 0_u32;
        for _ in 0..n {
            let len = u32::try_from(c.varint()?).map_err(|_| bad())?;
            total = total.checked_add(len).ok_or_else(bad)?;
            starts.push(total);
        }
        let width = usize::from(c.u8()?);
        let raw = c.bytes((total as usize).checked_mul(width).ok_or_else(bad)?)?;
        let codes: Vec<u32> = match width {
            2 => raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u32::from(u16::from_le_bytes(*b)))
                .collect(),
            4 => raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b))
                .collect(),
            _ => return Err(bad()),
        };
        if codes.iter().any(|x| *x as usize >= dict.len()) {
            return Err(bad());
        }
        if !c.is_empty() {
            return Err(bad());
        }
        Ok(Self {
            versions,
            standard,
            dict,
            starts,
            codes,
        })
    }

    fn keep(&self, keep: &impl Fn(u64) -> bool) -> Self {
        let rows: Vec<(u64, bool, Vec<MoveFacts>)> = self
            .versions
            .iter()
            .enumerate()
            .filter(|(_, v)| keep(**v))
            .map(|(i, v)| {
                (
                    *v,
                    self.standard.get(i).copied().unwrap_or(false),
                    self.row(i)
                        .iter()
                        .filter_map(|c| self.dict.get(*c as usize).cloned())
                        .collect(),
                )
            })
            .collect();
        Self::build(rows.iter().map(|(v, s, m)| (*v, *s, m.as_slice())))
    }
}

/// What the main lines of a block reach (K23): per row its
/// classification, and the materials it reaches as codes into a
/// dictionary of the block's materials.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Positions {
    /// Versions, increasing.
    pub versions: Vec<u64>,
    /// Per row, the classification (library line + 1, 0 none).
    pub class: Vec<u16>,
    /// Distinct materials ([`material_code`]).
    pub dict: Vec<u64>,
    /// Per row, where its codes start in `codes`; one more closes the last.
    pub starts: Vec<u32>,
    /// Dictionary codes.
    pub codes: Vec<u32>,
}

impl Positions {
    /// Codes of row `i`.
    #[must_use]
    pub fn row(&self, i: usize) -> &[u32] {
        let (Some(a), Some(b)) = (self.starts.get(i), self.starts.get(i.saturating_add(1))) else {
            return &[];
        };
        self.codes.get(*a as usize..*b as usize).unwrap_or_default()
    }

    fn build<'a>(rows: impl Iterator<Item = (u64, u16, &'a [u64])>) -> Self {
        let mut index: HashMap<u64, u32> = HashMap::new();
        let mut p = Self::default();
        p.starts.push(0);
        for (v, class, materials) in rows {
            p.versions.push(v);
            p.class.push(class);
            for m in materials {
                let next = u32::try_from(p.dict.len()).unwrap_or(u32::MAX);
                let code = *index.entry(*m).or_insert_with(|| {
                    p.dict.push(*m);
                    next
                });
                p.codes.push(code);
            }
            p.starts
                .push(u32::try_from(p.codes.len()).unwrap_or(u32::MAX));
        }
        p
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_versions(&mut out, &self.versions);
        for c in &self.class {
            out.extend_from_slice(&c.to_le_bytes());
        }
        put_varint(&mut out, self.dict.len() as u64);
        for m in &self.dict {
            put_varint(&mut out, *m);
        }
        for w in self.starts.windows(2) {
            if let [a, b] = w {
                put_varint(&mut out, u64::from(b.saturating_sub(*a)));
            }
        }
        // Codes on 2 bytes while the dictionary allows it, else 4.
        if self.dict.len() <= 1 << 16 {
            out.push(2);
            for c in &self.codes {
                out.extend_from_slice(&u16::try_from(*c).unwrap_or(u16::MAX).to_le_bytes());
            }
        } else {
            out.push(4);
            for c in &self.codes {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out
    }

    /// Decodes a positions value.
    ///
    /// # Errors
    /// Corruption.
    pub fn decode(b: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::corrupt("ix_cpos value");
        let mut c = Cursor::new(b);
        let versions = get_versions(&mut c)?;
        let n = versions.len();
        let class = c
            .bytes(n.checked_mul(2).ok_or_else(bad)?)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| u16::from_le_bytes(*x))
            .collect();
        let k = c.len()?;
        let mut dict = Vec::with_capacity(k.min(1 << 16));
        for _ in 0..k {
            dict.push(c.varint()?);
        }
        let mut starts = Vec::with_capacity(n.saturating_add(1));
        starts.push(0_u32);
        let mut total = 0_u32;
        for _ in 0..n {
            let len = u32::try_from(c.varint()?).map_err(|_| bad())?;
            total = total.checked_add(len).ok_or_else(bad)?;
            starts.push(total);
        }
        let width = usize::from(c.u8()?);
        let raw = c.bytes((total as usize).checked_mul(width).ok_or_else(bad)?)?;
        let codes: Vec<u32> = match width {
            2 => raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u32::from(u16::from_le_bytes(*b)))
                .collect(),
            4 => raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b))
                .collect(),
            _ => return Err(bad()),
        };
        if codes.iter().any(|x| *x as usize >= dict.len()) || !c.is_empty() {
            return Err(bad());
        }
        Ok(Self {
            versions,
            class,
            dict,
            starts,
            codes,
        })
    }

    fn keep(&self, keep: &impl Fn(u64) -> bool) -> Self {
        let rows: Vec<(u64, u16, Vec<u64>)> = self
            .versions
            .iter()
            .enumerate()
            .filter(|(_, v)| keep(**v))
            .map(|(i, v)| {
                (
                    *v,
                    self.class.get(i).copied().unwrap_or(0),
                    self.row(i)
                        .iter()
                        .filter_map(|c| self.dict.get(*c as usize).copied())
                        .collect(),
                )
            })
            .collect();
        Self::build(rows.iter().map(|(v, c, m)| (*v, *c, m.as_slice())))
    }
}

/// Entries `(key, value)` of one column table.
type Entries = Vec<(Vec<u8>, Vec<u8>)>;

/// Writes the queued rows of `queue` as the column tables of a segment.
///
/// # Errors
/// Corrupt queue, I/O.
pub(crate) fn write(
    w: &mut SegmentWriter,
    queue: &BTreeMap<Vec<u8>, Vec<u8>>,
) -> Result<(), StoreError> {
    if queue.is_empty() {
        return Ok(());
    }
    let mut rows = Vec::with_capacity(queue.len());
    for (k, v) in queue {
        let version = k
            .as_slice()
            .try_into()
            .map(u64::from_be_bytes)
            .map_err(|_| StoreError::corrupt("ix_colrow key"))?;
        rows.push(ColRow::decode(version, v)?);
    }
    let blocks: Vec<&[ColRow]> = rows.chunks(BLOCK_ROWS).collect();
    let mut out: Vec<(&str, Entries)> = Vec::new();
    let mut zone = Vec::new();
    let mut core = Vec::new();
    let mut names = Vec::new();
    let mut moves = Vec::new();
    let mut pos = Vec::new();
    let mut tags: Vec<Entries> = vec![Vec::new(); IX_CTAGS.len()];
    for block in blocks {
        let refs: Vec<&ColRow> = block.iter().collect();
        let versions: Vec<u64> = block.iter().map(|r| r.version).collect();
        let key = block_key(&versions);
        zone.push((key.clone(), encode_zone(&versions, &zone_of(&refs))));
        let mut c = Core::default();
        for r in block {
            c.push(r.version, &r.fact);
        }
        core.push((key.clone(), c.encode()));
        let lists = block.iter().flat_map(|r| {
            r.names
                .iter()
                .map(|s| s.iter().map(String::as_str).collect())
        });
        names.push((key.clone(), Text::build(versions.clone(), lists).encode()));
        moves.push((
            key.clone(),
            Moves::build(
                block
                    .iter()
                    .map(|r| (r.version, r.standard, r.moves.as_slice())),
            )
            .encode(),
        ));
        pos.push((
            key.clone(),
            Positions::build(
                block
                    .iter()
                    .map(|r| (r.version, r.class, r.materials.as_slice())),
            )
            .encode(),
        ));
        for (i, t) in tags.iter_mut().enumerate() {
            let lists = block.iter().map(|r| {
                r.tags
                    .get(i)
                    .and_then(Option::as_deref)
                    .into_iter()
                    .collect()
            });
            t.push((key.clone(), Text::build(versions.clone(), lists).encode()));
        }
    }
    out.push((IX_CZONE, zone));
    out.push((IX_CCORE, core));
    out.push((IX_CNAMES, names));
    out.push((IX_CMOVES, moves));
    out.push((IX_CPOS, pos));
    for (name, t) in IX_CTAGS.iter().zip(tags) {
        out.push((name, t));
    }
    for (name, entries) in out {
        let width = u16::try_from(KEY).map_err(|_| StoreError::Invalid("key width".into()))?;
        let mut t = w.table(name, width, 16 << 10);
        for (k, v) in &entries {
            t.add(k, v)?;
        }
        t.finish()?;
    }
    Ok(())
}

fn block_key(versions: &[u64]) -> Vec<u8> {
    let mut key = versions
        .first()
        .copied()
        .unwrap_or(0)
        .to_be_bytes()
        .to_vec();
    key.extend_from_slice(&versions.last().copied().unwrap_or(0).to_be_bytes());
    key
}

/// The value of column table `table` with only the rows of the versions
/// `keep` accepts (purge); `None` when no row is left.
///
/// # Errors
/// Corruption.
pub fn keep_rows(
    table: &str,
    value: &[u8],
    keep: &impl Fn(u64) -> bool,
) -> Result<Option<Vec<u8>>, StoreError> {
    let out = if table == IX_CZONE {
        let (versions, zone) = decode_zone(value)?;
        let kept: Vec<u64> = versions.into_iter().filter(|v| keep(*v)).collect();
        // The names signature is dropped (K26): it would still accept a
        // purged name. The block's names are then read, as before K26.
        let zone = Zone {
            names: None,
            ..zone
        };
        (!kept.is_empty()).then(|| encode_zone(&kept, &zone))
    } else if table == IX_CCORE {
        let c = Core::decode(value)?.keep(keep);
        (!c.is_empty()).then(|| c.encode())
    } else if table == IX_CNAMES {
        let t = Text::decode(value)?.keep(2, keep);
        (!t.versions.is_empty()).then(|| t.encode())
    } else if table == IX_CPOS {
        let m = Positions::decode(value)?.keep(keep);
        (!m.versions.is_empty()).then(|| m.encode())
    } else if table == IX_CMOVES {
        let m = Moves::decode(value)?.keep(keep);
        (!m.versions.is_empty()).then(|| m.encode())
    } else if IX_CTAGS.contains(&table) {
        let t = Text::decode(value)?.keep(1, keep);
        (!t.versions.is_empty()).then(|| t.encode())
    } else {
        Some(value.to_vec())
    };
    Ok(out)
}

/// One block of a segment: where it is and its bounds.
#[derive(Clone, Debug)]
pub struct Block {
    /// Index of the segment in the generation.
    pub segment: usize,
    /// Key of the block in every column table.
    pub key: Vec<u8>,
    /// Versions of the block.
    pub versions: Vec<u64>,
    /// Bounds.
    pub zone: Zone,
}

impl super::Base {
    /// Whether the column tables cover every version (K20).
    #[must_use]
    pub fn has_columns(&self) -> bool {
        self.index_coverage().is_some_and(|c| c.columns)
    }

    /// Every block of the column tables, by segment then key.
    ///
    /// # Errors
    /// Corruption, I/O.
    pub fn column_blocks(&self) -> Result<std::sync::Arc<Vec<Block>>, StoreError> {
        // A read-only base does not change while open: the list is read
        // once (K25), instead of once per query (14 ms on B-1M).
        let read_only = self.lock.is_none();
        if read_only
            && let Ok(m) = self.blocks_memo.lock()
            && let Some(b) = m.as_ref()
        {
            return Ok(std::sync::Arc::clone(b));
        }
        let out = std::sync::Arc::new(self.column_blocks_uncached()?);
        if read_only && let Ok(mut m) = self.blocks_memo.lock() {
            *m = Some(std::sync::Arc::clone(&out));
        }
        Ok(out)
    }

    fn column_blocks_uncached(&self) -> Result<Vec<Block>, StoreError> {
        let mut out = Vec::new();
        for (i, seg) in self.segments.iter().enumerate() {
            seg.scan(IX_CZONE, |k, v| {
                let (versions, zone) = decode_zone(v)?;
                out.push(Block {
                    segment: i,
                    key: k.to_vec(),
                    versions,
                    zone,
                });
                Ok(())
            })?;
        }
        Ok(out)
    }

    /// Fills `out` (aligned with `vs`, sorted) with the facts the column
    /// tables hold (K23): the blocks holding wanted versions are decoded
    /// in parallel, one decoding per block instead of one lookup per
    /// version. Versions outside the columns are left as they are.
    ///
    /// # Errors
    /// I/O, corruption.
    pub fn column_facts(&self, vs: &[u64], out: &mut [Option<Fact>]) -> Result<(), StoreError> {
        let blocks = self.column_blocks()?;
        let wanted: Vec<(&Block, usize, usize)> = blocks
            .iter()
            .filter_map(|b| {
                let (first, last) = (b.versions.first()?, b.versions.last()?);
                let from = vs.partition_point(|v| v < first);
                let to = vs.partition_point(|v| v <= last);
                (from < to).then_some((b, from, to))
            })
            .collect();
        let threads = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(wanted.len().max(1));
        let chunk = wanted.len().div_ceil(threads).max(1);
        let parts: Vec<Result<Vec<(usize, Fact)>, StoreError>> = std::thread::scope(|sc| {
            let handles: Vec<_> = wanted
                .chunks(chunk)
                .map(|part| {
                    sc.spawn(move || {
                        let mut got = Vec::new();
                        for (b, from, to) in part {
                            let core = Core::decode(&self.column_value(b, IX_CCORE)?)?;
                            for j in *from..*to {
                                let Some(v) = vs.get(j) else { continue };
                                if let Ok(i) = core.versions.binary_search(v)
                                    && let Some(f) = core.fact(i)
                                {
                                    got.push((j, f));
                                }
                            }
                        }
                        Ok(got)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(StoreError::Invalid("facts thread".into())))
                })
                .collect()
        });
        for p in parts {
            for (j, f) in p? {
                if let Some(slot) = out.get_mut(j) {
                    *slot = Some(f);
                }
            }
        }
        Ok(())
    }

    /// The value of column table `table` for `block`.
    ///
    /// # Errors
    /// Missing value (corruption), I/O.
    pub fn column_value(&self, block: &Block, table: &str) -> Result<Vec<u8>, StoreError> {
        self.column_value_opt(block, table)?
            .ok_or_else(|| StoreError::corrupt(format!("{table}: block missing")))
    }

    /// The value of column table `table` for `block`, `None` if that table
    /// lacks it (a block written before the table existed).
    ///
    /// # Errors
    /// I/O, corruption.
    pub fn column_value_opt(
        &self,
        block: &Block,
        table: &str,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        self.segments
            .get(block.segment)
            .ok_or_else(|| StoreError::corrupt("column block segment"))?
            .get(table, &block.key)
    }

    /// Whether the column tables cover every version with the
    /// classification and materials of the opening library compiled here
    /// (K23).
    #[must_use]
    pub fn has_position_columns(&self) -> bool {
        self.index_coverage().is_some_and(|c| {
            c.columns && c.column_positions.as_deref() == Some(crate::vql::library::OPENINGS_SOURCE)
        })
    }

    /// Whether the column tables cover every version with their moves
    /// (K21).
    #[must_use]
    pub fn has_move_columns(&self) -> bool {
        self.index_coverage()
            .is_some_and(|c| c.columns && c.column_moves)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(version: u64, white: &[&str], event: Option<&str>, elo: Option<u16>) -> ColRow {
        let mut tags: [Option<String>; 9] = Default::default();
        tags[0] = event.map(str::to_string);
        ColRow {
            version,
            fact: Fact {
                game: version * 10,
                partial: version.is_multiple_of(7),
                result: result_of((version % 5) as u8),
                plies: (version * 3) as u32,
                elo_white: elo,
                elo_black: None,
                date: (!version.is_multiple_of(3))
                    .then_some((version as i64 - 5, version as i64 + 30)),
            },
            names: [
                white.iter().map(|s| s.to_string()).collect(),
                vec!["B".into()],
            ],
            tags,
            standard: version.is_multiple_of(2),
            moves: move_facts(
                &Board::default(),
                &legal_moves(&Board::default())
                    .into_iter()
                    .skip((version % 20) as usize)
                    .take(1)
                    .collect::<Vec<_>>(),
            ),
            class: u16::try_from(version % 5).unwrap(),
            materials: vec![version % 3, 7],
        }
    }

    #[test]
    fn blocks_round_trip_and_purge() {
        let rows: Vec<ColRow> = (1..=10_000_u64)
            .map(|v| {
                row(
                    v,
                    if v % 11 == 0 { &[] } else { &["Ann", "Bob"] },
                    (v % 2 == 0).then_some("Blitz"),
                    (v % 4 != 0).then_some(1000 + (v % 900) as u16),
                )
            })
            .collect();
        for r in &rows {
            assert_eq!(&ColRow::decode(r.version, &r.encode()).unwrap(), r);
        }
        let refs: Vec<&ColRow> = rows.iter().collect();
        let versions: Vec<u64> = rows.iter().map(|r| r.version).collect();
        let z = zone_of(&refs);
        assert_eq!(
            decode_zone(&encode_zone(&versions, &z)).unwrap(),
            (versions.clone(), z.clone())
        );

        // Names signature (K26): every name of the block is accepted,
        // nearly every other name is refused, the versions without a name
        // are listed, and a purge drops the signature.
        let sig = z.names.as_ref().unwrap();
        for r in &rows {
            for n in r.names.iter().flatten() {
                assert!(sig.may_hold(n), "{n} refused");
            }
        }
        let refused = (0..10_000)
            .filter(|i| !sig.may_hold(&format!("absent {i}")))
            .count();
        assert!(refused > 9_000, "only {refused} absent names refused");
        let unnamed: Vec<u64> = rows
            .iter()
            .filter(|r| r.names[0].is_empty())
            .map(|r| r.version)
            .collect();
        assert!(!unnamed.is_empty());
        assert_eq!(sig.missing[0], unnamed);
        let purged = decode_zone(
            &keep_rows(IX_CZONE, &encode_zone(&versions, &z), &|v| v != 1)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(purged.1.names.is_none());
        // A zone of the earlier layout (no signature) still reads.
        let older = Zone {
            names: None,
            ..z.clone()
        };
        assert_eq!(
            decode_zone(&encode_zone(&versions, &older)).unwrap().1,
            older
        );

        let mut c = Core::default();
        for r in &rows {
            c.push(r.version, &r.fact);
        }
        let back = Core::decode(&c.encode()).unwrap();
        assert_eq!(back, c);
        for (i, r) in rows.iter().enumerate() {
            assert_eq!(back.fact(i).unwrap(), r.fact);
        }
        let names = Text::build(
            versions.clone(),
            rows.iter().flat_map(|r| {
                r.names
                    .iter()
                    .map(|s| s.iter().map(String::as_str).collect())
            }),
        );
        // The earlier record layout (one `varint` per row and field)
        // still reads the same (K25).
        let mut legacy = Vec::new();
        put_versions(&mut legacy, &c.versions);
        for g in &c.games {
            put_varint(&mut legacy, *g);
        }
        legacy.extend_from_slice(&c.flags);
        legacy.extend_from_slice(&c.results);
        for p in &c.plies {
            put_varint(&mut legacy, u64::from(*p));
        }
        for e in c.elo_white.iter().chain(&c.elo_black) {
            legacy.extend_from_slice(&e.to_le_bytes());
        }
        let mut last = 0_i64;
        for d in &c.first_day {
            put_varint(&mut legacy, zigzag(d.wrapping_sub(last)));
            last = *d;
        }
        for (a, b) in c.first_day.iter().zip(&c.last_day) {
            put_varint(&mut legacy, zigzag(b.wrapping_sub(*a)));
        }
        assert_eq!(
            Core::decode(&legacy).unwrap(),
            Core::decode(&c.encode()).unwrap()
        );
        assert!(
            c.encode().len() < legacy.len() * 3,
            "fixed layout stays compact"
        );
        let nb = Text::decode(&names.encode()).unwrap();
        assert_eq!(nb, names);
        assert_eq!(nb.list(0), &[0, 1]);
        assert_eq!(nb.list(1), &[2]);
        assert!(nb.list(2 * 10).is_empty());
        // A value of the earlier layout (one `varint` per name, list and
        // code) still reads the same (K25).
        let mut legacy = Vec::new();
        put_versions(&mut legacy, &names.versions);
        put_varint(&mut legacy, names.values() as u64);
        for v in names.dict_values() {
            put_str(&mut legacy, v);
        }
        put_varint(&mut legacy, names.starts.len() as u64 - 1);
        for w in names.starts.windows(2) {
            put_varint(&mut legacy, u64::from(w[1] - w[0]));
        }
        for c in &names.codes {
            put_varint(&mut legacy, u64::from(*c));
        }
        assert_eq!(Text::decode(&legacy).unwrap(), names);
        assert!(Text::decode(&[0, 9]).is_err());
        let mut bad = names.encode();
        let at = bad.len() - 1;
        bad[at] = 0xFF; // a code past the dictionary
        assert!(Text::decode(&bad).is_err() || Text::decode(&bad).unwrap() != names);

        // Purge: odd versions go; the rest reads back unchanged.
        let keep = |v: u64| v.is_multiple_of(2);
        let kept =
            Core::decode(&keep_rows(IX_CCORE, &c.encode(), &keep).unwrap().unwrap()).unwrap();
        assert_eq!(kept.len(), 5000);
        assert_eq!(kept.fact(0).unwrap(), rows[1].fact);
        let kn = Text::decode(
            &keep_rows(IX_CNAMES, &names.encode(), &keep)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(kn.versions, kept.versions);
        let list: Vec<&str> = kn
            .list(0)
            .iter()
            .map(|c| kn.value(*c as usize).unwrap())
            .collect();
        assert_eq!(list, ["Ann", "Bob"]);
        assert!(
            keep_rows(IX_CCORE, &c.encode(), &|_| false)
                .unwrap()
                .is_none()
        );

        let m = Moves::build(
            rows.iter()
                .map(|r| (r.version, r.standard, r.moves.as_slice())),
        );
        let mb = Moves::decode(&m.encode()).unwrap();
        assert_eq!(mb, m);
        assert!(mb.dict.len() <= 20);
        for (i, r) in rows.iter().enumerate() {
            let got: Vec<MoveFacts> = mb
                .row(i)
                .iter()
                .map(|c| mb.dict[*c as usize].clone())
                .collect();
            assert_eq!(got, r.moves);
        }
        let p = Positions::build(
            rows.iter()
                .map(|r| (r.version, r.class, r.materials.as_slice())),
        );
        let pb = Positions::decode(&p.encode()).unwrap();
        assert_eq!(pb, p);
        assert!(pb.dict.len() <= 4);
        for (i, r) in rows.iter().enumerate() {
            let got: Vec<u64> = pb.row(i).iter().map(|c| pb.dict[*c as usize]).collect();
            assert_eq!((pb.class[i], got), (r.class, r.materials.clone()));
        }
        let kp =
            Positions::decode(&keep_rows(IX_CPOS, &p.encode(), &keep).unwrap().unwrap()).unwrap();
        assert_eq!(kp.versions, kept.versions);
        let km =
            Moves::decode(&keep_rows(IX_CMOVES, &m.encode(), &keep).unwrap().unwrap()).unwrap();
        assert_eq!(km.versions, kept.versions);
        assert_eq!(km.row(0).len(), 1);
    }

    #[test]
    fn zigzag_round_trips() {
        for v in [0_i64, 1, -1, i64::MAX, i64::MIN, 2_460_000, -730_000] {
            assert_eq!(unzigzag(zigzag(v)), v);
        }
    }
}
