//! Unfiltered opening explorer (EXP01, Desktop profile, S3.5).
//!
//! For a position P, over the active versions of the pinned generation:
//! the moves played from P with, per move, the number of games, the
//! results, the mean rating per colour, the extreme dates, the score and
//! the performance of the side to move; the number of games through P,
//! that ended in P, and whose initial state is P (excluded by default);
//! a page of reference games.
//!
//! - The unit is the game: a game counts at most once per (P, move), and
//!   once in the number of games through P, whatever the number of times
//!   it reaches P (repetitions, transpositions inside one game).
//! - Transpositions are included: P is an exact key (CH02), not a line.
//! - Only played occurrences count (I01): analysis variations (I06) never
//!   do (G10).
//! - With `dedup_links`, the games of one component of `same encounter`
//!   links (CUR02) count as one unit; that unit's values (result,
//!   ratings, date) are those of its smallest game identifier.
//! - Score: (wins + draws / 2) / decisive-or-drawn games, for the side to
//!   move, `*` and unknown results excluded. Performance: mean rating of
//!   the opponents + the FIDE `dp` of the score (table 8.1.2), over the
//!   games where the result and the opponent's rating are known.
//!
//! **Materialisation.** [`Base::build_explorer`] stores, for every
//! position with at least `threshold` I01 postings, its aggregates
//! (`ix_exp`, one build per base). A read then takes the stored
//! aggregates and adds, exactly, what changed since: versions published
//! after the build, versions made inactive or active again by curation.
//! Below the threshold, with non-default options, after a purge, or when
//! a subtraction cannot be exact (an extreme date leaves), the explorer
//! is computed from I01. Either way the answer is the same.

use std::collections::{BTreeMap, HashMap, HashSet};

use cozy_chess::{Board, Color};
use serde::{Deserialize, Serialize};

use super::{Base, StoreError, StoredTrajectory, StoredVersion, be};
use crate::catalog::{GameId, VersionId};
use crate::curation::{LinkKind, LinkScope};
use crate::meta::GameResult;
use crate::position::{PositionKey, RuleFamily};

/// Materialised aggregates: key = build (`u64 BE`) · position key (40);
/// the build's own row (key = build · 40 zero bytes, never a position key)
/// lists the versions inactive at build time.
pub const IX_EXP: &str = "ix_exp";

/// Maximum page of reference games.
pub const MAX_GAMES_PAGE: u32 = 500;

/// Default materialisation threshold, in I01 postings.
pub const DEFAULT_THRESHOLD: u64 = 5_000;

/// Reference games kept per materialised position.
pub const TOP_KEPT: usize = 100;

/// Reference games kept per move of a materialised position.
pub const TOP_KEPT_PER_MOVE: usize = 20;

/// Options of an explorer request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreOptions {
    /// Count games whose initial state (FEN/SetUp) is P.
    #[serde(default)]
    pub include_setup: bool,
    /// Count a component of `same encounter` links once (CUR02).
    #[serde(default)]
    pub dedup_links: bool,
    /// Reference games: only those that played this move from P (SAN).
    #[serde(default)]
    pub games_move: Option<String>,
    /// Reference games: page size (default 20, at most 500).
    #[serde(default)]
    pub games_limit: Option<u32>,
    /// Reference games: rows skipped.
    #[serde(default)]
    pub games_offset: u64,
    /// Ignore the materialised aggregates (reference computation).
    #[serde(default)]
    pub exact: bool,
}

/// A mean over the games where the value is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mean {
    /// Mean (rounded to the nearest integer).
    pub mean: u32,
    /// Games used.
    pub count: u64,
}

/// Statistics of one move from P.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MoveStats {
    /// Canonical SAN.
    pub san: String,
    /// UCI.
    pub uci: String,
    /// Games (units) that played it from P.
    pub games: u64,
    /// White wins.
    pub white_wins: u64,
    /// Draws.
    pub draws: u64,
    /// Black wins.
    pub black_wins: u64,
    /// Unknown or unfinished (`*`).
    pub unknown: u64,
    /// Mean white rating, over the games where it is known.
    pub white_elo: Option<Mean>,
    /// Mean black rating, over the games where it is known.
    pub black_elo: Option<Mean>,
    /// Earliest date (raw text of the game whose date starts first).
    pub first_date: Option<String>,
    /// Latest date (raw text of the game whose date ends last).
    pub last_date: Option<String>,
    /// Games without a usable date.
    pub unknown_dates: u64,
    /// Score of the side to move in %, one decimal.
    pub score: Option<f64>,
    /// Performance of the side to move (FIDE `dp`).
    pub performance: Option<i32>,
    /// Games used for the performance.
    pub performance_games: u64,
    /// The position after the move: FEN fields (placement, side,
    /// castling, en passant), to explore it in turn.
    #[serde(default)]
    pub fen_after: Option<String>,
}

