//! Filters decided on the column tables (K20).
//!
//! A filter that reads only the facts, the player names and the indexed
//! tags is evaluated block by block: a block whose bounds exclude it is
//! skipped unread; otherwise only the columns the filter reads are
//! decoded, each text predicate is decided once per distinct value of the
//! block, and every row then costs a table lookup. Blocks are spread over
//! the cores. The three-valued logic is that of the record interpreter
//! ([`super::Ctx`]); a sample of the decided versions is replayed on the
//! records (K01), so a divergence fails the query instead of answering.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::{CExpr, CPred, Options, Truth, VqlError, fold, plies_truth};
use crate::san::TokenPattern;
use crate::store::Base;
use crate::store::columns::{
    Block, Core, IX_CCORE, IX_CMOVES, IX_CNAMES, IX_CPOS, IX_CTAGS, Moves, NameSig, Positions,
    Text, Zone, flag, material_code,
};
use crate::store::index::{INDEXED_TAGS, result_code};
use crate::vql::{Cmp, DateMode, Side, TextOp};
use std::collections::HashMap;

const F: u8 = 0;
const T: u8 = 1;
const U: u8 = 2;

const AND: [[u8; 3]; 3] = [[F, F, F], [F, T, U], [F, U, U]];
const OR: [[u8; 3]; 3] = [[F, T, U], [T, T, T], [U, T, U]];
const NOT: [u8; 3] = [T, F, U];

fn tv(t: Truth) -> u8 {
    match t {
        Truth::False => F,
        Truth::True => T,
        Truth::Unknown => U,
    }
}

fn code(t: u8) -> Truth {
    match t {
        T => Truth::True,
        F => Truth::False,
        _ => Truth::Unknown,
    }
}

fn get3(table: &[[u8; 3]; 3], a: u8, b: u8) -> u8 {
    table
        .get(usize::from(a))
        .and_then(|r| r.get(usize::from(b)))
        .copied()
        .unwrap_or(U)
}

/// Whether `e` reads only what the column tables hold; `moves`: they hold
/// the main-line moves (K21).
pub(super) fn col_only(e: &CExpr, moves: bool, positions: bool) -> bool {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().all(|x| col_only(x, moves, positions)),
        CExpr::Not(x) => col_only(x, moves, positions),
        CExpr::P(p) => match p {
            CPred::Move(_) | CPred::Contains(_) | CPred::Line { .. } => moves,
            CPred::Material(_) | CPred::Classification(_) => positions,
            CPred::Result(_)
            | CPred::Date { .. }
            | CPred::Elo { .. }
            | CPred::Plies { .. }
            | CPred::Name { .. } => true,
            CPred::Tag { name, .. } => INDEXED_TAGS.contains(&name.as_str()),
            _ => false,
        },
    }
}

/// Whether `e` has a tolerant (`~`) name or tag predicate.
pub(super) fn tolerant(e: &CExpr) -> bool {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().any(tolerant),
        CExpr::Not(x) => tolerant(x),
        CExpr::P(CPred::Name { op, .. } | CPred::Tag { op, .. }) => *op == TextOp::Fuzzy,
        CExpr::P(_) => false,
    }
}

fn reads_moves(e: &CExpr) -> bool {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().any(reads_moves),
        CExpr::Not(x) => reads_moves(x),
        CExpr::P(p) => matches!(p, CPred::Move(_) | CPred::Contains(_) | CPred::Line { .. }),
    }
}

fn reads_positions(e: &CExpr) -> bool {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().any(reads_positions),
        CExpr::Not(x) => reads_positions(x),
        CExpr::P(p) => matches!(p, CPred::Material(_) | CPred::Classification(_)),
    }
}

/// Whether the record path must replay a game to decide `e` (moves,
/// positions): each candidate it reads costs a replay.
pub(super) fn replays(e: &CExpr) -> bool {
    reads_moves(e) || reads_positions(e)
}

fn reads_names(e: &CExpr) -> bool {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().any(reads_names),
        CExpr::Not(x) => reads_names(x),
        CExpr::P(p) => matches!(p, CPred::Name { .. }),
    }
}

