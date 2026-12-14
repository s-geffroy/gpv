//! Reader for SCID databases, requirement F02: SCID 4 (`.si4` index, `.sn4`
//! names, `.sg4` games) and SCID 5 (`.si5`, `.sn5`, `.sg5`).
//!
//! Written from public format notes and from black-box analysis of bases
//! produced by Scid 4.7.4 and Scid 5.2 run as separate processes (oracles):
//! no Scid code was read, copied or linked (MNT01). Each game is decoded with legality
//! checks and rendered as a PGN record (canonical SAN, comments, NAGs,
//! variations), so that it goes through the same parser and the same
//! typed metadata as any PGN source. Names are kept as stored (UTF-8 in
//! the files written by Scid 4.7), not transcoded.
//!
//! Layout (big endian):
//! - `.si4`: 182-byte header (`Scid.si\0`, version 400, base type, number
//!   of games on 3 bytes, ...), then one 47-byte entry per game;
//! - `.sn4`: `Scid.sn\0`, 4 bytes, per name type (player, event, site,
//!   round) the count then the maximum frequency on 3 bytes each, then the
//!   names of each type sorted bytewise and front-coded;
//! - `.sg4`: per game, extra tags, start flags and optional FEN, one byte
//!   per move (index of the piece in its side's list, 4-bit code), then the
//!   comments.
//!
//! SCID 5 (little endian, no headers):
//! - `.si5`: one 56-byte entry per game (twelve 32-bit words, then 8 bytes
//!   of home-pawn data); 28-bit player and event ids, full event date,
//!   47-bit game offset, a Chess960 flag;
//! - `.sn5`: records in insertion order, each a LEB128 varint
//!   `length << 3 | type` then the bytes; ids count per type from 0; type 4
//!   holds base properties;
//! - `.sg5`: the same game encoding as `.sg4` (identical bytes for the same
//!   games, checked on the oracle bases).

// Derogation (DQ01 still applies to the model): arithmetic below is on
// bytes, bit fields and board squares (0..64), all bounded by construction
// or checked by legality.
#![allow(clippy::arithmetic_side_effects)]

use cozy_chess::{Board, Color, File, Move, Piece, Rank, Square};

use crate::fen::import_classical;
use crate::san::{legal_moves, to_san};

/// Size of the `.si4` header.
pub const INDEX_HEADER: usize = 182;
/// Size of one `.si4` entry.
pub const INDEX_ENTRY: usize = 47;
/// Size of one `.si5` entry.
pub const INDEX_ENTRY_V5: usize = 56;
const NAME_TYPES: usize = 4;
const MAX_LIST: usize = 16;

/// Error reading a SCID base or game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScidError(pub String);

impl core::fmt::Display for ScidError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "scid: {}", self.0)
    }
}

impl std::error::Error for ScidError {}

fn err<T>(what: impl Into<String>) -> Result<T, ScidError> {
    Err(ScidError(what.into()))
}

fn be(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |acc, b| (acc << 8) | u32::from(*b))
}

fn le(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .rev()
        .fold(0, |acc, b| (acc << 8) | u32::from(*b))
}

/// SCID file format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScidFormat {
    /// SCID 4 (`.si4`, `.sn4`, `.sg4`).
    V4,
    /// SCID 5 (`.si5`, `.sn5`, `.sg5`).
    V5,
}

impl ScidFormat {
    /// Detects the format from the index bytes: SCID 4 indexes start with
    /// `Scid.si\0`, SCID 5 indexes have no header.
    #[must_use]
    pub fn detect(index: &[u8]) -> Self {
        if index.starts_with(b"Scid.si\0") {
            Self::V4
        } else {
            Self::V5
        }
    }

    /// File extensions: index, names, games.
    #[must_use]
    pub const fn extensions(self) -> [&'static str; 3] {
        match self {
            Self::V4 => ["si4", "sn4", "sg4"],
            Self::V5 => ["si5", "sn5", "sg5"],
        }
    }
}

fn slice(data: &[u8], start: usize, len: usize) -> Result<&[u8], ScidError> {
    start
        .checked_add(len)
        .and_then(|end| data.get(start..end))
        .ok_or_else(|| ScidError(format!("truncated at {start}")))
}

/// A rating as stored in the index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScidRating {
    /// Scid rating type (0 Elo, 1 Rating, 2 Rapid, 3 ICCF, 4 USCF, 5 DWZ,
    /// 6 ECF).
    pub kind: u8,
    /// Value, 0 if absent.
    pub value: u16,
}

