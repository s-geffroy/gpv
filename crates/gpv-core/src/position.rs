//! Exact position identity (spec v2.1, CH02).
//!
//! A position is (rule family, 64 squares, side to move, exact castling
//! rights, en passant target only if a legal en passant capture exists).
//! The key is canonical, fixed-size and carries its encoding version. It is
//! the identity itself: hashes derived from it only accelerate lookups.

// Derogation (DQ01 reste applique au modele) : l'arithmetique de ce module
// porte sur des domaines bornes (cases 0..64, colonnes 0..8, index bornes par
// la longueur d'un enregistrement, elle-meme bornee par ReaderLimits).
#![allow(clippy::arithmetic_side_effects)]

use core::fmt;

use cozy_chess::{Board, Color, File, Piece, Rank, Square};

/// Version of the byte encoding of [`PositionKey`]. A change of *encoding*
/// bumps this number; a change of *identity semantics* creates a new
/// [`RuleFamily`] (spec v2.1 §20.2).
pub const KEY_ENCODING_VERSION: u8 = 1;

/// Stable rule family carried by the key (CH01, CH02). Fixes to a rule set
/// never change the family; only an RFC with migration may add one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RuleFamily {
    /// Orthodox chess (FIDE Laws).
    Classical,
    /// Chess960 (FIDE Laws, Guidelines II). Reserved: V1 (CH09).
    Chess960,
}

impl RuleFamily {
    const fn code(self) -> u8 {
        match self {
            Self::Classical => 0,
            Self::Chess960 => 1,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Classical),
            1 => Some(Self::Chess960),
            _ => None,
        }
    }

    /// Name used in the textual form of a key.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Classical => "classical",
            Self::Chess960 => "chess960",
        }
    }
}

const NONE: u8 = 0xFF;
const KEY_LEN: usize = 40;
// Layout: [0] encoding version, [1] family, [2..34] 64 nibbles (a1 first,
// low nibble = even square), [34] side to move (0 white, 1 black),
// [35..39] castling rook files (white short, white long, black short,
// black long; NONE if absent), [39] en passant file or NONE.
const SQUARES: usize = 2;
const SIDE: usize = 34;
const CASTLING: usize = 35;
const EP: usize = 39;

/// Canonical, exact identity of a position.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PositionKey([u8; KEY_LEN]);

/// Error decoding a key from bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyDecodeError(&'static str);

impl fmt::Display for KeyDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid position key: {}", self.0)
    }
}

impl std::error::Error for KeyDecodeError {}

fn piece_code(piece: Piece, color: Color) -> u8 {
    let base = match piece {
        Piece::Pawn => 1,
        Piece::Knight => 2,
        Piece::Bishop => 3,
        Piece::Rook => 4,
        Piece::Queen => 5,
        Piece::King => 6,
    };
    match color {
        Color::White => base,
        Color::Black => base | 8,
    }
}

fn piece_char(code: u8) -> Option<char> {
    let c = match code & 7 {
        1 => 'p',
        2 => 'n',
        3 => 'b',
        4 => 'r',
        5 => 'q',
        6 => 'k',
        _ => return None,
    };
    Some(if code & 8 == 0 {
        c.to_ascii_uppercase()
    } else {
        c
    })
}

fn file_code(file: Option<File>) -> u8 {
    file.map_or(NONE, |f| f as u8)
}

/// True if a legal en passant capture exists in `board` (FIDE 9.2.3).
#[must_use]
pub fn has_legal_en_passant(board: &Board) -> bool {
    let Some(file) = board.en_passant() else {
        return false;
    };
    let rank = match board.side_to_move() {
        Color::White => Rank::Sixth,
        Color::Black => Rank::Third,
    };
    let target = Square::new(file, rank);
    let mut found = false;
    board.generate_moves(|moves| {
        if moves.piece == Piece::Pawn {
            found = moves
                .into_iter()
                .any(|mv| mv.to == target && mv.from.file() != target.file());
        }
        found
    });
    found
}

impl PositionKey {
    /// Builds the exact key of `board` in `family`.
    #[must_use]
    pub fn new(board: &Board, family: RuleFamily) -> Self {
        let mut bytes = [0u8; KEY_LEN];
        bytes[0] = KEY_ENCODING_VERSION;
        bytes[1] = family.code();
        for (index, square) in Square::ALL.iter().enumerate() {
            let code = match (board.piece_on(*square), board.color_on(*square)) {
                (Some(piece), Some(color)) => piece_code(piece, color),
                _ => 0,
            };
            let slot = SQUARES + index / 2;
            if let Some(byte) = bytes.get_mut(slot) {
                *byte |= if index.is_multiple_of(2) {
                    code
                } else {
                    code << 4
                };
            }
        }
        bytes[SIDE] = match board.side_to_move() {
            Color::White => 0,
            Color::Black => 1,
        };
        let white = board.castle_rights(Color::White);
        let black = board.castle_rights(Color::Black);
        bytes[CASTLING] = file_code(white.short);
        bytes[CASTLING + 1] = file_code(white.long);
        bytes[CASTLING + 2] = file_code(black.short);
        bytes[CASTLING + 3] = file_code(black.long);
        bytes[EP] = if has_legal_en_passant(board) {
            file_code(board.en_passant())
        } else {
            NONE
        };
        Self(bytes)
    }