/// A reference game.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefGame {
    /// Game.
    pub game: u64,
    /// Active version.
    pub version: u64,
    /// White.
    pub white: String,
    /// Black.
    pub black: String,
    /// White rating.
    pub white_elo: Option<u16>,
    /// Black rating.
    pub black_elo: Option<u16>,
    /// Date as written.
    pub date: String,
    /// Result tag.
    pub result: String,
    /// Event.
    pub event: String,
}

/// The explorer for one position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Explorer {
    /// Generation read.
    pub generation: u64,
    /// The position (FEN as given).
    pub fen: String,
    /// `white` or `black`.
    pub to_move: String,
    /// Games (units) through P.
    pub games: u64,
    /// Games that ended in P.
    pub ended: u64,
    /// Games whose initial state is P.
    pub setup: u64,
    /// Whether those are counted.
    pub setup_included: bool,
    /// Moves, most played first, then SAN.
    pub moves: Vec<MoveStats>,
    /// Reference games: mean rating highest first (games without both
    /// ratings last), then most recent, then game identifier.
    pub top_games: Vec<RefGame>,
    /// Offset of the next page, if any.
    pub next_offset: Option<u64>,
    /// How it was computed: `I01`, or `materialised` with the delta
    /// applied.
    pub source: String,
    /// Versions added and removed by the delta, when materialised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<(u64, u64)>,
}

/// Moves played from a position (K17), see [`Base::explorer_move_counts`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveCounts {
    /// `(san, times played, games)`, by SAN.
    pub moves: Vec<(String, u64, u64)>,
    /// Games that played at least one move from the position.
    pub games: u64,
}

/// Descriptor of the materialised aggregates (in the index coverage).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplorerSnapshot {
    /// Build identifier: the generation it was built on.
    pub build: u64,
    /// Highest version identifier included.
    pub watermark: u64,
    /// Threshold, in I01 postings.
    pub threshold: u64,
    /// Positions materialised.
    pub positions: u64,
    /// Purges recorded at build time; another purge invalidates the build.
    pub purges: u64,
}

/// Report of a build.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExplorerBuild {
    /// Descriptor.
    pub snapshot: ExplorerSnapshot,
    /// Versions replayed.
    pub versions: u64,
    /// Bytes of aggregates written.
    pub bytes: u64,
}

/// An error of the explorer.
#[derive(Debug)]
pub enum ExploreError {
    /// Bad request.
    Invalid(String),
    /// Store failure.
    Store(StoreError),
}

impl std::fmt::Display for ExploreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) => write!(f, "invalid request: {m}"),
            Self::Store(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ExploreError {}

impl From<StoreError> for ExploreError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

/// Rank of a reference game: (−sum of ratings or 1, −end of date or max,
/// game).
type Rank = (i64, i64, u64);

/// Versions added and removed by a delta.
type Delta = (u64, u64);

/// A date extreme: (day, game, raw text).
type Extreme = (i64, u64, String);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Acc {
    uci: String,
    games: u64,
    results: [u64; 4],
    elo: [(u64, u64); 2],
    first: Option<Extreme>,
    last: Option<Extreme>,
    unknown_dates: u64,
    points2: u64,
    scored: u64,
    perf_opp: u64,
    perf_points2: u64,
    perf_n: u64,
    /// Times it was played from P, repetitions included (K17).
    #[serde(default)]
    plays: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Top {
    /// Sorted by rank: (rank, version).
    entries: Vec<(Rank, u64)>,
    /// Holds every unit.
    complete: bool,
}

impl Default for Top {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            complete: true,
        }
    }
}

impl Top {
    fn insert(&mut self, rank: Rank, version: u64, cap: Option<usize>) {
        let pos = self.entries.partition_point(|(r, _)| *r < rank);
        if !self.complete && pos >= self.entries.len() {
            // Below the last kept entry: its place is unknown.
            return;
        }
        self.entries.insert(pos, (rank, version));
        if let Some(c) = cap
            && self.entries.len() > c
        {
            self.entries.truncate(c);
            self.complete = false;
        }
    }

    fn remove(&mut self, rank: Rank) {
        if let Ok(i) = self.entries.binary_search_by(|(r, _)| r.cmp(&rank)) {
            self.entries.remove(i);
        }
    }

