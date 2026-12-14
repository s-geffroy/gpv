//! Named things of VQL (S3.4, topo §3.2): opening names (Q08) and pawn
//! structures (Q11). A name is never a hidden heuristic: it stands for an
//! exact definition, taken from a versioned library compiled into the
//! binary, and `explain` shows the version.
//!
//! - **Openings**: `lichess-org/chess-openings` (CC0-1.0), pinned commit
//!   (`data/openings/SOURCE.md`). Each line gives an ECO code, a name and
//!   a move sequence from the initial position; the position it reaches
//!   bears the name. A game's *classification* is the last position of
//!   its main line that bears a name, as on the Lichess explorer.
//! - **Pawn structures**: GP-V's own definitions, written in the pattern
//!   language on pawns only, from the point of view of the side that has
//!   the structure, as white. `for black` swaps colours and mirrors ranks.

use std::collections::HashMap;
use std::sync::OnceLock;

use cozy_chess::Board;

use super::exec::san_tokens;
use super::{Expr, PatternItem, Pred, Side, VqlError};
use crate::position::{PositionKey, RuleFamily};
use crate::san::{SanProfile, resolve};

/// Version of the opening names: source and pinned commit.
pub const OPENINGS_SOURCE: &str =
    "lichess-org/chess-openings@48a8c0e733facfdc9a3723fe882e51ec28014074 (CC0-1.0)";

/// Version of GP-V's pawn structure library.
pub const STRUCTURES_VERSION: &str = "gpv-structures 1";

const TSV: [&str; 5] = [
    include_str!("../../data/openings/a.tsv"),
    include_str!("../../data/openings/b.tsv"),
    include_str!("../../data/openings/c.tsv"),
    include_str!("../../data/openings/d.tsv"),
    include_str!("../../data/openings/e.tsv"),
];

/// A named opening position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opening {
    /// ECO code (`B90`).
    pub eco: String,
    /// Name (`Sicilian Defense: Najdorf Variation`).
    pub name: String,
    /// Moves from the initial position, as written in the source.
    pub pgn: String,
    /// Exact key of the position reached (CH02).
    pub key: PositionKey,
}

/// The opening names, indexed by position.
#[derive(Debug, Default)]
pub struct Openings {
    /// Lines, in source order.
    pub entries: Vec<Opening>,
    /// Position → the line naming it. When the source names one position
    /// twice (a transposition between two lines), the first line in
    /// source order wins; `shadowed` counts the others.
    pub by_key: HashMap<PositionKey, usize>,
    /// Lines whose position was already named by an earlier line.
    pub shadowed: usize,
    /// Lines that could not be replayed (expected: none).
    pub invalid: Vec<String>,
}

impl Openings {
    fn load() -> Self {
        let mut out = Self::default();
        for file in TSV {
            for line in file.lines().skip(1) {
                let mut cols = line.split('\t');
                let (Some(eco), Some(name), Some(pgn)) = (cols.next(), cols.next(), cols.next())
                else {
                    if !line.trim().is_empty() {
                        out.invalid.push(line.to_string());
                    }
                    continue;
                };
                let mut board = Board::default();
                let mut ok = true;
                for tok in san_tokens(pgn) {
                    match resolve(&board, &tok, SanProfile::Strict) {
                        Ok(r) => board.play_unchecked(r.mv),
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    out.invalid.push(line.to_string());
                    continue;
                }
                let key = PositionKey::new(&board, RuleFamily::Classical);
                let index = out.entries.len();
                out.entries.push(Opening {
                    eco: eco.to_string(),
                    name: name.to_string(),
                    pgn: pgn.to_string(),
                    key,
                });
                match out.by_key.entry(key) {
                    std::collections::hash_map::Entry::Occupied(_) => {
                        out.shadowed = out.shadowed.saturating_add(1);
                    }
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert(index);
                    }
                }
            }
        }
        out
    }

    /// The opening line naming this position, if any.
    #[must_use]
    pub fn name_of(&self, key: &PositionKey) -> Option<&Opening> {
        self.by_key.get(key).and_then(|i| self.entries.get(*i))
    }
}

/// The opening names (loaded once).
#[must_use]
pub fn openings() -> &'static Openings {
    static CELL: OnceLock<Openings> = OnceLock::new();
    CELL.get_or_init(Openings::load)
}

