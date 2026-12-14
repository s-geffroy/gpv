//! VQL, the query language of GP-V (QL01), version 0.1.
//!
//! A query is written as text ([`parse`]) or as JSON (the serialised
//! [`Query`], for programs and SDKs: no string concatenation, FIN13). Both
//! give the same typed, versioned representation, GP-V-IR: [`Query`]. It
//! is independent of storage; [`exec`] runs it on a base, read-only.
//!
//! Semantics (`docs/VQL.md`):
//! - domain: active versions of the pinned generation (QL03); `games`
//!   gives one row per game, `occurrences` one per (version, ply) of an
//!   anchoring position;
//! - three-valued logic (Kleene, A05, FIN14): a predicate on an absent
//!   value is `Unknown`; `where` keeps only `True`; `not` keeps `Unknown`;
//!   `is unknown` is explicit;
//! - dates: `certain` (the whole period of the written date lies in the
//!   interval) or `possible` (they overlap), always explicit;
//! - total, deterministic order; opaque cursor bound to the generation and
//!   to the query (QL05); limits never truncate silently (QL06).

pub mod describe;
pub mod exec;
pub mod library;
pub mod parse;
pub mod plan;

use serde::{Deserialize, Serialize};

/// Version of GP-V-IR produced by this module.
pub const IR_VERSION: &str = "0.3";

/// Earlier IR versions this engine still reads (0.2 only added
/// predicates, 0.3 `reverse` and `group`: an earlier query means the
/// same).
pub const IR_READ: &[&str] = &["0.1", "0.2", "0.3"];

/// A query (GP-V-IR).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    /// IR version, [`IR_VERSION`].
    pub vql: String,
    /// What a row is.
    pub domain: Domain,
    /// Where positions are looked for: the main line (default), analysis
    /// variations, or both (G10).
    #[serde(default)]
    pub scope: Scope,
    /// Return only the exact number of rows.
    #[serde(default)]
    pub count: bool,
    /// Return the plan with the measured counts (no rows).
    #[serde(default)]
    pub explain: bool,
    /// Filter; absent: every row of the domain.
    #[serde(default)]
    pub filter: Option<Expr>,
    /// Order (ties broken by identifiers).
    #[serde(default)]
    pub order: Order,
    /// The order reversed (K16): `order by id desc`, `order by date desc`
    /// (most recent first), `order by elo asc` (weakest first). Unknown
    /// dates and ratings stay last.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reverse: bool,
    /// `count … by KEY` (K16): the count of each value of `KEY` instead of
    /// one total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupBy>,
    /// Page size (default 100, at most 500, FIN12).
    #[serde(default)]
    pub limit: Option<u32>,
    /// How the answer is checked against the records (K22), when the
    /// query says it (`verify none|sample|full`); else the option's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<Verify>,
    /// Cursor of the previous page.
    #[serde(default)]
    pub after: Option<String>,
    /// Continuation of each row (G05, `occurrences` and `moves`).
    #[serde(default)]
    pub continuation: Option<Continuation>,
    /// Paths searched (domain `paths`, G06).
    #[serde(default)]
    pub paths: Option<PathSpec>,
}

/// How an answer is checked against the records (K22). Whatever the
/// level, the unknown versions are counted and the level is stated in the
/// certificate (`verification`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verify {
    /// No version is replayed: the answer rests on the indexes and column
    /// tables alone.
    None,
    /// A random sample of the versions decided without their record is
    /// replayed on it (32 of each kind); a mismatch fails the query.
    #[default]
    Sample,
    /// The whole query is answered again by the reference interpreter,
    /// without index, and compared (formerly `certify`).
    Full,
}

impl Verify {
    /// The word of VQL and of the certificate.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Sample => "sample",
            Self::Full => "full",
        }
    }
}

/// Continuation of a row: the moves played from its ply, in the same
/// version (G05, FIN05).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Continuation {
    /// Number of moves `k` (0 allowed for `occurrences` only).
    pub plies: u16,
    /// `false` (default, A06): exactly `k` moves, rows with fewer are left
    /// out; `true`: up to `k`, ending at the end of the main line.
    #[serde(default)]
    pub up_to: bool,
}

/// Paths between two positions (transpositions, G06, FIN05).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathSpec {
    /// Anchor position (FEN).
    pub from: String,
    /// Target position (FEN).
    pub to: String,
    /// Longest path, in half-moves (1 to 40).
    pub within: u16,
}