/// One index entry (`.si4` or `.si5`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    /// Offset of the game in the game file.
    pub offset: u64,
    /// Length of the game in `.sg4`.
    pub length: u32,
    /// Game flags (bit 0: custom start position, 1: promotion, 2:
    /// underpromotion, 3: deleted...).
    pub flags: u32,
    /// Name identifiers: white, black, event, site, round.
    pub names: [u32; 5],
    /// Result: 0 `*`, 1 `1-0`, 2 `0-1`, 3 `1/2-1/2`.
    pub result: u8,
    /// Date (year, month, day); 0 for unknown parts.
    pub date: (u16, u8, u8),
    /// Event date, if stored.
    pub event_date: Option<(u16, u8, u8)>,
    /// White rating.
    pub white_rating: ScidRating,
    /// Black rating.
    pub black_rating: ScidRating,
    /// ECO code as stored (0: none).
    pub eco: u16,
    /// Number of half-moves of the main line.
    pub half_moves: u16,
    /// Chess960 game (SCID 5 only).
    pub chess960: bool,
}

impl IndexEntry {
    /// Decodes one 47-byte entry.
    ///
    /// # Errors
    /// Wrong size.
    pub fn decode(e: &[u8]) -> Result<Self, ScidError> {
        if e.len() != INDEX_ENTRY {
            return err("index entry size");
        }
        let b = |i: usize| e.get(i).copied().unwrap_or(0);
        let w = |i: usize| be(e.get(i..i + 2).unwrap_or_default());
        let date_field = be(e.get(25..29).unwrap_or_default());
        let date = date_field & 0xF_FFFF;
        let (year, month, day) = (
            (date >> 9) as u16,
            ((date >> 5) & 0xF) as u8,
            (date & 0x1F) as u8,
        );
        let ed = date_field >> 20;
        // Bits 31-29: event year code, 0 when no event date.
        let event_date = if ed >> 9 == 0 {
            None
        } else {
            let y = i32::from(year) + (ed >> 9) as i32 - 4;
            let (m, d) = (((ed >> 5) & 0xF) as u8, (ed & 0x1F) as u8);
            (year > 0 && y > 0).then(|| (u16::try_from(y).unwrap_or(0), m, d))
        };
        let wb_high = b(9);
        let esr_high = b(14);
        let rating = |v: u32| ScidRating {
            kind: (v >> 12) as u8,
            value: (v & 0xFFF) as u16,
        };
        let var_counts = w(21);
        Ok(Self {
            offset: u64::from(be(e.get(0..4).unwrap_or_default())),
            length: (u32::from(b(6) >> 7) << 16) | w(4),
            flags: (u32::from(b(6) & 0x3F) << 16) | w(7),
            names: [
                (u32::from(wb_high >> 4) << 16) | w(10),
                (u32::from(wb_high & 0xF) << 16) | w(12),
                (u32::from(esr_high >> 5) << 16) | w(15),
                (u32::from((esr_high >> 2) & 0x7) << 16) | w(17),
                (u32::from(esr_high & 0x3) << 16) | w(19),
            ],
            result: (var_counts >> 12) as u8,
            date: (year, month, day),
            event_date,
            white_rating: rating(w(29)),
            black_rating: rating(w(31)),
            eco: w(23) as u16,
            half_moves: (u16::from(b(38) >> 6) << 8) | u16::from(b(37)),
            chess960: false,
        })
    }

    /// Decodes one 56-byte `.si5` entry.
    ///
    /// # Errors
    /// Wrong size.
    pub fn decode_v5(e: &[u8]) -> Result<Self, ScidError> {
        if e.len() != INDEX_ENTRY_V5 {
            return err("index entry size");
        }
        let w = |i: usize| le(e.get(4 * i..4 * i + 4).unwrap_or_default());
        let date = |v: u32| {
            let v = v & 0xF_FFFF;
            ((v >> 9) as u16, ((v >> 5) & 0xF) as u8, (v & 0x1F) as u8)
        };
        let id28 = |v: u32| v & 0x0FFF_FFFF;
        let event_date = date(w(6));
        let info = w(11);
        Ok(Self {
            offset: (u64::from(w(8) & 0x7FFF) << 32) | u64::from(w(9)),
            length: w(8) >> 15,
            flags: w(7) & 0x3F_FFFF,
            names: [id28(w(0)), id28(w(1)), id28(w(2)), w(3), w(4) & 0x7FFF_FFFF],
            result: ((info >> 16) & 0x3) as u8,
            date: date(w(5)),
            event_date: (event_date != (0, 0, 0)).then_some(event_date),
            white_rating: ScidRating {
                kind: ((info >> 21) & 0x7) as u8,
                value: (w(5) >> 20) as u16,
            },
            black_rating: ScidRating {
                kind: ((info >> 18) & 0x7) as u8,
                value: (w(6) >> 20) as u16,
            },
            eco: (info & 0xFFFF) as u16,
            half_moves: (w(7) >> 22) as u16,
            chess960: w(4) >> 31 == 1,
        })
    }
}