    /// Unsorted append, for a complete list sorted once by `settle`
    /// (computation from I01: a sorted insertion per unit is quadratic).
    fn append(&mut self, rank: Rank, version: u64) {
        self.entries.push((rank, version));
    }

    fn settle(&mut self) {
        self.entries.sort_unstable();
    }
}

/// Aggregates of one position.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Agg {
    games: u64,
    ended: u64,
    setup: u64,
    moves: BTreeMap<String, Acc>,
    top: Top,
    by_move: BTreeMap<String, Top>,
    /// Units that played at least one move from P (K17).
    #[serde(default)]
    moved: u64,
    /// `plays` and `moved` are counted: false in aggregates stored before
    /// K17, which grouped VQL counts then do not use.
    #[serde(default)]
    counted: bool,
    /// Top lists appended unsorted, until `settle` (never stored).
    #[serde(skip)]
    bulk: bool,
}

/// What one unit (a game, or a component of linked games) contributes.
#[derive(Clone, Debug)]
struct Unit {
    game: GameId,
    version: VersionId,
    result: usize,
    ratings: [Option<u16>; 2],
    interval: Option<(i64, i64)>,
    date: String,
    /// Moves played from P (SAN → UCI).
    moves: BTreeMap<String, String>,
    /// Times each was played from P (SAN → count).
    plays: BTreeMap<String, u64>,
    ended: bool,
}

impl Unit {
    fn rank(&self) -> Rank {
        let mean = match self.ratings {
            [Some(w), Some(b)] => -(i64::from(w) + i64::from(b)),
            _ => 1,
        };
        let recent = self.interval.map_or(i64::MAX, |(_, e)| -e);
        (mean, recent, self.game.0)
    }
}

/// FIDE table 8.1.2: `dp` for p = 0.50 .. 1.00 by hundredths.
const DP: [u16; 51] = [
    0, 7, 14, 21, 29, 36, 43, 50, 57, 65, 72, 80, 87, 95, 102, 110, 117, 125, 133, 141, 149, 158,
    166, 175, 184, 193, 202, 211, 220, 230, 240, 251, 262, 273, 284, 296, 309, 322, 336, 351, 366,
    383, 401, 422, 444, 470, 501, 538, 589, 677, 800,
];

/// FIDE `dp` of a score given in half-points over `n` games (p rounded to
/// the nearest hundredth, half up).
#[must_use]
pub fn dp(points2: u64, n: u64) -> i32 {
    if n == 0 {
        return 0;
    }
    let h = (points2.saturating_mul(100).saturating_add(n)) / n.saturating_mul(2);
    let h = i64::try_from(h.min(100)).unwrap_or(100);
    let idx = usize::try_from((h - 50).unsigned_abs())
        .unwrap_or(50)
        .min(50);
    let v = i32::from(DP.get(idx).copied().unwrap_or(800));
    if h >= 50 { v } else { -v }
}

fn result_index(r: GameResult) -> usize {
    match r {
        GameResult::WhiteWins => 0,
        GameResult::Draw => 1,
        GameResult::BlackWins => 2,
        GameResult::Unfinished | GameResult::Unknown => 3,
    }
}

fn add(x: &mut u64, n: u64, sign: bool) {
    *x = if sign {
        x.saturating_add(n)
    } else {
        x.saturating_sub(n)
    };
}