/// The names the filter compares exactly; `None` when it also searches
/// a part of a name (`~`), which no signature can rule out (K26).
fn exact_names(e: &CExpr, out: &mut Vec<String>) -> bool {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().all(|x| exact_names(x, out)),
        CExpr::Not(x) => exact_names(x, out),
        CExpr::P(CPred::Name { op, value, .. }) => {
            out.push(value.clone());
            *op == TextOp::Exact
        }
        CExpr::P(_) => true,
    }
}

fn tags_read(e: &CExpr, out: &mut [bool; 9]) {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().for_each(|x| tags_read(x, out)),
        CExpr::Not(x) => tags_read(x, out),
        CExpr::P(CPred::Tag { name, .. }) => {
            if let Some(i) = INDEXED_TAGS.iter().position(|t| *t == name.as_str())
                && let Some(s) = out.get_mut(i)
            {
                *s = true;
            }
        }
        CExpr::P(_) => {}
    }
}

// ---- bounds: which truths a block can give (bit 1 << F|T|U) ----

const ALL: u8 = 0b111;

fn bit(t: u8) -> u8 {
    1 << t
}

fn combine(a: u8, b: u8, table: &[[u8; 3]; 3]) -> u8 {
    let mut out = 0;
    for x in [F, T, U] {
        for y in [F, T, U] {
            if a & bit(x) != 0 && b & bit(y) != 0 {
                out |= bit(get3(table, x, y));
            }
        }
    }
    out
}

/// Truths a comparison can take on values in `lo..=hi`.
fn range_truths<X: Ord + Copy>(lo: X, hi: X, cmp: Cmp, value: X) -> u8 {
    let (t, f) = match cmp {
        Cmp::Eq => (lo <= value && value <= hi, !(lo == value && hi == value)),
        Cmp::Ne => (!(lo == value && hi == value), lo <= value && value <= hi),
        // Monotone: the ends decide.
        _ => (
            cmp.holds(lo, value) || cmp.holds(hi, value),
            !cmp.holds(lo, value) || !cmp.holds(hi, value),
        ),
    };
    (if t { bit(T) } else { 0 }) | (if f { bit(F) } else { 0 })
}

fn zone_truths(e: &CExpr, z: &Zone) -> u8 {
    match e {
        CExpr::And(v) => v
            .iter()
            .fold(bit(T), |acc, x| combine(acc, zone_truths(x, z), &AND)),
        CExpr::Or(v) => v
            .iter()
            .fold(bit(F), |acc, x| combine(acc, zone_truths(x, z), &OR)),
        CExpr::Not(x) => {
            let a = zone_truths(x, z);
            [F, T, U]
                .into_iter()
                .filter(|t| a & bit(*t) != 0)
                .fold(0, |acc, t| {
                    acc | bit(NOT.get(usize::from(t)).copied().unwrap_or(U))
                })
        }
        CExpr::P(p) => match p {
            CPred::Result(r) => {
                let want = result_code(*r).unwrap_or(0);
                let mut out = 0;
                for c in 0..=4_u8 {
                    if z.results & (1 << c) != 0 {
                        out |= bit(if c == 0 {
                            U
                        } else if c == want {
                            T
                        } else {
                            F
                        });
                    }
                }
                out
            }
            CPred::Elo { white, cmp, value } => {
                let (missing, range) = if *white { z.elo[0] } else { z.elo[1] };
                (if missing { bit(U) } else { 0 })
                    | range.map_or(0, |(lo, hi)| range_truths(lo, hi, *cmp, *value))
            }
            CPred::Date { mode, start, end } => {
                let known = z.date.map_or(0, |((a0, a1), (b0, b1))| {
                    let (t, f) = match mode {
                        // a >= start && b <= end
                        DateMode::Certain => (a1 >= *start && b0 <= *end, a0 < *start || b1 > *end),
                        // b >= start && a <= end
                        DateMode::Possible => {
                            (b1 >= *start && a0 <= *end, b0 < *start || a1 > *end)
                        }
                    };
                    (if t { bit(T) } else { 0 }) | (if f { bit(F) } else { 0 })
                });
                known | if z.date_missing { bit(U) } else { 0 }
            }
            CPred::Plies { cmp, value } => {
                if z.partial {
                    ALL
                } else {
                    range_truths(z.plies.0, z.plies.1, *cmp, *value)
                }
            }
            _ => ALL,
        },
    }
}