/// The name base (`.sn4`).
#[derive(Clone, Debug, Default)]
pub struct NameBase {
    /// Names by type (player, event, site, round), indexed by identifier.
    pub names: [Vec<Vec<u8>>; NAME_TYPES],
}

impl NameBase {
    /// Parses a `.sn4` file.
    ///
    /// # Errors
    /// Bad magic, truncated file, duplicate or out-of-range identifier,
    /// invalid front coding.
    pub fn parse(data: &[u8]) -> Result<Self, ScidError> {
        if !data.starts_with(b"Scid.sn\0") {
            return err("not a .sn4 file");
        }
        let mut counts = [0_usize; NAME_TYPES];
        let mut widths = [1_usize; NAME_TYPES];
        for t in 0..NAME_TYPES {
            let count = be(slice(data, 12 + 3 * t, 3)?) as usize;
            let max_freq = be(slice(data, 24 + 3 * t, 3)?);
            if let Some(c) = counts.get_mut(t) {
                *c = count;
            }
            if let Some(w) = widths.get_mut(t) {
                *w = if max_freq < 1 << 8 {
                    1
                } else if max_freq < 1 << 16 {
                    2
                } else {
                    3
                };
            }
        }
        let mut pos = 36;
        let mut base = Self::default();
        for t in 0..NAME_TYPES {
            let count = counts.get(t).copied().unwrap_or(0);
            let id_width = if count < 1 << 16 { 2 } else { 3 };
            let freq_width = widths.get(t).copied().unwrap_or(1);
            // A name takes its identifier, its frequency and its length at
            // least: a count the file cannot hold is refused before
            // anything is allocated for it (review 2026-12-10, SEC-S9).
            let room = data.len().saturating_sub(pos) / (id_width + freq_width + 1);
            if count > room {
                return err(format!("{count} names announced, room for {room}"));
            }
            let mut names: Vec<Option<Vec<u8>>> = vec![None; count];
            let mut previous: Vec<u8> = Vec::new();
            for i in 0..count {
                let id = be(slice(data, pos, id_width)?) as usize;
                pos += id_width + freq_width;
                let len = usize::from(*slice(data, pos, 1)?.first().unwrap_or(&0));
                pos += 1;
                let prefix = if i == 0 {
                    0
                } else {
                    let p = usize::from(*slice(data, pos, 1)?.first().unwrap_or(&0));
                    pos += 1;
                    p
                };
                if prefix > len || prefix > previous.len() {
                    return err(format!("bad front coding at {pos}"));
                }
                let mut name = previous.get(..prefix).unwrap_or_default().to_vec();
                name.extend_from_slice(slice(data, pos, len - prefix)?);
                pos += len - prefix;
                match names.get_mut(id) {
                    Some(slot @ None) => *slot = Some(name.clone()),
                    _ => return err(format!("name id {id} out of range or duplicate")),
                }
                previous = name;
            }
            if let Some(slot) = base.names.get_mut(t) {
                *slot = names.into_iter().map(Option::unwrap_or_default).collect();
            }
        }
        Ok(base)
    }

    /// Parses a `.sn5` file: varint-prefixed records in insertion order.
    ///
    /// # Errors
    /// Truncated record, unknown name type, oversized varint.
    pub fn parse_v5(data: &[u8]) -> Result<Self, ScidError> {
        let mut base = Self::default();
        let mut pos = 0_usize;
        while pos < data.len() {
            let mut header = 0_u64;
            let mut shift = 0_u32;
            loop {
                let b = *slice(data, pos, 1)?.first().unwrap_or(&0);
                pos += 1;
                header |= u64::from(b & 0x7F) << shift;
                if b & 0x80 == 0 {
                    break;
                }
                shift += 7;
                if shift > 28 {
                    return err(format!("name varint too long at {pos}"));
                }
            }
            let len = usize::try_from(header >> 3).unwrap_or(usize::MAX);
            let text = slice(data, pos, len)?;
            pos += len;
            match header & 7 {
                kind @ 0..=3 => {
                    if let Some(names) = base.names.get_mut(kind as usize) {
                        names.push(text.to_vec());
                    }
                }
                // Base properties (description, type, flag names).
                4 => {}
                kind => return err(format!("unknown name type {kind}")),
            }
        }
        Ok(base)
    }

    fn get(&self, kind: usize, id: u32) -> Result<&[u8], ScidError> {
        self.names
            .get(kind)
            .and_then(|n| n.get(id as usize))
            .map(Vec::as_slice)
            .ok_or_else(|| ScidError(format!("unknown name id {id} of type {kind}")))
    }
}

/// An open SCID base, over the bytes of its three files.
#[derive(Debug)]
pub struct ScidBase<'a> {
    format: ScidFormat,
    index: &'a [u8],
    games: &'a [u8],
    names: NameBase,
    count: usize,
}

