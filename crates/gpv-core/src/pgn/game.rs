//! Parsing and replay of one PGN record (CH02–CH07, DQ07).
//!
//! The main line gives the played trajectory: n moves, n+1 position
//! occurrences, ply 0 = initial position (CH05). A RAV written after move
//! mᵢ is an alternative to mᵢ: it starts from position i (CH07). Analysis
//! variations are never played occurrences. On an illegal main-line move
//! the policy decides: reject the record, or keep the legal prefix as a
//! partial trajectory and mark it (DQ07).

use cozy_chess::{Board, Move};

use crate::fen::{self, FenNote};
use crate::pgn::lexer::{Spanned, Token, tokenize};
use crate::position::{PositionKey, RuleFamily};
use crate::san::{SanCorrection, SanError, SanProfile, resolve};

/// What to do with an illegal or unresolvable main-line move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum IllegalMovePolicy {
    /// The record is rejected (quarantined).
    #[default]
    Reject,
    /// The legal prefix is indexed; the rest stays raw; the game is marked
    /// partial (historical corpora).
    KeepPrefix,
}

/// Hard ceiling on main-line plies: the move index (I02) stores plies on
/// 16 bits, and must never omit a move.
pub const PLY_CEILING: usize = 65_535;

/// Parsing options.
#[derive(Clone, Copy, Debug)]
pub struct ParseOptions {
    /// SAN profile.
    pub san: SanProfile,
    /// Policy for illegal main-line moves.
    pub illegal: IllegalMovePolicy,
    /// Maximum RAV nesting depth.
    pub max_rav_depth: usize,
    /// Maximum number of main-line plies (at most [`PLY_CEILING`], whatever
    /// this says: plies are 16-bit in the move index, I02).
    pub max_plies: usize,
    /// Maximum number of tags.
    pub max_tags: usize,
    /// Maximum number of moves in all variations.
    pub max_variation_moves: usize,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            san: SanProfile::Tolerant,
            illegal: IllegalMovePolicy::Reject,
            max_rav_depth: 32,
            max_plies: 4096,
            max_tags: 256,
            max_variation_moves: 65_536,
        }
    }
}

/// Kind of a diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagnosticKind {
    /// A tag line could not be read.
    BadTag,
    /// A tag name appears more than once.
    DuplicateTag(String),
    /// Unexpected bytes skipped in movetext.
    UnexpectedBytes,
    /// A move token written in a non-canonical way, with canonical form.
    NoncanonicalSan {
        /// As written.
        written: String,
        /// Canonical spelling.
        canonical: String,
        /// Kind of correction.
        correction: SanCorrection,
    },
    /// The FEN was corrected on import.
    Fen(FenNote),
    /// `FEN` tag present without `SetUp "1"`.
    FenWithoutSetUp,
    /// Illegal or unresolvable move in a variation; the variation is cut.
    VariationMove(String, SanError),
    /// Null move in a variation (allowed and marked).
    NullMoveInVariation,
    /// Result tag and termination marker disagree.
    ResultMismatch {
        /// Value of the `Result` tag.
        tag: String,
        /// Termination marker in movetext.
        movetext: String,
    },
    /// No termination marker.
    MissingTermination,
    /// Movetext after the termination marker.
    TrailingTokens,
    /// Non-standard spelling of a result (`½-½`).
    NonstandardResult(String),
    /// Main line cut at an illegal move (partial trajectory).
    PartialTrajectory {
        /// Ply of the position from which the move was illegal.
        ply: usize,
        /// The move as written.
        written: String,
        /// Why.
        error: SanError,
    },
}

/// A diagnostic with its offset in the record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Offset in the record bytes.
    pub offset: usize,
    /// What happened.
    pub kind: DiagnosticKind,
}