// ---- rows ----

/// Columns of one block, decoded as the filter needs them.
struct Cols<'a> {
    /// Per `classification` predicate (by address), whether each opening
    /// library line satisfies it: computed once per scan.
    class_hits: &'a ClassHits,
    core: Core,
    names: Option<Text>,
    /// Set when the names column is not read because the block's
    /// signature rejects every name of the filter (K26).
    no_names: Option<&'a NameSig>,
    moves: Option<Moves>,
    pos: Option<Positions>,
    tags: [Option<Text>; 9],
}

/// `fold(s).contains(value)` for a normalised `s` and a folded `value`.
/// An ASCII `s` folds to its lower case: it has no mark to remove, and
/// its spaces are already single (normalised); the search then compares
/// bytes without building the fold.
fn fold_contains(s: &str, value: &str) -> bool {
    if s.is_ascii() {
        let (h, n) = (s.as_bytes(), value.as_bytes());
        n.is_empty()
            || h.windows(n.len())
                .any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b))
    } else {
        fold(s).contains(value)
    }
}

fn text_match(t: &Text, op: TextOp, value: &str) -> Vec<bool> {
    t.dict_values()
        .map(|s| match op {
            TextOp::Exact => s == value,
            TextOp::Fuzzy => fold_contains(s, value),
        })
        .collect()
}

fn side_truths(t: &Text, side: usize, hit: &[bool], out: &mut [u8]) {
    for (i, o) in out.iter_mut().enumerate() {
        let list = t.list(i.saturating_mul(2).saturating_add(side));
        *o = if list.is_empty() {
            U
        } else if list
            .iter()
            .any(|c| hit.get(*c as usize).copied().unwrap_or(false))
        {
            T
        } else {
            F
        };
    }
}

/// See [`Cols::class_hits`].
type ClassHits = HashMap<usize, Vec<bool>>;

fn class_hits(e: &CExpr, out: &mut ClassHits) {
    match e {
        CExpr::And(v) | CExpr::Or(v) => v.iter().for_each(|x| class_hits(x, out)),
        CExpr::Not(x) => class_hits(x, out),
        CExpr::P(CPred::Classification(test)) => {
            out.entry(std::ptr::from_ref(test) as usize)
                .or_insert_with(|| {
                    super::super::library::openings()
                        .entries
                        .iter()
                        .map(|o| test.holds(o))
                        .collect()
                });
        }
        CExpr::P(_) => {}
    }
}

