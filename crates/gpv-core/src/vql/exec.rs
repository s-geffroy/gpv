//! Execution of GP-V-IR on a base (QL02–QL06, FIN12–FIN14).
//!
//! Two strategies, which must give the same rows (QL08):
//! - **reference interpreter**: every active version of the pinned
//!   generation is examined and the whole filter evaluated exactly; no
//!   index is used (option `reference`);
//! - **planned**: when the top-level conjunction holds a `position` or a
//!   `line`, the candidates come from I01 (the anchor with the fewest
//!   occurrences); the whole filter is then evaluated exactly on each
//!   candidate. Otherwise the plan is the scan.
//!
//! `explain` runs the plan and returns it with its estimates (postings
//! read) and its measures (candidates, versions examined, trajectories
//! replayed, rows matched), without rows.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use cozy_chess::{Board, Color, Move, Piece, Square};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use super::plan::Planner;
use super::{
    CastlingOp, ClassField, Cmp, DateMode, Domain, Expr, Field, GroupBy, IR_VERSION, Order,
    PatternItem, Pred, Query, Scope, Side, TextOp, Verify, VqlError,
};
use crate::catalog::{GameId, VersionId};
use crate::date::{PgnDate, Truth};
use crate::meta::{GameMeta, GameResult, normalize_name};
use crate::position::{PositionKey, RuleFamily};
use crate::san::{SanProfile, resolve};
use crate::store::aggregate::{Cell, Elo, GROUPINGS, Grouping};
use crate::store::index::{Fact, IX_FACT};

#[path = "colscan.rs"]
mod colscan;
use crate::store::{Base, StoredTrajectory, StoredVersion};

/// Default page size (FIN12).
pub const DEFAULT_LIMIT: u32 = 100;
/// Largest page size (FIN12).
pub const MAX_LIMIT: u32 = 500;
/// Longest continuation, in half-moves.
pub const MAX_CONTINUATION: u16 = 40;
/// Longest path of the `paths` domain, in half-moves.
pub const MAX_WITHIN: u16 = 40;

/// Budget of a query (QL05, QL06).
#[derive(Clone, Copy, Debug, Default)]
pub struct Budget {
    /// Most versions examined; `None`: unbounded.
    pub max_versions: Option<u64>,
    /// When exhausted, return what was found, declared incomplete,
    /// instead of an error.
    pub partial: bool,
}

/// Execution options.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Budget.
    pub budget: Budget,
    /// Use the reference interpreter (no index).
    pub reference: bool,
    /// Also answer the whole query with the reference interpreter and
    /// compare (S3.7b, `certify`): rows and unknown count must agree. The
    /// same as `verify: Verify::Full`.
    pub certify: bool,
    /// How the answer is checked against the records (K22); a query's
    /// `verify` clause overrides it.
    pub verify: Verify,
    /// Seed of the sample of excluded versions; `None`: drawn anew.
    pub seed: Option<u64>,
    /// List the unknown versions (at most [`MAX_LIMIT`]).
    pub list_unknown: bool,
    /// Set by another thread to stop the query (S3.8): it is checked
    /// before each version examined, and the query then fails with
    /// [`VqlError::Cancelled`], publishing nothing.
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Tests only: how a count on the facts reads them (`Some(true)`: one
    /// pass over the table, `Some(false)`: one lookup per candidate);
    /// `None`: chosen from the indexes' estimate.
    #[doc(hidden)]
    pub fact_pass: Option<bool>,
    /// Tests only: `Some(true)` decides on the column tables whenever the
    /// filter allows it, `Some(false)` never; `None`: chosen from the
    /// indexes' estimate (K20).
    #[doc(hidden)]
    pub columns: Option<bool>,
}

impl Options {
    /// The level applied: `certify` is `full`.
    #[must_use]
    pub fn verification(&self) -> Verify {
        if self.certify {
            Verify::Full
        } else {
            self.verify
        }
    }

    fn full(&self) -> bool {
        self.verification() == Verify::Full
    }

    /// Versions of each kind replayed on their record.
    fn sample_size(&self) -> u64 {
        if self.verification() == Verify::None {
            0
        } else {
            SAMPLE
        }
    }

    /// These options, with the query's `verify` clause if it has one.
    fn for_query(&self, q: &Query) -> Self {
        let mut o = self.clone();
        if let Some(v) = q.verify {
            o.verify = v;
            o.certify = false;
        }
        o
    }

    fn check_cancel(&self) -> Result<(), VqlError> {
        if self
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
        {
            Err(VqlError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Versions excluded by the indexes and re-evaluated without them, on
/// every query (S3.7b).
pub const SAMPLE: u64 = 32;

/// What an answer proves (S3.7b): « nothing found » is certain only when
/// every version of the domain was either examined or excluded by an
/// index, no version is unknown, and the checks agree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Certificate {
    /// Active versions of the domain.
    pub domain: u64,
    /// Versions examined exactly, or to be examined by the next pages
    /// (all of them without an index).
    pub candidates: u64,
    /// Versions excluded by the indexes, proven not to match:
    /// `domain = candidates + excluded`.
    pub excluded: u64,
    /// Indexes that excluded them.
    pub excluded_by: Vec<&'static str>,
    /// Versions where the filter is **unknown** (no row true, at least
    /// one unknown: missing data, cut game, unattributed mention), over
    /// the whole domain; `None` when not counted (`unknown_how` says
    /// why).
    pub unknown: Option<u64>,
    /// How `unknown` was counted.
    pub unknown_how: String,
    /// The unknown versions, if asked for (`list_unknown`), in order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown_versions: Option<Vec<u64>>,
    /// Excluded versions re-evaluated without index: none matched (else
    /// the query fails with `Integrity`).
    pub sample: SampleCheck,
    /// What no query looks at, or this one does not.
    pub not_searched: NotSearched,
    /// The whole query has no row (`true`), has rows (`false`); `None`
    /// when this page does not tell (a cursor skipped the start, or the
    /// page stopped early).
    pub empty: Option<bool>,
    /// `certify`: the reference interpreter gave the same answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certified: Option<bool>,
    /// The check applied (K22): `none` (no version replayed), `sample`
    /// (a random sample replayed on the records), `full` (the whole query
    /// again by the reference interpreter).
    pub verification: &'static str,
    /// Plain reading of the above.
    pub verdict: String,
    /// The same, as one word for programs (K14): `certain` (the answer,
    /// an empty one included, holds for every version of the domain: no
    /// version is unknown), `uncertain` (some versions lack the data to
    /// decide: `unknown` of them could match), `not_counted` (the unknown
    /// versions were not counted: `certify` counts them), `partial` (this
    /// page alone does not settle the query).
    pub certainty: &'static str,
}

/// The sample of excluded versions (S3.7b).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SampleCheck {
    /// Versions re-evaluated.
    pub checked: u64,
    /// Versions decided by the exact indexes without replay (K01),
    /// replayed here: each gave the same rows.
    pub confirmed: u64,
    /// Seed (`--seed` replays the same sample on the same generation).
    pub seed: u64,
}

/// What is outside the domain of a query (S3.7b).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NotSearched {
    /// Versions made inactive by curation (corrected games).
    pub inactive_versions: u64,
    /// Records rejected at import.
    pub rejected_records: u64,
    /// Records read but not published.
    pub not_published_records: u64,
    /// Records purged.
    pub purged_records: u64,
    /// Analysis variations: `searched` or `not searched (in game)`.
    pub variations: &'static str,
    /// Comments and annotations: never searched by VQL 0.1.
    pub comments: &'static str,
}

/// A result row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// Game.
    pub game: u64,
    /// Version (the active one).
    pub version: u64,
    /// Ply, for occurrences and moves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ply: Option<u16>,
    /// Move played at that ply (canonical SAN), for moves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub san: Option<String>,
    /// Continuation from that ply (canonical SAN), if asked for (G05).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<Vec<String>>,
    /// `game` or `variation`, when the query looks in variations (G10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Where the analysis line is, for a variation row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variation: Option<VarLoc>,
    /// `White` tag as written.
    pub white: String,
    /// `Black` tag as written.
    pub black: String,
    /// `Date` tag as written.
    pub date: String,
    /// Result: `Result` tag, else the termination marker.
    pub result: String,
    /// `Event` tag as written.
    pub event: String,
}

/// Location of an analysis line in its record (G10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VarLoc {
    /// Rank of the variation in the record, from 1, in reading order.
    pub rank: u16,
    /// Ranks from the outermost variation to this one.
    pub path: Vec<u16>,
    /// Absolute ply of the position the variation starts from (the
    /// position before the move it replaces).
    pub start_ply: u16,
}

/// A distinct path between two positions (domain `paths`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRow {
    /// Moves (canonical SAN).
    pub san: Vec<String>,
    /// Occurrences: (version, ply) where the path starts.
    pub occurrences: u64,
    /// Distinct games.
    pub games: u64,
}

pub use super::plan::Anchor;

/// The plan of a query, with estimates and measures (QL02).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Plan {
    /// IR version.
    pub ir: String,
    /// `index I01` or `scan`.
    pub strategy: String,
    /// Why this strategy.
    pub reason: String,
    /// Anchors considered (estimates).
    pub anchors: Vec<Anchor>,
    /// Predicates evaluated exactly on every candidate.
    pub verified: Vec<String>,
    /// Candidate versions (measure).
    pub candidates: u64,
    /// Versions examined (measure).
    pub examined: u64,
    /// Trajectories replayed (measure).
    pub replayed: u64,
    /// Rows matched over the whole domain (measure).
    pub matched: u64,
    /// Versions of the libraries of names the query uses (openings,
    /// structures), so that a name is never a hidden heuristic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
}

/// Library versions used by a filter, if it names anything.
fn library_of(q: &Query) -> Option<String> {
    let text = q
        .filter
        .as_ref()
        .and_then(|f| serde_json::to_string(f).ok())
        .unwrap_or_default();
    let mut parts = Vec::new();
    if text.contains("\"opening\":{") || text.contains("\"classification\":{") {
        parts.push(super::library::OPENINGS_SOURCE);
    }
    if text.contains("\"structure\":{") {
        parts.push(super::library::STRUCTURES_VERSION);
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// A response (FIN12).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Page {
    /// Database identifier (hex).
    pub base: String,
    /// Pinned generation.
    pub generation: u64,
    /// Domain of versions.
    pub scope: &'static str,
    /// Row kind.
    pub domain: Domain,
    /// Order.
    pub order: Order,
    /// Rows of this page (empty for `count` and `explain`).
    pub rows: Vec<Row>,
    /// Exact number of rows, for `count`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// Exact number of distinct games among them, for `count` (QL03,
    /// G05: occurrences and games are counted apart).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub games: Option<u64>,
    /// Paths of this page (domain `paths`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathRow>,
    /// Domain `paths`: at least two distinct paths join the positions
    /// (a transposition, G06), over the whole result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transposition: Option<bool>,
    /// Cursor of the next page, if any.
    pub next: Option<String>,
    /// `complete`: every version of the domain was examined; otherwise
    /// `incomplete` (budget exhausted, partial result requested).
    pub completeness: &'static str,
    /// What was covered, when incomplete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<String>,
    /// Plan, for `explain`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// What the answer proves (S3.7b); not for the `paths` domain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate: Option<Certificate>,
    /// `count … by KEY` (K16): the largest groups first, at most `limit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<Group>>,
    /// Number of groups before `limit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups_total: Option<u64>,
}

/// One value of a grouped count (K16).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Group {
    /// The value (`?` where it is unknown).
    pub key: String,
    /// Rows with that value.
    pub count: u64,
    /// Distinct games among them.
    pub games: u64,
}

// ---- compiled predicates ----

enum CPred {
    Name {
        side: Side,
        op: TextOp,
        value: String,
    },
    Result(GameResult),
    Date {
        mode: DateMode,
        start: i64,
        end: i64,
    },
    Tag {
        name: String,
        op: TextOp,
        value: String,
    },
    Elo {
        white: bool,
        cmp: Cmp,
        value: u16,
    },
    Plies {
        cmp: Cmp,
        value: u32,
    },
    Position(PositionKey),
    Line {
        moves: Vec<Move>,
    },
    /// Groups of consecutive moves, played in this order.
    Contains(Vec<Vec<String>>),
    Move(String),
    Repetition(u8),
    Pattern(Vec<CItem>),
    /// Alternatives (a structure for either side).
    Structure(Vec<Vec<CItem>>),
    Material([u8; 12]),
    Opening(std::collections::HashSet<PositionKey>),
    Classification(ClassTest),
    Unknown(Field),
    Player {
        side: Side,
        players: BTreeSet<crate::curation::PlayerId>,
    },
    /// Sources whose origin matches (Q29).
    Source(BTreeSet<crate::catalog::SourceId>),
    SharesMoves,
    Linked,
}

enum CItem {
    Piece {
        color: Color,
        piece: Piece,
        squares: Vec<Square>,
    },
    Empty(Vec<Square>),
    No {
        color: Color,
        piece: Piece,
        squares: Vec<Square>,
    },
    Count {
        color: Color,
        piece: Piece,
        cmp: Cmp,
        value: u32,
    },
    ToMove(Color),
    /// Rights `KQkq` constrained: (mask, op).
    Castling(CastlingOp, [bool; 4]),
    EnPassant(Option<Square>),
}

/// What a classification predicate compares.
enum ClassTest {
    Name(TextOp, String),
    Eco(TextOp, String, Option<String>),
}

impl ClassTest {
    fn holds(&self, o: &super::library::Opening) -> bool {
        match self {
            Self::Name(TextOp::Exact, v) => normalize_name(&o.name) == *v,
            Self::Name(TextOp::Fuzzy, v) => fold(&o.name).contains(v.as_str()),
            Self::Eco(_, low, Some(high)) => {
                o.eco.as_str() >= low.as_str() && o.eco.as_str() <= high.as_str()
            }
            Self::Eco(TextOp::Exact, v, None) => o.eco == *v,
            Self::Eco(TextOp::Fuzzy, v, None) => o.eco.starts_with(v.as_str()),
        }
    }
}

fn color_of(side: Side, what: &str) -> Result<Color, VqlError> {
    match side {
        Side::White => Ok(Color::White),
        Side::Black => Ok(Color::Black),
        Side::Either => Err(VqlError::Invalid(format!("{what}: which colour?"))),
    }
}

fn squares_of(v: &[String]) -> Result<Vec<Square>, VqlError> {
    v.iter().map(|s| square(s)).collect()
}

/// Compiles pattern items (FIN06).
fn compile_items(items: &[PatternItem]) -> Result<Vec<CItem>, VqlError> {
    let piece = |c: char| piece_of(c).ok_or_else(|| VqlError::Invalid(format!("piece {c}")));
    let mut out = Vec::new();
    let mut seen_move = false;
    let mut seen_ep = false;
    for it in items {
        out.push(match it {
            PatternItem::Piece {
                color,
                piece: p,
                squares,
            } => CItem::Piece {
                color: color_of(*color, "pattern")?,
                piece: piece(*p)?,
                squares: squares_of(squares)?,
            },
            PatternItem::Empty { squares } => CItem::Empty(squares_of(squares)?),
            PatternItem::No {
                color,
                piece: p,
                squares,
            } => CItem::No {
                color: color_of(*color, "pattern")?,
                piece: piece(*p)?,
                squares: squares_of(squares)?,
            },
            PatternItem::Count {
                color,
                piece: p,
                cmp,
                value,
            } => CItem::Count {
                color: color_of(*color, "count")?,
                piece: piece(*p)?,
                cmp: *cmp,
                value: u32::from(*value),
            },
            PatternItem::ToMove { color } => {
                if std::mem::replace(&mut seen_move, true) {
                    return Err(VqlError::Invalid(
                        "pattern: side to move given twice".into(),
                    ));
                }
                CItem::ToMove(color_of(*color, "to move")?)
            }
            PatternItem::Castling { op, rights } => {
                let mut mask = [false; 4];
                if rights.trim() != "-" {
                    for c in rights.chars().filter(|c| !c.is_whitespace()) {
                        let i = "KQkq".find(c).ok_or_else(|| {
                            VqlError::Invalid(format!("castling: {c:?} (KQkq or -)"))
                        })?;
                        if let Some(x) = mask.get_mut(i) {
                            *x = true;
                        }
                    }
                }
                if *op != CastlingOp::Exact && !mask.contains(&true) {
                    return Err(VqlError::Invalid(
                        "castling has/lacks: at least one right".into(),
                    ));
                }
                CItem::Castling(*op, mask)
            }
            PatternItem::EnPassant { square: sq } => {
                if std::mem::replace(&mut seen_ep, true) {
                    return Err(VqlError::Invalid("pattern: en passant given twice".into()));
                }
                let target = sq.as_deref().map(square).transpose()?;
                if let Some(t) = target
                    && !matches!(t.rank(), cozy_chess::Rank::Third | cozy_chess::Rank::Sixth)
                {
                    return Err(VqlError::Invalid(format!(
                        "ep on {t}: an en passant square is on rank 3 or 6"
                    )));
                }
                CItem::EnPassant(target)
            }
        });
    }
    if out.is_empty() {
        return Err(VqlError::Invalid("empty pattern".into()));
    }
    Ok(out)
}

/// Positions named `name` in the opening library (`=` exact after
/// normalisation, `~` folded substring), whichever line names them.
pub(super) fn opening_keys(op: TextOp, name: &str) -> std::collections::HashSet<PositionKey> {
    let (exact, folded) = (normalize_name(name), fold(name));
    super::library::openings()
        .entries
        .iter()
        .filter(|e| match op {
            TextOp::Exact => normalize_name(&e.name) == exact,
            TextOp::Fuzzy => fold(&e.name).contains(folded.as_str()),
        })
        .map(|e| e.key)
        .collect()
}