const COMMON_TAGS: [&str; 10] = [
    "WhiteCountry",
    "BlackCountry",
    "Annotator",
    "PlyCount",
    "EventDate",
    "Opening",
    "Variation",
    "Setup",
    "Source",
    "SetUp",
];
const RATING_TAGS: [&str; 7] = ["Elo", "Rating", "Rapid", "ICCF", "USCF", "DWZ", "ECF"];

/// What decoding a game found, besides its PGN text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameNotes {
    /// Comments in which `}` had to be replaced (PGN has no escape).
    pub altered_comments: u32,
    /// Number of main-line half-moves decoded.
    pub half_moves: u32,
}

#[derive(Clone)]
struct State {
    board: Board,
    lists: [Vec<Square>; 2],
}

enum Token {
    Move {
        number: u16,
        white: bool,
        san: String,
    },
    Nag(u8),
    Comment(usize),
    Open,
    Close,
}

fn standard_lists() -> [Vec<Square>; 2] {
    let order = |back: Rank, pawns: Rank| {
        let mut v = vec![Square::new(File::E, back)];
        for f in [
            File::A,
            File::B,
            File::C,
            File::D,
            File::F,
            File::G,
            File::H,
        ] {
            v.push(Square::new(f, back));
        }
        v.extend(File::ALL.iter().map(|f| Square::new(*f, pawns)));
        v
    };
    [
        order(Rank::First, Rank::Second),
        order(Rank::Eighth, Rank::Seventh),
    ]
}

/// Piece lists of a FEN start: pieces in FEN text order (rank 8 to 1, file
/// a to h), then the king swapped with the first entry.
fn fen_lists(board: &Board) -> Result<[Vec<Square>; 2], ScidError> {
    let mut lists = [Vec::new(), Vec::new()];
    for rank in Rank::ALL.iter().rev() {
        for file in File::ALL {
            let sq = Square::new(file, *rank);
            if let Some(color) = board.color_on(sq)
                && let Some(list) = lists.get_mut(color as usize)
            {
                list.push(sq);
            }
        }
    }
    for (color, list) in [Color::White, Color::Black]
        .into_iter()
        .zip(lists.iter_mut())
    {
        let king = board.king(color);
        let k = list
            .iter()
            .position(|s| *s == king)
            .ok_or_else(|| ScidError("no king".into()))?;
        list.swap(0, k);
        if list.len() > MAX_LIST {
            return err("more than 16 pieces");
        }
    }
    Ok(lists)
}

fn offset(sq: Square, delta: i32) -> Option<Square> {
    let i = sq as i32 + delta;
    usize::try_from(i).ok().and_then(Square::try_index)
}

const KING_DELTAS: [i32; 8] = [-9, -8, -7, -1, 1, 7, 8, 9];
const KNIGHT_DELTAS: [i32; 8] = [-17, -15, -10, -6, 6, 10, 15, 17];
const PROMOTIONS: [Piece; 4] = [Piece::Queen, Piece::Rook, Piece::Bishop, Piece::Knight];

impl<'a> ScidBase<'a> {
    /// Opens a base from the bytes of its index, name and game files
    /// (`.si4`, `.sn4`, `.sg4` or `.si5`, `.sn5`, `.sg5`); the format is
    /// detected from the index.
    ///
    /// # Errors
    /// Bad header, version other than 400, size mismatch, bad name base.
    pub fn open(index: &'a [u8], names: &[u8], games: &'a [u8]) -> Result<Self, ScidError> {
        match ScidFormat::detect(index) {
            ScidFormat::V4 => Self::open_v4(index, names, games),
            ScidFormat::V5 => {
                if !index.len().is_multiple_of(INDEX_ENTRY_V5) {
                    return err(format!(
                        "index size {} is not a multiple of {INDEX_ENTRY_V5}",
                        index.len()
                    ));
                }
                Ok(Self {
                    format: ScidFormat::V5,
                    index,
                    games,
                    names: NameBase::parse_v5(names)?,
                    count: index.len() / INDEX_ENTRY_V5,
                })
            }
        }
    }

    fn open_v4(si4: &'a [u8], sn4: &[u8], sg4: &'a [u8]) -> Result<Self, ScidError> {
        let version = be(slice(si4, 8, 2)?);
        if version != 400 {
            return err(format!("unsupported index version {version}"));
        }
        let count = be(slice(si4, 14, 3)?) as usize;
        let expected = count
            .checked_mul(INDEX_ENTRY)
            .and_then(|n| n.checked_add(INDEX_HEADER));
        if expected != Some(si4.len()) {
            return err(format!(
                "index size {} does not hold {count} games",
                si4.len()
            ));
        }
        Ok(Self {
            format: ScidFormat::V4,
            index: si4,
            games: sg4,
            names: NameBase::parse(sn4)?,
            count,
        })
    }

    /// Format of the base.
    #[must_use]
    pub const fn format(&self) -> ScidFormat {
        self.format
    }