fn eval(e: &CExpr, c: &Cols<'_>) -> Result<Vec<u8>, VqlError> {
    let n = c.core.len();
    Ok(match e {
        CExpr::And(v) => {
            let mut acc = vec![T; n];
            for x in v {
                let r = eval(x, c)?;
                for (a, b) in acc.iter_mut().zip(r) {
                    *a = get3(&AND, *a, b);
                }
            }
            acc
        }
        CExpr::Or(v) => {
            let mut acc = vec![F; n];
            for x in v {
                let r = eval(x, c)?;
                for (a, b) in acc.iter_mut().zip(r) {
                    *a = get3(&OR, *a, b);
                }
            }
            acc
        }
        CExpr::Not(x) => eval(x, c)?
            .into_iter()
            .map(|t| NOT.get(usize::from(t)).copied().unwrap_or(U))
            .collect(),
        CExpr::P(p) => {
            let k = &c.core;
            match p {
                CPred::Result(r) => {
                    let want = result_code(*r).unwrap_or(0);
                    k.results
                        .iter()
                        .map(|x| match *x {
                            0 => U,
                            x if x == want => T,
                            _ => F,
                        })
                        .collect()
                }
                CPred::Elo { white, cmp, value } => {
                    let (col, f) = if *white {
                        (&k.elo_white, flag::ELO_WHITE)
                    } else {
                        (&k.elo_black, flag::ELO_BLACK)
                    };
                    col.iter()
                        .zip(&k.flags)
                        .map(|(e, fl)| {
                            if fl & f == 0 {
                                U
                            } else if cmp.holds(*e, *value) {
                                T
                            } else {
                                F
                            }
                        })
                        .collect()
                }
                CPred::Date { mode, start, end } => k
                    .first_day
                    .iter()
                    .zip(&k.last_day)
                    .zip(&k.flags)
                    .map(|((a, b), fl)| {
                        if fl & flag::DATE == 0 {
                            U
                        } else if match mode {
                            DateMode::Certain => a >= start && b <= end,
                            DateMode::Possible => b >= start && a <= end,
                        } {
                            T
                        } else {
                            F
                        }
                    })
                    .collect(),
                CPred::Plies { cmp, value } => k
                    .plies
                    .iter()
                    .zip(&k.flags)
                    .map(|(p, fl)| tv(plies_truth(*p, fl & flag::PARTIAL != 0, *cmp, *value)))
                    .collect(),
                CPred::Name { side, op, value } => {
                    let mut w = vec![U; n];
                    let mut b = vec![U; n];
                    if let Some(t) = c.names.as_ref() {
                        let hit = text_match(t, *op, value);
                        match side {
                            Side::White => side_truths(t, 0, &hit, &mut w),
                            Side::Black => side_truths(t, 1, &hit, &mut b),
                            Side::Either => {
                                side_truths(t, 0, &hit, &mut w);
                                side_truths(t, 1, &hit, &mut b);
                            }
                        }
                    } else {
                        // The block's signature rejects every name the
                        // filter looks for (K26): false, or unknown where
                        // the side has no name.
                        let sig = c
                            .no_names
                            .ok_or_else(|| VqlError::Invalid("names column not read".into()))?;
                        for (out, missing) in [&mut w, &mut b].into_iter().zip(&sig.missing) {
                            for (o, v) in out.iter_mut().zip(&k.versions) {
                                *o = if missing.binary_search(v).is_ok() {
                                    U
                                } else {
                                    F
                                };
                            }
                        }
                    }
                    match side {
                        Side::White => w,
                        Side::Black => b,
                        Side::Either => {
                            w.into_iter().zip(b).map(|(x, y)| get3(&OR, x, y)).collect()
                        }
                    }
                }
                CPred::Tag { name, op, value } => {
                    let t = INDEXED_TAGS
                        .iter()
                        .position(|x| *x == name.as_str())
                        .and_then(|i| c.tags.get(i))
                        .and_then(Option::as_ref)
                        .ok_or_else(|| VqlError::Invalid(format!("tag column {name} not read")))?;
                    let hit = text_match(t, *op, value);
                    (0..n)
                        .map(|i| match t.list(i).first() {
                            None => U,
                            Some(c) if hit.get(*c as usize).copied().unwrap_or(false) => T,
                            Some(_) => F,
                        })
                        .collect()
                }
                CPred::Classification(test) => {
                    let p = pos_of(c)?;
                    let hit = c
                        .class_hits
                        .get(&(std::ptr::from_ref(test) as usize))
                        .ok_or_else(|| VqlError::Invalid("classification not prepared".into()))?;
                    (0..n)
                        .map(|i| {
                            // A cut game may reach a later named position.
                            if k.flags.get(i).is_some_and(|f| f & flag::PARTIAL != 0) {
                                return U;
                            }
                            match p.class.get(i).copied().unwrap_or(0) {
                                0 => F,
                                c => {
                                    if hit
                                        .get(usize::from(c).saturating_sub(1))
                                        .copied()
                                        .unwrap_or(false)
                                    {
                                        T
                                    } else {
                                        F
                                    }
                                }
                            }
                        })
                        .collect()
                }
                CPred::Material(m) => {
                    let p = pos_of(c)?;
                    let want = material_code(m);
                    let hit: Vec<bool> = p.dict.iter().map(|x| *x == want).collect();
                    (0..n)
                        .map(|i| {
                            let found = p
                                .row(i)
                                .iter()
                                .any(|code| hit.get(*code as usize).copied().unwrap_or(false));
                            cut(found, k, i)
                        })
                        .collect()
                }
                CPred::Move(tok) => {
                    let m = moves_of(c)?;
                    let t = TokenPattern::new(tok);
                    let hit: Vec<bool> = m.dict.iter().map(|f| t.resolves(f)).collect();
                    (0..n)
                        .map(|i| {
                            let found = m
                                .row(i)
                                .iter()
                                .any(|code| hit.get(*code as usize).copied().unwrap_or(false));
                            cut(found, k, i)
                        })
                        .collect()
                }
                CPred::Contains(groups) => {
                    let m = moves_of(c)?;
                    let hits: Vec<Vec<Vec<bool>>> = groups
                        .iter()
                        .map(|toks| {
                            toks.iter()
                                .map(|tok| {
                                    let t = TokenPattern::new(tok);
                                    m.dict.iter().map(|f| t.resolves(f)).collect()
                                })
                                .collect()
                        })
                        .collect();
                    (0..n)
                        .map(|i| cut(contains(m.row(i), &hits), k, i))
                        .collect()
                }
                CPred::Line { moves } => {
                    let m = moves_of(c)?;
                    let want: Vec<Vec<bool>> = moves
                        .iter()
                        .map(|mv| m.dict.iter().map(|f| f.mv == *mv).collect())
                        .collect();
                    let is = |j: usize, code: u32| {
                        want.get(j)
                            .and_then(|w| w.get(code as usize))
                            .copied()
                            .unwrap_or(false)
                    };
                    (0..n)
                        .map(|i| {
                            if !m.standard.get(i).copied().unwrap_or(false) {
                                return F;
                            }
                            let row = m.row(i);
                            let common = row
                                .iter()
                                .enumerate()
                                .take(moves.len())
                                .all(|(j, c)| is(j, *c));
                            if !common {
                                F
                            } else if row.len() >= moves.len() {
                                T
                            } else if k.flags.get(i).is_some_and(|f| f & flag::PARTIAL != 0) {
                                U
                            } else {
                                F
                            }
                        })
                        .collect()
                }
                _ => {
                    return Err(VqlError::Invalid(
                        "predicate outside the column tables".into(),
                    ));
                }
            }
        }
    })
}

