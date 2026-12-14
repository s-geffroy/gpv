//! FEN import for the classical family (CH01, CH02).
//!
//! The raw FEN is always kept by the caller. Import keeps only castling
//! rights whose king and rook stand on their original squares and an en
//! passant square only if it is structurally possible; each correction is
//! reported, never silent. Legality of the en passant capture itself is
//! decided by the key (see [`crate::position`]).

// Derogation (DQ01 reste applique au modele) : l'arithmetique de ce module
// porte sur des domaines bornes (cases 0..64, colonnes 0..8, index bornes par
// la longueur d'un enregistrement, elle-meme bornee par ReaderLimits).
#![allow(clippy::arithmetic_side_effects)]

use core::fmt;

use cozy_chess::Board;

/// A correction applied while importing a FEN.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FenNote {
    /// A castling right was dropped (king or rook not on its square).
    CastlingDropped(char),
    /// The en passant field was dropped as structurally impossible.
    EnPassantDropped(String),
    /// Move counters were missing or invalid and were defaulted to `0 1`.
    CountersDefaulted,
    /// The half-move clock, above 100 (legal up to the 75-move rule and
    /// beyond in analysis), is given to the board as 100: the move
    /// generator caps it there. The value as written is kept here.
    HalfmoveClockCapped(u16),
}

/// Why a FEN was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FenError(pub String);

impl fmt::Display for FenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid FEN: {}", self.0)
    }
}

impl std::error::Error for FenError {}

/// A FEN accepted for the classical family.
#[derive(Clone, Debug)]
pub struct ImportedFen {
    /// Board built from the corrected FEN.
    pub board: Board,
    /// Corrections, in order.
    pub notes: Vec<FenNote>,
}

/// Maximum accepted FEN length, in bytes.
pub const MAX_FEN_LEN: usize = 128;

fn placement(field: &str) -> Result<[Option<char>; 64], FenError> {
    let mut squares = [None; 64];
    let ranks: Vec<&str> = field.split('/').collect();
    if ranks.len() != 8 {
        return Err(FenError("placement must have 8 ranks".into()));
    }
    for (row, text) in ranks.iter().enumerate() {
        let rank = 7usize.saturating_sub(row);
        let mut file = 0usize;
        for c in text.chars() {
            if let Some(skip) = c.to_digit(10) {
                if !(1..=8).contains(&skip) {
                    return Err(FenError("invalid empty-square count".into()));
                }
                file = file.saturating_add(skip as usize);
            } else if "pnbrqkPNBRQK".contains(c) {
                let slot = squares
                    .get_mut(rank * 8 + file)
                    .ok_or_else(|| FenError("rank too long".into()))?;
                *slot = Some(c);
                file = file.saturating_add(1);
            } else {
                return Err(FenError(format!("invalid placement character {c:?}")));
            }
            if file > 8 {
                return Err(FenError("rank too long".into()));
            }
        }
        if file != 8 {
            return Err(FenError("rank too short".into()));
        }
    }
    Ok(squares)
}

fn at(squares: &[Option<char>; 64], file: usize, rank: usize) -> Option<char> {
    squares.get(rank * 8 + file).copied().flatten()
}