    /// Number of games.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// True if the base holds no game.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Name base.
    #[must_use]
    pub const fn names(&self) -> &NameBase {
        &self.names
    }

    /// Index entry of game `i` (from 0).
    ///
    /// # Errors
    /// Out of range.
    pub fn entry(&self, i: usize) -> Result<IndexEntry, ScidError> {
        if self.format == ScidFormat::V5 {
            let start = i.saturating_mul(INDEX_ENTRY_V5);
            return IndexEntry::decode_v5(slice(self.index, start, INDEX_ENTRY_V5)?);
        }
        let start = i
            .checked_mul(INDEX_ENTRY)
            .and_then(|n| n.checked_add(INDEX_HEADER))
            .unwrap_or(usize::MAX);
        IndexEntry::decode(slice(self.index, start, INDEX_ENTRY)?)
    }

    /// Game `i` as a PGN record (UTF-8 names as stored).
    ///
    /// # Errors
    /// Invalid entry, name, tag, FEN or illegal move.
    pub fn game_pgn(&self, i: usize) -> Result<(Vec<u8>, GameNotes), ScidError> {
        let entry = self.entry(i)?;
        if entry.chess960 {
            return err("Chess960 game: not supported yet (RFC-09)");
        }
        let start = usize::try_from(entry.offset).unwrap_or(usize::MAX);
        let data = slice(self.games, start, entry.length as usize)?;
        let mut pos = 0_usize;
        let byte = |pos: &mut usize| -> Result<u8, ScidError> {
            let b = data
                .get(*pos)
                .copied()
                .ok_or_else(|| ScidError("game data truncated".into()))?;
            *pos += 1;
            Ok(b)
        };

        // Extra tags.
        let mut tags: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        loop {
            let code = byte(&mut pos)?;
            if code == 0 {
                break;
            }
            if code == 255 {
                // Event date on 3 bytes (read, never written by Scid).
                let v = be(slice(data, pos, 3)?);
                pos += 3;
                let text = date_text((v >> 9) as u16, ((v >> 5) & 0xF) as u8, (v & 0x1F) as u8);
                tags.push((b"EventDate".to_vec(), text.into_bytes()));
                continue;
            }
            let name = if code > 240 {
                COMMON_TAGS
                    .get(usize::from(code - 241))
                    .ok_or_else(|| ScidError(format!("unknown tag code {code}")))?
                    .as_bytes()
                    .to_vec()
            } else {
                let n = slice(data, pos, usize::from(code))?.to_vec();
                pos += usize::from(code);
                n
            };
            let len = usize::from(byte(&mut pos)?);
            let value = slice(data, pos, len)?.to_vec();
            pos += len;
            tags.push((name, value));
        }

        // Start position.
        let start_flags = byte(&mut pos)?;
        let (board, lists, fen) = if start_flags & 1 == 1 {
            let end = data
                .get(pos..)
                .and_then(|d| d.iter().position(|b| *b == 0))
                .ok_or_else(|| ScidError("FEN not terminated".into()))?;
            let text = std::str::from_utf8(slice(data, pos, end)?)
                .map_err(|_| ScidError("FEN not ASCII".into()))?;
            pos += end + 1;
            let board = import_classical(text)
                .map_err(|e| ScidError(format!("FEN: {e}")))?
                .board;
            let lists = fen_lists(&board)?;
            (board, lists, Some(text.to_string()))
        } else {
            (Board::default(), standard_lists(), None)
        };

        // Moves.
        let (tokens, half_moves) = decode_moves(data, &mut pos, State { board, lists })?;

        // Comments, in order.
        let mut comments: Vec<Vec<u8>> = Vec::new();
        let wanted = tokens
            .iter()
            .filter(|t| matches!(t, Token::Comment(_)))
            .count();
        while comments.len() < wanted {
            let rest = data.get(pos..).unwrap_or_default();
            let end = rest
                .iter()
                .position(|b| *b == 0)
                .ok_or_else(|| ScidError("comment not terminated".into()))?;
            comments.push(rest.get(..end).unwrap_or_default().to_vec());
            pos += end + 1;
        }

        let mut notes = GameNotes {
            half_moves,
            ..GameNotes::default()
        };
        let mut out = Vec::new();
        let mut tag = |name: &[u8], value: &[u8]| {
            out.push(b'[');
            out.extend_from_slice(name);
            out.extend_from_slice(b" \"");
            for &c in value {
                if c == b'"' || c == b'\\' {
                    out.push(b'\\');
                }
                out.push(c);
            }
            out.extend_from_slice(b"\"]\n");
        };
        let [white, black, event, site, round] = entry.names;
        tag(b"Event", self.names.get(1, event)?);
        tag(b"Site", self.names.get(2, site)?);
        let (y, m, d) = entry.date;
        tag(b"Date", date_text(y, m, d).as_bytes());
        tag(b"Round", self.names.get(3, round)?);
        tag(b"White", self.names.get(0, white)?);
        tag(b"Black", self.names.get(0, black)?);
        let result = ["*", "1-0", "0-1", "1/2-1/2"]
            .get(usize::from(entry.result))
            .copied()
            .unwrap_or("*");
        tag(b"Result", result.as_bytes());
        for (side, r) in [("White", entry.white_rating), ("Black", entry.black_rating)] {
            if r.value > 0 {
                let kind = RATING_TAGS
                    .get(usize::from(r.kind))
                    .copied()
                    .unwrap_or("Elo");
                tag(
                    format!("{side}{kind}").as_bytes(),
                    r.value.to_string().as_bytes(),
                );
            }
        }
        if let Some(eco) = eco_text(entry.eco) {
            tag(b"ECO", eco.as_bytes());
        }
        if let Some((y, m, d)) = entry.event_date {
            tag(b"EventDate", date_text(y, m, d).as_bytes());
        }
        let has_setup = tags.iter().any(|(n, _)| n == b"SetUp");
        for (name, value) in &tags {
            tag(name, value);
        }
        if let Some(fen) = &fen {
            if !has_setup {
                tag(b"SetUp", b"1");
            }
            tag(b"FEN", fen.as_bytes());
        }
        out.push(b'\n');
        render_movetext(&mut out, &tokens, &comments, &mut notes);
        out.extend_from_slice(result.as_bytes());
        out.extend_from_slice(b"\n\n");
        Ok((out, notes))
    }
}

