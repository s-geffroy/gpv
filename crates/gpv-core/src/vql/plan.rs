//! Rule-based planner with estimated cardinalities (QL02, G03, FIN04).
//!
//! The planner computes, for a filter, a set of candidate versions that
//! contains every version where the filter is true (never fewer: an index
//! narrows, the exact evaluation decides). Leaves:
//! - `position`, `line`: I01 (occurrences; `line` fixes the ply);
//! - `white`/`black`/`player`: I03 (`=` by key, `~` through the name
//!   dictionary);
//! - `date`: I04 (range on the first day, then the last day checked);
//! - `result`, `elo`, selected tags: I05;
//! - `move`, `contains moves`: I02 (shifted lists);
//! - `reaches opening`, `classification`: I01 on the named positions;
//! - `pattern`, `material`, `structure`: I07, a scan of the pawn and
//!   material signatures of every trajectory (no false negative: each
//!   state of the main line is tested on what the signature records).
//!
//! `and` intersects its indexed children, read in increasing estimated
//! size; a child estimated more than [`SKIP_RATIO`] times larger than the
//! set already obtained is not read (it is verified on the candidates
//! instead). `or` unites its children, only if all are indexed. `not` is
//! never indexed. Estimates come from block indexes, without reading a
//! block, and are reported apart from the sizes read (EXPLAIN).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::exec::{date_bounds, fold, line_moves, san_tokens};
use super::{Cmp, DateMode, Expr, PatternItem, Pred, Side, TextOp, VqlError};
use crate::catalog::VersionId;
use crate::meta::{GameResult, normalize_name};
use crate::position::{PositionKey, RuleFamily};
use crate::store::Base;
use crate::store::index::{
    self, INDEXED_TAGS, IX_DATE, IX_ELO, IX_NAME, IX_NAMES, IX_PLIES, IX_RESULT, IX_TAG, IX_TAGS,
};

/// A child estimated larger than this many times the current set is
/// verified rather than read.
pub const SKIP_RATIO: u64 = 32;

/// A leaf considered by the planner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Anchor {
    /// Predicate (GP-V-IR).
    pub predicate: String,
    /// Index: `I01`, `I03`, `I04` or `I05`.
    pub index: &'static str,
    /// Estimated entries, from block indexes (`None` for I01, whose
    /// postings are read to be counted).
    pub estimate: Option<u64>,
    /// Versions read, if it was read.
    pub read: Option<u64>,
}

type Set = BTreeSet<VersionId>;

/// What a pattern requires of the pawns and the material of one position,
/// as far as a signature (I07) can tell: a necessary condition.
#[derive(Clone, Debug, Default)]
pub struct StateTest {
    pawn_any: Vec<(usize, u64)>,
    pawn_none: [u64; 2],
    empty: u64,
    piece_any: Vec<(usize, usize, u64)>,
    counts: Vec<(usize, usize, Cmp, u32)>,
    material: Option<[[u8; 6]; 2]>,
}

fn piece_slot(c: char) -> Option<usize> {
    "PNBRQK".find(c.to_ascii_uppercase())
}

fn color_slot(s: Side) -> Option<usize> {
    match s {
        Side::White => Some(0),
        Side::Black => Some(1),
        Side::Either => None,
    }
}

fn mask(squares: &[String]) -> u64 {
    squares
        .iter()
        .filter_map(|s| s.parse::<cozy_chess::Square>().ok())
        .fold(0, |m, sq| m | (1_u64 << (sq as u32)))
}

impl StateTest {
    /// Necessary condition of a pattern.
    #[must_use]
    pub fn of_items(items: &[PatternItem]) -> Self {
        let mut t = Self::default();
        for it in items {
            match it {
                PatternItem::Piece {
                    color,
                    piece,
                    squares,
                } => {
                    if let (Some(c), Some(k)) = (color_slot(*color), piece_slot(*piece)) {
                        if k == 0 {
                            t.pawn_any.push((c, mask(squares)));
                        } else {
                            t.piece_any.push((c, k, mask(squares)));
                        }
                    }
                }
                PatternItem::Empty { squares } => t.empty |= mask(squares),
                PatternItem::No {
                    color,
                    piece,
                    squares,
                } => {
                    if let (Some(c), Some(0)) = (color_slot(*color), piece_slot(*piece))
                        && let Some(m) = t.pawn_none.get_mut(c)
                    {
                        *m |= mask(squares);
                    }
                }
                PatternItem::Count {
                    color,
                    piece,
                    cmp,
                    value,
                } => {
                    if let (Some(c), Some(k)) = (color_slot(*color), piece_slot(*piece)) {
                        t.counts.push((c, k, *cmp, u32::from(*value)));
                    }
                }
                PatternItem::ToMove { .. }
                | PatternItem::Castling { .. }
                | PatternItem::EnPassant { .. } => {}
            }
        }
        t
    }