impl Agg {
    /// Adds (`sign`) or subtracts a unit. `false`: the subtraction cannot
    /// be exact (an extreme date leaves).
    fn apply(&mut self, u: &Unit, stm: Color, sign: bool, caps: Option<(usize, usize)>) -> bool {
        add(&mut self.games, 1, sign);
        if u.ended {
            add(&mut self.ended, 1, sign);
        }
        let points2 = match (u.result, stm) {
            (0, Color::White) | (2, Color::Black) => Some(2),
            (1, _) => Some(1),
            (0 | 2, _) => Some(0),
            _ => None,
        };
        let opponent = match stm {
            Color::White => u.ratings[1],
            Color::Black => u.ratings[0],
        };
        let rank = u.rank();
        if !u.moves.is_empty() {
            add(&mut self.moved, 1, sign);
        }
        for (san, uci) in &u.moves {
            let a = self.moves.entry(san.clone()).or_default();
            a.uci.clone_from(uci);
            add(&mut a.games, 1, sign);
            add(&mut a.plays, u.plays.get(san).copied().unwrap_or(1), sign);
            if let Some(x) = a.results.get_mut(u.result) {
                add(x, 1, sign);
            }
            for (slot, rating) in a.elo.iter_mut().zip(u.ratings) {
                if let Some(e) = rating {
                    add(&mut slot.0, u64::from(e), sign);
                    add(&mut slot.1, 1, sign);
                }
            }
            match u.interval {
                Some((s, e)) => {
                    let g = u.game.0;
                    if sign {
                        if a.first.as_ref().is_none_or(|(d, id, _)| (s, g) < (*d, *id)) {
                            a.first = Some((s, g, u.date.clone()));
                        }
                        if a.last.as_ref().is_none_or(|(d, id, _)| {
                            (e, std::cmp::Reverse(g)) > (*d, std::cmp::Reverse(*id))
                        }) {
                            a.last = Some((e, g, u.date.clone()));
                        }
                    } else if a.first.as_ref().is_some_and(|(_, id, _)| *id == g)
                        || a.last.as_ref().is_some_and(|(_, id, _)| *id == g)
                    {
                        return false;
                    }
                }
                None => add(&mut a.unknown_dates, 1, sign),
            }
            if let Some(p) = points2 {
                add(&mut a.points2, p, sign);
                add(&mut a.scored, 1, sign);
                if let Some(o) = opponent {
                    add(&mut a.perf_opp, u64::from(o), sign);
                    add(&mut a.perf_points2, p, sign);
                    add(&mut a.perf_n, 1, sign);
                }
            }
            if a.games == 0 {
                self.moves.remove(san);
            }
            let t = self.by_move.entry(san.clone()).or_default();
            if self.bulk {
                t.append(rank, u.version.0);
            } else if sign {
                t.insert(rank, u.version.0, caps.map(|c| c.1));
            } else {
                t.remove(rank);
            }
        }
        if self.bulk {
            self.top.append(rank, u.version.0);
        } else if sign {
            self.top.insert(rank, u.version.0, caps.map(|c| c.0));
        } else {
            self.top.remove(rank);
        }
        true
    }

    fn stats(&self) -> Vec<MoveStats> {
        let mean = |(sum, n): (u64, u64)| {
            (n > 0).then(|| Mean {
                mean: u32::try_from(
                    (sum.saturating_mul(2).saturating_add(n)) / n.saturating_mul(2),
                )
                .unwrap_or(u32::MAX),
                count: n,
            })
        };
        let mut moves: Vec<MoveStats> = self
            .moves
            .iter()
            .map(|(san, a)| MoveStats {
                san: san.clone(),
                uci: a.uci.clone(),
                games: a.games,
                white_wins: a.results[0],
                draws: a.results[1],
                black_wins: a.results[2],
                unknown: a.results[3],
                white_elo: mean(a.elo[0]),
                black_elo: mean(a.elo[1]),
                first_date: a.first.as_ref().map(|(_, _, d)| d.clone()),
                last_date: a.last.as_ref().map(|(_, _, d)| d.clone()),
                unknown_dates: a.unknown_dates,
                score: (a.scored > 0).then(|| {
                    // Tenths of a percent, rounded half up.
                    let t = (a.points2.saturating_mul(500).saturating_add(a.scored / 2)) / a.scored;
                    #[allow(clippy::cast_precision_loss)]
                    let x = t as f64 / 10.0;
                    x
                }),
                performance: (a.perf_n > 0).then(|| {
                    let ra = (a.perf_opp.saturating_mul(2).saturating_add(a.perf_n))
                        / a.perf_n.saturating_mul(2);
                    i32::try_from(ra)
                        .unwrap_or(0)
                        .saturating_add(dp(a.perf_points2, a.perf_n))
                }),
                performance_games: a.perf_n,
                fen_after: None,
            })
            .collect();
        moves.sort_by(|a, b| b.games.cmp(&a.games).then_with(|| a.san.cmp(&b.san)));
        moves
    }
}

/// Decodes a stored initial FEN.
fn initial_board(t: &StoredTrajectory) -> Result<Board, StoreError> {
    crate::fen::import_classical(&t.initial_fen)
        .map(|f| f.board)
        .map_err(|e| StoreError::corrupt(format!("initial fen: {e}")))
}