/// Positions that make `p` true somewhere (`reaches opening`,
/// `classification`): its I01 anchors. `None` for other predicates.
pub(super) fn named_keys(
    p: &Pred,
) -> Result<Option<std::collections::HashSet<PositionKey>>, VqlError> {
    if !matches!(p, Pred::Opening { .. } | Pred::Classification { .. }) {
        return Ok(None);
    }
    Ok(match compile_pred(p)? {
        CPred::Opening(keys) => Some(keys),
        CPred::Classification(test) => Some(
            super::library::openings()
                .by_key
                .iter()
                .filter(|(_, i)| {
                    super::library::openings()
                        .entries
                        .get(**i)
                        .is_some_and(|o| test.holds(o))
                })
                .map(|(k, _)| *k)
                .collect(),
        ),
        _ => None,
    })
}

fn castling_rights(b: &Board) -> [bool; 4] {
    let w = b.castle_rights(Color::White);
    let k = b.castle_rights(Color::Black);
    [
        w.short.is_some(),
        w.long.is_some(),
        k.short.is_some(),
        k.long.is_some(),
    ]
}

/// Does `b` satisfy every item?
fn pattern_holds(b: &Board, items: &[CItem]) -> bool {
    items.iter().all(|it| match it {
        CItem::Piece {
            color,
            piece,
            squares,
        } => squares
            .iter()
            .any(|s| b.color_on(*s) == Some(*color) && b.piece_on(*s) == Some(*piece)),
        CItem::Empty(squares) => squares.iter().all(|s| b.piece_on(*s).is_none()),
        CItem::No {
            color,
            piece,
            squares,
        } => !squares
            .iter()
            .any(|s| b.color_on(*s) == Some(*color) && b.piece_on(*s) == Some(*piece)),
        CItem::Count {
            color,
            piece,
            cmp,
            value,
        } => cmp.holds((b.colors(*color) & b.pieces(*piece)).len(), *value),
        CItem::ToMove(c) => b.side_to_move() == *c,
        CItem::Castling(op, mask) => {
            let have = castling_rights(b);
            match op {
                CastlingOp::Exact => have == *mask,
                CastlingOp::Has => mask.iter().zip(have).all(|(m, h)| !m || h),
                CastlingOp::Lacks => mask.iter().zip(have).all(|(m, h)| !(*m && h)),
            }
        }
        CItem::EnPassant(target) => {
            let legal = crate::position::has_legal_en_passant(b);
            match target {
                None => !legal,
                Some(t) => {
                    legal
                        && b.en_passant() == Some(t.file())
                        && (b.side_to_move() == Color::White)
                            == (t.rank() == cozy_chess::Rank::Sixth)
                }
            }
        }
    })
}

enum CExpr {
    And(Vec<CExpr>),
    Or(Vec<CExpr>),
    Not(Box<CExpr>),
    P(CPred),
}