/// GP-V pawn structures: name, aliases, definition (pattern on pawns, from
/// the point of view of the side that has the structure, as white), and
/// what the definition deliberately leaves free.
pub const STRUCTURES: &[(&str, &[&str], &str)] = &[
    (
        "isolated queen pawn",
        &["IQP", "isolani"],
        "white P on d4; no white P on file c; no white P on file e",
    ),
    (
        "Carlsbad",
        &[],
        "white P on d4; white P on e3; no white P on file c; \
         black P on c6; black P on d5; no black P on file e",
    ),
    (
        "hanging pawns",
        &[],
        "white P on c4; white P on d4; no white P on file b; no white P on file e; \
         no black P on file c; no black P on file d",
    ),
    (
        "Maroczy bind",
        &["Maroczy"],
        "white P on c4; white P on e4; no white P on file d; \
         black P on {d6, d7}; no black P on file c",
    ),
    (
        "hedgehog",
        &[],
        "white P on a3; white P on b3; white P on d3; white P on e3; no white P on file c; \
         black P on c5; black P on e5; no black P on file d",
    ),
    (
        "Scheveningen",
        &["small centre", "small center"],
        "white P on d3; white P on e3; no white P on file c; \
         black P on e5; no black P on file d",
    ),
    (
        "Stonewall",
        &[],
        "white P on c3; white P on d4; white P on e3; white P on f4",
    ),
    (
        "French chain",
        &[],
        "white P on d4; white P on e5; black P on d5; black P on e6",
    ),
    (
        "King's Indian chain",
        &["KID chain"],
        "white P on d5; white P on e4; black P on d6; black P on e5",
    ),
];

/// Pattern items of a named structure, for `side` (`Either`: both
/// alternatives, white first).
///
/// # Errors
/// Unknown name.
pub fn structure(name: &str, side: Side) -> Result<Vec<Vec<PatternItem>>, VqlError> {
    let wanted = name.trim().to_lowercase();
    let Some((_, _, body)) = STRUCTURES.iter().find(|(n, aliases, _)| {
        n.to_lowercase() == wanted || aliases.iter().any(|a| a.to_lowercase() == wanted)
    }) else {
        let known: Vec<&str> = STRUCTURES.iter().map(|(n, _, _)| *n).collect();
        return Err(VqlError::Invalid(format!(
            "unknown structure {name:?}; known: {}",
            known.join(", ")
        )));
    };
    let q = super::parse::parse(&format!("games where reaches pattern {{ {body} }}"))?;
    let Some(Expr::Pred(Pred::Pattern { items })) = q.filter else {
        return Err(VqlError::Invalid(format!(
            "structure {name:?}: bad definition"
        )));
    };
    Ok(match side {
        Side::White => vec![items],
        Side::Black => vec![mirror(&items)],
        Side::Either => vec![items.clone(), mirror(&items)],
    })
}

fn flip(side: Side) -> Side {
    match side {
        Side::White => Side::Black,
        Side::Black => Side::White,
        Side::Either => Side::Either,
    }
}

fn mirror_square(s: &str) -> String {
    let mut c = s.chars();
    match (c.next(), c.next().and_then(|r| r.to_digit(10))) {
        (Some(f), Some(r)) if (1..=8).contains(&r) => format!("{f}{}", 9_u32.saturating_sub(r)),
        _ => s.to_string(),
    }
}

/// The same pattern with colours swapped and ranks mirrored (pieces only;
/// structures use no side to move, castling or en passant).
#[must_use]
pub fn mirror(items: &[PatternItem]) -> Vec<PatternItem> {
    let sq = |v: &[String]| v.iter().map(|s| mirror_square(s)).collect::<Vec<_>>();
    items
        .iter()
        .map(|it| match it {
            PatternItem::Piece {
                color,
                piece,
                squares,
            } => PatternItem::Piece {
                color: flip(*color),
                piece: *piece,
                squares: sq(squares),
            },
            PatternItem::No {
                color,
                piece,
                squares,
            } => PatternItem::No {
                color: flip(*color),
                piece: *piece,
                squares: sq(squares),
            },
            PatternItem::Empty { squares } => PatternItem::Empty {
                squares: sq(squares),
            },
            PatternItem::Count {
                color,
                piece,
                cmp,
                value,
            } => PatternItem::Count {
                color: flip(*color),
                piece: *piece,
                cmp: *cmp,
                value: *value,
            },
            PatternItem::ToMove { color } => PatternItem::ToMove {
                color: flip(*color),
            },
            other => other.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_opening_line_replays() {
        let o = openings();
        assert!(o.invalid.is_empty(), "{:?}", o.invalid);
        assert!(o.entries.len() > 3000);
        let najdorf = o
            .entries
            .iter()
            .find(|e| e.name == "Sicilian Defense: Najdorf Variation")
            .unwrap();
        assert_eq!(najdorf.eco, "B90");
        assert_eq!(o.name_of(&najdorf.key).unwrap().eco, "B90");
    }

    #[test]
    fn every_structure_parses_and_mirrors() {
        for (name, aliases, _) in STRUCTURES {
            let both = structure(name, Side::Either).unwrap();
            assert_eq!(both.len(), 2);
            assert_eq!(mirror(&both[1]), both[0], "{name}");
            for a in *aliases {
                assert_eq!(structure(a, Side::White).unwrap()[0], both[0]);
            }
        }
        assert!(structure("no such thing", Side::White).is_err());
    }
}