impl Base {
    /// Builds the unit of `v` at P from the plies where it is at P.
    /// `Ok(None)` when the game starts at P from a set-up position.
    fn explorer_unit(
        &self,
        v: &StoredVersion,
        traj: &StoredTrajectory,
        plies: &[u16],
        include_setup: bool,
        start_fen: &str,
    ) -> Result<(Option<Unit>, bool), StoreError> {
        let setup = plies.contains(&0) && traj.initial_fen != start_fen;
        if setup && !include_setup {
            return Ok((None, true));
        }
        let max = plies.iter().copied().max().unwrap_or(0);
        let mut b = initial_board(traj)?;
        let mut moves = BTreeMap::new();
        let mut plays: BTreeMap<String, u64> = BTreeMap::new();
        let mut ended = false;
        for ply in 0..=max {
            let i = usize::from(ply);
            let mv = traj.moves.get(i);
            if plies.contains(&ply) {
                match mv {
                    Some(m) => {
                        let san = crate::san::to_san(&b, *m);
                        let n = plays.entry(san.clone()).or_default();
                        *n = n.saturating_add(1);
                        moves.insert(san, m.to_string());
                    }
                    None => ended = true,
                }
            }
            if let Some(m) = mv
                && ply < max
            {
                b.play_unchecked(*m);
            }
        }
        let meta = self.version_meta(v)?;
        Ok((
            Some(Unit {
                game: v.game,
                version: v.id,
                result: result_index(meta.result),
                ratings: [
                    meta.white.rating.as_ref().map(|r| r.value),
                    meta.black.rating.as_ref().map(|r| r.value),
                ],
                interval: meta.date.interval(),
                date: meta.date.raw.clone(),
                moves,
                plays,
                ended,
            }),
            setup,
        ))
    }

    /// Plies where the main line of `traj` is at `key`.
    fn plies_at(traj: &StoredTrajectory, key: &PositionKey) -> Result<Vec<u16>, StoreError> {
        let mut b = initial_board(traj)?;
        let mut out = Vec::new();
        for i in 0..=traj.moves.len() {
            if PositionKey::new(&b, RuleFamily::Classical) == *key {
                out.push(u16::try_from(i).unwrap_or(u16::MAX));
            }
            if let Some(m) = traj.moves.get(i) {
                b.play_unchecked(*m);
            }
        }
        Ok(out)
    }

    /// The unfiltered explorer of a position (EXP01).
    ///
    /// # Errors
    /// Invalid FEN, corruption.
    pub fn explore(&self, fen: &str, options: &ExploreOptions) -> Result<Explorer, ExploreError> {
        let imported = crate::fen::import_classical(fen)
            .map_err(|e| ExploreError::Invalid(format!("fen: {e}")))?;
        let key = PositionKey::new(&imported.board, RuleFamily::Classical);
        let stm = imported.board.side_to_move();
        let limit = options.games_limit.unwrap_or(20).min(MAX_GAMES_PAGE);
        let window = options.games_offset.saturating_add(u64::from(limit));
        let plain = !options.exact && !options.include_setup && !options.dedup_links;
        if plain && let Some((agg, delta)) = self.explorer_materialised(&key, stm)? {
            let top = match &options.games_move {
                Some(m) => agg.by_move.get(m).cloned().unwrap_or_default(),
                None => agg.top.clone(),
            };
            if top.complete || window <= top.entries.len() as u64 {
                return self.explorer_render(
                    fen,
                    stm,
                    &agg,
                    &top,
                    options,
                    "materialised",
                    Some(delta),
                );
            }
        }
        let agg = self.explorer_exact(&key, stm, options)?;
        let top = match &options.games_move {
            Some(m) => agg.by_move.get(m).cloned().unwrap_or_default(),
            None => agg.top.clone(),
        };
        self.explorer_render(fen, stm, &agg, &top, options, "I01", None)
    }

    /// How often each move was played from the position `fen` on the main
    /// lines of the active versions, from the materialised aggregates
    /// brought up to date (K17): `(san, plays, games)`, and the games that
    /// played any move. `None` when they cannot say it exactly: position
    /// not materialised, aggregates built before K17, or a game set up at
    /// the position (the explorer leaves those out).
    ///
    /// # Errors
    /// Invalid FEN, corruption.
    pub fn explorer_move_counts(&self, fen: &str) -> Result<Option<MoveCounts>, ExploreError> {
        let imported = crate::fen::import_classical(fen)
            .map_err(|e| ExploreError::Invalid(format!("fen: {e}")))?;
        let key = PositionKey::new(&imported.board, RuleFamily::Classical);
        let stm = imported.board.side_to_move();
        let Some((agg, _)) = self.explorer_materialised(&key, stm)? else {
            return Ok(None);
        };
        if !agg.counted || agg.setup != 0 {
            return Ok(None);
        }
        Ok(Some(MoveCounts {
            moves: agg
                .moves
                .iter()
                .map(|(san, a)| (san.clone(), a.plays, a.games))
                .collect(),
            games: agg.moved,
        }))
    }