pub(super) fn fold(s: &str) -> String {
    s.nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn date_bounds(text: &str, first: bool) -> Result<i64, VqlError> {
    // A bound may give a year or a month: `2016` is `2016.??.??`.
    let mut full = text.to_string();
    for _ in text.split('.').count()..3 {
        full.push_str(".??");
    }
    let d = PgnDate::parse(&full);
    if d.invalid.is_some() || d.year.is_none() {
        return Err(VqlError::Invalid(format!("not a date: {text:?}")));
    }
    d.interval()
        .map(|(a, b)| if first { a } else { b })
        .ok_or_else(|| VqlError::Invalid(format!("not a date: {text:?}")))
}

/// Moves of a SAN line from the standard position.
pub(super) fn line_moves(san: &str) -> Result<(Vec<Move>, Board), VqlError> {
    let mut board = Board::default();
    let mut moves = Vec::new();
    for tok in san_tokens(san) {
        let r = resolve(&board, &tok, SanProfile::Tolerant)
            .map_err(|e| VqlError::Invalid(format!("line: {tok}: {e}")))?;
        board.play_unchecked(r.mv);
        moves.push(r.mv);
    }
    if moves.is_empty() {
        return Err(VqlError::Invalid("empty line".into()));
    }
    Ok((moves, board))
}

/// Move tokens of a SAN text: move numbers dropped.
pub(super) fn san_tokens(san: &str) -> Vec<String> {
    san.split_whitespace()
        .map(|t| t.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.'))
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

fn piece_of(c: char) -> Option<Piece> {
    Some(match c.to_ascii_uppercase() {
        'K' => Piece::King,
        'Q' => Piece::Queen,
        'R' => Piece::Rook,
        'B' => Piece::Bishop,
        'N' => Piece::Knight,
        'P' => Piece::Pawn,
        _ => return None,
    })
}

fn square(s: &str) -> Result<Square, VqlError> {
    s.parse()
        .map_err(|_| VqlError::Invalid(format!("not a square: {s}")))
}

/// Index of (colour, piece) in a material count.
fn slot(color: Color, piece: Piece) -> usize {
    let p = Piece::ALL.iter().position(|x| *x == piece).unwrap_or(0);
    if color == Color::White {
        p
    } else {
        p.saturating_add(6)
    }
}

fn material_of(board: &Board) -> [u8; 12] {
    crate::store::columns::board_material(board)
}

fn compile_pred(p: &Pred) -> Result<CPred, VqlError> {
    Ok(match p {
        Pred::Name { side, op, value } => CPred::Name {
            side: *side,
            op: *op,
            value: match op {
                TextOp::Exact => normalize_name(value),
                TextOp::Fuzzy => fold(value),
            },
        },
        Pred::Result { value } => CPred::Result(match value.as_str() {
            "1-0" => GameResult::WhiteWins,
            "0-1" => GameResult::BlackWins,
            "1/2-1/2" => GameResult::Draw,
            "*" => GameResult::Unfinished,
            other => return Err(VqlError::Invalid(format!("result {other:?}"))),
        }),
        Pred::Date { mode, from, to } => {
            let (start, end) = (date_bounds(from, true)?, date_bounds(to, false)?);
            if start > end {
                return Err(VqlError::Invalid(format!("empty interval {from}..{to}")));
            }
            CPred::Date {
                mode: *mode,
                start,
                end,
            }
        }
        Pred::Tag { name, op, value } => CPred::Tag {
            name: name.clone(),
            op: *op,
            value: match op {
                TextOp::Exact => normalize_name(value),
                TextOp::Fuzzy => fold(value),
            },
        },
        Pred::Elo { side, cmp, value } => CPred::Elo {
            white: match side {
                Side::White => true,
                Side::Black => false,
                Side::Either => return Err(VqlError::Invalid("elo of which side?".into())),
            },
            cmp: *cmp,
            value: *value,
        },
        Pred::Plies { cmp, value } => CPred::Plies {
            cmp: *cmp,
            value: *value,
        },
        Pred::Position { fen } => {
            let f = crate::fen::import_classical(fen)
                .map_err(|e| VqlError::Invalid(format!("position: {e}")))?;
            CPred::Position(PositionKey::new(&f.board, RuleFamily::Classical))
        }
        Pred::Line { san } => CPred::Line {
            moves: line_moves(san)?.0,
        },
        Pred::Move { san } => {
            let tok = san.trim().to_string();
            crate::san::shape(&tok).map_err(|e| VqlError::Invalid(format!("move {tok:?}: {e}")))?;
            CPred::Move(tok)
        }
        Pred::Repetition { min } => {
            if *min < 2 {
                return Err(VqlError::Invalid("repetition >= 2 at least".into()));
            }
            CPred::Repetition(*min)
        }
        Pred::ContainsMoves { san, then } => {
            let groups: Vec<Vec<String>> = core::iter::once(san)
                .chain(then)
                .map(|s| san_tokens(s))
                .collect();
            if groups.iter().any(Vec::is_empty) {
                return Err(VqlError::Invalid("empty move sequence".into()));
            }
            CPred::Contains(groups)
        }
        Pred::Pattern { items } => CPred::Pattern(compile_items(items)?),
        Pred::Structure { name, side } => CPred::Structure(
            super::library::structure(name, *side)?
                .iter()
                .map(|items| compile_items(items))
                .collect::<Result<_, _>>()?,
        ),
        Pred::Opening { op, name } => {
            let keys = opening_keys(*op, name);
            if keys.is_empty() {
                return Err(VqlError::Invalid(format!(
                    "no opening named {name:?} in {}",
                    super::library::OPENINGS_SOURCE
                )));
            }
            CPred::Opening(keys)
        }
        Pred::Classification {
            field,
            value,
            high,
            op,
        } => CPred::Classification(match field {
            ClassField::Name => ClassTest::Name(
                *op,
                match op {
                    TextOp::Exact => normalize_name(value),
                    TextOp::Fuzzy => fold(value),
                },
            ),
            ClassField::Eco => ClassTest::Eco(
                *op,
                value.trim().to_ascii_uppercase(),
                high.as_ref().map(|h| h.trim().to_ascii_uppercase()),
            ),
        }),
        Pred::Material { spec } => {
            let mut m = [0_u8; 12];
            for c in spec.chars().filter(|c| !c.is_whitespace()) {
                let piece =
                    piece_of(c).ok_or_else(|| VqlError::Invalid(format!("material: {c:?}")))?;
                let color = if c.is_ascii_uppercase() {
                    Color::White
                } else {
                    Color::Black
                };
                if let Some(x) = m.get_mut(slot(color, piece)) {
                    *x = x.saturating_add(1);
                }
            }
            if m.get(slot(Color::White, Piece::King)) != Some(&1)
                || m.get(slot(Color::Black, Piece::King)) != Some(&1)
            {
                return Err(VqlError::Invalid(
                    "material: one K (white) and one k (black)".into(),
                ));
            }
            CPred::Material(m)
        }
        Pred::Unknown { field } => CPred::Unknown(*field),
        Pred::SharesMoves => CPred::SharesMoves,
        Pred::Linked => CPred::Linked,
        Pred::Source { .. } | Pred::SourceId { .. } => {
            return Err(VqlError::Invalid("source: compiled with the base".into()));
        }
        Pred::Player { .. } => {
            return Err(VqlError::Invalid(
                "player id: compiled with the base".into(),
            ));
        }
    })
}

/// Player entities matched by a `player id` predicate.
pub(super) fn player_set(
    base: &Base,
    id: u64,
    links: bool,
) -> Result<BTreeSet<crate::curation::PlayerId>, VqlError> {
    use crate::curation::{Entity, LinkKind, LinkScope, PlayerId};
    let p = PlayerId(id);
    if !base.players()?.contains(&p) {
        return Err(VqlError::Invalid(format!("no player entity {id}")));
    }
    let scope = if links {
        LinkScope::Kinds(vec![LinkKind::SameEntity])
    } else {
        LinkScope::None
    };
    Ok(base
        .component(Entity::Player(p), &scope)?
        .into_iter()
        .filter_map(|e| match e {
            Entity::Player(x) => Some(x),
            _ => None,
        })
        .collect())
}

fn compile(e: &Expr, base: &Base) -> Result<CExpr, VqlError> {
    let all = |v: &[Expr]| v.iter().map(|x| compile(x, base)).collect::<Result<_, _>>();
    Ok(match e {
        Expr::And(v) => CExpr::And(all(v)?),
        Expr::Or(v) => CExpr::Or(all(v)?),
        Expr::Not(x) => CExpr::Not(Box::new(compile(x, base)?)),
        Expr::Pred(Pred::Player { side, id, links }) => CExpr::P(CPred::Player {
            side: *side,
            players: player_set(base, *id, *links)?,
        }),
        Expr::Pred(p @ (Pred::Source { .. } | Pred::SourceId { .. })) => {
            CExpr::P(CPred::Source(source_set(base, p)?))
        }
        Expr::Pred(p) => CExpr::P(compile_pred(p)?),
    })
}

/// Sources matched by a provenance predicate (Q29).
pub(super) fn source_set(
    base: &Base,
    p: &Pred,
) -> Result<BTreeSet<crate::catalog::SourceId>, VqlError> {
    Ok(match p {
        Pred::SourceId { id } => {
            let id = crate::catalog::SourceId(*id);
            if base.source(id).is_none() {
                return Err(VqlError::Invalid(format!("no source {}", id.0)));
            }
            BTreeSet::from([id])
        }
        Pred::Source { op, value } => {
            let want = match op {
                TextOp::Exact => normalize_name(value),
                TextOp::Fuzzy => fold(value),
            };
            base.sources()
                .filter(|s| match op {
                    TextOp::Exact => normalize_name(&s.meta.origin) == want,
                    TextOp::Fuzzy => fold(&s.meta.origin).contains(want.as_str()),
                })
                .map(|s| s.id)
                .collect()
        }
        _ => BTreeSet::new(),
    })
}

// ---- evaluation ----

const fn and(a: Truth, b: Truth) -> Truth {
    match (a, b) {
        (Truth::False, _) | (_, Truth::False) => Truth::False,
        (Truth::True, Truth::True) => Truth::True,
        _ => Truth::Unknown,
    }
}

const fn or(a: Truth, b: Truth) -> Truth {
    match (a, b) {
        (Truth::True, _) | (_, Truth::True) => Truth::True,
        (Truth::False, Truth::False) => Truth::False,
        _ => Truth::Unknown,
    }
}

const fn truth(b: bool) -> Truth {
    if b { Truth::True } else { Truth::False }
}

/// `plies` on a main line of `n` stored moves; a cut one (`partial`) is
/// at least that long.
fn plies_truth(n: u32, partial: bool, cmp: Cmp, value: u32) -> Truth {
    if partial {
        match cmp {
            Cmp::Ge | Cmp::Gt if cmp.holds(n, value) => Truth::True,
            _ => Truth::Unknown,
        }
    } else {
        truth(cmp.holds(n, value))
    }
}

/// Whether `e` reads only what `ix_fact` holds (S4).
fn fact_only(e: &CExpr) -> bool {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().all(fact_only),
        CExpr::Not(x) => fact_only(x),
        CExpr::P(p) => matches!(
            p,
            CPred::Result(_) | CPred::Date { .. } | CPred::Elo { .. } | CPred::Plies { .. }
        ),
    }
}

/// Whether every leaf of `e` reads a field of grouping `g` (S4).
fn covers(e: &CExpr, g: &Grouping) -> bool {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().all(|x| covers(x, g)),
        CExpr::Not(x) => covers(x, g),
        CExpr::P(p) => match p {
            CPred::Result(_) => true,
            CPred::Plies { .. } => g.plies,
            CPred::Elo { white: true, .. } => g.elo_white > 0,
            CPred::Elo { white: false, .. } => g.elo_black > 0,
            CPred::Date { .. } => g.date,
            _ => false,
        },
    }
}

/// A rating comparison on every rating of `lo..=hi`: `None` when they
/// differ.
fn span_truth(lo: u16, hi: u16, cmp: Cmp, value: u16) -> Option<Truth> {
    if lo == hi {
        return Some(truth(cmp.holds(lo, value)));
    }
    let inside = lo <= value && value <= hi;
    match cmp {
        Cmp::Eq => (!inside).then_some(Truth::False),
        Cmp::Ne => (!inside).then_some(Truth::True),
        _ => {
            let (a, b) = (cmp.holds(lo, value), cmp.holds(hi, value));
            (a == b).then_some(truth(a))
        }
    }
}

/// `e` on every version of a cell (S4), as [`eval_fact`] decides it on
/// each: `None` when they may differ (a field outside the grouping, a
/// rating band cut by the bound).
fn eval_cell(e: &CExpr, c: &Cell) -> Option<Truth> {
    match e {
        CExpr::And(v) => {
            let mut acc = Some(Truth::True);
            for x in v {
                acc = match (acc, eval_cell(x, c)) {
                    (Some(Truth::False), _) | (_, Some(Truth::False)) => Some(Truth::False),
                    (Some(a), Some(b)) => Some(and(a, b)),
                    _ => None,
                };
                if acc == Some(Truth::False) {
                    break;
                }
            }
            acc
        }
        CExpr::Or(v) => {
            let mut acc = Some(Truth::False);
            for x in v {
                acc = match (acc, eval_cell(x, c)) {
                    (Some(Truth::True), _) | (_, Some(Truth::True)) => Some(Truth::True),
                    (Some(a), Some(b)) => Some(or(a, b)),
                    _ => None,
                };
                if acc == Some(Truth::True) {
                    break;
                }
            }
            acc
        }
        CExpr::Not(x) => eval_cell(x, c).map(Truth::not),
        CExpr::P(p) => match p {
            CPred::Result(r) => Some(match c.result {
                GameResult::Unknown => Truth::Unknown,
                x => truth(x == *r),
            }),
            CPred::Plies { cmp, value } => c
                .plies
                .map(|(n, partial)| plies_truth(n, partial, *cmp, *value)),
            CPred::Elo { white, cmp, value } => {
                match if *white { c.elo_white } else { c.elo_black } {
                    Elo::Any => None,
                    Elo::Absent => Some(Truth::Unknown),
                    Elo::Span(lo, hi) => span_truth(lo, hi, *cmp, *value),
                }
            }
            CPred::Date { mode, start, end } => match c.date {
                None => None,
                Some(None) => Some(Truth::Unknown),
                Some(Some((a, b))) => Some(truth(match mode {
                    DateMode::Certain => a >= *start && b <= *end,
                    DateMode::Possible => b >= *start && a <= *end,
                })),
            },
            _ => None,
        },
    }
}

/// A count answered from the pre-aggregated totals (S4).
struct AggCount {
    count: u64,
    games: u64,
    unknown: u64,
    grouping: u8,
    cells: usize,
    build: u64,
    /// Versions decided one by one: changed or published since the build.
    delta: u64,
}

/// The count of `filter` from the totals, brought up to date exactly;
/// `None` when no usable build or grouping answers it, or when too much
/// changed since the build (the facts are then read).
fn count_from_aggregates(
    base: &Base,
    q: &Query,
    filter: Option<&CExpr>,
    opt: &Options,
) -> Result<Option<AggCount>, VqlError> {
    let Some(view) = base.aggregates()? else {
        return Ok(None);
    };
    let snap = &view.snapshot;
    let (was_inactive, extra) = (&view.head.inactive, &view.head.extra);
    let now_inactive = base.inactive_versions()?;
    let changes = base.aggregate_changes(&view, &now_inactive)?;
    let delta = changes.len();
    // Many changes: one pass over the facts is cheaper.
    if delta > 65_536 && delta.saturating_mul(4) > base.version_count() {
        return Ok(None);
    }
    let mut found = None;
    for (g, grouping) in (0_u8..).zip(GROUPINGS.iter()) {
        if !filter.is_none_or(|f| covers(f, grouping)) {
            continue;
        }
        let cells = base.aggregate_cells(snap.build, g)?;
        let (mut count, mut unknown, mut ok) = (0_u64, 0_u64, true);
        for (cell, n) in &cells {
            match filter.map_or(Some(Truth::True), |f| eval_cell(f, cell)) {
                Some(Truth::True) => count = count.saturating_add(*n),
                Some(Truth::Unknown) => unknown = unknown.saturating_add(*n),
                Some(Truth::False) => {}
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            found = Some((g, cells.len(), count, unknown));
            break;
        }
    }
    let Some((grouping, cells, mut count, mut unknown)) = found else {
        return Ok(None);
    };
    // A cell counts games and versions alike: one active version per game.
    let mut games = count;
    let outside: BTreeSet<u64> = base
        .index_coverage()
        .map(|c| c.outside.iter().copied().collect())
        .unwrap_or_default();
    let decide = |v: u64| -> Result<Option<(Truth, u64)>, VqlError> {
        opt.check_cancel()?;
        if !outside.contains(&v)
            && let Some(fact) = base.fact(VersionId(v))?
        {
            return Ok(Some((
                filter.map_or(Truth::True, |f| eval_fact(f, &fact)),
                fact.game,
            )));
        }
        let Some(stored) = base.version(VersionId(v))? else {
            return Ok(None);
        };
        let game = stored.game.0;
        let t = match filter {
            None => Truth::True,
            Some(f) => {
                let mut ctx = Ctx::new(base, stored);
                ctx.scope = q.scope;
                ctx.eval(f)?
            }
        };
        Ok(Some((t, game)))
    };
    for &v in &changes.left {
        match decide(v)? {
            Some((Truth::True, _)) => {
                count = count.saturating_sub(1);
                games = games.saturating_sub(1);
            }
            Some((Truth::Unknown, _)) => unknown = unknown.saturating_sub(1),
            _ => {}
        }
    }
    let in_cells = |u: u64| {
        u <= snap.watermark
            && !was_inactive.contains(&u)
            && !extra.contains(&u)
            && !now_inactive.contains(&u)
    };
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    for &v in &changes.live {
        match decide(v)? {
            Some((Truth::True, game)) => {
                count = count.saturating_add(1);
                if seen.insert(game) {
                    // Already counted through a version in the cells?
                    let mut counted = false;
                    for u in base.versions_of_game(GameId(game))? {
                        if in_cells(u.0) && matches!(decide(u.0)?, Some((Truth::True, _))) {
                            counted = true;
                            break;
                        }
                    }
                    if !counted {
                        games = games.saturating_add(1);
                    }
                }
            }
            Some((Truth::Unknown, _)) => unknown = unknown.saturating_add(1),
            _ => {}
        }
    }
    Ok(Some(AggCount {
        count,
        games,
        unknown,
        grouping,
        cells,
        build: snap.build,
        delta,
    }))
}

/// `e` on the facts of a version, decided as [`Ctx::eval`] decides it on
/// the version (S4); `e` passes [`fact_only`].
fn eval_fact(e: &CExpr, f: &Fact) -> Truth {
    match e {
        CExpr::And(v) => {
            let mut acc = Truth::True;
            for x in v {
                acc = and(acc, eval_fact(x, f));
                if acc == Truth::False {
                    break;
                }
            }
            acc
        }
        CExpr::Or(v) => {
            let mut acc = Truth::False;
            for x in v {
                acc = or(acc, eval_fact(x, f));
                if acc == Truth::True {
                    break;
                }
            }
            acc
        }
        CExpr::Not(x) => eval_fact(x, f).not(),
        CExpr::P(p) => match p {
            CPred::Result(r) => match f.result {
                GameResult::Unknown => Truth::Unknown,
                x => truth(x == *r),
            },
            CPred::Date { mode, start, end } => match f.date {
                None => Truth::Unknown,
                Some((a, b)) => truth(match mode {
                    DateMode::Certain => a >= *start && b <= *end,
                    DateMode::Possible => b >= *start && a <= *end,
                }),
            },
            CPred::Elo { white, cmp, value } => {
                match if *white { f.elo_white } else { f.elo_black } {
                    None => Truth::Unknown,
                    Some(r) => truth(cmp.holds(r, *value)),
                }
            }
            CPred::Plies { cmp, value } => plies_truth(f.plies, f.partial, *cmp, *value),
            _ => Truth::Unknown,
        },
    }
}

/// What is known of one version, loaded on demand.
struct Ctx<'a> {
    base: &'a Base,
    v: StoredVersion,
    meta: Option<GameMeta>,
    /// Metadata from the tags alone ([`Base::version_tag_meta`]), for the
    /// fields that need nothing else.
    tag_meta: Option<GameMeta>,
    traj: Option<StoredTrajectory>,
    boards: Option<Vec<Board>>,
    keys: Option<Vec<PositionKey>>,
    replayed: u64,
    /// Row ply (`occurrences`, `moves`): `position` and `move` refer to
    /// it; other predicates to the game.
    at: Option<usize>,
    /// Game-level results while rows are evaluated, by predicate.
    cache: HashMap<usize, Truth>,
    /// Where `position` looks (G10).
    scope: Scope,
    /// Row in an analysis line: (line, offset).
    var_at: Option<(usize, usize)>,
    /// Analysis lines, parsed from the record on demand.
    vars: Option<Vec<crate::store::index::VarLine>>,
    /// Their position keys.
    var_keys: Option<Vec<Vec<PositionKey>>>,
    /// Facts read with the version by the evaluation loop (K18), for the
    /// ratings: they are computed at import from the same metadata,
    /// which otherwise needs the trajectory and the source.
    fact: Option<Fact>,
}

/// Does the predicate refer to the row's ply?
const fn is_row(p: &CPred) -> bool {
    matches!(
        p,
        CPred::Position(_)
            | CPred::Move(_)
            | CPred::Pattern(_)
            | CPred::Structure(_)
            | CPred::Material(_)
            | CPred::Opening(_)
    )
}

impl<'a> Ctx<'a> {
    fn new(base: &'a Base, v: StoredVersion) -> Self {
        Self {
            base,
            v,
            meta: None,
            tag_meta: None,
            traj: None,
            boards: None,
            keys: None,
            replayed: 0,
            at: None,
            cache: HashMap::new(),
            scope: Scope::Game,
            var_at: None,
            vars: None,
            var_keys: None,
            fact: None,
        }
    }

    /// Analysis lines of the version (CH07), parsed from its record.
    fn vars(&mut self) -> Result<&[crate::store::index::VarLine], VqlError> {
        if self.vars.is_none() {
            let bytes = self.base.version_bytes(&self.v)?;
            let mut options = crate::catalog::ImportPolicy::default().parse;
            if self.v.partial {
                options.illegal = crate::pgn::game::IllegalMovePolicy::KeepPrefix;
            }
            let game = crate::pgn::game::parse_record(&bytes, &options)
                .map_err(|e| VqlError::Store(format!("version {}: {e}", self.v.id.0)))?;
            self.vars = Some(crate::store::index::var_lines(&game));
            self.replayed = self.replayed.saturating_add(1);
        }
        self.vars
            .as_deref()
            .ok_or_else(|| VqlError::Store("variations".into()))
    }

    fn var_keys(&mut self) -> Result<&[Vec<PositionKey>], VqlError> {
        if self.var_keys.is_none() {
            let keys = self
                .vars()?
                .iter()
                .map(|l| {
                    l.boards
                        .iter()
                        .map(|b| PositionKey::new(b, RuleFamily::Classical))
                        .collect()
                })
                .collect();
            self.var_keys = Some(keys);
        }
        self.var_keys
            .as_deref()
            .ok_or_else(|| VqlError::Store("variation keys".into()))
    }

    /// Does some analysis position (after a move of a variation) have
    /// this key?
    fn in_vars(&mut self, key: &PositionKey) -> Result<bool, VqlError> {
        Ok(self
            .var_keys()?
            .iter()
            .any(|l| l.iter().skip(1).any(|k| k == key)))
    }

    /// Canonical SAN of move `offset` of analysis line `line` (`--` for a
    /// null move).
    fn var_san(&mut self, line: usize, offset: usize) -> Result<Option<String>, VqlError> {
        let vars = self.vars()?;
        Ok(vars
            .get(line)
            .and_then(|l| match (l.boards.get(offset), l.moves.get(offset)) {
                (Some(b), Some(Some(mv))) => Some(crate::san::to_san(b, *mv)),
                (Some(_), Some(None)) => Some("--".to_string()),
                _ => None,
            }))
    }

    /// Canonical SAN of the main-line move at `ply`.
    fn san_at(&mut self, ply: usize) -> Result<Option<String>, VqlError> {
        let mv = self.traj()?.moves.get(ply).copied();
        Ok(match (mv, self.boards()?.get(ply)) {
            (Some(mv), Some(b)) => Some(crate::san::to_san(b, mv)),
            _ => None,
        })
    }

    fn meta(&mut self) -> Result<&GameMeta, VqlError> {
        if self.meta.is_none() {
            self.meta = Some(self.base.version_meta(&self.v)?);
        }
        self.meta
            .as_ref()
            .ok_or_else(|| VqlError::Store("meta".into()))
    }

    /// Metadata for the fields derived from the tags alone: names,
    /// mentions, result, date. The full metadata if already read, else
    /// computed without reading the trajectory nor the observation.
    fn tag_meta(&mut self) -> &GameMeta {
        if let Some(m) = &self.meta {
            return m;
        }
        self.tag_meta
            .get_or_insert_with(|| self.base.version_tag_meta(&self.v))
    }

    fn traj(&mut self) -> Result<&StoredTrajectory, VqlError> {
        if self.traj.is_none() {
            self.traj = self.base.trajectory(self.v.trajectory)?;
        }
        self.traj
            .as_ref()
            .ok_or_else(|| VqlError::Store("version without trajectory".into()))
    }

    fn boards(&mut self) -> Result<&[Board], VqlError> {
        if self.boards.is_none() {
            let t = self.traj()?;
            let mut b = Board::from_fen(&t.initial_fen, false)
                .map_err(|e| VqlError::Store(format!("stored FEN: {e:?}")))?;
            let mut out = Vec::with_capacity(t.moves.len().saturating_add(1));
            out.push(b.clone());
            for mv in &t.moves {
                b.play_unchecked(*mv);
                out.push(b.clone());
            }
            self.boards = Some(out);
            self.replayed = self.replayed.saturating_add(1);
        }
        self.boards
            .as_deref()
            .ok_or_else(|| VqlError::Store("replay".into()))
    }

    fn keys(&mut self) -> Result<&[PositionKey], VqlError> {
        if self.keys.is_none() {
            let keys = self
                .boards()?
                .iter()
                .map(|b| PositionKey::new(b, RuleFamily::Classical))
                .collect();
            self.keys = Some(keys);
        }
        self.keys
            .as_deref()
            .ok_or_else(|| VqlError::Store("keys".into()))
    }

    fn tag(&self, name: &str) -> Option<&str> {
        self.v
            .tags
            .iter()
            .find(|t| t.name == name)
            .map(|t| t.value.as_str())
            .filter(|v| !v.is_empty() && *v != "?")
    }

    /// `False` becomes `Unknown` when the main line was cut: what follows
    /// the cut is not known.
    fn cut(&self, t: Truth) -> Truth {
        if t == Truth::False && self.v.partial {
            Truth::Unknown
        } else {
            t
        }
    }

    fn eval(&mut self, e: &CExpr) -> Result<Truth, VqlError> {
        Ok(match e {
            CExpr::And(v) => {
                let mut acc = Truth::True;
                for x in v {
                    acc = and(acc, self.eval(x)?);
                    if acc == Truth::False {
                        break;
                    }
                }
                acc
            }
            CExpr::Or(v) => {
                let mut acc = Truth::False;
                for x in v {
                    acc = or(acc, self.eval(x)?);
                    if acc == Truth::True {
                        break;
                    }
                }
                acc
            }
            CExpr::Not(x) => self.eval(x)?.not(),
            CExpr::P(p) if (self.at.is_some() || self.var_at.is_some()) && !is_row(p) => {
                let id = core::ptr::from_ref(p) as usize;
                match self.cache.get(&id) {
                    Some(t) => *t,
                    None => {
                        let at = self.at.take();
                        let var_at = self.var_at.take();
                        let t = self.pred(p)?;
                        self.at = at;
                        self.var_at = var_at;
                        self.cache.insert(id, t);
                        t
                    }
                }
            }
            CExpr::P(p) => self.pred(p)?,
        })
    }

    fn name_on(&mut self, white: bool, op: TextOp, value: &str) -> Result<Truth, VqlError> {
        let meta = self.tag_meta();
        let side = if white { &meta.white } else { &meta.black };
        if side.mentions.is_empty() {
            return Ok(Truth::Unknown);
        }
        Ok(truth(side.mentions.iter().any(|m| match op {
            TextOp::Exact => m.normalized == value,
            TextOp::Fuzzy => fold(&m.raw).contains(value),
        })))
    }

    /// Is a mention of the side attributed to one of `players`? Unknown
    /// if none is and some mention is not attributed.
    fn attributed(
        &mut self,
        white: bool,
        players: &BTreeSet<crate::curation::PlayerId>,
    ) -> Result<Truth, VqlError> {
        let color = if white {
            crate::curation::Color::White
        } else {
            crate::curation::Color::Black
        };
        let orders: Vec<usize> = {
            let meta = self.tag_meta();
            let side = if white { &meta.white } else { &meta.black };
            side.mentions.iter().map(|m| m.order).collect()
        };
        if orders.is_empty() {
            return Ok(Truth::Unknown);
        }
        let mut acc = Truth::False;
        for order in orders {
            acc = or(
                acc,
                match self.base.attribution(self.v.id, color, order)? {
                    Some(p) => truth(players.contains(&p)),
                    None => Truth::Unknown,
                },
            );
        }
        Ok(acc)
    }

    #[allow(clippy::too_many_lines)]
    fn pred(&mut self, p: &CPred) -> Result<Truth, VqlError> {
        Ok(match p {
            CPred::Name { side, op, value } => match side {
                Side::White => self.name_on(true, *op, value)?,
                Side::Black => self.name_on(false, *op, value)?,
                Side::Either => or(
                    self.name_on(true, *op, value)?,
                    self.name_on(false, *op, value)?,
                ),
            },
            CPred::Result(r) => match self.tag_meta().result {
                GameResult::Unknown => Truth::Unknown,
                x => truth(x == *r),
            },
            CPred::Date { mode, start, end } => match self.tag_meta().date.interval() {
                None => Truth::Unknown,
                Some((a, b)) => truth(match mode {
                    DateMode::Certain => a >= *start && b <= *end,
                    DateMode::Possible => b >= *start && a <= *end,
                }),
            },
            CPred::Tag { name, op, value } => match self.tag(name) {
                None => Truth::Unknown,
                Some(t) => truth(match op {
                    TextOp::Exact => normalize_name(t) == *value,
                    TextOp::Fuzzy => fold(t).contains(value.as_str()),
                }),
            },
            CPred::Elo { white, cmp, value } if self.fact.is_some() => {
                let elo = self
                    .fact
                    .and_then(|f| if *white { f.elo_white } else { f.elo_black });
                match elo {
                    None => Truth::Unknown,
                    Some(r) => truth(cmp.holds(r, *value)),
                }
            }
            CPred::Elo { white, cmp, value } => {
                let meta = self.meta()?;
                let side = if *white { &meta.white } else { &meta.black };
                match &side.rating {
                    None => Truth::Unknown,
                    Some(r) => truth(cmp.holds(r.value, *value)),
                }
            }
            CPred::Plies { cmp, value } => {
                // From `ix_fact` when covered (S4), else the trajectory.
                let n = match self.base.fact(self.v.id)? {
                    Some(f) => f.plies,
                    None => u32::try_from(self.traj()?.moves.len()).unwrap_or(u32::MAX),
                };
                plies_truth(n, self.v.partial, *cmp, *value)
            }
            CPred::Position(key) => match (self.var_at, self.at) {
                (Some((l, o)), _) => {
                    truth(self.var_keys()?.get(l).and_then(|k| k.get(o)) == Some(key))
                }
                (None, Some(i)) => truth(self.keys()?.get(i) == Some(key)),
                (None, None) => match self.scope {
                    Scope::Game => {
                        let t = truth(self.keys()?.contains(key));
                        self.cut(t)
                    }
                    Scope::Variations => truth(self.in_vars(key)?),
                    Scope::All => {
                        if self.keys()?.contains(key) || self.in_vars(key)? {
                            Truth::True
                        } else {
                            self.cut(Truth::False)
                        }
                    }
                },
            },
            CPred::Move(tok) => {
                let at = self.at;
                let moves = self.traj()?.moves.clone();
                let boards = self.boards()?;
                let plays = |i: usize| match (boards.get(i), moves.get(i)) {
                    (Some(b), Some(mv)) => {
                        resolve(b, tok, SanProfile::Tolerant).is_ok_and(|r| r.mv == *mv)
                    }
                    _ => false,
                };
                match at {
                    Some(i) => truth(plays(i)),
                    None => {
                        let t = truth((0..moves.len()).any(plays));
                        self.cut(t)
                    }
                }
            }
            CPred::Repetition(min) => {
                let mut seen: HashMap<&PositionKey, u8> = HashMap::new();
                let mut most = 0_u8;
                for k in self.keys()? {
                    let n = seen.entry(k).or_insert(0);
                    *n = n.saturating_add(1);
                    most = most.max(*n);
                }
                let t = truth(most >= *min);
                self.cut(t)
            }
            CPred::Line { moves } => {
                let traj = self.traj()?;
                let standard =
                    Board::from_fen(&traj.initial_fen, false).is_ok_and(|b| b == Board::default());
                if !standard {
                    Truth::False
                } else if traj.moves.len() >= moves.len() {
                    truth(traj.moves.get(..moves.len()) == Some(moves.as_slice()))
                } else if traj.moves.as_slice() == moves.get(..traj.moves.len()).unwrap_or(&[]) {
                    self.cut(Truth::False)
                } else {
                    Truth::False
                }
            }
            CPred::Contains(groups) => {
                let moves = self.traj()?.moves.clone();
                let boards = self.boards()?;
                let at_ply = |i: usize, toks: &[String]| {
                    toks.iter().enumerate().all(|(j, tok)| {
                        let at = i.saturating_add(j);
                        match (boards.get(at), moves.get(at)) {
                            (Some(b), Some(mv)) => {
                                resolve(b, tok, SanProfile::Tolerant).is_ok_and(|r| r.mv == *mv)
                            }
                            _ => false,
                        }
                    })
                };
                // Each group at its earliest place after the previous one:
                // the earliest place leaves the most room to the next.
                let mut from = Some(0_usize);
                for toks in groups {
                    from = from.and_then(|f| {
                        (f..moves.len())
                            .find(|&i| at_ply(i, toks))
                            .map(|i| i.saturating_add(toks.len()))
                    });
                }
                self.cut(truth(from.is_some()))
            }
            CPred::Pattern(items) => {
                let at = self.at;
                let boards = self.boards()?;
                match at {
                    Some(i) => truth(boards.get(i).is_some_and(|b| pattern_holds(b, items))),
                    None => {
                        let found = boards.iter().any(|b| pattern_holds(b, items));
                        self.cut(truth(found))
                    }
                }
            }
            CPred::Structure(alts) => {
                let at = self.at;
                let boards = self.boards()?;
                let holds = |b: &Board| alts.iter().any(|items| pattern_holds(b, items));
                match at {
                    Some(i) => truth(boards.get(i).is_some_and(holds)),
                    None => {
                        let found = boards.iter().any(holds);
                        self.cut(truth(found))
                    }
                }
            }
            CPred::Material(m) => {
                let at = self.at;
                let boards = self.boards()?;
                match at {
                    Some(i) => truth(boards.get(i).is_some_and(|b| material_of(b) == *m)),
                    None => {
                        let found = boards.iter().any(|b| material_of(b) == *m);
                        self.cut(truth(found))
                    }
                }
            }
            CPred::Opening(keys) => {
                let at = self.at;
                let all = self.keys()?;
                match at {
                    Some(i) => truth(all.get(i).is_some_and(|k| keys.contains(k))),
                    None => {
                        let found = all.iter().any(|k| keys.contains(k));
                        self.cut(truth(found))
                    }
                }
            }
            CPred::Classification(test) => {
                let lib = super::library::openings();
                let last = self.keys()?.iter().rev().find_map(|k| lib.name_of(k));
                let t = truth(last.is_some_and(|o| test.holds(o)));
                // A partial game may reach a later named position.
                if self.v.partial { Truth::Unknown } else { t }
            }
            CPred::Source(sources) => match self.base.observation(self.v.observation)? {
                Some(o) => truth(sources.contains(&o.source)),
                None => {
                    return Err(VqlError::Store(format!(
                        "version {}: observation missing",
                        self.v.id.0
                    )));
                }
            },
            CPred::SharesMoves => {
                let pairs = self.base.versions_of_trajectories(&[self.v.trajectory])?;
                let others: Vec<crate::catalog::VersionId> = pairs
                    .iter()
                    .map(|(_, v)| *v)
                    .filter(|v| *v != self.v.id)
                    .collect();
                let inactive = self.base.inactive_among(others.iter().copied())?;
                let mut shared = false;
                for v in others.iter().filter(|v| !inactive.contains(v)) {
                    if self
                        .base
                        .version(*v)?
                        .is_some_and(|o| o.game != self.v.game)
                    {
                        shared = true;
                        break;
                    }
                }
                truth(shared)
            }
            CPred::Linked => {
                let links = self
                    .base
                    .links_of(crate::curation::Entity::Game(self.v.game))?;
                truth(links.iter().any(|l| l.kind.is_game_kind()))
            }
            CPred::Player { side, players } => match side {
                Side::White => self.attributed(true, players)?,
                Side::Black => self.attributed(false, players)?,
                Side::Either => or(
                    self.attributed(true, players)?,
                    self.attributed(false, players)?,
                ),
            },
            CPred::Unknown(field) => match field {
                Field::White => truth(self.tag_meta().white.mentions.is_empty()),
                Field::Black => truth(self.tag_meta().black.mentions.is_empty()),
                Field::Date => truth(self.tag_meta().date.interval().is_none()),
                Field::Result => truth(self.tag_meta().result == GameResult::Unknown),
                Field::EloWhite => truth(self.meta()?.white.rating.is_none()),
                Field::EloBlack => truth(self.meta()?.black.rating.is_none()),
            },
        })
    }
}

// ---- planning ----

/// Every predicate of a filter.
fn all_preds<'e>(e: &'e Expr, out: &mut Vec<&'e Pred>) {
    match e {
        Expr::Pred(p) => out.push(p),
        Expr::And(v) | Expr::Or(v) => v.iter().for_each(|x| all_preds(x, out)),
        Expr::Not(x) => all_preds(x, out),
    }
}