    /// Necessary (and sufficient) condition of an exact material.
    #[must_use]
    pub fn of_material(spec: &str) -> Self {
        let mut m = [[0_u8; 6]; 2];
        for c in spec.chars().filter(|c| !c.is_whitespace()) {
            let side = usize::from(c.is_ascii_lowercase());
            if let Some(k) = piece_slot(c)
                && let Some(x) = m.get_mut(side).and_then(|r| r.get_mut(k))
            {
                *x = x.saturating_add(1);
            }
        }
        Self {
            material: Some(m),
            ..Self::default()
        }
    }

    /// Constrains nothing a signature records.
    #[must_use]
    pub fn is_vacuous(&self) -> bool {
        self.pawn_any.is_empty()
            && self.pawn_none == [0, 0]
            && self.empty == 0
            && self.piece_any.is_empty()
            && self.counts.is_empty()
            && self.material.is_none()
    }

    /// Could a position with this signature state satisfy the pattern?
    #[must_use]
    pub fn holds(&self, st: &index::SigState) -> bool {
        let [wp, bp] = st.pawns;
        let pawns = |c: usize| st.pawns.get(c).copied().unwrap_or(0);
        let count = |c: usize, k: usize| {
            st.counts
                .get(c)
                .and_then(|r| r.get(k))
                .copied()
                .unwrap_or(0)
        };
        self.pawn_any.iter().all(|(c, m)| pawns(*c) & m != 0)
            && self
                .pawn_none
                .iter()
                .enumerate()
                .all(|(c, m)| pawns(c) & m == 0)
            && (wp | bp) & self.empty == 0
            && self
                .piece_any
                .iter()
                .all(|(c, k, m)| count(*c, *k) >= 1 && m & !(wp | bp) != 0)
            && self
                .counts
                .iter()
                .all(|(c, k, cmp, v)| cmp.holds(u32::from(count(*c, *k)), *v))
            && self.material.is_none_or(|m| m == st.counts)
    }
}

/// Signature tests of a predicate (alternatives), if I07 can narrow it.
fn sig_tests(p: &Pred) -> Result<Option<Vec<StateTest>>, VqlError> {
    let tests = match p {
        Pred::Pattern { items } => vec![StateTest::of_items(items)],
        Pred::Material { spec } => vec![StateTest::of_material(spec)],
        Pred::Structure { name, side } => super::library::structure(name, *side)?
            .iter()
            .map(|items| StateTest::of_items(items))
            .collect(),
        _ => return Ok(None),
    };
    Ok((!tests.iter().any(StateTest::is_vacuous)).then_some(tests))
}

/// Last day must be at most / at least this value.
#[derive(Clone, Copy)]
enum Post {
    None,
    EndAtMost(u32),
    EndAtLeast(u32),
}

/// Index ranges answering a leaf.
struct Ranges {
    index: &'static str,
    table: &'static str,
    ranges: Vec<(Vec<u8>, Vec<u8>)>,
    post: Post,
}

/// Planner state for one query.
pub struct Planner<'a> {
    base: &'a Base,
    ix: bool,
    moves: bool,
    sigs: bool,
    /// Dictionary keys matched by a tolerant text predicate, by (table,
    /// value prefix, folded needle): the planner asks more than once.
    fuzzy: BTreeMap<FuzzySlot, Vec<Vec<u8>>>,
    /// Leaves considered, in the order they were.
    pub anchors: Vec<Anchor>,
    /// Where `position` looks (G10): I01, I06, or both.
    pub scope: super::Scope,
    vars: bool,
    absent: bool,
    /// `ix_plies` covers every version (S4).
    plies: bool,
    absent_sets: BTreeMap<u8, Set>,
}