    /// Aggregates computed from I01.
    fn explorer_exact(
        &self,
        key: &PositionKey,
        stm: Color,
        options: &ExploreOptions,
    ) -> Result<Agg, StoreError> {
        let start_fen = Board::default().to_string();
        let mut plies: BTreeMap<VersionId, Vec<u16>> = BTreeMap::new();
        for o in self.occurrences(key)? {
            plies.entry(o.version).or_default().push(o.ply);
        }
        let scope = LinkScope::Kinds(vec![LinkKind::SameEncounter]);
        let mut units: BTreeMap<GameId, Unit> = BTreeMap::new();
        let mut setup = 0_u64;
        for (version, ps) in plies {
            let Some(v) = self.version(version)? else {
                continue;
            };
            let traj = self
                .trajectory(v.trajectory)?
                .ok_or_else(|| StoreError::corrupt("version without trajectory"))?;
            let (unit, was_setup) =
                self.explorer_unit(&v, &traj, &ps, options.include_setup, &start_fen)?;
            if was_setup {
                setup = setup.saturating_add(1);
            }
            let Some(unit) = unit else {
                continue;
            };
            let id = if options.dedup_links {
                self.linked_games(v.game, &scope)?
                    .into_iter()
                    .chain(std::iter::once(v.game))
                    .min()
                    .unwrap_or(v.game)
            } else {
                v.game
            };
            match units.get_mut(&id) {
                Some(u) => {
                    // Another game of the same encounter: one unit, the
                    // values of the smallest game identifier.
                    let mut merged = if unit.game < u.game {
                        unit.clone()
                    } else {
                        u.clone()
                    };
                    merged.moves = u.moves.clone();
                    merged.moves.extend(unit.moves);
                    merged.plays = u.plays.clone();
                    for (san, n) in unit.plays {
                        let x = merged.plays.entry(san).or_default();
                        *x = x.saturating_add(n);
                    }
                    merged.ended = u.ended || unit.ended;
                    *u = merged;
                }
                None => {
                    units.insert(id, unit);
                }
            }
        }
        let mut agg = Agg {
            setup,
            counted: true,
            bulk: true,
            ..Agg::default()
        };
        for u in units.values() {
            agg.apply(u, stm, true, None);
        }
        agg.top.settle();
        for t in agg.by_move.values_mut() {
            t.settle();
        }
        agg.bulk = false;
        Ok(agg)
    }

    /// Stored aggregates of `key` brought up to the current generation;
    /// `None` when not materialised or not exactly updatable.
    fn explorer_materialised(
        &self,
        key: &PositionKey,
        stm: Color,
    ) -> Result<Option<(Agg, Delta)>, StoreError> {
        let Some(snap) = self.index_coverage().and_then(|c| c.explorer.clone()) else {
            return Ok(None);
        };
        if snap.purges != self.manifest.purges.len() as u64 {
            return Ok(None);
        }
        let mut k = be(snap.build).to_vec();
        k.extend_from_slice(key.as_bytes());
        let mut high = k.clone();
        high.push(0);
        let Some(raw) = self.index_range(IX_EXP, &k, &high)?.remove(&k) else {
            return Ok(None);
        };
        let mut agg: Agg = serde_json::from_slice(&raw)
            .map_err(|e| StoreError::corrupt(format!("explorer aggregates: {e}")))?;
        let mut head = be(snap.build).to_vec();
        head.extend_from_slice(&[0; 40]);
        let mut head_high = head.clone();
        head_high.push(0);
        let was_inactive: HashSet<u64> =
            match self.index_range(IX_EXP, &head, &head_high)?.remove(&head) {
                Some(raw) => serde_json::from_slice(&raw)
                    .map_err(|e| StoreError::corrupt(format!("explorer build: {e}")))?,
                None => return Ok(None),
            };
        let now_inactive = self.inactive_versions()?;
        // Versions whose state changed, then versions published since.
        let mut changes: Vec<(u64, bool)> = Vec::new();
        for v in &now_inactive {
            if *v <= snap.watermark && !was_inactive.contains(v) {
                changes.push((*v, false));
            }
        }
        for v in &was_inactive {
            if !now_inactive.contains(v) {
                changes.push((*v, true));
            }
        }
        for (raw_key, _) in self.index_range(
            "versions",
            &be(snap.watermark.saturating_add(1)),
            &[0xFF; 9],
        )? {
            let id = u64::from_be_bytes(
                raw_key
                    .as_slice()
                    .try_into()
                    .map_err(|_| StoreError::corrupt("version key"))?,
            );
            if !now_inactive.contains(&id) {
                changes.push((id, true));
            }
        }
        let start_fen = Board::default().to_string();
        let (mut added, mut removed) = (0_u64, 0_u64);
        for (id, sign) in changes {
            let Some(v) = self.version(VersionId(id))? else {
                return Ok(None);
            };
            let traj = self
                .trajectory(v.trajectory)?
                .ok_or_else(|| StoreError::corrupt("version without trajectory"))?;
            let plies = Self::plies_at(&traj, key)?;
            if plies.is_empty() {
                continue;
            }
            let (unit, setup) = self.explorer_unit(&v, &traj, &plies, false, &start_fen)?;
            if setup {
                add(&mut agg.setup, 1, sign);
            }
            if let Some(u) = unit {
                if !agg.apply(&u, stm, sign, None) {
                    return Ok(None);
                }
                if sign {
                    added = added.saturating_add(1);
                } else {
                    removed = removed.saturating_add(1);
                }
            }
        }
        Ok(Some((agg, (added, removed))))
    }