/// Checks what a query in analysis variations may say (G10): `position`
/// is the only positional predicate there; rows need it at top level.
fn check_scope(q: &Query, preds: &[&Pred]) -> Result<(), VqlError> {
    if q.scope == Scope::Game {
        return Ok(());
    }
    if q.domain == Domain::Paths {
        return Err(VqlError::Invalid("paths look in the main line only".into()));
    }
    let mut every = Vec::new();
    if let Some(f) = &q.filter {
        all_preds(f, &mut every);
    }
    if let Some(p) = every.iter().find(|p| {
        matches!(
            p,
            Pred::Move { .. }
                | Pred::Line { .. }
                | Pred::ContainsMoves { .. }
                | Pred::Repetition { .. }
                | Pred::Pattern { .. }
                | Pred::Material { .. }
                | Pred::Structure { .. }
                | Pred::Opening { .. }
                | Pred::Classification { .. }
                | Pred::Plies { .. }
        )
    }) {
        return Err(VqlError::Invalid(format!(
            "in variations, the only positional predicate is `position = fen` \
             (VQL 0.1): {}",
            serde_json::to_string(p).unwrap_or_default()
        )));
    }
    if q.domain != Domain::Games && !preds.iter().any(|p| matches!(p, Pred::Position { .. })) {
        return Err(VqlError::Invalid(
            "occurrences and moves in variations need `position = fen` in the top-level \
             conjunction"
                .into(),
        ));
    }
    Ok(())
}

/// Versions read at once by the evaluation loop (K18).
const VERSION_BATCH: usize = 4096;

/// A filter the indexes decide without replay (K01): conjuncts that are
/// exact positions, each read from I01, and conjuncts that read only the
/// facts (`ix_fact`). A position key is the canonical identity of a
/// position (`PositionKey`) and I01 holds every position of every stored
/// main line: a version it lists holds the position, true even in a cut
/// game. Indexed tags (K18) read from I05 are exact too. Each candidate is
/// then decided on its facts, without reading nor replaying it; a sample
/// is read and replayed (`sample.confirmed`).
struct Exact {
    /// The position, for row domains (one position only): its plies come
    /// from I01.
    key: Option<PositionKey>,
    /// Conjuncts other than positions, decided on the facts.
    rest: Option<CExpr>,
}

fn exact_plan(
    base: &Base,
    q: &Query,
    opt: &Options,
    plan: &Plan,
    rows_domain: bool,
) -> Result<Option<Exact>, VqlError> {
    let Some(f) = &q.filter else {
        return Ok(None);
    };
    if opt.reference || q.scope != Scope::Game || !base.has_facts() || q.continuation.is_some() {
        return Ok(None);
    }
    let items: Vec<&Expr> = match f {
        Expr::And(v) => v.iter().collect(),
        x => vec![x],
    };
    let (mut keys, mut rest) = (Vec::new(), Vec::new());
    let mut tags = 0_usize;
    for x in items {
        // An indexed tag whose I05 entries made the candidates (K18): each
        // entry is a value that satisfies it. `=` compares the normalised
        // value, which is the entry's key; `~` looks in its fold, and
        // folding the normalised value gives the fold of the value itself.
        if let Expr::Pred(p @ Pred::Tag { name, .. }) = x
            && crate::store::index::INDEXED_TAGS.contains(&name.as_str())
        {
            let described = serde_json::to_string(p).unwrap_or_default();
            if plan
                .anchors
                .iter()
                .any(|a| a.index == "I05" && a.read.is_some() && a.predicate == described)
            {
                tags = tags.saturating_add(1);
                continue;
            }
            return Ok(None);
        }
        if let Expr::Pred(p @ Pred::Position { .. }) = x {
            // Exact only if its I01 entries made the candidates.
            let described = serde_json::to_string(p).unwrap_or_default();
            if !plan
                .anchors
                .iter()
                .any(|a| a.index == "I01" && a.read.is_some() && a.predicate == described)
            {
                return Ok(None);
            }
            if let CPred::Position(k) = compile_pred(p)? {
                keys.push(k);
            }
        } else {
            let c = compile(x, base)?;
            if !fact_only(&c) {
                return Ok(None);
            }
            rest.push(c);
        }
    }
    if (keys.is_empty() && (tags == 0 || rows_domain)) || (rows_domain && keys.len() != 1) {
        return Ok(None);
    }
    Ok(Some(Exact {
        key: if rows_domain {
            keys.first().copied()
        } else {
            None
        },
        rest: (!rest.is_empty()).then_some(CExpr::And(rest)),
    }))
}

/// Rows of `v` under an [`Exact`] filter, whether it was unknown, and its
/// game; `None` if `v` has no facts (read it then).
/// [`exact_hits`] for a count (K27): how many rows, whether unknown,
/// the game, without building the rows. `cursor` is where the previous
/// version's occurrences ended: versions examined in increasing order
/// read the occurrences once; any other order searches them.
fn exact_count(
    x: &Exact,
    v: VersionId,
    fact: Option<Fact>,
    moves: bool,
    plies: &[crate::store::Occurrence],
    cursor: &mut usize,
) -> Option<(usize, bool, u64)> {
    let fact = fact?;
    let n = match x.key {
        None => 1,
        Some(_) => {
            let last = usize::try_from(fact.plies).unwrap_or(usize::MAX);
            let mut i = *cursor;
            let starts_here = (i == 0
                || i.checked_sub(1)
                    .and_then(|j| plies.get(j))
                    .is_some_and(|o| o.version < v))
                && plies.get(i).is_none_or(|o| o.version >= v);
            if !starts_here {
                i = plies.partition_point(|o| o.version < v);
            }
            let mut n = 0_usize;
            while let Some(o) = plies.get(i)
                && o.version == v
            {
                let p = usize::from(o.ply);
                if if moves { p < last } else { p <= last } {
                    n = n.saturating_add(1);
                }
                i = i.saturating_add(1);
            }
            *cursor = i;
            n
        }
    };
    Some(
        match x.rest.as_ref().map_or(Truth::True, |r| eval_fact(r, &fact)) {
            Truth::True => (n, false, fact.game),
            Truth::Unknown => (0, n > 0, fact.game),
            Truth::False => (0, false, fact.game),
        },
    )
}

fn exact_hits(
    x: &Exact,
    v: VersionId,
    fact: Option<Fact>,
    moves: bool,
    plies: &[crate::store::Occurrence],
) -> Option<(Vec<Hit>, bool, u64)> {
    let fact = fact?;
    let hits: Vec<Hit> = match x.key {
        None => vec![Hit::Game],
        Some(_) => {
            // Occurrences: plies 0 to n; moves: a move follows (below n).
            let n = usize::try_from(fact.plies).unwrap_or(usize::MAX);
            // Sorted by version, then ply.
            let from = plies.partition_point(|o| o.version < v);
            plies
                .get(from..)
                .unwrap_or_default()
                .iter()
                .take_while(|o| o.version == v)
                .map(|o| usize::from(o.ply))
                .filter(|&i| if moves { i < n } else { i <= n })
                .map(Hit::Main)
                .collect()
        }
    };
    Some(
        match x.rest.as_ref().map_or(Truth::True, |r| eval_fact(r, &fact)) {
            Truth::True => (hits, false, fact.game),
            // Kleene: unknown where the position holds, false elsewhere.
            Truth::Unknown => (Vec::new(), !hits.is_empty(), fact.game),
            Truth::False => (Vec::new(), false, fact.game),
        },
    )
}

/// Versions the column tables do not decide: inactive ones, and those
/// outside the indexes (rewritten by a purge), read from their record.
fn col_skip(base: &Base) -> Result<std::collections::HashSet<u64>, VqlError> {
    let mut skip: std::collections::HashSet<u64> = base.inactive_versions()?.into_iter().collect();
    if let Some(c) = base.index_coverage() {
        skip.extend(c.outside.iter().copied());
    }
    Ok(skip)
}

/// Top-level conjuncts of a filter.
fn conjuncts(e: &Expr) -> Vec<&Pred> {
    match e {
        Expr::Pred(p) => vec![p],
        Expr::And(v) => v
            .iter()
            .filter_map(|x| match x {
                Expr::Pred(p) => Some(p),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A row of a version: the game itself, a main-line ply, or an offset of
/// an analysis line.
#[derive(Clone, Copy)]
enum Hit {
    Game,
    Main(usize),
    Var(usize, usize),
}

/// A version the indexes designate but that has no record: the indexes
/// and the records disagree, and the answer would be wrong in silence
/// (review 2026-12-10, CODE-C2). Only a version outside the indexes
/// (rewritten by a purge, then removed by another) may have none.
fn no_record(base: &Base, v: VersionId, by: &str) -> Result<(), VqlError> {
    if base
        .index_coverage()
        .is_some_and(|c| c.outside.contains(&v.0))
    {
        return Ok(());
    }
    Err(VqlError::Integrity(format!(
        "version {}: designated by {by}, but it has no record in the base",
        v.0
    )))
}

/// Rows of one version where the filter is true, and whether it was
/// unknown on some row.
/// Per version replayed: rows and unknown, `None` without record.
type Replayed = Vec<Option<(usize, bool)>>;

/// Replays versions on their record, in parallel on the cores (K24):
/// for each, its rows and whether the filter is unknown there; `None`
/// when the version has no record. Results are in the order of `vs`.
fn replay_all(
    base: &Base,
    q: &Query,
    filter: Option<&CExpr>,
    rows_domain: bool,
    opt: &Options,
    vs: &[VersionId],
) -> Result<Replayed, VqlError> {
    let one = |v: VersionId| -> Result<Option<(usize, bool)>, VqlError> {
        opt.check_cancel()?;
        let Some(stored) = base.version(v)? else {
            return Ok(None);
        };
        let mut ctx = Ctx::new(base, stored);
        ctx.scope = q.scope;
        let (hits, unknown) = row_hits(&mut ctx, q, filter, rows_domain)?;
        Ok(Some((hits.len(), unknown)))
    };
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(vs.len());
    if threads <= 1 {
        return vs.iter().map(|v| one(*v)).collect();
    }
    let chunk = vs.len().div_ceil(threads);
    let parts: Vec<Result<Replayed, VqlError>> = std::thread::scope(|sc| {
        let one = &one;
        let handles: Vec<_> = vs
            .chunks(chunk)
            .map(|part| sc.spawn(move || part.iter().map(|v| one(*v)).collect()))
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(VqlError::Internal("replay thread".into())))
            })
            .collect()
    });
    let mut out = Vec::with_capacity(vs.len());
    for p in parts {
        out.extend(p?);
    }
    Ok(out)
}

fn row_hits(
    ctx: &mut Ctx<'_>,
    q: &Query,
    filter: Option<&CExpr>,
    rows_domain: bool,
) -> Result<(Vec<Hit>, bool), VqlError> {
    let mut unknown = false;
    let mut eval = |ctx: &mut Ctx<'_>| -> Result<bool, VqlError> {
        Ok(match filter {
            Some(f) => match ctx.eval(f)? {
                Truth::True => true,
                Truth::Unknown => {
                    unknown = true;
                    false
                }
                Truth::False => false,
            },
            None => true,
        })
    };
    if !rows_domain {
        let hit = eval(ctx)?;
        return Ok((if hit { vec![Hit::Game] } else { Vec::new() }, unknown));
    }
    let moves = q.domain == Domain::Moves;
    let exact = q
        .continuation
        .filter(|c| !c.up_to)
        .map(|c| usize::from(c.plies));
    let mut out = Vec::new();
    if q.scope != Scope::Variations {
        let n = ctx.traj()?.moves.len();
        let last = if moves { n } else { n.saturating_add(1) };
        for i in 0..last {
            if exact.is_some_and(|k| i.saturating_add(k) > n) {
                continue;
            }
            ctx.at = Some(i);
            if eval(ctx)? {
                out.push(Hit::Main(i));
            }
        }
        ctx.at = None;
    }
    if q.scope != Scope::Game {
        let lens: Vec<usize> = ctx.vars()?.iter().map(|l| l.moves.len()).collect();
        for (l, n) in lens.into_iter().enumerate() {
            // Occurrences: positions after a variation move (the start is
            // the parent's); moves: from the start on.
            let offsets = if moves { 0..n } else { 1..n.saturating_add(1) };
            for o in offsets {
                if exact.is_some_and(|k| o.saturating_add(k) > n) {
                    continue;
                }
                ctx.var_at = Some((l, o));
                if eval(ctx)? {
                    out.push(Hit::Var(l, o));
                }
            }
        }
        ctx.var_at = None;
    }
    Ok((out, unknown))
}