fn pos_of<'c>(c: &'c Cols<'_>) -> Result<&'c Positions, VqlError> {
    c.pos
        .as_ref()
        .ok_or_else(|| VqlError::Invalid("positions column not read".into()))
}

fn moves_of<'c>(c: &'c Cols<'_>) -> Result<&'c Moves, VqlError> {
    c.moves
        .as_ref()
        .ok_or_else(|| VqlError::Invalid("moves column not read".into()))
}

/// `found`, or unknown for a cut game where it was not found (the rest of
/// the game is not known).
fn cut(found: bool, k: &Core, i: usize) -> u8 {
    if found {
        T
    } else if k.flags.get(i).is_some_and(|f| f & flag::PARTIAL != 0) {
        U
    } else {
        F
    }
}

/// Each group of tokens at its earliest place after the previous one, as
/// the record interpreter looks for it.
fn contains(row: &[u32], hits: &[Vec<Vec<bool>>]) -> bool {
    let at = |i: usize, toks: &[Vec<bool>]| {
        toks.iter().enumerate().all(|(j, hit)| {
            row.get(i.saturating_add(j))
                .is_some_and(|c| hit.get(*c as usize).copied().unwrap_or(false))
        })
    };
    let mut from = Some(0_usize);
    for toks in hits {
        from = from.and_then(|f| {
            (f..row.len())
                .find(|&i| at(i, toks))
                .map(|i| i.saturating_add(toks.len()))
        });
    }
    from.is_some()
}

/// What a block gave: its versions, their games and truths; `None` when
/// its bounds excluded it (every row false, nothing read). `absent`: the
/// block lacks a column the filter reads (written before it existed);
/// another block must decide its versions.
struct BlockOut {
    versions: Vec<u64>,
    rows: Option<(Vec<u64>, Vec<u8>)>,
    absent: bool,
}