/// Imports a classical FEN, applying the corrections of CH02.
///
/// Four fields (no counters) are accepted with a note.
///
/// # Errors
/// Returns an error if the FEN is structurally invalid or describes an
/// impossible board (as judged by cozy-chess).
pub fn import_classical(text: &str) -> Result<ImportedFen, FenError> {
    if text.len() > MAX_FEN_LEN {
        return Err(FenError("too long".into()));
    }
    let fields: Vec<&str> = text.split_ascii_whitespace().collect();
    let (Some(place), Some(side), Some(castling), Some(ep)) =
        (fields.first(), fields.get(1), fields.get(2), fields.get(3))
    else {
        return Err(FenError("expected at least 4 fields".into()));
    };
    if fields.len() > 6 {
        return Err(FenError("too many fields".into()));
    }
    let squares = placement(place)?;
    let white = match *side {
        "w" => true,
        "b" => false,
        _ => return Err(FenError("side to move must be w or b".into())),
    };
    let mut notes = Vec::new();

    let mut kept = String::new();
    if *castling != "-" {
        for c in castling.chars() {
            let (rank, king, rook, file) = match c {
                'K' => (0, 'K', 'R', 7),
                'Q' => (0, 'K', 'R', 0),
                'k' => (7, 'k', 'r', 7),
                'q' => (7, 'k', 'r', 0),
                _ => return Err(FenError(format!("invalid castling character {c:?}"))),
            };
            if kept.contains(c) {
                return Err(FenError("repeated castling right".into()));
            }
            if at(&squares, 4, rank) == Some(king) && at(&squares, file, rank) == Some(rook) {
                kept.push(c);
            } else {
                notes.push(FenNote::CastlingDropped(c));
            }
        }
    }
    if kept.is_empty() {
        kept.push('-');
    }

    let mut ep_kept = "-";
    if *ep != "-" {
        let bytes = ep.as_bytes();
        let possible = match bytes {
            [f @ b'a'..=b'h', r] => {
                let file = usize::from(f - b'a');
                // Target on rank 6 (white to move) or 3; the pawn that just
                // moved two squares stands in front of it, the squares it
                // crossed are empty.
                let (target, pawn, from, enemy) = if white {
                    (5, 4, 6, 'p')
                } else {
                    (2, 3, 1, 'P')
                };
                usize::from(r.saturating_sub(b'1')) == target
                    && at(&squares, file, target).is_none()
                    && at(&squares, file, from).is_none()
                    && at(&squares, file, pawn) == Some(enemy)
            }
            _ => return Err(FenError("invalid en passant field".into())),
        };
        if possible {
            ep_kept = ep;
        } else {
            notes.push(FenNote::EnPassantDropped((*ep).to_string()));
        }
    }

    let counters = match (fields.get(4), fields.get(5)) {
        (Some(h), Some(f)) if h.parse::<u16>().is_ok() && f.parse::<u16>().is_ok_and(|n| n > 0) => {
            match h.parse::<u16>() {
                Ok(n) if n > 100 => {
                    notes.push(FenNote::HalfmoveClockCapped(n));
                    format!("100 {f}")
                }
                _ => format!("{h} {f}"),
            }
        }
        _ => {
            notes.push(FenNote::CountersDefaulted);
            "0 1".into()
        }
    };

    let rebuilt = format!("{place} {side} {kept} {ep_kept} {counters}");
    let board = Board::from_fen(&rebuilt, false).map_err(|e| FenError(format!("{e:?}")))?;
    Ok(ImportedFen { board, notes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_halfmove_clock_above_100_is_kept_not_refused() {
        let f = import_classical("4k3/8/8/8/8/8/8/4K2R w - - 120 90").unwrap();
        assert_eq!(f.notes, vec![FenNote::HalfmoveClockCapped(120)]);
        assert_eq!(f.board.halfmove_clock(), 100);
    }
    use crate::position::{PositionKey, RuleFamily};

    fn key_of(fen: &str) -> String {
        let imported = import_classical(fen).unwrap();
        PositionKey::new(&imported.board, RuleFamily::Classical).to_string()
    }

    #[test]
    fn standard_start() {
        let imported =
            import_classical("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1").unwrap();
        assert!(imported.notes.is_empty());
    }

    #[test]
    fn incoherent_castling_is_dropped_and_reported() {
        let imported = import_classical("4k3/8/8/8/8/8/8/4K2R w KQkq - 0 1").unwrap();
        assert_eq!(
            imported.notes,
            vec![
                FenNote::CastlingDropped('Q'),
                FenNote::CastlingDropped('k'),
                FenNote::CastlingDropped('q')
            ]
        );
        assert_eq!(
            key_of("4k3/8/8/8/8/8/8/4K2R w KQkq - 0 1"),
            "classical:1 4k3/8/8/8/8/8/8/4K2R w K -"
        );
    }

    #[test]
    fn impossible_en_passant_is_dropped() {
        let imported = import_classical("4k3/8/8/8/8/8/8/4K3 w - e6 0 1").unwrap();
        assert_eq!(imported.notes, vec![FenNote::EnPassantDropped("e6".into())]);
    }

    #[test]
    fn four_fields_accepted_with_note() {
        let imported = import_classical("4k3/8/8/8/8/8/8/4K3 w - -").unwrap();
        assert_eq!(imported.notes, vec![FenNote::CountersDefaulted]);
    }

    #[test]
    fn garbage_is_refused() {
        for fen in [
            "",
            "not a fen",
            "8/8/8 w - - 0 1",
            "9/8/8/8/8/8/8/8 w - - 0 1",
            "4k3/8/8/8/8/8/8/4K3 x - - 0 1",
        ] {
            assert!(import_classical(fen).is_err(), "{fen}");
        }
        // Two white kings: refused by the board validator.
        assert!(import_classical("4k3/8/8/8/8/8/8/3KK3 w - - 0 1").is_err());
    }
}