/// Sort key: (date start or `i64::MAX`, version, game, ply). Order `id`
/// is by active version (a game's identifier differs only once it has
/// been corrected), which lets a page stop as soon as it is full.
type Key = (i64, u64, u64, u32);

#[derive(Serialize, Deserialize)]
struct Cursor {
    g: u64,
    q: String,
    k: Key,
}

fn fingerprint(q: &Query) -> String {
    let mut q = q.clone();
    q.after = None;
    q.limit = None;
    q.explain = false;
    let h = Sha256::digest(serde_json::to_vec(&q).unwrap_or_default());
    h.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            s.get(i..i.saturating_add(2))
                .and_then(|x| u8::from_str_radix(x, 16).ok())
        })
        .collect()
}

/// Runs a query on the generation the base is at (QL05: pinned for the
/// whole query; a cursor from another generation is refused).
///
/// # Errors
/// Invalid query or cursor, budget exhausted without `partial`, base.
#[allow(clippy::too_many_lines)]
pub fn run(base: &Base, q: &Query, opt: &Options) -> Result<Page, VqlError> {
    let opt = &opt.for_query(q);
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT);
    if limit > MAX_LIMIT {
        return Err(VqlError::Invalid(format!(
            "limit {limit}: a page holds at most {MAX_LIMIT} rows; follow the page's `next` \
             cursor for more (Python `rows()`, TypeScript `rows()`), or count them with `count`"
        )));
    }
    if q.group.is_some() {
        return run_grouped(base, q, opt, limit);
    }
    if opt.full() {
        return certified(base, q, opt, limit);
    }
    run_limited(base, q, opt, limit)
}

/// `count games … by result|year|month` decided on `ix_fact` (K16), when
/// the filter reads only the facts: one pass over the table, no version
/// read. The total and the certificate come from the same query without
/// grouping; the groups must add up to that total, or the query fails.
fn grouped_on_facts(
    base: &Base,
    q: &Query,
    key: GroupBy,
    opt: &Options,
    limit: u32,
) -> Result<Option<Page>, VqlError> {
    let filter = q.filter.as_ref().map(|f| compile(f, base)).transpose()?;
    if q.domain != Domain::Games
        || !matches!(key, GroupBy::Result | GroupBy::Year | GroupBy::Month)
        || q.scope != Scope::Game
        || opt.reference
        || opt.full()
        || opt.list_unknown
        || opt.budget.max_versions.is_some()
        || !base.has_facts()
        || !filter.as_ref().is_none_or(fact_only)
        || base.index_coverage().is_none_or(|c| !c.outside.is_empty())
    {
        return Ok(None);
    }
    let total = run_limited(
        base,
        &Query {
            count: true,
            group: None,
            reverse: false,
            order: Order::Id,
            after: None,
            ..q.clone()
        },
        opt,
        limit,
    )?;
    let inactive = base.inactive_versions()?;
    let mut by: HashMap<String, (u64, BTreeSet<u64>)> = HashMap::new();
    let mut done = crate::store::idset::IdSet::default();
    let mut n = 0_u64;
    base.index_scan(IX_FACT, |k, val| {
        n = n.wrapping_add(1);
        if n.is_multiple_of(65_536) && opt.check_cancel().is_err() {
            return Err(crate::store::StoreError::Invalid("cancelled".into()));
        }
        let v = k
            .try_into()
            .map(u64::from_be_bytes)
            .map_err(|_| crate::store::StoreError::corrupt("ix_fact key"))?;
        if inactive.contains(&v) {
            return Ok(());
        }
        if !done.insert(v) {
            return Ok(());
        }
        let fact = Fact::decode(val)?;
        if filter
            .as_ref()
            .is_some_and(|f| eval_fact(f, &fact) != Truth::True)
        {
            return Ok(());
        }
        let k = match key {
            GroupBy::Result => match fact.result {
                GameResult::WhiteWins => "1-0".to_string(),
                GameResult::BlackWins => "0-1".to_string(),
                GameResult::Draw => "1/2-1/2".to_string(),
                GameResult::Unfinished => "*".to_string(),
                GameResult::Unknown => "?".to_string(),
            },
            // Known when the date's period lies in one year (month).
            _ => match fact.date {
                Some((a, b)) => {
                    let (ya, ma, _) = crate::date::civil_from_day(a);
                    let (yb, mb, _) = crate::date::civil_from_day(b);
                    if key == GroupBy::Year && ya == yb {
                        format!("{ya:04}")
                    } else if key == GroupBy::Month && ya == yb && ma == mb {
                        format!("{ya:04}.{ma:02}")
                    } else {
                        "?".to_string()
                    }
                }
                None => "?".to_string(),
            },
        };
        let e = by.entry(k).or_default();
        e.0 = e.0.saturating_add(1);
        e.1.insert(fact.game);
        Ok(())
    })
    .map_err(|e| match e {
        crate::store::StoreError::Invalid(m) if m == "cancelled" => VqlError::Cancelled,
        other => VqlError::from(other),
    })?;
    let mut groups: Vec<Group> = by
        .into_iter()
        .map(|(key, (count, g))| Group {
            key,
            count,
            games: g.len() as u64,
        })
        .collect();
    let sum = groups
        .iter()
        .map(|g| g.count)
        .fold(0_u64, u64::saturating_add);
    if Some(sum) != total.count {
        return Err(VqlError::Integrity(format!(
            "grouped counts add up to {sum}, the count is {:?}",
            total.count
        )));
    }
    groups.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));
    let n = groups.len() as u64;
    groups.truncate(limit as usize);
    Ok(Some(Page {
        groups: Some(groups),
        groups_total: Some(n),
        ..total
    }))
}

/// `count moves where position = fen "…" by move` from the materialised
/// explorer (K17): no game replayed. The total and the certificate come
/// from the same query without grouping; the explorer's counts must add
/// up to it (moves and games), or the query fails.
fn moves_on_explorer(
    base: &Base,
    q: &Query,
    key: GroupBy,
    opt: &Options,
    limit: u32,
) -> Result<Option<Page>, VqlError> {
    let Some(Expr::Pred(Pred::Position { fen })) = &q.filter else {
        return Ok(None);
    };
    if key != GroupBy::Move
        || q.domain != Domain::Moves
        || q.scope != Scope::Game
        || q.continuation.is_some()
        || opt.reference
        || opt.full()
        || opt.list_unknown
        || opt.budget.max_versions.is_some()
    {
        return Ok(None);
    }
    let counts = match base.explorer_move_counts(fen) {
        Ok(Some(c)) => c,
        Ok(None) => return Ok(None),
        Err(crate::store::explorer::ExploreError::Invalid(m)) => {
            return Err(VqlError::Invalid(m));
        }
        Err(crate::store::explorer::ExploreError::Store(e)) => return Err(e.into()),
    };
    let total = run_limited(
        base,
        &Query {
            count: true,
            group: None,
            reverse: false,
            order: Order::Id,
            after: None,
            ..q.clone()
        },
        opt,
        limit,
    )?;
    let plays = counts
        .moves
        .iter()
        .map(|(_, n, _)| *n)
        .fold(0_u64, u64::saturating_add);
    if Some(plays) != total.count || Some(counts.games) != total.games {
        return Err(VqlError::Integrity(format!(
            "explorer counts {plays} moves in {} games, the query {:?} in {:?}",
            counts.games, total.count, total.games
        )));
    }
    let mut groups: Vec<Group> = counts
        .moves
        .into_iter()
        .map(|(key, count, games)| Group { key, count, games })
        .collect();
    groups.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));
    let n = groups.len() as u64;
    groups.truncate(limit as usize);
    Ok(Some(Page {
        groups: Some(groups),
        groups_total: Some(n),
        ..total
    }))
}

/// `count … by KEY` (K16): every row of the query, counted by the value
/// of `KEY`. The certificate is the whole query's: an empty answer is
/// certain or not as without grouping.
fn run_grouped(base: &Base, q: &Query, opt: &Options, limit: u32) -> Result<Page, VqlError> {
    let Some(key) = q.group else {
        return run_limited(base, q, opt, limit);
    };
    if !matches!(q.domain, Domain::Games | Domain::Moves) {
        return Err(VqlError::Invalid(
            "grouping applies to `count games` and `count moves`".into(),
        ));
    }
    if key == GroupBy::Move && q.domain != Domain::Moves {
        return Err(VqlError::Invalid("`by move` groups `count moves`".into()));
    }
    let inner = Query {
        count: false,
        group: None,
        order: Order::Id,
        reverse: false,
        limit: None,
        after: None,
        ..q.clone()
    };
    if q.explain {
        return run_limited(base, &inner, opt, limit);
    }
    if let Some(page) = grouped_on_facts(base, q, key, opt, limit)? {
        return Ok(page);
    }
    if let Some(page) = moves_on_explorer(base, q, key, opt, limit)? {
        return Ok(page);
    }
    let all = run_all(base, &inner, opt)?;
    let unknown = |s: &str| {
        if s.is_empty() || s == "?" {
            "?".to_string()
        } else {
            s.to_string()
        }
    };
    let mut by: HashMap<String, (u64, BTreeSet<u64>)> = HashMap::new();
    let mut games: BTreeSet<u64> = BTreeSet::new();
    for r in &all.rows {
        let k = match key {
            GroupBy::Result => unknown(&r.result),
            // The date as the engine reads it: not a PGN date is unknown.
            GroupBy::Year | GroupBy::Month => {
                let n = if key == GroupBy::Year { 4 } else { 7 };
                match r.date.get(..n) {
                    Some(p) if !p.contains('?') && PgnDate::parse(&r.date).interval().is_some() => {
                        p.to_string()
                    }
                    _ => "?".to_string(),
                }
            }
            GroupBy::Event => unknown(&r.event),
            GroupBy::White => unknown(&r.white),
            GroupBy::Black => unknown(&r.black),
            GroupBy::Move => unknown(r.san.as_deref().unwrap_or("")),
        };
        let e = by.entry(k).or_default();
        e.0 = e.0.saturating_add(1);
        e.1.insert(r.game);
        games.insert(r.game);
    }
    let mut groups: Vec<Group> = by
        .into_iter()
        .map(|(key, (count, g))| Group {
            key,
            count,
            games: g.len() as u64,
        })
        .collect();
    groups.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));
    let total = groups.len() as u64;
    groups.truncate(limit as usize);
    Ok(Page {
        count: Some(all.rows.len() as u64),
        games: Some(games.len() as u64),
        rows: Vec::new(),
        next: None,
        groups: Some(groups),
        groups_total: Some(total),
        ..all
    })
}

/// `certify` (S3.7b): the page, plus the whole query answered by the
/// plan and by the reference interpreter, which must agree on every row
/// and on the unknown count.
fn certified(base: &Base, q: &Query, opt: &Options, limit: u32) -> Result<Page, VqlError> {
    if q.domain == Domain::Paths {
        return Err(VqlError::Invalid(
            "certify applies to games, occurrences and moves".into(),
        ));
    }
    let plain = Options {
        certify: false,
        verify: Verify::Sample,
        ..opt.clone()
    };
    let mut page = run_limited(base, q, &plain, limit)?;
    let whole = Query {
        after: None,
        count: false,
        explain: false,
        ..q.clone()
    };
    let planned = run_limited(
        base,
        &whole,
        &Options {
            reference: false,
            ..plain.clone()
        },
        u32::MAX,
    )?;
    let reference = run_limited(
        base,
        &whole,
        &Options {
            reference: true,
            ..plain.clone()
        },
        u32::MAX,
    )?;
    if planned.rows != reference.rows {
        let first = planned
            .rows
            .iter()
            .zip(&reference.rows)
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| planned.rows.len().min(reference.rows.len()));
        return Err(VqlError::Integrity(format!(
            "plan and reference differ: {} rows against {}, first difference at row {}",
            planned.rows.len(),
            reference.rows.len(),
            first.saturating_add(1)
        )));
    }
    let unknown = |p: &Page| p.certificate.as_ref().and_then(|c| c.unknown);
    let (pu, ru) = (unknown(&planned), unknown(&reference));
    if pu.is_some() && pu != ru {
        return Err(VqlError::Integrity(format!(
            "unknown versions: {pu:?} by I08, {ru:?} by the reference"
        )));
    }
    if let Some(c) = page.certificate.as_mut() {
        c.certified = Some(true);
        c.verification = Verify::Full.word();
        if c.unknown.is_none() {
            c.unknown = ru;
            c.unknown_how = "reference interpreter over the whole domain (certify)".into();
            if opt.list_unknown {
                c.unknown_versions = reference
                    .certificate
                    .as_ref()
                    .and_then(|r| r.unknown_versions.clone());
            }
        }
        if c.empty.is_none() {
            c.empty = Some(reference.rows.is_empty());
        }
        c.verdict = verdict(c);
        c.certainty = certainty(c);
    }
    Ok(page)
}

/// Every row of `q` in one pass, without pages (`limit` and `after` are
/// ignored): for exports and tools that need the whole answer, which a
/// sequence of pages would recompute from the start of each candidate
/// list. All the rows are held in memory.
///
/// # Errors
/// As [`run`].
pub fn run_all(base: &Base, q: &Query, opt: &Options) -> Result<Page, VqlError> {
    let q = Query {
        after: None,
        ..q.clone()
    };
    let opt = &opt.for_query(&q);
    if opt.full() {
        return certified(base, &q, opt, u32::MAX);
    }
    run_limited(base, &q, opt, u32::MAX)
}