fn run_block(
    base: &Base,
    b: &Block,
    e: &CExpr,
    reads: (bool, bool, bool),
    tags: &[bool; 9],
    hits: &ClassHits,
    wanted: Option<&[String]>,
) -> Result<BlockOut, VqlError> {
    let (names, moves, pos) = reads;
    if zone_truths(e, &b.zone) == bit(F) {
        return Ok(BlockOut {
            versions: b.versions.clone(),
            rows: None,
            absent: false,
        });
    }
    let moves = if moves {
        match base.column_value_opt(b, IX_CMOVES)? {
            Some(v) => Some(Moves::decode(&v)?),
            None => {
                return Ok(BlockOut {
                    versions: b.versions.clone(),
                    rows: None,
                    absent: true,
                });
            }
        }
    } else {
        None
    };
    let pos = if pos {
        match base.column_value_opt(b, IX_CPOS)? {
            Some(v) => Some(Positions::decode(&v)?),
            None => {
                return Ok(BlockOut {
                    versions: b.versions.clone(),
                    rows: None,
                    absent: true,
                });
            }
        }
    } else {
        None
    };
    let core = Core::decode(&base.column_value(b, IX_CCORE)?)?;
    if moves.as_ref().is_some_and(|m| m.versions != core.versions)
        || pos.as_ref().is_some_and(|p| p.versions != core.versions)
    {
        return Err(VqlError::Integrity(
            "column block: versions differ between columns".into(),
        ));
    }
    let check = |t: Text| -> Result<Text, VqlError> {
        if t.versions == core.versions {
            Ok(t)
        } else {
            Err(VqlError::Integrity(
                "column block: versions differ between columns".into(),
            ))
        }
    };
    let no_names = b
        .zone
        .names
        .as_ref()
        .filter(|sig| names && wanted.is_some_and(|w| w.iter().all(|x| !sig.may_hold(x))));
    let names = if names && no_names.is_none() {
        Some(check(Text::decode(&base.column_value(b, IX_CNAMES)?)?)?)
    } else {
        None
    };
    let mut tag_cols: [Option<Text>; 9] = Default::default();
    for ((slot, want), table) in tag_cols.iter_mut().zip(tags).zip(IX_CTAGS) {
        if *want {
            *slot = Some(check(Text::decode(&base.column_value(b, table)?)?)?);
        }
    }
    let cols = Cols {
        class_hits: hits,
        core,
        names,
        no_names,
        moves,
        pos,
        tags: tag_cols,
    };
    let truths = eval(e, &cols)?;
    Ok(BlockOut {
        versions: cols.core.versions,
        rows: Some((cols.core.games, truths)),
        absent: false,
    })
}