    /// Canonical bytes of the key, encoding version first.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    /// Decodes and validates key bytes.
    ///
    /// # Errors
    /// Returns an error if the length, version, family or a field is invalid.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, KeyDecodeError> {
        let array: [u8; KEY_LEN] = bytes.try_into().map_err(|_| KeyDecodeError("length"))?;
        if array[0] != KEY_ENCODING_VERSION {
            return Err(KeyDecodeError("encoding version"));
        }
        RuleFamily::from_code(array[1]).ok_or(KeyDecodeError("rule family"))?;
        for byte in &array[SQUARES..SIDE] {
            for code in [byte & 0x0F, byte >> 4] {
                if code != 0 && piece_char(code).is_none() {
                    return Err(KeyDecodeError("piece code"));
                }
            }
        }
        if array[SIDE] > 1 {
            return Err(KeyDecodeError("side to move"));
        }
        for byte in &array[CASTLING..=EP] {
            if *byte != NONE && *byte > 7 {
                return Err(KeyDecodeError("file"));
            }
        }
        Ok(Self(array))
    }

    /// Rule family of the position.
    #[must_use]
    pub fn family(&self) -> RuleFamily {
        RuleFamily::from_code(self.0[1]).unwrap_or(RuleFamily::Classical)
    }

    fn square_code(&self, index: usize) -> u8 {
        let byte = self.0.get(SQUARES + index / 2).copied().unwrap_or(0);
        if index.is_multiple_of(2) {
            byte & 0x0F
        } else {
            byte >> 4
        }
    }

    /// FEN-like fields: placement, side, castling, en passant. Castling uses
    /// `KQkq` when every right belongs to a corner rook in the classical
    /// family, Shredder letters otherwise.
    #[must_use]
    pub fn fen_fields(&self) -> String {
        let mut out = String::with_capacity(80);
        for rank in (0..8usize).rev() {
            let mut empty = 0u8;
            for file in 0..8usize {
                let code = self.square_code(rank * 8 + file);
                match piece_char(code) {
                    Some(c) => {
                        if empty > 0 {
                            out.push(char::from(b'0' + empty));
                            empty = 0;
                        }
                        out.push(c);
                    }
                    None => empty += 1,
                }
            }
            if empty > 0 {
                out.push(char::from(b'0' + empty));
            }
            if rank > 0 {
                out.push('/');
            }
        }
        out.push(' ');
        out.push(if self.0[SIDE] == 0 { 'w' } else { 'b' });
        out.push(' ');
        let rights = [
            (self.0[CASTLING], 7u8, 'K', b'A'),
            (self.0[CASTLING + 1], 0u8, 'Q', b'A'),
            (self.0[CASTLING + 2], 7u8, 'k', b'a'),
            (self.0[CASTLING + 3], 0u8, 'q', b'a'),
        ];
        let corner_only = self.family() == RuleFamily::Classical
            && rights
                .iter()
                .all(|(file, corner, _, _)| *file == NONE || file == corner);
        let mut any = false;
        for (file, _, standard, base) in rights {
            if file != NONE {
                any = true;
                out.push(if corner_only {
                    standard
                } else {
                    char::from(base + file)
                });
            }
        }
        if !any {
            out.push('-');
        }
        out.push(' ');
        if self.0[EP] == NONE {
            out.push('-');
        } else {
            out.push(char::from(b'a' + self.0[EP]));
            out.push(if self.0[SIDE] == 0 { '6' } else { '3' });
        }
        out
    }
}

impl fmt::Display for PositionKey {
    /// Text form `family:encoding placement side castling ep`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{} {}",
            self.family().name(),
            self.0[0],
            self.fen_fields()
        )
    }
}

impl fmt::Debug for PositionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PositionKey({self})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(fen: &str) -> PositionKey {
        let board = Board::from_fen(fen, false).unwrap_or_default();
        PositionKey::new(&board, RuleFamily::Classical)
    }

    #[test]
    fn start_position_round_trips() {
        let k = PositionKey::new(&Board::default(), RuleFamily::Classical);
        assert_eq!(
            k.to_string(),
            "classical:1 rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -"
        );
        assert_eq!(PositionKey::from_bytes(k.as_bytes()), Ok(k));
    }

    #[test]
    fn en_passant_kept_only_if_capture_is_legal() {
        let without = key("rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq e3 0 1");
        assert!(without.to_string().ends_with(" -"));
        let capturable = key("4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 2");
        assert!(capturable.to_string().ends_with(" d6"));
        let pinned = key("k3r3/8/8/3pP3/8/8/8/4K3 w - d6 0 2");
        assert!(pinned.to_string().ends_with(" -"));
    }

    #[test]
    fn counters_do_not_change_identity() {
        assert_eq!(
            key("4k3/8/8/8/8/8/8/4K3 w - - 0 1"),
            key("4k3/8/8/8/8/8/8/4K3 w - - 37 90")
        );
    }

    #[test]
    fn families_are_distinct() {
        let board = Board::default();
        assert_ne!(
            PositionKey::new(&board, RuleFamily::Classical),
            PositionKey::new(&board, RuleFamily::Chess960)
        );
    }

    #[test]
    fn rejects_bad_bytes() {
        let mut bytes = *PositionKey::new(&Board::default(), RuleFamily::Classical).as_bytes();
        bytes[0] = 9;
        assert!(PositionKey::from_bytes(&bytes).is_err());
        assert!(PositionKey::from_bytes(&bytes[..10]).is_err());
    }
}