fn run_limited(base: &Base, q: &Query, opt: &Options, limit: u32) -> Result<Page, VqlError> {
    if !super::IR_READ.contains(&q.vql.as_str()) {
        return Err(VqlError::Invalid(format!(
            "IR version {:?}, this engine reads {IR_VERSION}",
            q.vql
        )));
    }
    let generation = base.generation();
    let fp = fingerprint(q);
    let after: Option<Key> = match &q.after {
        None => None,
        Some(c) => {
            let raw = unhex(c).ok_or_else(|| VqlError::Cursor("not a cursor".into()))?;
            let c: Cursor = serde_json::from_slice(&raw)
                .map_err(|_| VqlError::Cursor("not a cursor".into()))?;
            if c.g != generation {
                return Err(VqlError::Cursor(format!(
                    "cursor of generation {}, base at {generation}: rerun the query",
                    c.g
                )));
            }
            if c.q != fp {
                return Err(VqlError::Cursor("cursor of another query".into()));
            }
            Some(c.k)
        }
    };
    if q.domain == Domain::Paths {
        if q.scope != Scope::Game {
            return Err(VqlError::Invalid("paths look in the main line only".into()));
        }
        return run_paths(base, q, opt, limit, generation, &fp, after);
    }
    if q.paths.is_some() {
        return Err(VqlError::Invalid("`paths from` is the paths domain".into()));
    }
    let filter = q.filter.as_ref().map(|f| compile(f, base)).transpose()?;
    let preds = q.filter.as_ref().map(conjuncts).unwrap_or_default();
    check_scope(q, &preds)?;

    // Row domains need a row predicate in the top-level conjunction:
    // rows are (version, ply) where it holds.
    let rows_domain = matches!(q.domain, Domain::Occurrences | Domain::Moves);
    if rows_domain
        && !preds.iter().any(|p| {
            matches!(
                p,
                Pred::Position { .. }
                    | Pred::Move { .. }
                    | Pred::Pattern { .. }
                    | Pred::Structure { .. }
                    | Pred::Material { .. }
                    | Pred::Opening { .. }
            )
        })
    {
        return Err(VqlError::Invalid(
            "occurrences and moves need a row predicate (`position`, `move`, `pattern`, \
             `material`, `structure`, `reaches opening`) in the top-level conjunction"
                .into(),
        ));
    }
    if let Some(c) = q.continuation {
        match q.domain {
            Domain::Occurrences => {}
            Domain::Moves if c.plies > 0 => {}
            Domain::Moves => {
                return Err(VqlError::Invalid("moves: continue 1 at least".into()));
            }
            _ => {
                return Err(VqlError::Invalid(
                    "`continue` applies to occurrences and moves".into(),
                ));
            }
        }
        if c.plies > MAX_CONTINUATION {
            return Err(VqlError::Invalid(format!(
                "continue {} > {MAX_CONTINUATION}",
                c.plies
            )));
        }
    }

    // Plan.
    let mut plan = Plan {
        ir: IR_VERSION.into(),
        strategy: "scan".into(),
        reason: String::new(),
        anchors: Vec::new(),
        verified: q
            .filter
            .as_ref()
            .map(|f| match f {
                Expr::And(v) => v
                    .iter()
                    .map(|x| serde_json::to_string(x).unwrap_or_default())
                    .collect(),
                other => vec![serde_json::to_string(other).unwrap_or_default()],
            })
            .unwrap_or_default(),
        candidates: 0,
        examined: 0,
        replayed: 0,
        matched: 0,
        library: library_of(q),
    };
    let mut narrowed: Option<BTreeSet<VersionId>> = None;
    // Versions where the column tables find a page's filter unknown (K20):
    // every one of the domain, outside versions aside.
    let mut col_unknown: Option<Vec<u64>> = None;
    // Count on the pre-aggregated totals (S4): no version, no fact read
    // but those changed since the build. Not when the unknown versions are
    // to be listed: the totals do not name them.
    let agg = if q.count
        && !rows_domain
        && q.scope == Scope::Game
        && !opt.reference
        && opt.budget.max_versions.is_none()
        && !opt.list_unknown
        && base.has_facts()
        && filter.as_ref().is_none_or(fact_only)
    {
        count_from_aggregates(base, q, filter.as_ref(), opt)?
    } else {
        None
    };
    // Filter decided on the column tables (K20): a count is decided there
    // without reading the versions; a page reads only the versions the
    // columns did not exclude. `fact_pass: Some(false)` keeps the former
    // paths (comparisons, tests).
    let col_eligible = !rows_domain
        && q.scope == Scope::Game
        && !opt.reference
        && opt.budget.max_versions.is_none()
        && opt.fact_pass.is_none()
        && opt.columns != Some(false)
        && agg.is_none()
        && base.has_columns()
        && filter.as_ref().is_some_and(|f| {
            colscan::col_only(f, base.has_move_columns(), base.has_position_columns())
        });
    // Where the indexes narrow to a few candidates, reading those costs
    // less than the columns: below a 32nd of the base (estimate), a count
    // the facts decide takes them; a page, which stops once full, below a
    // quarter, unless a tolerant (`~`) text predicate makes its
    // certificate slow to bound the unknown versions.
    // Only where it can change the choice (K24): a count whose filter the
    // facts alone do not decide, and a page with a tolerant predicate,
    // take the columns whatever the estimate, which costs a pass over the
    // tag index for `~`.
    let estimate_matters = filter.as_ref().is_some_and(|f| {
        if q.count {
            fact_only(f)
        } else {
            !colscan::tolerant(f)
        }
    });
    let estimate = match (&q.filter, col_eligible) {
        (Some(f), true) if opt.columns.is_none() && estimate_matters => {
            let mut planner = Planner::new(base);
            planner.scope = q.scope;
            planner.estimate(f)?
        }
        _ => None,
    };
    let all = base.version_count();
    let narrow_count = estimate.is_some_and(|n| n <= 256 || n.saturating_mul(32) < all);
    // A filter the record path decides only by replaying each candidate
    // (moves, positions) keeps it below about 2 000 candidates (K23).
    let replays = filter.as_ref().is_some_and(colscan::replays);
    let narrow_page = estimate
        .is_some_and(|n| n <= 256 || (n.saturating_mul(4) < all && (!replays || n <= 2048)))
        && !filter.as_ref().is_some_and(colscan::tolerant);
    let col_filter = filter
        .as_ref()
        .filter(|f| col_eligible && q.count && !(narrow_count && fact_only(f)));
    let col_list = filter
        .as_ref()
        .filter(|_| col_eligible && !q.count && !narrow_page);
    // Filtered count on what `ix_fact` holds (S4): the filter is decided on
    // the pre-computed facts, without reading the versions.
    let fact_filter = filter.as_ref().filter(|f| {
        q.count
            && !rows_domain
            && q.scope == Scope::Game
            && !opt.reference
            && opt.budget.max_versions.is_none()
            && base.has_facts()
            && fact_only(f)
            && agg.is_none()
            && col_filter.is_none()
            && col_list.is_none()
    });
    // A broad one is decided in one pass over the whole table: narrowing
    // it by the indexes would cost more than it saves.
    let mut fact_all = false;
    if opt.reference {
        plan.reason = "reference interpreter requested: no index".into();
    } else if let Some(a) = &agg {
        plan.reason = format!(
            "counted from the pre-aggregated totals (ix_agg, build {}, grouping {}, {} cells); \
             {} versions changed or published since the build decided one by one",
            a.build, a.grouping, a.cells, a.delta
        );
    } else if col_filter.is_some() {
        plan.reason = "filter on the facts, names and indexed tags: decided on the column \
                       tables (K20)"
            .into();
    } else if let Some(f) = col_list {
        // The columns narrow to the versions where the filter holds or is
        // unknown; the page reads and verifies those only.
        let skip = col_skip(base)?;
        let o = colscan::scan(base, f, opt, &|v| skip.contains(&v), 0, 0)?;
        col_unknown = Some(o.unknown.clone());
        let mut set: BTreeSet<VersionId> = o.matched.iter().map(|(v, _)| VersionId(*v)).collect();
        set.extend(o.unknown.iter().map(|v| VersionId(*v)));
        narrowed = Some(set);
        plan.reason = format!(
            "filter on the facts, names and indexed tags: candidates are the versions where \
             the column tables (K20) find it true or unknown ({} blocks read, {} skipped on \
             their bounds), then verified exactly",
            o.blocks.0, o.blocks.1
        );
    } else if let Some(f) = &q.filter {
        let mut planner = Planner::new(base);
        planner.scope = q.scope;
        fact_all = fact_filter.is_some()
            && match opt.fact_pass {
                Some(all) => all,
                None => planner
                    .estimate(f)?
                    .is_none_or(|n| n.saturating_mul(32) >= base.version_count()),
            };
        if !fact_all {
            narrowed = planner.candidates(f)?;
        }
        plan.anchors = std::mem::take(&mut planner.anchors);
        plan.reason = match (&narrowed, base.index_coverage().is_some()) {
            (Some(_), _) => "indexed predicates: candidates are the intersection (and) or \
                             union (or) of their index entries, then verified exactly"
                .into(),
            (None, true) => "no indexed predicate usable at the top level".into(),
            (None, false) => "no indexed predicate usable; secondary indexes absent \
                              (`gpv base reindex`)"
                .into(),
        };
    } else {
        plan.reason = "no filter".into();
    }
    // Unfiltered count of games (S4): decided without reading the versions.
    // Not for the reference interpreter, which stays the slow and faithful
    // path that certification compares to, nor under a version budget.
    let count_only = q.count
        && q.filter.is_none()
        && !rows_domain
        && !opt.reference
        && opt.budget.max_versions.is_none()
        && agg.is_none();
    // Game of each candidate, in the same order, when `count_only`.
    let mut count_games: Vec<u64> = Vec::new();
    let candidates: Vec<VersionId> = match narrowed {
        Some(mut set) => {
            let mut used: Vec<&str> = plan
                .anchors
                .iter()
                .filter(|a| a.read.is_some())
                .map(|a| a.index)
                .collect();
            used.sort_unstable();
            used.dedup();
            plan.strategy = if col_list.is_some() {
                "columns".into()
            } else {
                format!("index {}", used.join(" "))
            };
            // Versions outside the indexes (rewritten by a purge) are
            // always candidates.
            if let Some(c) = base.index_coverage() {
                set.extend(c.outside.iter().map(|v| VersionId(*v)));
            }
            let inactive = base.inactive_among(set.iter().copied())?;
            set.into_iter().filter(|v| !inactive.contains(v)).collect()
        }
        None if agg.is_some() => {
            plan.strategy = "count from pre-aggregated totals".into();
            Vec::new()
        }
        // Decided on the column tables, below.
        None if col_filter.is_some() => {
            plan.strategy = "columns".into();
            Vec::new()
        }
        // Every version is read from `ix_fact`, below.
        None if fact_all => Vec::new(),
        None if count_only => {
            // Unfiltered count (S4): every active version is one row; only
            // its game is needed, read from `game_versions` alone.
            let all = base.version_games()?;
            let inactive = base.inactive_among(all.iter().map(|(v, _)| *v))?;
            let kept: Vec<(VersionId, GameId)> = all
                .into_iter()
                .filter(|(v, _)| !inactive.contains(v))
                .collect();
            plan.strategy = "count from game_versions".into();
            plan.reason = "no filter: every active version counts once; versions not read".into();
            count_games = kept.iter().map(|(_, g)| g.0).collect();
            kept.into_iter().map(|(v, _)| v).collect()
        }
        None => {
            let all = base.version_ids()?;
            let inactive = base.inactive_among(all.iter().copied())?;
            all.into_iter().filter(|v| !inactive.contains(v)).collect()
        }
    };
    // Identifier order is relied upon: early stop of `order id` pages,
    // partial results under a budget, and the binary search of the
    // certificate's sample. Reordering them (S4 tried trajectory order for
    // counts) made the certificate report excluded versions wrongly.
    debug_assert!(
        candidates.is_sorted(),
        "candidates must stay in identifier order"
    );
    plan.candidates = candidates.len() as u64;
    let indexed = plan.strategy != "scan" && !count_only && agg.is_none();
    // Exact indexes (K01): candidates decided on I01 and the facts.
    let exact = if indexed && fact_filter.is_none() && !col_eligible {
        exact_plan(base, q, opt, &plan, rows_domain)?
    } else {
        None
    };
    // Occurrences of the exact position, sorted by version then ply.
    let exact_plies: Vec<crate::store::Occurrence> = match exact.as_ref().and_then(|x| x.key) {
        Some(key) => base.occurrences(&key)?,
        None => Vec::new(),
    };
    let exact_outside: BTreeSet<u64> = if exact.is_some() {
        base.index_coverage()
            .map(|c| c.outside.iter().copied().collect())
            .unwrap_or_default()
    } else {
        BTreeSet::new()
    };
    // Versions so decided: (version, rows, unknown), for the sample.
    let mut exact_done: Vec<(VersionId, usize, bool)> = Vec::new();

    // Evaluate, in increasing version order. `full`: every candidate was
    // examined, so unknown versions counted here cover them all.
    let mut full = true;
    let mut unknown_main = 0_u64;
    let mut unknown_list: Vec<u64> = Vec::new();
    let mut matches: BTreeMap<Key, Row> = BTreeMap::new();
    let mut count = 0_u64;
    let mut games: BTreeSet<u64> = BTreeSet::new();
    let mut incomplete = None;
    let keep_rows = !q.count && !q.explain;
    // Order `id`: rows come in key order, so a full page can stop, and
    // versions before the cursor need not be examined.
    let early = keep_rows && q.order == Order::Id && !q.reverse;
    if count_only {
        for (i, g) in count_games.iter().enumerate() {
            if i % 65_536 == 0 {
                opt.check_cancel()?;
            }
            games.insert(*g);
        }
        count = candidates.len() as u64;
        plan.examined = count;
    }
    if let Some(a) = &agg {
        count = a.count;
        unknown_main = a.unknown;
        plan.examined = a.delta;
    }
    // Count on the facts. Versions outside the indexes (rewritten by a
    // purge) have none: they are evaluated below, from their record.
    let mut rest: Option<Vec<VersionId>> = None;
    if let Some(f) = fact_filter {
        let outside: BTreeSet<u64> = base
            .index_coverage()
            .map(|c| c.outside.iter().copied().collect())
            .unwrap_or_default();

        let mut apply = |v: u64, fact: &Fact| {
            plan.examined = plan.examined.saturating_add(1);
            match eval_fact(f, fact) {
                Truth::True => {
                    count = count.saturating_add(1);
                    games.insert(fact.game);
                }
                Truth::Unknown => {
                    unknown_main = unknown_main.saturating_add(1);
                    if opt.list_unknown {
                        unknown_list.push(v);
                    }
                }
                Truth::False => {}
            }
        };
        // All: one pass over the table, active versions only; otherwise
        // (the indexes narrowed to a few candidates) one lookup each.
        let mut seen = vec![false; candidates.len()];
        if fact_all {
            let inactive = base.inactive_versions()?;
            // Versions already counted (a key may be in two segments).
            let mut done = crate::store::idset::IdSet::default();
            let mut n = 0_u64;
            let mut cancelled = false;
            base.index_scan(IX_FACT, |k, val| {
                n = n.wrapping_add(1);
                if n.is_multiple_of(65_536) && opt.check_cancel().is_err() {
                    cancelled = true;
                    return Err(crate::store::StoreError::Invalid("cancelled".into()));
                }
                let v = k
                    .try_into()
                    .map(u64::from_be_bytes)
                    .map_err(|_| crate::store::StoreError::corrupt("ix_fact key"))?;
                if inactive.contains(&v) || outside.contains(&v) {
                    return Ok(());
                }
                if done.insert(v) {
                    apply(v, &Fact::decode(val)?);
                }
                Ok(())
            })
            .or_else(|e| if cancelled { Ok(()) } else { Err(e) })?;
            opt.check_cancel()?;
        } else {
            // One sorted pass over `ix_fact` (K13).
            let facts = base.facts_sorted(&candidates)?;
            opt.check_cancel()?;
            for (i, (&v, fact)) in candidates.iter().zip(facts).enumerate() {
                if outside.contains(&v.0) {
                    continue;
                }
                if let Some(fact) = fact
                    && let Some(s) = seen.get_mut(i)
                {
                    *s = true;
                    apply(v.0, &fact);
                }
            }
        }
        rest = Some(if fact_all {
            let inactive = base.inactive_among(outside.iter().map(|v| VersionId(*v)))?;
            let r: Vec<VersionId> = outside
                .iter()
                .map(|v| VersionId(*v))
                .filter(|v| !inactive.contains(v))
                .collect();
            plan.candidates = plan.examined.saturating_add(r.len() as u64);
            r
        } else {
            candidates
                .iter()
                .zip(&seen)
                .filter(|(_, s)| !**s)
                .map(|(v, _)| *v)
                .collect()
        });
        plan.reason
            .push_str("; counted on the pre-computed facts (ix_fact): versions not read");
    }
    // Count on the column tables (K20). Versions outside the indexes are
    // evaluated below, from their record; a sample of the decided ones is
    // replayed on the records after the certificate.
    let mut col_sample: Vec<(u64, Truth)> = Vec::new();
    let col_seed = opt.seed.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
            ^ base.generation()
            ^ 0xC01_5CA4
    });
    if let Some(f) = col_filter {
        let skip = col_skip(base)?;
        let o = colscan::scan(
            base,
            f,
            opt,
            &|v| skip.contains(&v),
            usize::try_from(opt.sample_size()).unwrap_or(0),
            col_seed,
        )?;
        count = o.matched.len() as u64;
        games.extend(o.matched.iter().map(|(_, g)| *g));
        unknown_main = o.unknown.len() as u64;
        if opt.list_unknown {
            unknown_list = o.unknown;
        }
        plan.examined = o.decided;
        col_sample = o.sample;
        let outside: Vec<VersionId> = base
            .index_coverage()
            .map(|c| c.outside.iter().map(|v| VersionId(*v)).collect())
            .unwrap_or_default();
        let inactive = base.inactive_among(outside.iter().copied())?;
        let r: Vec<VersionId> = outside
            .into_iter()
            .filter(|v| !inactive.contains(v))
            .collect();
        plan.candidates = o.decided.saturating_add(r.len() as u64);
        rest = Some(r);
        plan.reason.push_str(&format!(
            "; {} blocks read, {} skipped on their bounds; decided without reading the versions",
            o.blocks.0, o.blocks.1
        ));
    }
    let examine: &[VersionId] = if count_only || agg.is_some() {
        &[]
    } else {
        rest.as_deref().unwrap_or(&candidates)
    };
    // Facts of the versions decided on the exact indexes, read in one
    // sorted pass (K13) when every candidate is examined; a page that may
    // stop early reads them one by one.
    let exact_facts: Option<Vec<Option<Fact>>> = match &exact {
        Some(_) if !early && opt.budget.max_versions.is_none() => Some(base.facts_sorted(examine)?),
        _ => None,
    };
    // Versions read by sorted batches (K18) when every candidate is
    // examined: a page that may stop early, or a budget, reads them one
    // by one.
    let batched = !early && opt.budget.max_versions.is_none();
    let mut exact_cursor = 0_usize;
    let mut batch: Vec<Option<StoredVersion>> = Vec::new();
    let mut batch_facts: Vec<Option<Fact>> = Vec::new();
    let mut batch_at = 0_usize;
    for (at, &v) in examine.iter().enumerate() {
        if early && after.is_some_and(|a| v.0 < a.1) {
            full = false;
            continue;
        }
        if early && matches.len() > limit as usize {
            full = false;
            break;
        }
        if let Some(max) = opt.budget.max_versions
            && plan.examined >= max
        {
            if opt.budget.partial {
                incomplete = Some(format!(
                    "{} of {} candidate versions examined, in identifier order",
                    plan.examined, plan.candidates
                ));
                full = false;
                break;
            }
            return Err(VqlError::Budget(format!(
                "{max} versions examined of {} candidates; raise the budget or ask \
                 for a partial result",
                plan.candidates
            )));
        }
        opt.check_cancel()?;
        plan.examined = plan.examined.saturating_add(1);
        // A count needs only how many rows (K27): counted on the sorted
        // occurrences without building them. A page keeps its rows.
        let mut decided = None;
        let mut counted = None;
        if let Some(x) = &exact
            && !exact_outside.contains(&v.0)
        {
            let fact = match &exact_facts {
                Some(all) => all.get(at).copied().flatten(),
                None => base.fact(v)?,
            };
            let moves = q.domain == Domain::Moves;
            if keep_rows {
                decided = exact_hits(x, v, fact, moves, &exact_plies);
                counted = decided.as_ref().map(|(h, u, g)| (h.len(), *u, *g));
            } else {
                counted = exact_count(x, v, fact, moves, &exact_plies, &mut exact_cursor);
            }
        }
        if let Some((n, unknown, _)) = counted {
            exact_done.push((v, n, unknown));
        }
        // Nothing to show: the version is not read.
        if !keep_rows && let Some((n, unknown, game)) = counted {
            if n == 0 {
                if unknown {
                    unknown_main = unknown_main.saturating_add(1);
                    if opt.list_unknown && unknown_list.len() < MAX_LIMIT as usize {
                        unknown_list.push(v.0);
                    }
                }
            } else {
                if q.count {
                    games.insert(game);
                }
                count = count.saturating_add(n as u64);
            }
            continue;
        }
        let read = if batched {
            if at >= batch_at.saturating_add(batch.len()) {
                let end = at.saturating_add(VERSION_BATCH).min(examine.len());
                let ids = examine.get(at..end).unwrap_or_default();
                batch = base.versions_sorted(ids)?;
                if !opt.reference {
                    batch_facts = base.facts_sorted(ids)?;
                }
                batch_at = at;
            }
            batch
                .get_mut(at.saturating_sub(batch_at))
                .and_then(Option::take)
        } else {
            base.version(v)?
        };
        // Not for a version rewritten by a purge: its facts may be stale.
        let fact = if batched
            && !base
                .index_coverage()
                .is_some_and(|c| c.outside.contains(&v.0))
        {
            batch_facts
                .get(at.saturating_sub(batch_at))
                .copied()
                .flatten()
        } else {
            None
        };
        let Some(stored) = read else {
            no_record(base, v, "the candidates of the query")?;
            continue;
        };
        let mut ctx = Ctx::new(base, stored);
        ctx.fact = fact;
        ctx.scope = q.scope;
        let (hits, unknown) = match decided {
            Some((h, u, _)) => (h, u),
            None => row_hits(&mut ctx, q, filter.as_ref(), rows_domain)?,
        };
        if hits.is_empty() {
            if unknown {
                unknown_main = unknown_main.saturating_add(1);
                if opt.list_unknown && unknown_list.len() < MAX_LIMIT as usize {
                    unknown_list.push(v.0);
                }
            }
            plan.replayed = plan.replayed.saturating_add(ctx.replayed);
            continue;
        }
        // `reverse` (K16) negates the known keys; unknown ones stay last.
        let flip = |k: i64| {
            if q.reverse {
                0_i64.saturating_sub(k)
            } else {
                k
            }
        };
        let sort_key = match q.order {
            Order::Id if q.reverse => flip(i64::try_from(ctx.v.id.0).unwrap_or(i64::MAX)),
            Order::Id => 0,
            Order::Date => ctx
                .tag_meta()
                .date
                .interval()
                .map_or(i64::MAX, |(a, e)| if q.reverse { flip(e) } else { a }),
            Order::Elo => {
                let meta = ctx.meta()?;
                match (&meta.white.rating, &meta.black.rating) {
                    (Some(w), Some(b)) => {
                        // Sum of the ratings (same order as the mean),
                        // then the end of the date's period; unknown
                        // dates last.
                        let sum = i64::from(w.value).saturating_add(i64::from(b.value));
                        let day = meta
                            .date
                            .interval()
                            .map_or(0, |(_, e)| e.clamp(0, i64::from(u32::MAX)));
                        flip(0_i64.saturating_sub(sum.saturating_mul(1 << 32).saturating_add(day)))
                    }
                    _ => i64::MAX,
                }
            }
        };
        if q.count {
            games.insert(ctx.v.game.0);
        }
        for hit in hits {
            count = count.saturating_add(1);
            let (ply_key, ply) = match hit {
                Hit::Game => (0, None),
                Hit::Main(i) => (u32::try_from(i).unwrap_or(u32::MAX), u16::try_from(i).ok()),
                Hit::Var(l, o) => {
                    let (rank, start) =
                        ctx.vars()?.get(l).map_or((0, 0), |x| (x.rank, x.start_ply));
                    (
                        (u32::from(rank).saturating_add(1) << 16)
                            | u32::try_from(o).unwrap_or(0xFFFF),
                        u16::try_from(o).ok().and_then(|o| start.checked_add(o)),
                    )
                }
            };
            let key: Key = (sort_key, ctx.v.id.0, ctx.v.game.0, ply_key);
            if !keep_rows || after.is_some_and(|a| key <= a) {
                continue;
            }
            if matches.len() > limit as usize
                && matches.last_key_value().is_some_and(|(k, _)| *k < key)
            {
                continue;
            }
            let k = q.continuation.map(|c| usize::from(c.plies));
            let (san, line, variation) = match hit {
                Hit::Game => (None, None, None),
                Hit::Main(i) => {
                    let san = if q.domain == Domain::Moves {
                        ctx.san_at(i)?
                    } else {
                        None
                    };
                    let line = match k {
                        Some(k) => {
                            let mut l = Vec::new();
                            for j in i..i.saturating_add(k) {
                                match ctx.san_at(j)? {
                                    Some(x) => l.push(x),
                                    None => break,
                                }
                            }
                            Some(l)
                        }
                        None => None,
                    };
                    (san, line, None)
                }
                Hit::Var(l, o) => {
                    let san = if q.domain == Domain::Moves {
                        ctx.var_san(l, o)?
                    } else {
                        None
                    };
                    let line = match k {
                        Some(k) => {
                            let mut out = Vec::new();
                            for j in o..o.saturating_add(k) {
                                match ctx.var_san(l, j)? {
                                    Some(x) => out.push(x),
                                    None => break,
                                }
                            }
                            Some(out)
                        }
                        None => None,
                    };
                    let loc = ctx.vars()?.get(l).map(|x| VarLoc {
                        rank: x.rank.saturating_add(1),
                        path: x.path.iter().map(|r| r.saturating_add(1)).collect(),
                        start_ply: x.start_ply,
                    });
                    (san, line, loc)
                }
            };
            let origin = (q.scope != Scope::Game).then(|| {
                if matches!(hit, Hit::Var(..)) {
                    "variation"
                } else {
                    "game"
                }
                .to_string()
            });
            matches.insert(
                key,
                Row {
                    game: ctx.v.game.0,
                    version: ctx.v.id.0,
                    ply,
                    san,
                    line,
                    origin,
                    variation,
                    white: ctx.tag("White").unwrap_or("?").into(),
                    black: ctx.tag("Black").unwrap_or("?").into(),
                    date: ctx.tag_meta().date.raw.clone(),
                    result: ctx
                        .tag("Result")
                        .or(ctx.v.termination.as_deref())
                        .unwrap_or("*")
                        .into(),
                    event: ctx.tag("Event").unwrap_or("?").into(),
                },
            );
            // Keep one more than the page to know whether a next page
            // exists.
            if matches.len() > (limit as usize).saturating_add(1) {
                matches.pop_last();
            }
        }
        plan.replayed = plan.replayed.saturating_add(ctx.replayed);
    }
    plan.matched = count;
    if fact_filter.is_some() || col_filter.is_some() {
        unknown_list.sort_unstable();
        unknown_list.truncate(MAX_LIMIT as usize);
    }
    // A cursor skips rows of examined versions too.
    let full = full && after.is_none();
    let excluded_by: Vec<&'static str> = if indexed {
        let mut v: Vec<&'static str> = plan
            .anchors
            .iter()
            .filter(|a| a.read.is_some())
            .map(|a| a.index)
            .collect();
        if col_list.is_some() {
            v.push("K20");
        }
        v.sort_unstable();
        v.dedup();
        v
    } else {
        Vec::new()
    };
    let mut certificate = certificate(
        base,
        q,
        filter.as_ref(),
        rows_domain,
        opt,
        &candidates,
        excluded_by,
        (full, unknown_main, unknown_list),
        col_unknown.as_deref(),
        (
            fact_filter.is_some(),
            if col_filter.is_some() {
                Some("every version of the domain was decided on the column tables (K20)")
            } else if agg.is_some() {
                Some(
                    "every version of the domain was counted in the pre-aggregated totals \
                     (ix_agg), or decided one by one when changed since",
                )
            } else if fact_all {
                Some("every version of the domain was decided on its pre-computed facts (ix_fact)")
            } else {
                None
            },
        ),
    )?;
    // Versions decided on the column tables: a sample is replayed on the
    // records and must give the same truth (K01).
    if !col_sample.is_empty() {
        let vs: Vec<VersionId> = col_sample.iter().map(|(v, _)| VersionId(*v)).collect();
        let replayed = replay_all(base, q, filter.as_ref(), rows_domain, opt, &vs)?;
        for ((v, want), got) in col_sample.iter().zip(replayed) {
            let Some((hits, u)) = got else {
                no_record(base, VersionId(*v), "the column tables")?;
                continue;
            };
            let got = if hits > 0 {
                Truth::True
            } else if u {
                Truth::Unknown
            } else {
                Truth::False
            };
            if got != *want {
                return Err(VqlError::Integrity(format!(
                    "version {v}: {got:?} on its record, {want:?} on the column tables \
                     (sample seed {col_seed})"
                )));
            }
            certificate.sample.confirmed = certificate.sample.confirmed.saturating_add(1);
        }
        plan.reason.push_str(&format!(
            "; {} decided versions read, replayed and confirmed",
            certificate.sample.confirmed
        ));
    }
    // Versions decided by the exact indexes: a sample is replayed and
    // must give the same rows (K01).
    if !exact_done.is_empty() {
        let mut rng = SplitMix(certificate.sample.seed ^ 0x5EED_0E8A_C7ED_0001);
        let len = exact_done.len() as u64;
        let target = opt.sample_size().min(len);
        let mut picked = BTreeSet::new();
        while (picked.len() as u64) < target {
            picked.insert(rng.next().checked_rem(len).unwrap_or(0));
        }
        let chosen: Vec<(VersionId, usize, bool)> = picked
            .into_iter()
            .filter_map(|i| {
                usize::try_from(i)
                    .ok()
                    .and_then(|i| exact_done.get(i))
                    .copied()
            })
            .collect();
        let vs: Vec<VersionId> = chosen.iter().map(|(v, _, _)| *v).collect();
        let replayed = replay_all(base, q, filter.as_ref(), rows_domain, opt, &vs)?;
        for ((v, n, unknown), got) in chosen.into_iter().zip(replayed) {
            let Some((hits, u)) = got else {
                no_record(base, v, "the exact indexes")?;
                continue;
            };
            if hits != n || u != unknown {
                return Err(VqlError::Integrity(format!(
                    "version {}: {} rows ({}) on replay, {n} ({}) from the exact indexes \
                     (sample seed {})",
                    v.0,
                    hits,
                    if u { "unknown" } else { "known" },
                    if unknown { "unknown" } else { "known" },
                    certificate.sample.seed
                )));
            }
            certificate.sample.confirmed = certificate.sample.confirmed.saturating_add(1);
        }
        plan.reason.push_str(&format!(
            "; {} versions decided on the exact indexes (I01, I05) and the facts without \
             reading them, {} of them read, replayed and confirmed",
            exact_done.len(),
            certificate.sample.confirmed
        ));
    }
    certificate.empty = if full { Some(count == 0) } else { None };
    if incomplete.is_some() {
        certificate.empty = None;
    }
    // An empty answer always says whether it is certain (K14): when the
    // indexes could not count the unknown versions, every version of the
    // domain is evaluated without index. Not under a version budget.
    if certificate.empty == Some(true)
        && certificate.unknown.is_none()
        && !opt.reference
        && !q.explain
        && opt.budget.max_versions.is_none()
    {
        let reference = run_limited(
            base,
            &Query {
                after: None,
                ..q.clone()
            },
            &Options {
                reference: true,
                certify: false,
                ..opt.clone()
            },
            limit,
        )?;
        let r = reference.certificate.as_ref();
        if !reference.rows.is_empty() || reference.count.is_some_and(|n| n > 0) {
            return Err(VqlError::Integrity(
                "the indexes found nothing, the reference interpreter found rows".into(),
            ));
        }
        certificate.unknown = r.and_then(|c| c.unknown);
        certificate.unknown_how =
            "empty answer: every version of the domain evaluated without index".into();
        if opt.list_unknown {
            certificate.unknown_versions = r.and_then(|c| c.unknown_versions.clone());
        }
    }
    certificate.verdict = verdict(&certificate);
    certificate.certainty = certainty(&certificate);

    // `matches` holds at most limit + 1 rows: one more means a next page.
    let mut rows: Vec<(Key, Row)> = matches.into_iter().collect();
    let page = limit as usize;
    let next = if rows.len() > page {
        rows.truncate(page);
        rows.last().map(|(k, _)| {
            hex(&serde_json::to_vec(&Cursor {
                g: generation,
                q: fp.clone(),
                k: *k,
            })
            .unwrap_or_default())
        })
    } else {
        None
    };
    Ok(Page {
        base: hex(&base.database()),
        generation,
        scope: "active versions",
        domain: q.domain,
        order: q.order,
        rows: if keep_rows {
            rows.into_iter().map(|(_, r)| r).collect()
        } else {
            Vec::new()
        },
        count: q.count.then_some(count),
        games: q
            .count
            .then_some(agg.as_ref().map_or(games.len() as u64, |a| a.games)),
        paths: Vec::new(),
        transposition: None,
        next,
        completeness: if incomplete.is_some() {
            "incomplete"
        } else {
            "complete"
        },
        coverage: incomplete,
        plan: q.explain.then_some(plan),
        certificate: Some(certificate),
        groups: None,
        groups_total: None,
    })
}