fn date_text(y: u16, m: u8, d: u8) -> String {
    let y = if y == 0 {
        "????".to_string()
    } else {
        format!("{y:04}")
    };
    let m = if m == 0 {
        "??".to_string()
    } else {
        format!("{m:02}")
    };
    let d = if d == 0 {
        "??".to_string()
    } else {
        format!("{d:02}")
    };
    format!("{y}.{m}.{d}")
}

/// ECO text of a stored code: `A00` to `E99`, optional letter and digit.
fn eco_text(code: u16) -> Option<String> {
    let c = code.checked_sub(1)?;
    let (base, sub) = (c / 131, c % 131);
    let letter = char::from(b'A' + u8::try_from(base / 100).ok().filter(|l| *l < 5)?);
    let mut s = format!("{letter}{:02}", base % 100);
    if sub > 0 {
        let (l, n) = ((sub - 1) / 5, (sub - 1) % 5);
        s.push(char::from(b'a' + u8::try_from(l).ok()?));
        if n > 0 {
            s.push_str(&n.to_string());
        }
    }
    Some(s)
}

fn decode_moves(
    data: &[u8],
    pos: &mut usize,
    start: State,
) -> Result<(Vec<Token>, u32), ScidError> {
    struct Frame {
        prev: Option<State>,
        cur: State,
    }
    let mut stack = vec![Frame {
        prev: None,
        cur: start,
    }];
    let mut tokens = Vec::new();
    let mut comments = 0_usize;
    let mut half_moves = 0_u32;
    let mut commented = false;
    loop {
        let b = data
            .get(*pos)
            .copied()
            .ok_or_else(|| ScidError("move data truncated".into()))?;
        *pos += 1;
        let (piece, val) = (usize::from(b >> 4), b & 0xF);
        if piece == 0 && val >= 11 {
            match val {
                11 => {
                    let nag = data
                        .get(*pos)
                        .copied()
                        .ok_or_else(|| ScidError("NAG truncated".into()))?;
                    *pos += 1;
                    tokens.push(Token::Nag(nag));
                }
                12 => {
                    // Repeated markers on one move stand for one comment.
                    if !commented {
                        tokens.push(Token::Comment(comments));
                        comments += 1;
                        commented = true;
                    }
                }
                13 => {
                    let frame = stack.last().ok_or_else(|| ScidError("no frame".into()))?;
                    let prev = frame
                        .prev
                        .clone()
                        .ok_or_else(|| ScidError("variation before any move".into()))?;
                    stack.push(Frame {
                        prev: None,
                        cur: prev,
                    });
                    tokens.push(Token::Open);
                    commented = false;
                }
                14 => {
                    if stack.len() < 2 {
                        return err("unbalanced variation end");
                    }
                    stack.pop();
                    if matches!(tokens.last(), Some(Token::Open)) {
                        // Empty variation: nothing to render.
                        tokens.pop();
                    } else {
                        tokens.push(Token::Close);
                    }
                    commented = false;
                }
                _ => {
                    if stack.len() != 1 {
                        return err("end of game inside a variation");
                    }
                    return Ok((tokens, half_moves));
                }
            }
            continue;
        }
        let main = stack.len() == 1;
        let frame = stack
            .last_mut()
            .ok_or_else(|| ScidError("no frame".into()))?;
        let state = &mut frame.cur;
        let side = state.board.side_to_move();
        let number = state.board.fullmove_number();
        let before = state.clone();
        if piece == 0 && val == 0 {
            state.board = state
                .board
                .null_move()
                .ok_or_else(|| ScidError("null move in check".into()))?;
            tokens.push(Token::Move {
                number,
                white: side == Color::White,
                san: "--".into(),
            });
        } else {
            let from = *state
                .lists
                .get(side as usize)
                .and_then(|l| l.get(piece))
                .ok_or_else(|| ScidError(format!("piece index {piece} out of list")))?;
            let mv = decode_move(&state.board, from, piece, val, data, pos)?;
            let san = to_san(&state.board, mv);
            apply(state, mv)?;
            tokens.push(Token::Move {
                number,
                white: side == Color::White,
                san,
            });
        }
        frame.prev = Some(before);
        commented = false;
        if main {
            half_moves += 1;
        }
    }
}

