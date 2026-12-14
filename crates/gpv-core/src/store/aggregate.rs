//! Pre-aggregated totals for counts (S4).
//!
//! A build reads every fact (`ix_fact`) once and stores, for a few
//! groupings of the counted fields, the number of active versions per cell
//! (`ix_agg`). A count whose filter reads only the fields of one grouping
//! adds the cells where the filter is true, without reading a version or a
//! fact; a cell where the filter is not the same for every value it holds
//! (a rating band cut by the bound) makes that grouping unusable for the
//! query, and the count reads the facts.
//!
//! **Groupings** ([`GROUPINGS`]), the result always included:
//! plies (with the cut flag), White rating, Black rating, date interval,
//! both ratings by bands of 50 points.
//!
//! **Freshness.** As for the explorer (EXP01), a read adds exactly what
//! changed since the build: versions published after it (above the
//! watermark), versions made inactive or active again by curation, and the
//! versions left out of the cells (`extra`: those without facts, and the
//! versions of a game with several active versions, so that a cell counts
//! games and versions alike). A purge after the build invalidates it.
//!
//! Rows: key = build (`u64 BE`) · grouping (1) · cell ([`CELL_LEN`]) →
//! versions (`u64 BE`); the build's own row (key = build · `0xFF`) holds the
//! versions inactive at build time and the extra ones (JSON); its key is
//! padded with zeros to the width of a cell's.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::index::{Fact, IX_FACT, IndexCoverage};
use super::{Base, StoreError, be};
use crate::meta::GameResult;

/// Pre-aggregated totals.
pub const IX_AGG: &str = "ix_agg";

/// Key byte of the build's own row (after the build), never a grouping.
const HEAD: u8 = 0xFF;

/// A grouping of the counted fields. A rating width of 0 leaves the
/// rating out, 1 keeps its value, more keeps its band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grouping {
    /// Plies and the cut flag.
    pub plies: bool,
    /// White rating width.
    pub elo_white: u16,
    /// Black rating width.
    pub elo_black: u16,
    /// Date interval.
    pub date: bool,
}

/// The groupings, in the order a count tries them (fewer cells first).
pub const GROUPINGS: [Grouping; 5] = [
    Grouping {
        plies: true,
        elo_white: 0,
        elo_black: 0,
        date: false,
    },
    Grouping {
        plies: false,
        elo_white: 1,
        elo_black: 0,
        date: false,
    },
    Grouping {
        plies: false,
        elo_white: 0,
        elo_black: 1,
        date: false,
    },
    Grouping {
        plies: false,
        elo_white: 0,
        elo_black: 0,
        date: true,
    },
    Grouping {
        plies: false,
        elo_white: 50,
        elo_black: 50,
        date: false,
    },
];

/// A rating in a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elo {
    /// Not in the grouping: any value.
    Any,
    /// No rating.
    Absent,
    /// A rating between the two bounds, inclusive.
    Span(u16, u16),
}

/// A cell: the values its versions share. `None` (or [`Elo::Any`]): the
/// field is not in the grouping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// Typed result (always in the grouping).
    pub result: GameResult,
    /// Plies of the stored main line and the cut flag.
    pub plies: Option<(u32, bool)>,
    /// White rating.
    pub elo_white: Elo,
    /// Black rating.
    pub elo_black: Elo,
    /// Date interval, `Some(None)` for no usable date.
    pub date: Option<Option<(i64, i64)>>,
}

/// Size of an encoded cell.
pub const CELL_LEN: usize = 33;

fn elo_of(width: u16, v: Option<u16>) -> Elo {
    match (width, v) {
        (0, _) => Elo::Any,
        (_, None) => Elo::Absent,
        (1, Some(x)) => Elo::Span(x, x),
        (w, Some(x)) => {
            let lo = x.saturating_sub(x.checked_rem(w).unwrap_or(0));
            Elo::Span(lo, lo.saturating_add(w.saturating_sub(1)))
        }
    }
}