/// Plain reading of a certificate.
/// One word for the verdict (K14).
fn certainty(c: &Certificate) -> &'static str {
    match (c.empty, c.unknown) {
        (None, _) => "partial",
        (Some(_), Some(0)) => "certain",
        (Some(_), Some(_)) => "uncertain",
        (Some(_), None) => "not_counted",
    }
}

fn verdict(c: &Certificate) -> String {
    let v = verdict_body(c);
    if c.verification == "none" {
        format!("{v}; not verified (verify none): no version was replayed on its record")
    } else {
        v
    }
}

fn verdict_body(c: &Certificate) -> String {
    let unknown = match c.unknown {
        Some(0) => "no version is unknown".to_string(),
        Some(n) => format!("{n} versions are unknown (missing data or cut game): they could match"),
        None => "unknown versions not counted (certify counts them)".to_string(),
    };
    match c.empty {
        Some(true) if c.unknown == Some(0) => format!(
            "empty, certain: none of the {} versions of the domain matches; {unknown}",
            c.domain
        ),
        Some(true) => format!("empty for the known data: none matches; {unknown}"),
        Some(false) if c.unknown == Some(0) => {
            format!("complete: every version of the domain is decided; {unknown}")
        }
        Some(false) => format!("rows found; {unknown}"),
        None => format!("this page alone does not settle the whole query; {unknown}"),
    }
}