/// What a result row is (QL03).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    /// One row per game (its active version).
    Games,
    /// One row per (version, ply) where the anchoring position occurs.
    Occurrences,
    /// One row per (version, ply) of a main-line move: the move played
    /// from the position at that ply.
    Moves,
    /// One row per distinct path between two positions (`paths`).
    Paths,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(b: &bool) -> bool {
    !*b
}

/// Key of a grouped count (K16).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupBy {
    /// The result (`1-0`, `0-1`, `1/2-1/2`, `*`).
    Result,
    /// The year of the date (`?` if unknown).
    Year,
    /// Year and month of the date (`?` where unknown).
    Month,
    /// The `Event` tag.
    Event,
    /// The `White` tag.
    White,
    /// The `Black` tag.
    Black,
    /// The move played (domain `moves`): an opening explorer.
    Move,
}

/// Order of rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// Game identifier, then version and ply.
    #[default]
    Id,
    /// Start of the date's period, unknown dates last; then identifiers.
    Date,
    /// Mean rating of the two players, highest first (games where one is
    /// unknown last), then the most recent date; then identifiers.
    Elo,
}

/// Where positions are looked for (G10).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Main line only: played occurrences (I01).
    #[default]
    Game,
    /// Analysis variations only (I06): never played occurrences.
    Variations,
    /// Both; each row says where it comes from.
    All,
}

/// A boolean expression.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expr {
    /// All true (Kleene).
    And(Vec<Expr>),
    /// At least one true (Kleene).
    Or(Vec<Expr>),
    /// Negation; `Unknown` stays `Unknown`.
    Not(Box<Expr>),
    /// A predicate.
    Pred(Pred),
}

/// Side of a game.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// White.
    White,
    /// Black.
    Black,
    /// Either side.
    Either,
}

/// How a text is compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextOp {
    /// Equal after search normalisation (NFC, spaces collapsed).
    Exact,
    /// Contained, ignoring case and accents.
    Fuzzy,
}

/// How a partial date is compared with an interval (FIN14).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateMode {
    /// The whole period of the date lies in the interval.
    Certain,
    /// The period of the date overlaps the interval.
    Possible,
}

/// A numeric comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cmp {
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `=`
    Eq,
    /// `!=`
    Ne,
    /// `>=`
    Ge,
    /// `>`
    Gt,
}

impl Cmp {
    /// Applies the comparison.
    #[must_use]
    pub fn holds<T: Ord>(self, a: T, b: T) -> bool {
        match self {
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Eq => a == b,
            Self::Ne => a != b,
            Self::Ge => a >= b,
            Self::Gt => a > b,
        }
    }
}

/// A field that may be unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    /// White's name.
    White,
    /// Black's name.
    Black,
    /// Date.
    Date,
    /// Result.
    Result,
    /// White's rating.
    EloWhite,
    /// Black's rating.
    EloBlack,
}

/// One constraint of a pattern.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatternItem {
    /// A piece of a colour stands on at least one of the squares.
    Piece {
        /// `white` or `black`.
        color: Side,
        /// `K`, `Q`, `R`, `B`, `N` or `P`.
        piece: char,
        /// Squares (`d5`).
        squares: Vec<String>,
    },
    /// Every square listed is empty.
    Empty {
        /// Squares.
        squares: Vec<String>,
    },
    /// No piece of this kind and colour stands on any of the squares
    /// (forbidden squares).
    No {
        /// `white` or `black`.
        color: Side,
        /// `K`, `Q`, `R`, `B`, `N` or `P`.
        piece: char,
        /// Squares.
        squares: Vec<String>,
    },
    /// Number of pieces of this kind and colour on the board.
    Count {
        /// `white` or `black`.
        color: Side,
        /// `K`, `Q`, `R`, `B`, `N` or `P`.
        piece: char,
        /// Comparison.
        cmp: Cmp,
        /// Value.
        value: u8,
    },
    /// Side to move.
    ToMove {
        /// `white` or `black`.
        color: Side,
    },
    /// Castling rights (FEN letters `KQkq`; `-` none).
    Castling {
        /// `exact`: exactly these rights; `has`: at least these; `lacks`:
        /// none of these.
        op: CastlingOp,
        /// Rights.
        rights: String,
    },
    /// En passant: `Some(square)`, a legal en passant capture onto that
    /// square exists (CH02); `None`, no legal en passant capture exists.
    EnPassant {
        /// Target square, or none.
        square: Option<String>,
    },
}