fn result_of(code: u8) -> Result<GameResult, StoreError> {
    Ok(match code {
        0 => GameResult::Unknown,
        1 => GameResult::WhiteWins,
        2 => GameResult::BlackWins,
        3 => GameResult::Draw,
        4 => GameResult::Unfinished,
        _ => return Err(StoreError::corrupt("ix_agg result")),
    })
}

impl Cell {
    /// The cell of a version's facts in grouping `g`.
    #[must_use]
    pub fn of(g: &Grouping, f: &Fact) -> Self {
        Self {
            result: f.result,
            plies: g.plies.then_some((f.plies, f.partial)),
            elo_white: elo_of(g.elo_white, f.elo_white),
            elo_black: elo_of(g.elo_black, f.elo_black),
            date: g.date.then_some(f.date),
        }
    }

    /// Encoding: result code (1) · plies tag (1: 0 any, 1 complete, 2
    /// cut) · plies (4) · per rating, tag (1: 0 any, 1 absent, 2 span) and
    /// bounds (2 + 2) · date tag (1: 0 any, 1 none, 2 interval) · first
    /// and last day (8 + 8), big endian.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(CELL_LEN);
        out.push(super::index::result_code(self.result).unwrap_or(0));
        let (tag, n) = match self.plies {
            None => (0, 0),
            Some((n, false)) => (1, n),
            Some((n, true)) => (2, n),
        };
        out.push(tag);
        out.extend_from_slice(&n.to_be_bytes());
        for e in [self.elo_white, self.elo_black] {
            let (tag, lo, hi) = match e {
                Elo::Any => (0, 0, 0),
                Elo::Absent => (1, 0, 0),
                Elo::Span(lo, hi) => (2, lo, hi),
            };
            out.push(tag);
            out.extend_from_slice(&lo.to_be_bytes());
            out.extend_from_slice(&hi.to_be_bytes());
        }
        let (tag, a, b) = match self.date {
            None => (0, 0, 0),
            Some(None) => (1, 0, 0),
            Some(Some((a, b))) => (2, a, b),
        };
        out.push(tag);
        out.extend_from_slice(&a.to_be_bytes());
        out.extend_from_slice(&b.to_be_bytes());
        out
    }

    /// Decodes [`Cell::encode`].
    ///
    /// # Errors
    /// A cell of the wrong size or with an unknown tag.
    pub fn decode(b: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::corrupt("ix_agg cell");
        if b.len() != CELL_LEN {
            return Err(bad());
        }
        let byte = |i: usize| b.get(i).copied().ok_or_else(bad);
        let u16_at = |i: usize| -> Result<u16, StoreError> {
            b.get(i..i.saturating_add(2))
                .and_then(|s| s.try_into().ok())
                .map(u16::from_be_bytes)
                .ok_or_else(bad)
        };
        let i64_at = |i: usize| -> Result<i64, StoreError> {
            b.get(i..i.saturating_add(8))
                .and_then(|s| s.try_into().ok())
                .map(i64::from_be_bytes)
                .ok_or_else(bad)
        };
        let n = b
            .get(2..6)
            .and_then(|s| s.try_into().ok())
            .map(u32::from_be_bytes)
            .ok_or_else(bad)?;
        let plies = match byte(1)? {
            0 => None,
            1 => Some((n, false)),
            2 => Some((n, true)),
            _ => return Err(bad()),
        };
        let elo = |at: usize| -> Result<Elo, StoreError> {
            Ok(match byte(at)? {
                0 => Elo::Any,
                1 => Elo::Absent,
                2 => Elo::Span(u16_at(at.saturating_add(1))?, u16_at(at.saturating_add(3))?),
                _ => return Err(bad()),
            })
        };
        let date = match byte(16)? {
            0 => None,
            1 => Some(None),
            2 => Some(Some((i64_at(17)?, i64_at(25)?))),
            _ => return Err(bad()),
        };
        Ok(Self {
            result: result_of(byte(0)?)?,
            plies,
            elo_white: elo(6)?,
            elo_black: elo(11)?,
            date,
        })
    }
}