/// Codes of I08 under which a leaf can be unknown (S3.7b); `None` if I08
/// cannot bound it: curated attributions change without reindexing, and
/// tags outside I05 are not recorded.
fn absent_codes_of(p: &Pred) -> Option<Vec<u8>> {
    use crate::store::index::absent as a;
    let sides = |side: Side, w: u8, b: u8| match side {
        Side::White => vec![w],
        Side::Black => vec![b],
        Side::Either => vec![w, b],
    };
    Some(match p {
        Pred::Name { side, .. } => sides(*side, a::WHITE, a::BLACK),
        Pred::Player { .. } => return None,
        Pred::Result { .. } => vec![a::RESULT],
        Pred::Date { .. } => vec![a::DATE],
        Pred::Tag { name, .. } => {
            let i = INDEXED_TAGS.iter().position(|t| t == name)?;
            vec![a::TAG.saturating_add(u8::try_from(i).ok()?)]
        }
        Pred::Elo { side, .. } => sides(*side, a::ELO_WHITE, a::ELO_BLACK),
        // On the moves: unknown only past a cut.
        Pred::Plies { .. }
        | Pred::Position { .. }
        | Pred::Line { .. }
        | Pred::Move { .. }
        | Pred::Repetition { .. }
        | Pred::ContainsMoves { .. }
        | Pred::Pattern { .. }
        | Pred::Opening { .. }
        | Pred::Classification { .. }
        | Pred::Structure { .. }
        | Pred::Material { .. } => vec![a::CUT],
        // `is unknown`, provenance, shared moves and links are always
        // true or false.
        Pred::Unknown { .. }
        | Pred::Source { .. }
        | Pred::SourceId { .. }
        | Pred::SharesMoves
        | Pred::Linked => Vec::new(),
    })
}