/// How castling rights are compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CastlingOp {
    /// Exactly these rights.
    Exact,
    /// At least these rights.
    Has,
    /// None of these rights.
    Lacks,
}

/// What a game's opening classification is compared on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassField {
    /// Opening name.
    Name,
    /// ECO code.
    Eco,
}

/// A predicate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pred {
    /// A player's name as written on a side.
    Name {
        /// Side.
        side: Side,
        /// Comparison.
        op: TextOp,
        /// Name.
        value: String,
    },
    /// A side's mention is attributed by curation to the player entity
    /// `id` (or, with `links`, to one linked to it by `SameEntity`).
    /// Unknown when a mention of the side is not attributed.
    Player {
        /// Side.
        side: Side,
        /// Player entity.
        id: u64,
        /// Follow `SameEntity` links.
        #[serde(default)]
        links: bool,
    },
    /// Declared result: `1-0`, `0-1`, `1/2-1/2` or `*`.
    Result {
        /// Value.
        value: String,
    },
    /// Date in an interval of PGN dates (`1990`, `1990.03`, `1990.03.15`).
    Date {
        /// Certain or possible.
        mode: DateMode,
        /// Start; its period's first day.
        from: String,
        /// End; its period's last day.
        to: String,
    },
    /// Any header tag (`Event`, `Site`, `ECO`, `Opening`...).
    Tag {
        /// Tag name, case-sensitive as in PGN.
        name: String,
        /// Comparison.
        op: TextOp,
        /// Value.
        value: String,
    },
    /// Rating of a side, in the rating system of its source.
    Elo {
        /// `white` or `black`.
        side: Side,
        /// Comparison.
        cmp: Cmp,
        /// Value.
        value: u16,
    },
    /// Number of main-line half-moves.
    Plies {
        /// Comparison.
        cmp: Cmp,
        /// Value.
        value: u32,
    },
    /// The main line reaches the exact position (CH02) at some ply (in
    /// `occurrences` and `moves`: at the row's ply).
    Position {
        /// FEN.
        fen: String,
    },
    /// The game starts from the standard position with these moves (SAN).
    Line {
        /// Moves, separated by spaces; move numbers allowed.
        san: String,
    },
    /// This move is played (in `games`: somewhere in the main line; in
    /// `occurrences` and `moves`: at the row's ply). SAN, resolved in the
    /// position where it is tried.
    Move {
        /// Move (SAN).
        san: String,
    },
    /// Some position occurs at least `min` times in the main line
    /// (observed repetition, Q16; exact key, CH02).
    Repetition {
        /// Minimum number of occurrences (2 or more).
        min: u8,
    },
    /// These moves are played consecutively somewhere in the main line;
    /// each group of `then` is played later, in order, consecutively
    /// within the group, with any number of half-moves in between.
    ContainsMoves {
        /// Moves (SAN), resolved in each position where they are tried.
        san: String,
        /// Later groups of moves (SAN), in order; empty: none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        then: Vec<String>,
    },
    /// Some position of the main line satisfies every item.
    Pattern {
        /// Items.
        items: Vec<PatternItem>,
    },
    /// Some position reached bears an opening name of the library
    /// (`=` exact, `~` folded substring). In `occurrences` and `moves`:
    /// the row's position.
    Opening {
        /// Comparison.
        op: TextOp,
        /// Name.
        name: String,
    },
    /// The game's opening classification: the last position of the main
    /// line that bears a name in the library (as the Lichess explorer
    /// does). The `Opening` and `ECO` tags are other fields.
    Classification {
        /// Name or ECO code.
        field: ClassField,
        /// Low bound (or the value, for `=` and `~`).
        value: String,
        /// High bound of `eco in A..B` (inclusive).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        high: Option<String>,
        /// `=` or `~` (folded substring; ECO: prefix).
        op: TextOp,
    },
    /// Some position reached has a named pawn structure of the library,
    /// for `white` (as defined) or `black` (colours swapped, board
    /// mirrored). In `occurrences` and `moves`: the row's position.
    Structure {
        /// Name.
        name: String,
        /// For whom.
        side: Side,
    },
    /// Some position of the main line has exactly this material
    /// (`KRPkr`: upper case white, lower case black, kings included).
    Material {
        /// Material.
        spec: String,
    },
    /// The field has no usable value.
    Unknown {
        /// Field.
        field: Field,
    },
    /// Provenance (Q29): the origin of the source the version was read
    /// from (`=` exact after normalization, `~` folded substring), as
    /// recorded at import (file path or `origin` given to the API).
    Source {
        /// Comparison.
        op: TextOp,
        /// Origin text.
        value: String,
    },
    /// Provenance (Q29): the version was read from source `id`.
    SourceId {
        /// Source identifier.
        id: u64,
    },
    /// Trajectory duplicate (Q39, DQ02): another active version, of
    /// another game, has exactly the same moves from the same position.
    SharesMoves,
    /// Curation link (Q39, CUR02): the game has an active game link
    /// (same encounter, duplicate, correction, fragment, continuation,
    /// replay) to another game.
    Linked,
}