fn decode_move(
    board: &Board,
    from: Square,
    piece: usize,
    val: u8,
    data: &[u8],
    pos: &mut usize,
) -> Result<Move, ScidError> {
    let kind = board
        .piece_on(from)
        .ok_or_else(|| ScidError("empty square in piece list".into()))?;
    let white = board.side_to_move() == Color::White;
    let legal = legal_moves(board);
    let find = |to: Option<Square>, promotion: Option<Piece>| -> Result<Move, ScidError> {
        let to = to.ok_or_else(|| ScidError("move off the board".into()))?;
        legal
            .iter()
            .copied()
            .find(|m| m.from == from && m.to == to && m.promotion == promotion)
            .ok_or_else(|| ScidError(format!("illegal move {from}{to}")))
    };
    let file_of = |sq: Square| sq.file() as i32;
    match kind {
        Piece::King => {
            if piece != 0 {
                return err("king not at index 0");
            }
            match val {
                1..=8 => find(
                    offset(from, *KING_DELTAS.get(usize::from(val - 1)).unwrap_or(&0)),
                    None,
                ),
                9 | 10 => legal
                    .iter()
                    .copied()
                    .find(|m| {
                        m.from == from
                            && board.color_on(m.to) == board.color_on(from)
                            && board.piece_on(m.to) == Some(Piece::Rook)
                            && (m.to.file() > from.file()) == (val == 10)
                    })
                    .ok_or_else(|| ScidError("illegal castling".into())),
                _ => err(format!("bad king code {val}")),
            }
        }
        Piece::Knight => {
            let delta = KNIGHT_DELTAS
                .get(usize::from(val).wrapping_sub(1))
                .ok_or_else(|| ScidError("bad knight code".into()))?;
            find(offset(from, *delta), None)
        }
        Piece::Rook | Piece::Queen => {
            if kind == Piece::Queen && i32::from(val) == file_of(from) {
                let second = data
                    .get(*pos)
                    .copied()
                    .ok_or_else(|| ScidError("queen move truncated".into()))?;
                *pos += 1;
                return find(
                    second
                        .checked_sub(64)
                        .and_then(|s| Square::try_index(usize::from(s))),
                    None,
                );
            }
            let to = if val < 8 {
                File::try_index(usize::from(val)).map(|f| Square::new(f, from.rank()))
            } else {
                Rank::try_index(usize::from(val - 8)).map(|r| Square::new(from.file(), r))
            };
            find(to, None)
        }
        Piece::Bishop => {
            let target = i32::from(val & 7) - file_of(from);
            let delta = if val < 8 { 9 * target } else { -7 * target };
            find(offset(from, delta), None)
        }
        Piece::Pawn => {
            let sign = if white { 1 } else { -1 };
            if val == 15 {
                return find(offset(from, 16 * sign), None);
            }
            let (base, promotion) = if val < 3 {
                (val, None)
            } else {
                (
                    (val - 3) % 3,
                    PROMOTIONS.get(usize::from((val - 3) / 3)).copied(),
                )
            };
            find(offset(from, (7 + i32::from(base)) * sign), promotion)
        }
    }
}