/// Why a record cannot be published (it goes to quarantine).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejection {
    /// No tag and no move: nothing to publish.
    Empty,
    /// The `Variant` tag names a variant not supported (CH01).
    UnsupportedVariant(String),
    /// `SetUp "1"` without a usable `FEN` tag, or an invalid FEN.
    InvalidSetUp(String),
    /// Illegal main-line move under [`IllegalMovePolicy::Reject`].
    IllegalMove {
        /// Ply of the position from which the move was illegal.
        ply: usize,
        /// The move as written.
        written: String,
        /// Why.
        error: SanError,
    },
    /// Unbalanced parentheses or comment.
    Structure(&'static str),
    /// A configured limit was exceeded.
    Limit(&'static str),
}

impl core::fmt::Display for Rejection {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Empty => f.write_str("empty record"),
            Self::UnsupportedVariant(v) => write!(f, "unsupported variant {v:?}"),
            Self::InvalidSetUp(e) => write!(f, "invalid setup: {e}"),
            Self::IllegalMove {
                ply,
                written,
                error,
            } => write!(f, "ply {ply}: {written}: {error}"),
            Self::Structure(e) => write!(f, "structure: {e}"),
            Self::Limit(e) => write!(f, "limit exceeded: {e}"),
        }
    }
}

/// A tag as read: name, raw value bytes and offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// Name.
    pub name: String,
    /// Value bytes (undecoded).
    pub value: Vec<u8>,
    /// Offset in the record.
    pub offset: usize,
}

/// An analysis variation: an alternative to move `index` of its parent
/// line, starting from the position before that move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variation {
    /// Parent variation, or `None` for the main line.
    pub parent: Option<usize>,
    /// Index, in the parent line, of the move this variation replaces.
    pub replaces: usize,
    /// Absolute ply of the starting position.
    pub start_ply: usize,
    /// Moves (`None` = null move `--`).
    pub moves: Vec<Option<Move>>,
    /// True if cut at an illegal move (see diagnostics).
    pub cut: bool,
}

/// A parsed, replayed game.
#[derive(Clone, Debug)]
pub struct ParsedGame {
    /// Tags in order.
    pub tags: Vec<Tag>,
    /// Initial position (start position or `FEN` tag).
    pub initial: Board,
    /// Main-line moves (the legal prefix if partial).
    pub moves: Vec<Move>,
    /// Main-line position keys: `moves.len() + 1` entries.
    pub positions: Vec<PositionKey>,
    /// True if the main line was cut at an illegal move.
    pub partial: bool,
    /// Analysis variations.
    pub variations: Vec<Variation>,
    /// Termination marker, as written.
    pub termination: Option<String>,
    /// Diagnostics.
    pub diagnostics: Vec<Diagnostic>,
}

impl ParsedGame {
    /// Value of the first tag named `name`, as bytes.
    #[must_use]
    pub fn tag(&self, name: &str) -> Option<&[u8]> {
        self.tags
            .iter()
            .find(|t| t.name == name)
            .map(|t| t.value.as_slice())
    }
}

const STANDARD_VARIANTS: [&str; 4] = ["standard", "chess", "normal", "from position"];

struct Line {
    variation: Option<usize>,
    board: Board,
    before_last: Option<Board>,
    moves_played: usize,
    start_ply: usize,
    dead: bool,
}