    #[allow(clippy::too_many_arguments)]
    fn explorer_render(
        &self,
        fen: &str,
        stm: Color,
        agg: &Agg,
        top: &Top,
        options: &ExploreOptions,
        source: &str,
        delta: Option<(u64, u64)>,
    ) -> Result<Explorer, ExploreError> {
        let limit = options.games_limit.unwrap_or(20).min(MAX_GAMES_PAGE);
        let mut top_games = Vec::new();
        let skip = usize::try_from(options.games_offset).unwrap_or(usize::MAX);
        for (_, version) in top.entries.iter().skip(skip).take(limit as usize) {
            let Some(v) = self.version(VersionId(*version))? else {
                continue;
            };
            let meta = self.version_meta(&v)?;
            let tags: HashMap<&str, &str> = v
                .tags
                .iter()
                .map(|t| (t.name.as_str(), t.value.as_str()))
                .collect();
            let tag = |n: &str, d: &str| tags.get(n).copied().unwrap_or(d).to_string();
            top_games.push(RefGame {
                game: v.game.0,
                version: v.id.0,
                white: tag("White", "?"),
                black: tag("Black", "?"),
                white_elo: meta.white.rating.as_ref().map(|r| r.value),
                black_elo: meta.black.rating.as_ref().map(|r| r.value),
                date: tag("Date", "????.??.??"),
                result: tag("Result", "*"),
                event: tag("Event", "?"),
            });
        }
        let shown = options.games_offset.saturating_add(limit.into());
        let total = top.entries.len() as u64;
        Ok(Explorer {
            generation: self.generation(),
            fen: fen.to_string(),
            to_move: if stm == Color::White {
                "white"
            } else {
                "black"
            }
            .to_string(),
            games: agg.games,
            ended: agg.ended,
            setup: agg.setup,
            setup_included: options.include_setup,
            moves: with_fen_after(fen, agg.stats()),
            top_games,
            next_offset: (shown < total || !top.complete).then_some(shown),
            source: source.to_string(),
            delta,
        })
    }