/// Small deterministic generator for the sample (SplitMix64).
struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// The certificate of an answer (S3.7b).
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn certificate(
    base: &Base,
    q: &Query,
    filter: Option<&CExpr>,
    rows_domain: bool,
    opt: &Options,
    candidates: &[VersionId],
    excluded_by: Vec<&'static str>,
    main: (bool, u64, Vec<u64>),
    columns: Option<&[u64]>,
    facts: (bool, Option<&'static str>),
) -> Result<Certificate, VqlError> {
    let (full, unknown_main, unknown_list) = main;
    // `facts.0`: the filter is decided on `ix_fact` (S4); `facts.1`: every
    // active version was decided (facts or totals), so `unknown_main`
    // covers the whole domain, and how.
    let (on_facts, whole) = facts;
    let whole = whole.filter(|_| full);
    let inactive = base.inactive_versions()?;
    let domain = base.version_count().saturating_sub(inactive.len() as u64);
    let indexed = !excluded_by.is_empty();
    let excluded = if indexed {
        domain.saturating_sub(candidates.len() as u64)
    } else {
        0
    };
    // (true somewhere, unknown somewhere) for one version.
    let judge = |v: VersionId| -> Result<Option<(bool, bool)>, VqlError> {
        opt.check_cancel()?;
        let Some(stored) = base.version(v)? else {
            no_record(base, v, "the indexes of missing data")?;
            return Ok(None);
        };
        let mut ctx = Ctx::new(base, stored);
        ctx.scope = q.scope;
        let (hits, unknown) = row_hits(&mut ctx, q, filter, rows_domain)?;
        Ok(Some((!hits.is_empty(), unknown)))
    };
    // The same, from `ix_fact` when the filter reads only it (S4). Not for
    // the sample below, which checks the indexes against the records.
    let judge_fast = |v: VersionId| -> Result<Option<(bool, bool)>, VqlError> {
        if on_facts
            && let Some(f) = filter
            && fact_only(f)
            && let Some(fact) = base.fact(v)?
        {
            opt.check_cancel()?;
            let t = eval_fact(f, &fact);
            return Ok(Some((t == Truth::True, t == Truth::Unknown)));
        }
        judge(v)
    };

    // A curated player alone (or its negation): counted from curation.
    let curated_side = match (&q.filter, opt.reference) {
        (Some(f), false) => match f {
            Expr::Pred(Pred::Player { side, .. }) => Some(*side),
            Expr::Not(x) => match x.as_ref() {
                Expr::Pred(Pred::Player { side, .. }) => Some(*side),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    };
    // Unknown versions over the whole domain.
    // Not needed when every version was decided on its facts.
    let (superset, exact) = match (&q.filter, opt.reference) {
        (Some(f), false) if whole.is_none() && columns.is_none() => {
            let mut planner = Planner::new(base);
            planner.scope = q.scope;
            (planner.unknown_superset(f)?, planner.exact_unknown(f)?)
        }
        _ => (None, None),
    };
    let outside: BTreeSet<VersionId> = base
        .index_coverage()
        .map(|c| c.outside.iter().map(|v| VersionId(*v)).collect())
        .unwrap_or_default();
    let (unknown, unknown_how, listed) = if filter.is_none() {
        (
            Some(0),
            "no filter: nothing can be unknown".to_string(),
            Vec::new(),
        )
    } else if let Some(how) = whole {
        (Some(unknown_main), how.to_string(), unknown_list)
    } else if let Some(u) = columns {
        // A page narrowed by the column tables (K20): they found the
        // filter unknown on exactly these versions; those outside the
        // indexes are evaluated.
        let mut n = 0_u64;
        let mut list = Vec::new();
        let mut add = |v: u64| {
            n = n.saturating_add(1);
            if opt.list_unknown && list.len() < MAX_LIMIT as usize {
                list.push(v);
            }
        };
        for v in u {
            add(*v);
        }
        for v in &outside {
            if !inactive.contains(&v.0) && matches!(judge(*v)?, Some((false, true))) {
                add(v.0);
            }
        }
        list.sort_unstable();
        (
            Some(n),
            "column tables (K20): the filter is unknown on exactly these versions, those \
             outside the indexes evaluated"
                .to_string(),
            list,
        )
    } else if let Some(side) = curated_side {
        // A curated player (K14): unknown wherever no mention of that side
        // is attributed (names missing or not attributed); the few
        // attributed versions are evaluated.
        let color = match side {
            Side::White => Some(crate::curation::Color::White),
            Side::Black => Some(crate::curation::Color::Black),
            Side::Either => None,
        };
        let attributed: Vec<VersionId> = base
            .attributed_versions(color)?
            .into_iter()
            .filter(|v| !inactive.contains(&v.0))
            .collect();
        let mut judged_unknown = BTreeSet::new();
        for &v in &attributed {
            if matches!(judge(v)?, Some((false, true))) {
                judged_unknown.insert(v);
            }
        }
        let n = domain
            .saturating_sub(attributed.len() as u64)
            .saturating_add(judged_unknown.len() as u64);
        let mut list = Vec::new();
        if opt.list_unknown {
            for v in base.version_ids()? {
                if list.len() >= MAX_LIMIT as usize {
                    break;
                }
                if !inactive.contains(&v.0)
                    && (judged_unknown.contains(&v) || attributed.binary_search(&v).is_err())
                {
                    list.push(v.0);
                }
            }
        }
        (
            Some(n),
            format!(
                "curation: no attributed name on that side in {} versions (unknown); the {} \
                 attributed versions were evaluated",
                domain.saturating_sub(attributed.len() as u64),
                attributed.len()
            ),
            list,
        )
    } else if let Some((e, either)) = &exact {
        // Read from I08; versions outside the indexes are evaluated. A
        // name on either side (`either`) may still hold on the other side:
        // only where I03 made the version a candidate, which is evaluated;
        // elsewhere the sample below checks that the index missed none.
        let (mut n, mut list) = (0_u64, Vec::new());
        for v in e.union(&outside) {
            if inactive.contains(&v.0) {
                continue;
            }
            let judged = outside.contains(v)
                || (*either && (!indexed || candidates.binary_search(v).is_ok()));
            let unknown = if judged {
                matches!(judge(*v)?, Some((false, true)))
            } else {
                true
            };
            if unknown {
                n = n.saturating_add(1);
                if opt.list_unknown && list.len() < MAX_LIMIT as usize {
                    list.push(v.0);
                }
            }
        }
        (
            Some(n),
            if *either {
                "I08: a name is missing on exactly these versions, less those where I03 finds \
                 the other side (evaluated)"
                    .to_string()
            } else {
                "I08: the field of the predicate is missing on exactly these versions".to_string()
            },
            list,
        )
    } else if let Some(u) = &superset {
        let mut set = u.clone();
        set.extend(outside.iter().copied());
        let (mut n, mut evaluated, mut list) = (0_u64, 0_u64, Vec::new());
        for v in set {
            if inactive.contains(&v.0) {
                continue;
            }
            evaluated = evaluated.saturating_add(1);
            let decided = if outside.contains(&v) {
                judge(v)?
            } else {
                judge_fast(v)?
            };
            if let Some((false, true)) = decided {
                n = n.saturating_add(1);
                if opt.list_unknown && list.len() < MAX_LIMIT as usize {
                    list.push(v.0);
                }
            }
        }
        (
            Some(n),
            format!(
                "I08: the {evaluated} versions where a predicate of the filter lacks data \
                 (or the game is cut) were evaluated"
            ),
            list,
        )
    } else if full && !indexed {
        (
            Some(unknown_main),
            "every version of the domain was evaluated".to_string(),
            unknown_list,
        )
    } else if full && opt.reference {
        (
            Some(unknown_main),
            "reference interpreter over the whole domain".to_string(),
            unknown_list,
        )
    } else {
        (
            None,
            if opt.reference || !full {
                "not counted: this page did not examine the whole domain"
            } else {
                "not counted: a predicate I08 cannot bound (curated player, tag outside \
                 I05), or I08 absent (`gpv base reindex`)"
            }
            .to_string(),
            Vec::new(),
        )
    };

    // Sample of the excluded versions, re-evaluated without index: none
    // may match; outside the unknown superset, none may be unknown.
    let seed = opt.seed.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
            ^ base.generation()
    });
    let mut checked = 0_u64;
    let bound = base.version_id_bound();
    if indexed && excluded > 0 && bound > 0 {
        let mut rng = SplitMix(seed);
        let target = opt.sample_size().min(excluded);
        let mut seen = std::collections::HashSet::new();
        let mut attempts = target.saturating_mul(64).saturating_add(256);
        // Drawn in rounds, each replayed in parallel (K24), then checked in
        // the order drawn: the same versions as one at a time.
        let mut judged: std::collections::VecDeque<(VersionId, Option<(bool, bool)>)> =
            std::collections::VecDeque::new();
        loop {
            if judged.is_empty() {
                let mut round = Vec::new();
                while (round.len() as u64) < target.saturating_sub(checked) && attempts > 0 {
                    attempts = attempts.saturating_sub(1);
                    let v = VersionId(rng.next().checked_rem(bound).unwrap_or(0));
                    if candidates.binary_search(&v).is_ok()
                        || inactive.contains(&v.0)
                        || !seen.insert(v)
                    {
                        continue;
                    }
                    round.push(v);
                }
                if round.is_empty() {
                    break;
                }
                let replayed = replay_all(base, q, filter, rows_domain, opt, &round)?;
                judged.extend(
                    round
                        .into_iter()
                        .zip(replayed.into_iter().map(|r| r.map(|(n, u)| (n > 0, u)))),
                );
            }
            let Some((v, got)) = judged.pop_front() else {
                break;
            };
            if checked >= target {
                break;
            }
            let Some((t, unknown)) = got else {
                continue;
            };
            checked = checked.saturating_add(1);
            if t {
                return Err(VqlError::Integrity(format!(
                    "version {} matches the filter, but the indexes {} excluded it \
                     (sample seed {seed})",
                    v.0,
                    excluded_by.join(" ")
                )));
            }
            if unknown && columns.is_some() {
                return Err(VqlError::Integrity(format!(
                    "version {} is unknown, but the column tables find the filter false \
                     (sample seed {seed})",
                    v.0
                )));
            }
            if unknown && superset.as_ref().is_some_and(|u| !u.contains(&v)) {
                return Err(VqlError::Integrity(format!(
                    "version {} is unknown, but I08 does not record the missing data \
                     (sample seed {seed})",
                    v.0
                )));
            }
        }
    }

    let records = base.unpublished_records()?;
    Ok(Certificate {
        domain,
        candidates: candidates.len() as u64,
        excluded,
        excluded_by,
        unknown,
        unknown_how,
        unknown_versions: opt.list_unknown.then_some(listed),
        sample: SampleCheck {
            checked,
            confirmed: 0,
            seed,
        },
        not_searched: NotSearched {
            inactive_versions: inactive.len() as u64,
            rejected_records: records.rejected,
            not_published_records: records.not_published,
            purged_records: records.purged,
            variations: if q.scope == Scope::Game {
                "not searched (in game)"
            } else {
                "searched"
            },
            comments: "not searched: VQL 0.1 has no comment predicate",
        },
        empty: None,
        certified: None,
        verification: opt.verification().word(),
        verdict: String::new(),
        certainty: "partial",
    })
}

fn fen_key(fen: &str) -> Result<PositionKey, VqlError> {
    let f = crate::fen::import_classical(fen)
        .map_err(|e| VqlError::Invalid(format!("position: {e}")))?;
    Ok(PositionKey::new(&f.board, RuleFamily::Classical))
}

/// Domain `paths` (G06, FIN05): for each occurrence of `from` in an active
/// version, the first arrival at `to` within `within` half-moves of the
/// same version, unless `from` comes back first (that later occurrence
/// then gives the path: a path never passes through its anchor again).
/// Paths are grouped by their moves; a transposition is two distinct
/// paths or more. Rows are ordered by occurrences (decreasing), length,
/// then moves; the cursor is an offset in that order, on the pinned
/// generation.
#[allow(clippy::too_many_lines)]
fn run_paths(
    base: &Base,
    q: &Query,
    opt: &Options,
    limit: u32,
    generation: u64,
    fp: &str,
    after: Option<Key>,
) -> Result<Page, VqlError> {
    let spec = q
        .paths
        .as_ref()
        .ok_or_else(|| VqlError::Invalid("paths need `from fen ... to fen ...`".into()))?;
    if spec.within == 0 || spec.within > MAX_WITHIN {
        return Err(VqlError::Invalid(format!(
            "within {}: 1 to {MAX_WITHIN} half-moves",
            spec.within
        )));
    }
    if q.continuation.is_some() || q.order != Order::Id || q.reverse {
        return Err(VqlError::Invalid(
            "paths take neither `continue` nor `order by`: they are ordered by occurrences".into(),
        ));
    }
    let (from, to) = (fen_key(&spec.from)?, fen_key(&spec.to)?);
    if from == to {
        return Err(VqlError::Invalid(
            "from and to are the same position: a repetition, not a transposition".into(),
        ));
    }
    let filter = q.filter.as_ref().map(|f| compile(f, base)).transpose()?;
    let mut plan = Plan {
        ir: IR_VERSION.into(),
        strategy: "scan".into(),
        reason: String::new(),
        anchors: Vec::new(),
        verified: q
            .filter
            .iter()
            .map(|f| serde_json::to_string(f).unwrap_or_default())
            .collect(),
        candidates: 0,
        examined: 0,
        replayed: 0,
        matched: 0,
        library: library_of(q),
    };
    // Both positions must occur: I01 for each, with the game filter.
    let mut anchors = vec![
        Expr::Pred(Pred::Position {
            fen: spec.from.clone(),
        }),
        Expr::Pred(Pred::Position {
            fen: spec.to.clone(),
        }),
    ];
    anchors.extend(q.filter.iter().cloned());
    let narrowed = if opt.reference {
        plan.reason = "reference interpreter requested: no index".into();
        None
    } else {
        let mut planner = Planner::new(base);
        planner.scope = q.scope;
        let n = planner.candidates(&Expr::And(anchors))?;
        plan.anchors = std::mem::take(&mut planner.anchors);
        plan.reason = "both positions through I01, with the game filter".into();
        n
    };
    let candidates: Vec<VersionId> = match narrowed {
        Some(mut set) => {
            plan.strategy = "index I01".into();
            if let Some(c) = base.index_coverage() {
                set.extend(c.outside.iter().map(|v| VersionId(*v)));
            }
            let inactive = base.inactive_among(set.iter().copied())?;
            set.into_iter().filter(|v| !inactive.contains(v)).collect()
        }
        None => {
            let all = base.version_ids()?;
            let inactive = base.inactive_among(all.iter().copied())?;
            all.into_iter().filter(|v| !inactive.contains(v)).collect()
        }
    };
    plan.candidates = candidates.len() as u64;

    let within = usize::from(spec.within);
    let mut agg: BTreeMap<Vec<String>, (u64, BTreeSet<u64>)> = BTreeMap::new();
    let mut all_games: BTreeSet<u64> = BTreeSet::new();
    let mut incomplete = None;
    for v in candidates {
        if let Some(max) = opt.budget.max_versions
            && plan.examined >= max
        {
            if opt.budget.partial {
                incomplete = Some(format!(
                    "{} of {} candidate versions examined, in identifier order",
                    plan.examined, plan.candidates
                ));
                break;
            }
            return Err(VqlError::Budget(format!(
                "{max} versions examined of {} candidates",
                plan.candidates
            )));
        }
        opt.check_cancel()?;
        plan.examined = plan.examined.saturating_add(1);
        let Some(stored) = base.version(v)? else {
            no_record(base, v, "the candidates of the query")?;
            continue;
        };
        let mut ctx = Ctx::new(base, stored);
        let t = match &filter {
            Some(f) => ctx.eval(f)?,
            None => Truth::True,
        };
        if t != Truth::True {
            plan.replayed = plan.replayed.saturating_add(ctx.replayed);
            continue;
        }
        let keys = ctx.keys()?.to_vec();
        let last = keys.len().saturating_sub(1);
        for i in (0..keys.len()).filter(|i| keys.get(*i) == Some(&from)) {
            for j in i.saturating_add(1)..=i.saturating_add(within).min(last) {
                let k = keys.get(j);
                if k == Some(&from) {
                    break;
                }
                if k == Some(&to) {
                    let mut path = Vec::with_capacity(j.saturating_sub(i));
                    for p in i..j {
                        if let Some(x) = ctx.san_at(p)? {
                            path.push(x);
                        }
                    }
                    let e = agg.entry(path).or_default();
                    e.0 = e.0.saturating_add(1);
                    e.1.insert(ctx.v.game.0);
                    all_games.insert(ctx.v.game.0);
                    plan.matched = plan.matched.saturating_add(1);
                    break;
                }
            }
        }
        plan.replayed = plan.replayed.saturating_add(ctx.replayed);
    }
    let mut rows: Vec<PathRow> = agg
        .into_iter()
        .map(|(san, (occurrences, g))| PathRow {
            san,
            occurrences,
            games: g.len() as u64,
        })
        .collect();
    rows.sort_by(|a, b| {
        b.occurrences
            .cmp(&a.occurrences)
            .then(a.san.len().cmp(&b.san.len()))
            .then_with(|| a.san.cmp(&b.san))
    });
    let distinct = rows.len();
    let offset = after.map_or(0, |k| usize::try_from(k.1).unwrap_or(usize::MAX));
    let end = offset.saturating_add(limit as usize).min(distinct);
    let next = (end < distinct && !q.count && !q.explain).then(|| {
        hex(&serde_json::to_vec(&Cursor {
            g: generation,
            q: fp.to_string(),
            k: (0, end as u64, 0, 0),
        })
        .unwrap_or_default())
    });
    let page: Vec<PathRow> = if q.count || q.explain {
        Vec::new()
    } else {
        rows.into_iter()
            .skip(offset)
            .take(end.saturating_sub(offset))
            .collect()
    };
    Ok(Page {
        base: hex(&base.database()),
        generation,
        scope: "active versions",
        domain: Domain::Paths,
        order: Order::Id,
        rows: Vec::new(),
        count: q.count.then_some(distinct as u64),
        games: q.count.then_some(all_games.len() as u64),
        paths: page,
        transposition: Some(distinct >= 2),
        next,
        completeness: if incomplete.is_some() {
            "incomplete"
        } else {
            "complete"
        },
        coverage: incomplete,
        plan: q.explain.then_some(plan),
        certificate: None,
        groups: None,
        groups_total: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elo(cmp: Cmp, value: u16) -> CExpr {
        CExpr::P(CPred::Elo {
            white: true,
            cmp,
            value,
        })
    }

    fn cell(white: Elo) -> Cell {
        Cell {
            result: GameResult::Draw,
            plies: None,
            elo_white: white,
            elo_black: Elo::Any,
            date: None,
        }
    }

    #[test]
    fn a_band_cut_by_the_bound_is_undecided() {
        let band = cell(Elo::Span(2700, 2749));
        assert_eq!(eval_cell(&elo(Cmp::Ge, 2700), &band), Some(Truth::True));
        assert_eq!(eval_cell(&elo(Cmp::Gt, 2749), &band), Some(Truth::False));
        assert_eq!(eval_cell(&elo(Cmp::Lt, 2700), &band), Some(Truth::False));
        assert_eq!(eval_cell(&elo(Cmp::Gt, 2700), &band), None);
        assert_eq!(eval_cell(&elo(Cmp::Eq, 2710), &band), None);
        assert_eq!(eval_cell(&elo(Cmp::Eq, 2650), &band), Some(Truth::False));
        assert_eq!(eval_cell(&elo(Cmp::Ne, 2650), &band), Some(Truth::True));
        assert_eq!(
            eval_cell(&elo(Cmp::Ge, 2700), &cell(Elo::Absent)),
            Some(Truth::Unknown)
        );
        // A field outside the grouping, unless another operand decides.
        let black = CExpr::P(CPred::Elo {
            white: false,
            cmp: Cmp::Ge,
            value: 2000,
        });
        assert_eq!(eval_cell(&black, &band), None);
        let and = CExpr::And(vec![black, elo(Cmp::Lt, 2700)]);
        assert_eq!(eval_cell(&and, &band), Some(Truth::False));
        let or = CExpr::Or(vec![
            CExpr::P(CPred::Plies {
                cmp: Cmp::Gt,
                value: 0,
            }),
            elo(Cmp::Ge, 2700),
        ]);
        assert_eq!(eval_cell(&or, &band), Some(Truth::True));
    }
}