/// Descriptor of the pre-aggregated totals, in the manifest's coverage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggSnapshot {
    /// Build identifier: the generation it was built on.
    pub build: u64,
    /// Highest version identifier the build saw.
    pub watermark: u64,
    /// Purges recorded at build time; another purge invalidates the build.
    pub purges: u64,
    /// Versions counted in the cells.
    pub versions: u64,
    /// Cells stored, over all groupings.
    pub cells: u64,
}

/// What a read needs besides the cells.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AggHead {
    /// Versions up to the watermark inactive at build time.
    pub inactive: BTreeSet<u64>,
    /// Active versions left out of the cells.
    pub extra: BTreeSet<u64>,
}

/// A usable build.
#[derive(Clone, Debug)]
pub struct AggView {
    /// Descriptor.
    pub snapshot: AggSnapshot,
    /// Versions inactive at build time and versions left out.
    pub head: AggHead,
}

/// The totals are rebuilt after an import once the changes since the
/// build exceed `1 / REBUILD_RATIO` of the versions they count (1 %):
/// below, the counts catch up one version at a time, quickly.
pub const REBUILD_RATIO: u64 = 100;

/// Changes since a build, decided one version at a time by the counts.
#[derive(Clone, Debug, Default)]
pub struct AggChanges {
    /// Active versions outside the cells: published since, active again,
    /// or left out at build time.
    pub live: BTreeSet<u64>,
    /// Versions in the cells made inactive since.
    pub left: Vec<u64>,
}

impl AggChanges {
    /// Number of versions to decide one at a time.
    #[must_use]
    pub fn len(&self) -> u64 {
        (self.live.len() as u64).saturating_add(self.left.len() as u64)
    }

    /// No change.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Report of a build.
#[derive(Clone, Debug, Serialize)]
pub struct AggBuild {
    /// Descriptor.
    pub snapshot: AggSnapshot,
    /// Versions left out of the cells (evaluated at each read).
    pub extra: u64,
    /// Bytes of totals written.
    pub bytes: u64,
}

impl Base {
    /// Calls `f` once on every fact, whatever the segments holding it.
    ///
    /// # Errors
    /// Corruption, or an error of `f`.
    pub fn for_each_fact(
        &self,
        mut f: impl FnMut(u64, Fact) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let mut done = super::idset::IdSet::default();
        self.index_scan(IX_FACT, |k, val| {
            let v = k
                .try_into()
                .map(u64::from_be_bytes)
                .map_err(|_| StoreError::corrupt("ix_fact key"))?;
            if done.insert(v) {
                f(v, Fact::decode(val)?)
            } else {
                Ok(())
            }
        })
    }