/// Why a query is refused or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VqlError {
    /// Syntax error, with the byte offset in the text.
    Syntax {
        /// Offset.
        at: usize,
        /// Message.
        message: String,
    },
    /// Valid syntax, invalid meaning (unknown field, bad FEN, illegal
    /// line...).
    Invalid(String),
    /// The cursor does not belong to this query or generation (QL05).
    Cursor(String),
    /// The budget was exhausted and a partial result was not requested
    /// (QL06).
    Budget(String),
    /// Error of the base.
    Store(String),
    /// Two ways of answering disagree (S3.7b): an index excluded a
    /// version that matches, or the plan differs from the reference.
    /// Never silenced: the base or the engine is at fault.
    Integrity(String),
    /// Stopped by the host (`Options::cancel`, `gpv_cancel`).
    Cancelled,
    /// The engine failed (a replay thread panicked): not the query's
    /// fault.
    Internal(String),
}

impl core::fmt::Display for VqlError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Syntax { at, message } => write!(f, "syntax error at {at}: {message}"),
            Self::Invalid(m) => write!(f, "invalid query: {m}"),
            Self::Cursor(m) => write!(f, "invalid cursor: {m}"),
            Self::Budget(m) => write!(f, "budget exhausted: {m}"),
            Self::Store(m) => write!(f, "base: {m}"),
            Self::Integrity(m) => write!(f, "integrity: {m}"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::Internal(m) => write!(f, "internal error: {m}"),
        }
    }
}

impl std::error::Error for VqlError {}

/// Longest GP-V-IR text read (a VQL text of 64 KiB gives less).
const MAX_IR: usize = 1 << 20;

/// Reads a query given as GP-V-IR (JSON). What the text form cannot say
/// is refused: an empty conjunction or disjunction, a pattern item on no
/// square. Nesting is bounded by the JSON reader; squares, pieces, dates
/// and results are checked when the query is compiled, as for a text.
///
/// # Errors
/// [`VqlError::Invalid`].
pub fn from_ir(text: &str) -> Result<Query, VqlError> {
    if text.len() > MAX_IR {
        return Err(VqlError::Invalid("GP-V-IR longer than 1 MiB".into()));
    }
    let q: Query =
        serde_json::from_str(text).map_err(|e| VqlError::Invalid(format!("GP-V-IR: {e}")))?;
    if let Some(f) = &q.filter {
        check_expr(f)?;
    }
    Ok(q)
}

fn check_expr(e: &Expr) -> Result<(), VqlError> {
    match e {
        Expr::And(v) | Expr::Or(v) if v.is_empty() => {
            Err(VqlError::Invalid("GP-V-IR: empty `and` or `or`".into()))
        }
        Expr::And(v) | Expr::Or(v) => v.iter().try_for_each(check_expr),
        Expr::Not(x) => check_expr(x),
        Expr::Pred(Pred::Pattern { items }) => {
            let empty = items.iter().any(|i| {
                matches!(i, PatternItem::Piece { squares, .. }
                    | PatternItem::Empty { squares }
                    | PatternItem::No { squares, .. } if squares.is_empty())
            });
            if empty {
                return Err(VqlError::Invalid("GP-V-IR: pattern on no square".into()));
            }
            Ok(())
        }
        Expr::Pred(_) => Ok(()),
    }
}

impl From<crate::store::StoreError> for VqlError {
    fn from(e: crate::store::StoreError) -> Self {
        Self::Store(e.to_string())
    }
}

pub use parse::{parse, pointed};