/// Plays `mv` and updates the piece lists: the moved piece keeps its slot,
/// a captured piece is replaced by the last one of its list.
fn apply(state: &mut State, mv: Move) -> Result<(), ScidError> {
    let board = &state.board;
    let us = board.side_to_move();
    let them = !us;
    let castling = board.color_on(mv.to) == Some(us);
    let mut captured = if castling {
        None
    } else {
        board.color_on(mv.to).map(|_| mv.to)
    };
    if board.piece_on(mv.from) == Some(Piece::Pawn)
        && mv.from.file() != mv.to.file()
        && captured.is_none()
    {
        captured = Some(Square::new(mv.to.file(), mv.from.rank()));
    }
    if let Some(sq) = captured {
        let list = state
            .lists
            .get_mut(them as usize)
            .ok_or_else(|| ScidError("list".into()))?;
        let i = list
            .iter()
            .position(|s| *s == sq)
            .ok_or_else(|| ScidError("captured piece not in list".into()))?;
        list.swap_remove(i);
    }
    let list = state
        .lists
        .get_mut(us as usize)
        .ok_or_else(|| ScidError("list".into()))?;
    if castling {
        let rank = mv.from.rank();
        let (king_to, rook_to) = if mv.to.file() > mv.from.file() {
            (File::G, File::F)
        } else {
            (File::C, File::D)
        };
        for (sq, to) in [(mv.from, king_to), (mv.to, rook_to)] {
            let i = list
                .iter()
                .position(|s| *s == sq)
                .ok_or_else(|| ScidError("castling piece not in list".into()))?;
            if let Some(slot) = list.get_mut(i) {
                *slot = Square::new(to, rank);
            }
        }
    } else {
        let i = list
            .iter()
            .position(|s| *s == mv.from)
            .ok_or_else(|| ScidError("moved piece not in list".into()))?;
        if let Some(slot) = list.get_mut(i) {
            *slot = mv.to;
        }
    }
    state
        .board
        .try_play(mv)
        .map_err(|_| ScidError("illegal move".into()))
}

fn render_movetext(
    out: &mut Vec<u8>,
    tokens: &[Token],
    comments: &[Vec<u8>],
    notes: &mut GameNotes,
) {
    let mut line: Vec<u8> = Vec::new();
    let mut need_number = true;
    let push = |out: &mut Vec<u8>, line: &mut Vec<u8>, word: &[u8]| {
        if !line.is_empty() && line.len() + word.len() >= 79 {
            out.extend_from_slice(line);
            out.push(b'\n');
            line.clear();
        }
        if !line.is_empty() {
            line.push(b' ');
        }
        line.extend_from_slice(word);
    };
    for token in tokens {
        match token {
            Token::Move { number, white, san } => {
                if *white {
                    push(out, &mut line, format!("{number}.").as_bytes());
                } else if need_number {
                    push(out, &mut line, format!("{number}...").as_bytes());
                }
                push(out, &mut line, san.as_bytes());
                need_number = false;
            }
            Token::Nag(n) => push(out, &mut line, format!("${n}").as_bytes()),
            Token::Comment(i) => {
                let text = comments.get(*i).map(Vec::as_slice).unwrap_or_default();
                let mut word = b"{".to_vec();
                if text.contains(&b'}') {
                    notes.altered_comments += 1;
                }
                word.extend(text.iter().map(|c| if *c == b'}' { b')' } else { *c }));
                word.push(b'}');
                push(out, &mut line, &word);
                need_number = true;
            }
            Token::Open => {
                push(out, &mut line, b"(");
                need_number = true;
            }
            Token::Close => {
                push(out, &mut line, b")");
                need_number = true;
            }
        }
    }
    out.extend_from_slice(&line);
    if !line.is_empty() {
        out.push(b' ');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eco_and_dates() {
        assert_eq!(eco_text(0), None);
        assert_eq!(eco_text(1).as_deref(), Some("A00"));
        assert_eq!(eco_text(1 + 131 * 499).as_deref(), Some("E99"));
        assert_eq!(eco_text(1 + 131 * 42 + 1).as_deref(), Some("A42a"));
        assert_eq!(eco_text(1 + 131 * 42 + 7).as_deref(), Some("A42b1"));
        assert_eq!(date_text(2026, 12, 0), "2026.12.??");
        assert_eq!(date_text(0, 0, 0), "????.??.??");
    }

    #[test]
    fn piece_lists() {
        let lists = standard_lists();
        assert_eq!(lists[0][0], Square::E1);
        assert_eq!(lists[0][12], Square::E2);
        assert_eq!(lists[1][6], Square::G8);
        let board: Board = "r3k2r/1P4P1/8/3pP3/8/8/p6p/RN2K1NR w KQkq d6 0 20"
            .parse()
            .unwrap();
        let lists = fen_lists(&board).unwrap();
        assert_eq!(
            lists[0],
            vec![
                Square::E1,
                Square::G7,
                Square::E5,
                Square::A1,
                Square::B1,
                Square::B7,
                Square::G1,
                Square::H1
            ]
        );
        assert_eq!(
            lists[1],
            vec![
                Square::E8,
                Square::A8,
                Square::H8,
                Square::D5,
                Square::A2,
                Square::H2
            ]
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(ScidBase::open(b"nope", b"", b"").is_err());
        let mut si4 = b"Scid.si\0".to_vec();
        si4.extend([0x01, 0x90]);
        si4.resize(INDEX_HEADER, 0);
        si4[16] = 1; // claims one game, holds none
        assert!(ScidBase::open(&si4, b"Scid.sn\0", b"").is_err());
    }
}