/// (dictionary table, value prefix, folded needle).
type FuzzySlot = (&'static str, Vec<u8>, String);

/// Most dictionary entries a tolerant (`~`) text predicate is looked up
/// by; beyond, it is evaluated on the versions (K15).
const MAX_FUZZY_KEYS: usize = 4096;

fn prefix_range(p: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut high = p.to_vec();
    high.extend_from_slice(&[0xFF; 16]);
    (p.to_vec(), high)
}

fn describe(p: &Pred) -> String {
    serde_json::to_string(p).unwrap_or_default()
}

impl<'a> Planner<'a> {
    /// A planner for `base`; the secondary indexes are used only if the
    /// manifest declares them complete.
    #[must_use]
    pub fn new(base: &'a Base) -> Self {
        Self {
            base,
            ix: base.index_coverage().is_some(),
            moves: base.index_coverage().is_some_and(|c| c.moves),
            sigs: base.index_coverage().is_some_and(|c| c.sigs),
            vars: base.index_coverage().is_some_and(|c| c.vars),
            absent: base.index_coverage().is_some_and(|c| c.absent),
            plies: base.index_coverage().is_some_and(|c| c.plies),
            absent_sets: BTreeMap::new(),
            scope: super::Scope::Game,
            fuzzy: BTreeMap::new(),
            anchors: Vec::new(),
        }
    }

    /// Keys of the dictionary `table` whose text, after `prefix`, contains
    /// the folded `needle` (K15): read in one parallel pass, only the
    /// matches kept.
    fn fuzzy_keys(
        &mut self,
        table: &'static str,
        prefix: Vec<u8>,
        needle: String,
    ) -> Result<&Vec<Vec<u8>>, VqlError> {
        let slot = (table, prefix, needle);
        if !self.fuzzy.contains_key(&slot) {
            let (_, prefix, needle) = &slot;
            let keys = self.base.dictionary_keys_where(table, |t| {
                t.strip_prefix(prefix.as_slice())
                    .is_some_and(|v| fold(&String::from_utf8_lossy(v)).contains(needle.as_str()))
            })?;
            self.fuzzy.insert(slot.clone(), keys);
        }
        self.fuzzy
            .get(&slot)
            .ok_or_else(|| VqlError::Store("dictionary".into()))
    }

    #[allow(clippy::too_many_lines)]
    fn ranges(&mut self, p: &Pred) -> Result<Option<Ranges>, VqlError> {
        if !self.ix {
            return Ok(None);
        }
        Ok(match p {
            Pred::Name { side, op, value } => {
                let colors: &[u8] = match side {
                    Side::White => &[0],
                    Side::Black => &[1],
                    Side::Either => &[0, 1],
                };
                let keys: Vec<Vec<u8>> = match op {
                    TextOp::Exact => vec![index::name_key(&normalize_name(value)).to_vec()],
                    TextOp::Fuzzy => {
                        let needle = fold(value);
                        if needle.is_empty() {
                            return Ok(None);
                        }
                        self.fuzzy_keys(IX_NAMES, Vec::new(), needle)?.clone()
                    }
                };
                // Too many matching names (a needle found in most of them):
                // the index would cost more than a scan that stops early.
                if keys.len() > MAX_FUZZY_KEYS {
                    return Ok(None);
                }
                let mut ranges = Vec::new();
                for k in keys {
                    for c in colors {
                        let mut low = k.clone();
                        low.push(*c);
                        ranges.push(prefix_range(&low));
                    }
                }
                Some(Ranges {
                    index: "I03",
                    table: IX_NAME,
                    ranges,
                    post: Post::None,
                })
            }
            Pred::Date { mode, from, to } => {
                let s = date_bounds(from, true)?;
                let e = date_bounds(to, false)?;
                let day =
                    |d: i64| index::day_key(d.max(0)).map_err(|e| VqlError::Invalid(e.to_string()));
                let end = u32::from_be_bytes(day(e)?);
                let start = u32::from_be_bytes(day(s)?);
                let (low, post) = match mode {
                    DateMode::Certain => (day(s)?, Post::EndAtMost(end)),
                    // A date's period is at most 366 days long.
                    DateMode::Possible => (day(s.saturating_sub(366))?, Post::EndAtLeast(start)),
                };
                Some(Ranges {
                    index: "I04",
                    table: IX_DATE,
                    ranges: vec![(low.to_vec(), day(e.saturating_add(1))?.to_vec())],
                    post,
                })
            }
            Pred::Result { value } => {
                let r = match value.as_str() {
                    "1-0" => GameResult::WhiteWins,
                    "0-1" => GameResult::BlackWins,
                    "1/2-1/2" => GameResult::Draw,
                    _ => GameResult::Unfinished,
                };
                index::result_code(r).map(|c| Ranges {
                    index: "I05",
                    table: IX_RESULT,
                    ranges: vec![prefix_range(&[c])],
                    post: Post::None,
                })
            }
            Pred::Elo { side, cmp, value } => {
                let c: u8 = match side {
                    Side::White => 0,
                    Side::Black => 1,
                    Side::Either => return Ok(None),
                };
                let at = |v: u32| -> Vec<u8> {
                    match u16::try_from(v) {
                        Ok(v) => {
                            let mut k = vec![c];
                            k.extend_from_slice(&v.to_be_bytes());
                            k
                        }
                        Err(_) => vec![c.saturating_add(1)],
                    }
                };
                let v = u32::from(*value);
                let (low, high) = match cmp {
                    Cmp::Lt => (at(0), at(v)),
                    Cmp::Le => (at(0), at(v.saturating_add(1))),
                    Cmp::Eq => (at(v), at(v.saturating_add(1))),
                    Cmp::Ge => (at(v), vec![c.saturating_add(1)]),
                    Cmp::Gt => (at(v.saturating_add(1)), vec![c.saturating_add(1)]),
                    Cmp::Ne => return Ok(None),
                };
                Some(Ranges {
                    index: "I05",
                    table: IX_ELO,
                    ranges: vec![(low, high)],
                    post: Post::None,
                })
            }
            // Stored main-line plies (S4). A partial version is a
            // candidate whenever its stored count holds: the predicate is
            // true on it only then (otherwise unknown), so no hit is missed.
            Pred::Plies { cmp, value } if self.plies => {
                let at = |v: u32| v.to_be_bytes().to_vec();
                let end = vec![0xFF; 13];
                let next = value.checked_add(1).map(at);
                let ranges = match cmp {
                    Cmp::Lt => vec![(at(0), at(*value))],
                    Cmp::Le => vec![(at(0), next.unwrap_or(end))],
                    Cmp::Eq => vec![(at(*value), next.unwrap_or(end))],
                    Cmp::Ge => vec![(at(*value), end)],
                    Cmp::Gt => next.map(|n| vec![(n, end)]).unwrap_or_default(),
                    Cmp::Ne => return Ok(None),
                };
                Some(Ranges {
                    index: "I05",
                    table: IX_PLIES,
                    ranges,
                    post: Post::None,
                })
            }
            Pred::Tag { name, op, value } if INDEXED_TAGS.contains(&name.as_str()) => {
                let keys: Vec<Vec<u8>> = match op {
                    TextOp::Exact => vec![index::tag_key(name, &normalize_name(value)).to_vec()],
                    TextOp::Fuzzy => {
                        let needle = fold(value);
                        if needle.is_empty() {
                            return Ok(None);
                        }
                        let mut prefix = name.as_bytes().to_vec();
                        prefix.push(0);
                        self.fuzzy_keys(IX_TAGS, prefix, needle)?.clone()
                    }
                };
                if keys.len() > MAX_FUZZY_KEYS {
                    return Ok(None);
                }
                Some(Ranges {
                    index: "I05",
                    table: IX_TAG,
                    ranges: keys.iter().map(|k| prefix_range(k)).collect(),
                    post: Post::None,
                })
            }
            _ => None,
        })
    }

    /// Signatures of a move token, if I02 can answer it.
    fn sigs(&self, token: &str) -> Option<Vec<[u8; 3]>> {
        if self.moves {
            index::token_sigs(token)
        } else {
            None
        }
    }

    fn sig_estimate(&self, sigs: &[[u8; 3]]) -> u64 {
        sigs.iter()
            .map(|s| {
                let (l, h) = prefix_range(s);
                self.base.index_estimate(index::IX_MOVE, &l, &h)
            })
            .fold(0, u64::saturating_add)
    }

    /// `(trajectory, ply)` where a move of these signatures is played.
    fn sig_postings(&self, sigs: &[[u8; 3]]) -> Result<BTreeSet<(u64, u16)>, VqlError> {
        let mut out = BTreeSet::new();
        for s in sigs {
            let (l, h) = prefix_range(s);
            for (k, _) in self.base.index_range(index::IX_MOVE, &l, &h)? {
                if let Some(x) = index::move_key_at(&k) {
                    out.insert(x);
                }
            }
        }
        Ok(out)
    }

    fn versions_of(&self, trajectories: &BTreeSet<u64>) -> Result<Set, VqlError> {
        let ids: Vec<crate::catalog::TrajectoryId> = trajectories
            .iter()
            .map(|t| crate::catalog::TrajectoryId(*t))
            .collect();
        Ok(self
            .base
            .versions_of_trajectories(&ids)?
            .into_iter()
            .map(|(_, v)| v)
            .collect())
    }

    /// Candidates of `pattern`, `material` and `structure` (I07): the
    /// trajectories one of whose signature states passes a test.
    fn sig_leaf(&mut self, p: &Pred, tests: &[StateTest]) -> Result<Set, VqlError> {
        let mut trajectories = BTreeSet::new();
        self.base.index_scan(index::IX_SIG, |k, v| {
            let pass = index::sig_any(v, |st| tests.iter().any(|t| t.holds(st)));
            if pass != Some(false)
                && let Ok(b) = <[u8; 8]>::try_from(k)
            {
                trajectories.insert(u64::from_be_bytes(b));
            }
            Ok(())
        })?;
        let set = self.versions_of(&trajectories)?;
        self.anchors.push(Anchor {
            predicate: describe(p),
            index: "I07",
            estimate: Some(self.sig_entries()),
            read: Some(set.len() as u64),
        });
        Ok(set)
    }

    fn sig_entries(&self) -> u64 {
        self.base.index_estimate(index::IX_SIG, &[], &[0xFF; 9])
    }

    /// Candidates of `move` and `contains moves` (I02, G04): starts of
    /// the sequence, by intersecting the shifted lists of its moves.
    fn moves_leaf(&mut self, p: &Pred, tokens: &[String]) -> Result<Option<Set>, VqlError> {
        let mut parts: Vec<(u64, usize, Vec<[u8; 3]>)> = Vec::new();
        for (j, t) in tokens.iter().enumerate() {
            if let Some(sigs) = self.sigs(t) {
                parts.push((self.sig_estimate(&sigs), j, sigs));
            }
        }
        if parts.is_empty() {
            return Ok(None);
        }
        parts.sort_by_key(|(n, j, _)| (*n, *j));
        let estimate = parts.first().map_or(0, |x| x.0);
        let mut acc: Option<BTreeSet<(u64, u16)>> = None;
        for (n, j, sigs) in parts {
            if let Some(a) = &acc
                && n > (a.len() as u64).saturating_mul(SKIP_RATIO).max(SKIP_RATIO)
            {
                continue;
            }
            let shift = u16::try_from(j).unwrap_or(u16::MAX);
            let starts: BTreeSet<(u64, u16)> = self
                .sig_postings(&sigs)?
                .into_iter()
                .filter_map(|(t, ply)| ply.checked_sub(shift).map(|s| (t, s)))
                .collect();
            acc = Some(match acc {
                None => starts,
                Some(a) => a.intersection(&starts).copied().collect(),
            });
        }
        let trajectories: BTreeSet<u64> = acc
            .unwrap_or_default()
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        let set = self.versions_of(&trajectories)?;
        self.anchors.push(Anchor {
            predicate: describe(p),
            index: "I02",
            estimate: Some(estimate),
            read: Some(set.len() as u64),
        });
        Ok(Some(set))
    }

    /// Estimated size of the candidates of `e`, `None` if not indexed.
    /// Upper bound of the candidates the indexes give `e`, from their
    /// block indexes; `None` if they give none.
    ///
    /// # Errors
    /// Store errors.
    pub fn estimate(&mut self, e: &Expr) -> Result<Option<u64>, VqlError> {
        if let Expr::Pred(p) = e {
            if matches!(p, Pred::Opening { .. } | Pred::Classification { .. }) {
                return Ok(Some(0));
            }
            if self.sigs && sig_tests(p)?.is_some() {
                return Ok(Some(self.sig_entries()));
            }
        }
        Ok(match e {
            Expr::Pred(Pred::Move { san }) => self.sigs(san.trim()).map(|s| self.sig_estimate(&s)),
            Expr::Pred(Pred::ContainsMoves { san, then }) => core::iter::once(san)
                .chain(then)
                .flat_map(|s| san_tokens(s))
                .filter_map(|t| self.sigs(&t).map(|s| self.sig_estimate(&s)))
                .min(),
            Expr::Pred(
                Pred::Position { .. }
                | Pred::Line { .. }
                | Pred::Player { .. }
                | Pred::Source { .. }
                | Pred::SourceId { .. },
            ) => Some(0),
            Expr::Pred(p) => self.ranges(p)?.map(|r| {
                r.ranges
                    .iter()
                    .map(|(l, h)| self.base.index_estimate(r.table, l, h))
                    .fold(0, u64::saturating_add)
            }),
            Expr::And(v) => {
                let mut best: Option<u64> = None;
                for x in v {
                    if let Some(n) = self.estimate(x)? {
                        best = Some(best.map_or(n, |b| b.min(n)));
                    }
                }
                best
            }
            Expr::Or(v) => {
                let mut sum = 0_u64;
                for x in v {
                    match self.estimate(x)? {
                        Some(n) => sum = sum.saturating_add(n),
                        None => return Ok(None),
                    }
                }
                Some(sum)
            }
            Expr::Not(_) => None,
        })
    }

    fn leaf(&mut self, p: &Pred) -> Result<Option<Set>, VqlError> {
        if let Some(keys) = super::exec::named_keys(p)? {
            let mut set = Set::new();
            for key in &keys {
                set.extend(self.base.occurrences(key)?.iter().map(|o| o.version));
            }
            self.anchors.push(Anchor {
                predicate: describe(p),
                index: "I01",
                estimate: None,
                read: Some(set.len() as u64),
            });
            return Ok(Some(set));
        }
        if self.sigs
            && let Some(tests) = sig_tests(p)?
        {
            return self.sig_leaf(p, &tests).map(Some);
        }
        match p {
            Pred::Move { san } => return self.moves_leaf(p, &[san.trim().to_string()]),
            Pred::ContainsMoves { san, then } => {
                // Every group is in the game: the most selective one gives
                // the candidates, the order is checked on them.
                let mut best: Option<(u64, Vec<String>)> = None;
                for toks in core::iter::once(san).chain(then).map(|s| san_tokens(s)) {
                    let n = toks
                        .iter()
                        .filter_map(|t| self.sigs(t).map(|s| self.sig_estimate(&s)))
                        .min();
                    if let Some(n) = n
                        && best.as_ref().is_none_or(|b| n < b.0)
                    {
                        best = Some((n, toks));
                    }
                }
                return match best {
                    Some((_, toks)) => self.moves_leaf(p, &toks),
                    None => Ok(None),
                };
            }
            _ => {}
        }
        let anchor_key = match p {
            Pred::Position { fen } => {
                let f = crate::fen::import_classical(fen)
                    .map_err(|e| VqlError::Invalid(format!("position: {e}")))?;
                Some((PositionKey::new(&f.board, RuleFamily::Classical), None))
            }
            Pred::Line { san } => {
                let (moves, board) = line_moves(san)?;
                Some((
                    PositionKey::new(&board, RuleFamily::Classical),
                    u16::try_from(moves.len()).ok(),
                ))
            }
            _ => None,
        };
        if matches!(p, Pred::Source { .. } | Pred::SourceId { .. }) {
            // Targeted access (Q29): the observations of the matched
            // sources, published versions only; verified afterwards.
            let mut set = Set::new();
            for source in super::exec::source_set(self.base, p)? {
                for o in self.base.observations_of_source(source)? {
                    if let crate::store::StoredState::Published(v) = o.state {
                        set.insert(v);
                    }
                }
            }
            self.anchors.push(Anchor {
                predicate: describe(p),
                index: "sources",
                estimate: None,
                read: Some(set.len() as u64),
            });
            return Ok(Some(set));
        }
        if let Pred::Player { id, links, .. } = p {
            // Curated attributions (cur_attr_player): either side, then
            // verified.
            let mut set = Set::new();
            for player in super::exec::player_set(self.base, *id, *links)? {
                set.extend(
                    self.base
                        .player_versions(player, &crate::curation::LinkScope::None)?,
                );
            }
            self.anchors.push(Anchor {
                predicate: describe(p),
                index: "I03",
                estimate: None,
                read: Some(set.len() as u64),
            });
            return Ok(Some(set));
        }
        if let Some((key, ply)) = anchor_key {
            use super::Scope;
            let in_game = self.scope != Scope::Variations;
            let in_vars = self.scope != Scope::Game && matches!(p, Pred::Position { .. });
            if in_vars && !self.vars {
                return Ok(None);
            }
            let mut set = Set::new();
            if in_game {
                set.extend(
                    self.base
                        .occurrences(&key)?
                        .iter()
                        .filter(|o| ply.is_none_or(|n| o.ply == n))
                        .map(|o| o.version),
                );
            }
            if in_vars {
                let low = key.as_bytes().to_vec();
                let mut high = low.clone();
                high.extend_from_slice(&[0xFF; 16]);
                for (k, _) in self.base.index_range(index::IX_VAR, &low, &high)? {
                    if let Some((v, _, _)) = index::var_key_at(&k) {
                        set.insert(VersionId(v));
                    }
                }
            }
            self.anchors.push(Anchor {
                predicate: describe(p),
                index: match self.scope {
                    Scope::Game => "I01",
                    Scope::Variations => "I06",
                    Scope::All => "I01+I06",
                },
                estimate: None,
                read: Some(set.len() as u64),
            });
            return Ok(Some(set));
        }
        let Some(r) = self.ranges(p)? else {
            return Ok(None);
        };
        let estimate = r
            .ranges
            .iter()
            .map(|(l, h)| self.base.index_estimate(r.table, l, h))
            .fold(0, u64::saturating_add);
        let post = r.post;
        let set: Set = self.base.index_versions_in(r.table, &r.ranges, |v| {
            let last = v
                .get(..4)
                .and_then(|b| <[u8; 4]>::try_from(b).ok())
                .map(u32::from_be_bytes);
            match (post, last) {
                (Post::None, _) => true,
                (Post::EndAtMost(e), Some(b)) => b <= e,
                (Post::EndAtLeast(s), Some(b)) => b >= s,
                (_, None) => true,
            }
        })?;
        self.anchors.push(Anchor {
            predicate: describe(p),
            index: r.index,
            estimate: Some(estimate),
            read: Some(set.len() as u64),
        });
        Ok(Some(set))
    }

    /// Candidates of `e`: a superset of the versions where it is true;
    /// `None` if it cannot be narrowed by an index.
    ///
    /// # Errors
    /// Invalid predicate, base.
    pub fn candidates(&mut self, e: &Expr) -> Result<Option<Set>, VqlError> {
        match e {
            Expr::Pred(p) => self.leaf(p),
            Expr::Not(_) => Ok(None),
            Expr::Or(v) => {
                if self.estimate(e)?.is_none() {
                    return Ok(None);
                }
                let mut all = Set::new();
                for x in v {
                    match self.candidates(x)? {
                        Some(s) => all.extend(s),
                        None => return Ok(None),
                    }
                }
                Ok(Some(all))
            }
            Expr::And(v) => {
                let mut children: Vec<(u64, &Expr)> = Vec::new();
                for x in v {
                    if let Some(n) = self.estimate(x)? {
                        children.push((n, x));
                    }
                }
                children.sort_by_key(|(n, _)| *n);
                let mut acc: Option<Set> = None;
                for (n, x) in children {
                    if let Some(a) = &acc
                        && n > (a.len() as u64).saturating_mul(SKIP_RATIO).max(SKIP_RATIO)
                    {
                        continue;
                    }
                    let Some(s) = self.candidates(x)? else {
                        continue;
                    };
                    acc = Some(match acc {
                        None => s,
                        Some(a) => a.intersection(&s).copied().collect(),
                    });
                }
                Ok(acc)
            }
        }
    }

    fn absent_set(&mut self, code: u8) -> Result<Set, VqlError> {
        if let Some(s) = self.absent_sets.get(&code) {
            return Ok(s.clone());
        }
        let (low, high) = prefix_range(&[code]);
        let set: Set = self
            .base
            .index_range(index::IX_ABSENT, &low, &high)?
            .keys()
            .filter_map(|k| index::key_version(k))
            .collect();
        self.absent_sets.insert(code, set.clone());
        Ok(set)
    }

    /// Versions where `e` is unknown, **exactly**, when I08 alone
    /// decides it: one predicate on one field (or its negation), which is
    /// unknown exactly where that field is missing. `None` otherwise.
    ///
    /// A name on either side (`player = …`) also qualifies, with the flag
    /// set: `white or black` is unknown where a name is missing, unless
    /// the other side holds. That version is then a candidate of I03, so
    /// the caller must still evaluate the candidates of the set (K12).
    ///
    /// # Errors
    /// Base.
    pub fn exact_unknown(&mut self, e: &Expr) -> Result<Option<(Set, bool)>, VqlError> {
        if !self.absent {
            return Ok(None);
        }
        let p = match e {
            Expr::Pred(p) => p,
            Expr::Not(x) => match x.as_ref() {
                Expr::Pred(p) => p,
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let (one_field, either) = match p {
            Pred::Result { .. } | Pred::Date { .. } | Pred::Tag { .. } => (true, false),
            Pred::Name { side, .. } => (true, *side == Side::Either),
            Pred::Elo { side, .. } => (*side != Side::Either, false),
            _ => (false, false),
        };
        match absent_codes_of(p) {
            Some(codes) if one_field && (codes.len() == 1 || either) => {
                let mut set = Set::new();
                for c in codes {
                    set.extend(self.absent_set(c)?);
                }
                Ok(Some((set, either)))
            }
            _ => Ok(None),
        }
    }

    /// Versions where `e` can be **unknown** (S3.7b): a superset, read
    /// from I08 and narrowed by what the indexes know of the other
    /// conjuncts. `None` if I08 is absent or cannot bound a predicate.
    ///
    /// Kleene: `not x` is unknown where `x` is; `x or y` only where one
    /// of them is; `x and y` only where one is and none is false, that
    /// is inside every conjunct's possible set (true or unknown).
    ///
    /// # Errors
    /// Invalid predicate, base.
    pub fn unknown_superset(&mut self, e: &Expr) -> Result<Option<Set>, VqlError> {
        if !self.absent {
            return Ok(None);
        }
        match e {
            Expr::Pred(p) => {
                let Some(codes) = absent_codes_of(p) else {
                    return Ok(None);
                };
                let mut set = Set::new();
                for c in codes {
                    set.extend(self.absent_set(c)?);
                }
                Ok(Some(set))
            }
            Expr::Not(x) => self.unknown_superset(x),
            Expr::Or(v) => {
                let mut all = Set::new();
                for x in v {
                    match self.unknown_superset(x)? {
                        Some(s) => all.extend(s),
                        None => return Ok(None),
                    }
                }
                Ok(Some(all))
            }
            Expr::And(v) => {
                let mut union: Option<Set> = Some(Set::new());
                let mut bound: Option<Set> = None;
                for x in v {
                    let unknown = self.unknown_superset(x)?;
                    if let (Some(c), Some(u)) = (self.candidates(x)?, &unknown) {
                        let mut possible = c;
                        possible.extend(u.iter().copied());
                        bound = Some(match bound {
                            None => possible,
                            Some(b) => b.intersection(&possible).copied().collect(),
                        });
                    }
                    union = match (union, unknown) {
                        (Some(mut a), Some(u)) => {
                            a.extend(u);
                            Some(a)
                        }
                        _ => None,
                    };
                }
                Ok(match (union, bound) {
                    (Some(u), Some(b)) => Some(u.intersection(&b).copied().collect()),
                    (Some(u), None) => Some(u),
                    (None, b) => b,
                })
            }
        }
    }
}