    /// Materialises the aggregates of every position with at least
    /// `threshold` I01 postings, as a new build in a new generation; the
    /// previous build's rows are dropped at the next compaction.
    ///
    /// # Errors
    /// Read-only base, pending batch, no index coverage, corruption, I/O.
    pub fn build_explorer(&mut self, threshold: u64) -> Result<ExplorerBuild, StoreError> {
        self.writer()?;
        if !self.batch.is_empty() {
            return Err(StoreError::Invalid(
                "publish the pending batch before building the explorer".into(),
            ));
        }
        let Some(coverage) = self.index_coverage().cloned() else {
            return Err(StoreError::Invalid(
                "no index coverage: reindex first".into(),
            ));
        };
        let threshold = threshold.max(1);
        // Candidate positions: a key with `threshold` postings in all has
        // at least threshold / segments in one segment.
        let per_segment = threshold.div_ceil(self.segments.len().max(1) as u64);
        let mut candidates: Vec<PositionKey> = Vec::new();
        self.index_scan("positions", |k, v| {
            let n = super::Cursor::new(v).varint()?;
            if n >= per_segment
                && let Ok(key) = PositionKey::from_bytes(k)
            {
                candidates.push(key);
            }
            Ok(())
        })?;
        candidates.sort_unstable();
        candidates.dedup();
        let mut selected: HashSet<PositionKey> = HashSet::new();
        for key in candidates {
            if self.trajectory_occurrences(&key)?.len() as u64 >= threshold {
                selected.insert(key);
            }
        }
        let inactive = self.inactive_versions()?;
        let start_fen = Board::default().to_string();
        let mut aggs: HashMap<PositionKey, Agg> = HashMap::new();
        let mut watermark = 0_u64;
        let mut replayed = 0_u64;
        let caps = Some((TOP_KEPT, TOP_KEPT_PER_MOVE));
        for id in self.version_ids()? {
            watermark = watermark.max(id.0);
            if inactive.contains(&id.0) {
                continue;
            }
            let Some(v) = self.version(id)? else {
                continue;
            };
            let traj = self
                .trajectory(v.trajectory)?
                .ok_or_else(|| StoreError::corrupt("version without trajectory"))?;
            replayed = replayed.saturating_add(1);
            let mut b = initial_board(&traj)?;
            let mut hits: BTreeMap<PositionKey, (Color, Vec<u16>)> = BTreeMap::new();
            for i in 0..=traj.moves.len() {
                let k = PositionKey::new(&b, RuleFamily::Classical);
                if selected.contains(&k) {
                    hits.entry(k)
                        .or_insert_with(|| (b.side_to_move(), Vec::new()))
                        .1
                        .push(u16::try_from(i).unwrap_or(u16::MAX));
                }
                if let Some(m) = traj.moves.get(i) {
                    b.play_unchecked(*m);
                }
            }
            for (k, (stm, plies)) in hits {
                let (unit, setup) = self.explorer_unit(&v, &traj, &plies, false, &start_fen)?;
                let agg = aggs.entry(k).or_insert_with(|| Agg {
                    counted: true,
                    ..Agg::default()
                });
                if setup {
                    agg.setup = agg.setup.saturating_add(1);
                }
                if let Some(u) = unit {
                    agg.apply(&u, stm, true, caps);
                }
            }
        }
        let build = self.generation();
        let rows = self.batch.state.entry(IX_EXP).or_default();
        let mut bytes = 0_u64;
        let mut inactive_list: Vec<u64> =
            inactive.into_iter().filter(|v| *v <= watermark).collect();
        inactive_list.sort_unstable();
        let head = serde_json::to_vec(&inactive_list)
            .map_err(|e| StoreError::Invalid(format!("explorer: {e}")))?;
        bytes = bytes.saturating_add(head.len() as u64);
        let mut head_key = be(build).to_vec();
        head_key.extend_from_slice(&[0; 40]);
        rows.insert(head_key, head);
        let positions = aggs.len() as u64;
        for (k, agg) in aggs {
            let mut key = be(build).to_vec();
            key.extend_from_slice(k.as_bytes());
            let value = serde_json::to_vec(&agg)
                .map_err(|e| StoreError::Invalid(format!("explorer: {e}")))?;
            bytes = bytes.saturating_add(value.len() as u64);
            rows.insert(key, value);
        }
        self.batch.bytes = self
            .batch
            .bytes
            .saturating_add(usize::try_from(bytes).unwrap_or(usize::MAX));
        let snapshot = ExplorerSnapshot {
            build,
            watermark,
            threshold,
            positions,
            purges: self.manifest.purges.len() as u64,
        };
        self.batch.index = Some(super::index::IndexCoverage {
            explorer: Some(snapshot.clone()),
            ..coverage
        });
        self.flush()?;
        Ok(ExplorerBuild {
            snapshot,
            versions: replayed,
            bytes,
        })
    }
}

/// Fills `fen_after` for every move played from `fen`. A move that does not
/// resolve on the board (it cannot happen for moves read from the base)
/// keeps `None`.
fn with_fen_after(fen: &str, mut moves: Vec<MoveStats>) -> Vec<MoveStats> {
    let Ok(imported) = crate::fen::import_classical(fen) else {
        return moves;
    };
    for m in &mut moves {
        if let Ok(r) = crate::san::resolve(&imported.board, &m.san, crate::san::SanProfile::Strict)
        {
            let mut next = imported.board.clone();
            next.play_unchecked(r.mv);
            m.fen_after = Some(PositionKey::new(&next, RuleFamily::Classical).fen_fields());
        }
    }
    moves
}

#[cfg(test)]
mod tests {
    use super::dp;

    #[test]
    fn fide_dp_table() {
        assert_eq!(dp(2, 1), 800);
        assert_eq!(dp(0, 1), -800);
        assert_eq!(dp(1, 1), 0);
        // 7.5 / 10 = 0.75 → 193; 2.5 / 10 = 0.25 → -193.
        assert_eq!(dp(15, 10), 193);
        assert_eq!(dp(5, 10), -193);
        // 2 / 3 = 0.667 → 0.67 → 125.
        assert_eq!(dp(4, 3), 125);
    }
}