/// Outcome of a filter decided on the columns.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    /// Versions decided (each once).
    pub decided: u64,
    /// Versions where it holds, increasing, with their games.
    pub matched: Vec<(u64, u64)>,
    /// Versions where it is unknown, increasing.
    pub unknown: Vec<u64>,
    /// Blocks read, and skipped on their bounds.
    pub blocks: (u64, u64),
    /// Up to `sample` decided versions, chosen at random by the seed,
    /// with their truth.
    pub sample: Vec<(u64, Truth)>,
}

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Decides `e` on every active version the columns hold. `skip(v)`:
/// versions not to decide here (inactive, or outside the indexes).
pub(super) fn scan(
    base: &Base,
    e: &CExpr,
    opt: &Options,
    skip: &dyn Fn(u64) -> bool,
    sample: usize,
    seed: u64,
) -> Result<Outcome, VqlError> {
    let blocks = base.column_blocks()?;
    let reads = (reads_names(e), reads_moves(e), reads_positions(e));
    let mut wanted = Vec::new();
    let wanted = exact_names(e, &mut wanted).then_some(wanted);
    let mut hits = ClassHits::new();
    class_hits(e, &mut hits);
    let mut tags = [false; 9];
    tags_read(e, &mut tags);
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(blocks.len().max(1));
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let results: Mutex<Vec<Option<Result<BlockOut, VqlError>>>> =
        Mutex::new((0..blocks.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if opt.check_cancel().is_err() {
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(b) = blocks.get(i) else {
                        break;
                    };
                    let r = run_block(base, b, e, reads, &tags, &hits, wanted.as_deref());
                    if r.is_err() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if let Ok(mut all) = results.lock()
                        && let Some(slot) = all.get_mut(i)
                    {
                        *slot = Some(r);
                    }
                }
            });
        }
    });
    opt.check_cancel()?;
    let results = results
        .into_inner()
        .map_err(|_| VqlError::Invalid("column scan: a thread failed".into()))?;

    // Merge in block order; a version held by two blocks (a reindex
    // after an import) is decided once, both rows being the same.
    let mut out = Outcome::default();
    let mut done = crate::store::idset::IdSet::default();
    // Bottom-`sample` of a seeded hash: a uniform sample of the decided.
    let mut picked: Vec<(u64, u64, Truth)> = Vec::new();
    // Versions of blocks lacking a column: decided by another block, or
    // the columns do not cover them and the query fails.
    let mut uncovered: Vec<u64> = Vec::new();
    for r in results {
        let r = r.ok_or_else(|| VqlError::Invalid("column scan: block not read".into()))??;
        if r.absent {
            uncovered.extend(r.versions.iter().copied().filter(|v| !skip(*v)));
            continue;
        }
        match &r.rows {
            None => out.blocks.1 = out.blocks.1.saturating_add(1),
            Some(_) => out.blocks.0 = out.blocks.0.saturating_add(1),
        }
        for (i, &v) in r.versions.iter().enumerate() {
            if skip(v) || !done.insert(v) {
                continue;
            }
            out.decided = out.decided.saturating_add(1);
            let (t, game) = match &r.rows {
                None => (F, 0),
                Some((games, truths)) => (
                    truths.get(i).copied().unwrap_or(U),
                    games.get(i).copied().unwrap_or(0),
                ),
            };
            match t {
                T => out.matched.push((v, game)),
                U => out.unknown.push(v),
                _ => {}
            }
            if sample > 0 {
                let h = mix(v ^ seed);
                if picked.len() < sample || picked.last().is_some_and(|p| h < p.0) {
                    let at = picked.partition_point(|p| p.0 < h);
                    picked.insert(at, (h, v, code(t)));
                    picked.truncate(sample);
                }
            }
        }
    }
    for v in uncovered {
        if done.insert(v) {
            return Err(VqlError::Integrity(format!(
                "version {v}: no column block holds what the filter reads (`gpv base reindex`)"
            )));
        }
    }
    out.matched.sort_unstable();
    out.unknown.sort_unstable();
    out.sample = picked.into_iter().map(|(_, v, t)| (v, t)).collect();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kleene_tables_match_the_interpreter() {
        for a in [Truth::True, Truth::False, Truth::Unknown] {
            for b in [Truth::True, Truth::False, Truth::Unknown] {
                assert_eq!(code(get3(&AND, tv(a), tv(b))), super::super::and(a, b));
                assert_eq!(code(get3(&OR, tv(a), tv(b))), super::super::or(a, b));
            }
            assert_eq!(code(NOT[usize::from(tv(a))]), a.not());
        }
    }

    #[test]
    fn ascii_search_is_the_fold() {
        for s in [
            "Rated Blitz game",
            "https://lichess.org/AbCd1234",
            "Ünal, Çağrı",
            "a b",
            "",
            "X",
        ] {
            let s = crate::meta::normalize_name(s);
            for v in [
                "blitz",
                "lichess.org/ab",
                "unal",
                "a b",
                "",
                "x",
                "game ",
                "çağ",
            ] {
                let v = fold(v);
                assert_eq!(
                    fold_contains(&s, &v),
                    fold(&s).contains(v.as_str()),
                    "{s:?} {v:?}"
                );
            }
        }
    }

    #[test]
    fn range_truths_are_those_of_the_values() {
        for cmp in [Cmp::Lt, Cmp::Le, Cmp::Eq, Cmp::Ne, Cmp::Ge, Cmp::Gt] {
            for lo in 0..6_u16 {
                for hi in lo..6 {
                    for value in 0..7 {
                        let mut want = 0;
                        for x in lo..=hi {
                            want |= bit(if cmp.holds(x, value) { T } else { F });
                        }
                        assert_eq!(
                            range_truths(lo, hi, cmp, value),
                            want,
                            "{cmp:?} {lo}..{hi} {value}"
                        );
                    }
                }
            }
        }
    }
}