    /// Versions with a fact above `watermark`, in order.
    ///
    /// # Errors
    /// Corruption.
    pub fn fact_versions_after(&self, watermark: u64) -> Result<Vec<u64>, StoreError> {
        let Some(low) = watermark.checked_add(1) else {
            return Ok(Vec::new());
        };
        let mut out: Vec<u64> = self
            .index_range(IX_FACT, &be(low), &[0xFF; 9])?
            .keys()
            .filter_map(|k| k.as_slice().try_into().ok().map(u64::from_be_bytes))
            .collect();
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// The current build of the totals, if usable: built, no purge since,
    /// facts covered.
    ///
    /// # Errors
    /// Corruption.
    pub fn aggregates(&self) -> Result<Option<AggView>, StoreError> {
        let Some(c) = self.index_coverage() else {
            return Ok(None);
        };
        let Some(snap) = c.aggregates.clone() else {
            return Ok(None);
        };
        if !c.facts || snap.purges != self.manifest.purges.len() as u64 {
            return Ok(None);
        }
        let mut head_key = be(snap.build).to_vec();
        head_key.push(HEAD);
        head_key.extend_from_slice(&[0; CELL_LEN]);
        let mut high = head_key.clone();
        high.push(0);
        let Some(raw) = self
            .index_range(IX_AGG, &head_key, &high)?
            .remove(&head_key)
        else {
            return Ok(None);
        };
        let head: AggHead = serde_json::from_slice(&raw)
            .map_err(|e| StoreError::corrupt(format!("ix_agg head: {e}")))?;
        Ok(Some(AggView {
            snapshot: snap,
            head,
        }))
    }

    /// Changes since the build of `view`, given the versions inactive now.
    ///
    /// # Errors
    /// Corruption.
    pub fn aggregate_changes(
        &self,
        view: &AggView,
        now_inactive: &BTreeSet<u64>,
    ) -> Result<AggChanges, StoreError> {
        let (was_inactive, extra) = (&view.head.inactive, &view.head.extra);
        let watermark = view.snapshot.watermark;
        let live = self
            .fact_versions_after(watermark)?
            .into_iter()
            .chain(was_inactive.iter().copied())
            .chain(extra.iter().copied())
            .filter(|v| !now_inactive.contains(v))
            .collect();
        let left = now_inactive
            .iter()
            .copied()
            .filter(|v| *v <= watermark && !was_inactive.contains(v) && !extra.contains(v))
            .collect();
        Ok(AggChanges { live, left })
    }

    /// Rebuilds the totals when they are missing (never built, or a purge
    /// since) or lag by more than `1 / REBUILD_RATIO` of the versions they
    /// count; called after an import, once the batch is published.
    /// Nothing is done on a base without pre-computed facts (reindex
    /// first), nor on an empty one.
    ///
    /// # Errors
    /// As [`Base::build_aggregates`].
    pub fn refresh_aggregates(&mut self) -> Result<Option<AggBuild>, StoreError> {
        if !self.index_coverage().is_some_and(|c| c.facts) || self.version_count() == 0 {
            return Ok(None);
        }
        let stale = match self.aggregates()? {
            None => true,
            Some(view) => {
                let changes = self.aggregate_changes(&view, &self.inactive_versions()?)?;
                changes.len().saturating_mul(REBUILD_RATIO) > view.snapshot.versions
            }
        };
        if stale {
            self.build_aggregates().map(Some)
        } else {
            Ok(None)
        }
    }

    /// The cells of grouping `g` (index in [`GROUPINGS`]) of `build`.
    ///
    /// # Errors
    /// Corruption.
    pub fn aggregate_cells(&self, build: u64, g: u8) -> Result<Vec<(Cell, u64)>, StoreError> {
        let mut low = be(build).to_vec();
        low.push(g);
        let mut high = be(build).to_vec();
        high.push(g.saturating_add(1));
        self.index_range(IX_AGG, &low, &high)?
            .into_iter()
            .map(|(k, v)| {
                let cell = Cell::decode(k.get(9..).unwrap_or_default())?;
                let n = v
                    .as_slice()
                    .try_into()
                    .map(u64::from_be_bytes)
                    .map_err(|_| StoreError::corrupt("ix_agg count"))?;
                Ok((cell, n))
            })
            .collect()
    }

    /// Builds the totals of every grouping from the facts, as a new build
    /// in a new generation; the previous build's rows are dropped at the
    /// next compaction.
    ///
    /// # Errors
    /// Read-only base, pending batch, facts not covered (reindex first),
    /// corruption, I/O.
    pub fn build_aggregates(&mut self) -> Result<AggBuild, StoreError> {
        self.writer()?;
        if !self.batch.is_empty() {
            return Err(StoreError::Invalid(
                "publish the pending batch before building the totals".into(),
            ));
        }
        let Some(coverage) = self.index_coverage().cloned().filter(|c| c.facts) else {
            return Err(StoreError::Invalid(
                "no pre-computed facts: reindex first".into(),
            ));
        };
        let inactive = self.inactive_versions()?;
        let outside: BTreeSet<u64> = coverage.outside.iter().copied().collect();
        // Games with several active versions: their versions are left out.
        let mut games: Vec<u64> = Vec::new();
        let mut watermark = outside.last().copied().unwrap_or(0);
        self.for_each_fact(|v, f| {
            watermark = watermark.max(v);
            if !inactive.contains(&v) && !outside.contains(&v) {
                games.push(f.game);
            }
            Ok(())
        })?;
        games.sort_unstable();
        let shared: BTreeSet<u64> = games
            .windows(2)
            .filter_map(|w| match w {
                [a, b] if a == b => Some(*a),
                _ => None,
            })
            .collect();
        drop(games);
        let mut extra: BTreeSet<u64> = outside
            .iter()
            .copied()
            .filter(|v| !inactive.contains(v))
            .collect();
        let mut cells: Vec<BTreeMap<Vec<u8>, u64>> = vec![BTreeMap::new(); GROUPINGS.len()];
        let mut versions = 0_u64;
        self.for_each_fact(|v, f| {
            if inactive.contains(&v) || outside.contains(&v) {
                return Ok(());
            }
            if shared.contains(&f.game) {
                extra.insert(v);
                return Ok(());
            }
            versions = versions.saturating_add(1);
            for (g, map) in GROUPINGS.iter().zip(cells.iter_mut()) {
                let n = map.entry(Cell::of(g, &f).encode()).or_insert(0);
                *n = n.saturating_add(1);
            }
            Ok(())
        })?;
        let build = self.generation();
        let head = AggHead {
            inactive: inactive.into_iter().filter(|v| *v <= watermark).collect(),
            extra,
        };
        let raw =
            serde_json::to_vec(&head).map_err(|e| StoreError::Invalid(format!("totals: {e}")))?;
        let mut bytes = raw.len() as u64;
        let rows = self.batch.state.entry(IX_AGG).or_default();
        let mut head_key = be(build).to_vec();
        head_key.push(HEAD);
        head_key.extend_from_slice(&[0; CELL_LEN]);
        rows.insert(head_key, raw);
        let mut count = 0_u64;
        for (g, map) in (0_u8..).zip(cells) {
            for (cell, n) in map {
                let mut key = be(build).to_vec();
                key.push(g);
                key.extend_from_slice(&cell);
                bytes = bytes.saturating_add(key.len() as u64).saturating_add(8);
                rows.insert(key, n.to_be_bytes().to_vec());
                count = count.saturating_add(1);
            }
        }
        self.batch.bytes = self
            .batch
            .bytes
            .saturating_add(usize::try_from(bytes).unwrap_or(usize::MAX));
        let snapshot = AggSnapshot {
            build,
            watermark,
            purges: self.manifest.purges.len() as u64,
            versions,
            cells: count,
        };
        self.batch.index = Some(IndexCoverage {
            aggregates: Some(snapshot.clone()),
            ..coverage
        });
        self.flush()?;
        Ok(AggBuild {
            snapshot,
            extra: head.extra.len() as u64,
            bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_round_trip() {
        let f = Fact {
            game: 7,
            partial: true,
            result: GameResult::Draw,
            plies: 81,
            elo_white: Some(2734),
            elo_black: None,
            date: Some((-5, 400)),
        };
        for g in &GROUPINGS {
            let c = Cell::of(g, &f);
            assert_eq!(Cell::decode(&c.encode()).unwrap(), c);
        }
        let band = Cell::of(&GROUPINGS[4], &f);
        assert_eq!(band.elo_white, Elo::Span(2700, 2749));
        assert_eq!(band.elo_black, Elo::Absent);
        assert_eq!(band.plies, None);
    }
}