/// Parses and replays one record.
///
/// # Errors
/// A [`Rejection`] when the record cannot be published.
pub fn parse_record(record: &[u8], options: &ParseOptions) -> Result<ParsedGame, Rejection> {
    let tokens = tokenize(record);
    let mut diagnostics = Vec::new();
    let mut tags: Vec<Tag> = Vec::new();
    let mut body_start = tokens.len();
    for (index, Spanned { offset, token }) in tokens.iter().enumerate() {
        match token {
            Token::Tag { name, value } => {
                if tags.len() >= options.max_tags {
                    return Err(Rejection::Limit("tags"));
                }
                if tags.iter().any(|t| &t.name == name) {
                    diagnostics.push(Diagnostic {
                        offset: *offset,
                        kind: DiagnosticKind::DuplicateTag(name.clone()),
                    });
                }
                tags.push(Tag {
                    name: name.clone(),
                    value: value.clone(),
                    offset: *offset,
                });
            }
            Token::BadTag => diagnostics.push(Diagnostic {
                offset: *offset,
                kind: DiagnosticKind::BadTag,
            }),
            _ => {
                body_start = index;
                break;
            }
        }
    }
    let body = tokens.get(body_start..).unwrap_or_default();
    if tags.is_empty() && body.is_empty() {
        return Err(Rejection::Empty);
    }
    let tag = |name: &str| {
        tags.iter()
            .find(|t| t.name == name)
            .map(|t| String::from_utf8_lossy(&t.value).into_owned())
    };

    if let Some(variant) = tag("Variant")
        && !STANDARD_VARIANTS.contains(&variant.trim().to_ascii_lowercase().as_str())
    {
        return Err(Rejection::UnsupportedVariant(variant));
    }
    let setup = tag("SetUp").map(|v| v.trim() == "1");
    let initial = match (tag("FEN"), setup) {
        (Some(text), s) => {
            let imported =
                fen::import_classical(&text).map_err(|e| Rejection::InvalidSetUp(e.0))?;
            let offset = tags
                .iter()
                .find(|t| t.name == "FEN")
                .map_or(0, |t| t.offset);
            if s != Some(true) {
                diagnostics.push(Diagnostic {
                    offset,
                    kind: DiagnosticKind::FenWithoutSetUp,
                });
            }
            diagnostics.extend(imported.notes.into_iter().map(|n| Diagnostic {
                offset,
                kind: DiagnosticKind::Fen(n),
            }));
            imported.board
        }
        (None, Some(true)) => {
            return Err(Rejection::InvalidSetUp("SetUp \"1\" without FEN".into()));
        }
        (None, _) => Board::default(),
    };

    let result_tag = tag("Result");
    let family = RuleFamily::Classical;
    let mut game = ParsedGame {
        positions: vec![PositionKey::new(&initial, family)],
        initial: initial.clone(),
        tags,
        moves: Vec::new(),
        partial: false,
        variations: Vec::new(),
        termination: None,
        diagnostics,
    };
    let mut stack: Vec<Line> = vec![Line {
        variation: None,
        board: initial,
        before_last: None,
        moves_played: 0,
        start_ply: 0,
        dead: false,
    }];
    let mut variation_moves = 0usize;

    for Spanned { offset, token } in body {
        let offset = *offset;
        if game.termination.is_some() {
            if !matches!(token, Token::Comment(_)) {
                game.diagnostics.push(Diagnostic {
                    offset,
                    kind: DiagnosticKind::TrailingTokens,
                });
                break;
            }
            continue;
        }
        let depth = stack.len();
        let Some(line) = stack.last_mut() else {
            return Err(Rejection::Structure("unbalanced parentheses"));
        };
        match token {
            Token::Tag { .. } | Token::BadTag => {
                game.diagnostics.push(Diagnostic {
                    offset,
                    kind: DiagnosticKind::BadTag,
                });
            }
            Token::MoveNumber | Token::Nag(_) | Token::Comment(_) => {}
            Token::Unexpected => game.diagnostics.push(Diagnostic {
                offset,
                kind: DiagnosticKind::UnexpectedBytes,
            }),
            Token::UnterminatedComment => return Err(Rejection::Structure("unterminated comment")),
            Token::Result(text) => {
                if depth > 1 {
                    return Err(Rejection::Structure("termination inside a variation"));
                }
                if text == "½-½" {
                    game.diagnostics.push(Diagnostic {
                        offset,
                        kind: DiagnosticKind::NonstandardResult(text.clone()),
                    });
                }
                game.termination = Some(text.clone());
            }
            Token::OpenRav => {
                if depth > options.max_rav_depth {
                    return Err(Rejection::Limit("variation depth"));
                }
                let Some(before) = line.before_last.clone() else {
                    return Err(Rejection::Structure("variation before any move"));
                };
                let replaces = line.moves_played.saturating_sub(1);
                let start_ply = line.start_ply.saturating_add(replaces);
                let parent = line.variation;
                let dead = line.dead;
                game.variations.push(Variation {
                    parent,
                    replaces,
                    start_ply,
                    moves: Vec::new(),
                    cut: false,
                });
                stack.push(Line {
                    variation: Some(game.variations.len().saturating_sub(1)),
                    board: before,
                    before_last: None,
                    moves_played: 0,
                    start_ply,
                    dead,
                });
            }
            Token::CloseRav => {
                if depth <= 1 {
                    return Err(Rejection::Structure("unbalanced parentheses"));
                }
                stack.pop();
            }
            Token::Move(written) => {
                if line.dead {
                    continue;
                }
                match line.variation {
                    None => {
                        if game.moves.len() >= options.max_plies.min(PLY_CEILING) {
                            return Err(Rejection::Limit("plies"));
                        }
                        match resolve(&line.board, written, options.san) {
                            Ok(r) => {
                                if let Some(correction) = r.correction {
                                    game.diagnostics.push(Diagnostic {
                                        offset,
                                        kind: DiagnosticKind::NoncanonicalSan {
                                            written: written.clone(),
                                            canonical: r.canonical,
                                            correction,
                                        },
                                    });
                                }
                                line.before_last = Some(line.board.clone());
                                line.board.play_unchecked(r.mv);
                                line.moves_played = line.moves_played.saturating_add(1);
                                game.moves.push(r.mv);
                                game.positions.push(PositionKey::new(&line.board, family));
                            }
                            Err(error) => {
                                let ply = game.moves.len();
                                match options.illegal {
                                    IllegalMovePolicy::Reject => {
                                        return Err(Rejection::IllegalMove {
                                            ply,
                                            written: written.clone(),
                                            error,
                                        });
                                    }
                                    IllegalMovePolicy::KeepPrefix => {
                                        game.partial = true;
                                        line.dead = true;
                                        game.diagnostics.push(Diagnostic {
                                            offset,
                                            kind: DiagnosticKind::PartialTrajectory {
                                                ply,
                                                written: written.clone(),
                                                error,
                                            },
                                        });
                                    }
                                }
                            }
                        }
                    }
                    Some(index) => {
                        variation_moves = variation_moves.saturating_add(1);
                        if variation_moves > options.max_variation_moves {
                            return Err(Rejection::Limit("variation moves"));
                        }
                        let played = match resolve(&line.board, written, options.san) {
                            Ok(r) => {
                                if let Some(correction) = r.correction {
                                    game.diagnostics.push(Diagnostic {
                                        offset,
                                        kind: DiagnosticKind::NoncanonicalSan {
                                            written: written.clone(),
                                            canonical: r.canonical,
                                            correction,
                                        },
                                    });
                                }
                                let mut next = line.board.clone();
                                next.play_unchecked(r.mv);
                                Some((Some(r.mv), next))
                            }
                            Err(SanError::NullMove) => {
                                game.diagnostics.push(Diagnostic {
                                    offset,
                                    kind: DiagnosticKind::NullMoveInVariation,
                                });
                                line.board.null_move().map(|next| (None, next))
                            }
                            Err(error) => {
                                game.diagnostics.push(Diagnostic {
                                    offset,
                                    kind: DiagnosticKind::VariationMove(written.clone(), error),
                                });
                                None
                            }
                        };
                        let Some(variation) = game.variations.get_mut(index) else {
                            return Err(Rejection::Structure("variation index"));
                        };
                        match played {
                            Some((mv, next)) => {
                                line.before_last = Some(core::mem::replace(&mut line.board, next));
                                line.moves_played = line.moves_played.saturating_add(1);
                                variation.moves.push(mv);
                            }
                            None => {
                                variation.cut = true;
                                line.dead = true;
                            }
                        }
                    }
                }
            }
        }
    }
    if stack.len() > 1 {
        return Err(Rejection::Structure("unclosed variation"));
    }
    match (&game.termination, result_tag) {
        (None, _) => game.diagnostics.push(Diagnostic {
            offset: record.len(),
            kind: DiagnosticKind::MissingTermination,
        }),
        (Some(t), Some(r)) if t != &r && !(t == "½-½" && r == "1/2-1/2") => {
            game.diagnostics.push(Diagnostic {
                offset: 0,
                kind: DiagnosticKind::ResultMismatch {
                    tag: r,
                    movetext: t.clone(),
                },
            });
        }
        _ => {}
    }
    Ok(game)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<ParsedGame, Rejection> {
        parse_record(text.as_bytes(), &ParseOptions::default())
    }

    #[test]
    fn mainline_and_occurrences() {
        let g = parse("[Event \"x\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 *\n").unwrap();
        assert_eq!(g.moves.len(), 3);
        assert_eq!(g.positions.len(), 4);
        assert!(g.diagnostics.is_empty(), "{:?}", g.diagnostics);
    }

    #[test]
    fn rav_is_alternative_to_previous_move() {
        // (1... c5) replaces 1... e5: starts from the position after 1. e4.
        let g = parse("1. e4 e5 (1... c5 2. Nf3 (2. c3)) 2. Nf3 *").unwrap();
        assert_eq!(g.variations.len(), 2);
        assert_eq!(g.variations[0].start_ply, 1);
        assert_eq!(g.variations[0].replaces, 1);
        assert_eq!(g.variations[0].moves.len(), 2);
        // (2. c3) replaces 2. Nf3 inside the variation: starts at ply 2.
        assert_eq!(g.variations[1].parent, Some(0));
        assert_eq!(g.variations[1].start_ply, 2);
        assert_eq!(g.moves.len(), 3);
    }

    #[test]
    fn illegal_move_policies() {
        let text = "1. e4 e5 2. Ke3 Nc6 *";
        assert!(matches!(
            parse(text),
            Err(Rejection::IllegalMove { ply: 2, .. })
        ));
        let opts = ParseOptions {
            illegal: IllegalMovePolicy::KeepPrefix,
            ..ParseOptions::default()
        };
        let g = parse_record(text.as_bytes(), &opts).unwrap();
        assert!(g.partial);
        assert_eq!(g.moves.len(), 2);
        assert_eq!(g.positions.len(), 3);
        assert_eq!(g.termination.as_deref(), Some("*"));
    }

    #[test]
    fn variation_errors_do_not_reject() {
        let g = parse("1. e4 (1. Ke2) (1. d4 -- 2. c4) e5 *").unwrap();
        assert!(g.variations[0].cut);
        assert!(!g.variations[1].cut);
        assert_eq!(
            g.variations[1].moves,
            vec![g.variations[1].moves[0], None, g.variations[1].moves[2]]
        );
        assert!(matches!(
            parse("1. e4 -- *"),
            Err(Rejection::IllegalMove {
                error: SanError::NullMove,
                ..
            })
        ));
    }

    #[test]
    fn structure_errors() {
        assert_eq!(
            parse("1. e4 (1. d4 *").unwrap_err(),
            Rejection::Structure("termination inside a variation")
        );
        assert_eq!(
            parse("1. e4 (1. d4").unwrap_err(),
            Rejection::Structure("unclosed variation")
        );
        assert_eq!(
            parse("1. e4 ) *").unwrap_err(),
            Rejection::Structure("unbalanced parentheses")
        );
        assert_eq!(
            parse("(1. e4) *").unwrap_err(),
            Rejection::Structure("variation before any move")
        );
        assert_eq!(
            parse("1. e4 {x").unwrap_err(),
            Rejection::Structure("unterminated comment")
        );
        assert_eq!(parse("").unwrap_err(), Rejection::Empty);
    }

    #[test]
    fn setup_and_variants() {
        let g =
            parse("[SetUp \"1\"]\n[FEN \"4k3/8/8/8/8/8/8/4K2R w KQ - 0 1\"]\n\n1. O-O *").unwrap();
        assert!(
            g.diagnostics
                .iter()
                .any(|d| d.kind == DiagnosticKind::Fen(FenNote::CastlingDropped('Q')))
        );
        assert!(matches!(
            parse("[SetUp \"1\"]\n\n1. e4 *"),
            Err(Rejection::InvalidSetUp(_))
        ));
        assert!(matches!(
            parse("[Variant \"Atomic\"]\n\n1. e4 *"),
            Err(Rejection::UnsupportedVariant(_))
        ));
        assert!(matches!(
            parse("[Variant \"Chess960\"]\n\n1. e4 *"),
            Err(Rejection::UnsupportedVariant(_))
        ));
        assert!(parse("[Variant \"Standard\"]\n\n1. e4 *").is_ok());
        let g = parse("[FEN \"4k3/8/8/8/8/8/8/4K3 w - - 0 1\"]\n\n1. Kd2 *").unwrap();
        assert!(
            g.diagnostics
                .iter()
                .any(|d| d.kind == DiagnosticKind::FenWithoutSetUp)
        );
    }

    #[test]
    fn result_checks() {
        let g = parse("[Result \"1-0\"]\n\n1. e4 0-1").unwrap();
        assert!(
            g.diagnostics
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::ResultMismatch { .. }))
        );
        let g = parse("1. e4").unwrap();
        assert!(
            g.diagnostics
                .iter()
                .any(|d| d.kind == DiagnosticKind::MissingTermination)
        );
        let g = parse("1. e4 * e5").unwrap();
        assert!(
            g.diagnostics
                .iter()
                .any(|d| d.kind == DiagnosticKind::TrailingTokens)
        );
    }
}
