//! What a base holds, for a program that discovers it: how many games,
//! over which dates, and which data they give. A condition on data no
//! game gives can only be unknown; better to know it before asking.
//!
//! Exact, for the active versions (those queries see): one pass over the
//! facts (`ix_fact`) and the missing data (`ix_absent`); versions outside
//! the indexes (rewritten by a purge) are read from their record.

use serde::Serialize;

use super::index::{Fact, INDEXED_TAGS, IX_ABSENT, absent, absent_codes};
use super::{Base, StoreError};
use crate::catalog::VersionId;
use crate::date::civil_from_day;
use crate::meta::GameResult;

/// What a base holds.
#[derive(Clone, Debug, Serialize)]
pub struct Content {
    /// Generation described.
    pub generation: u64,
    /// Games queries see.
    pub games: u64,
    /// Sources imported.
    pub sources: u64,
    /// First day of the earliest date (`YYYY.MM.DD`), if any game has one.
    pub first_date: Option<String>,
    /// Last day of the latest date.
    pub last_date: Option<String>,
    /// Games by declared result.
    pub results: Vec<ResultCount>,
    /// Lowest and highest rating, both colours.
    pub elo: Option<Range>,
    /// Shortest and longest game, in half-moves.
    pub plies: Option<Range>,
    /// Data of VQL conditions: how many games give it. Absent when the
    /// base has no index of missing data (`gpv base reindex`).
    pub fields: Option<Vec<FieldCount>>,
}

/// Games with a result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ResultCount {
    /// `1-0`, `0-1`, `1/2-1/2`, `*`, or `?` (not given).
    pub result: &'static str,
    /// Games.
    pub games: u64,
}

/// Bounds of a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Range {
    /// Lowest value.
    pub lowest: u32,
    /// Highest value.
    pub highest: u32,
}

impl Range {
    fn add(r: &mut Option<Self>, v: u32) {
        let x = r.get_or_insert(Self {
            lowest: v,
            highest: v,
        });
        x.lowest = x.lowest.min(v);
        x.highest = x.highest.max(v);
    }
}

/// How many games give a field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FieldCount {
    /// How VQL writes it: `date`, `elo.white`, `event`, `tag "TimeControl"`.
    pub field: String,
    /// Games that give it.
    pub games: u64,
}

const RESULTS: [(GameResult, &str); 5] = [
    (GameResult::WhiteWins, "1-0"),
    (GameResult::BlackWins, "0-1"),
    (GameResult::Draw, "1/2-1/2"),
    (GameResult::Unfinished, "*"),
    (GameResult::Unknown, "?"),
];

#[derive(Default)]
struct Tally {
    games: u64,
    days: Option<(i64, i64)>,
    results: [u64; 5],
    elo: Option<Range>,
    plies: Option<Range>,
}

impl Tally {
    fn add(&mut self, f: &Fact) {
        self.games = self.games.saturating_add(1);
        if let Some((a, b)) = f.date {
            let d = self.days.get_or_insert((a, b));
            *d = (d.0.min(a), d.1.max(b));
        }
        for (n, (r, _)) in self.results.iter_mut().zip(RESULTS) {
            if r == f.result {
                *n = n.saturating_add(1);
            }
        }
        for e in [f.elo_white, f.elo_black].into_iter().flatten() {
            Range::add(&mut self.elo, u32::from(e));
        }
        Range::add(&mut self.plies, f.plies);
    }
}

fn field_name(code: u8) -> Option<String> {
    Some(match code {
        absent::WHITE => "white".into(),
        absent::BLACK => "black".into(),
        absent::DATE => "date".into(),
        absent::RESULT => "result".into(),
        absent::ELO_WHITE => "elo.white".into(),
        absent::ELO_BLACK => "elo.black".into(),
        _ => {
            let tag = INDEXED_TAGS.get(usize::from(code.checked_sub(absent::TAG)?))?;
            match *tag {
                "Event" | "Site" | "Round" | "ECO" | "Opening" => tag.to_ascii_lowercase(),
                other => format!("tag \"{other}\""),
            }
        }
    })
}

impl Base {
    /// Facts and missing data of a version, from its record.
    fn facts_of_record(&self, id: VersionId) -> Result<Option<(Fact, Vec<u8>)>, StoreError> {
        let Some(v) = self.version(id)? else {
            return Ok(None);
        };
        let meta = self.version_meta(&v)?;
        let t = self
            .trajectory(v.trajectory)?
            .ok_or_else(|| StoreError::corrupt("version without trajectory"))?;
        Ok(Some((
            Fact::of(&v, &meta, t.moves.len()),
            absent_codes(&v, &meta),
        )))
    }

    /// What the base holds.
    ///
    /// # Errors
    /// Corruption; a base without facts (`gpv base reindex`).
    pub fn content(&self) -> Result<Content, StoreError> {
        let coverage = self.index_coverage().filter(|c| c.facts).ok_or_else(|| {
            StoreError::Invalid(
                "this base was written before the facts index: reindex it (`gpv base reindex`, \
                 POST /v1/admin/reindex)"
                    .into(),
            )
        })?;
        let inactive = self.inactive_versions()?;
        let outside = &coverage.outside;
        let skip = |v: u64| inactive.contains(&v) || outside.binary_search(&v).is_ok();
        let mut t = Tally::default();
        self.for_each_fact(|v, f| {
            if !skip(v) {
                t.add(&f);
            }
            Ok(())
        })?;
        // Games lacking each data; a key may be in two segments, with the
        // same version: counted once.
        let mut lacking = vec![0_u64; usize::from(u8::MAX).saturating_add(1)];
        let mut lack = |code: u8| {
            if let Some(n) = lacking.get_mut(usize::from(code)) {
                *n = n.saturating_add(1);
            }
        };
        if coverage.absent {
            let codes =
                (0..=absent::CUT).chain((absent::TAG..).zip(INDEXED_TAGS).map(|(code, _)| code));
            for code in codes {
                let next = code.saturating_add(1);
                for v in self.index_versions(IX_ABSENT, &[code], &[next])? {
                    if !skip(v.0) {
                        lack(code);
                    }
                }
            }
        }
        for v in outside.iter().filter(|v| !inactive.contains(v)) {
            if let Some((f, codes)) = self.facts_of_record(VersionId(*v))? {
                t.add(&f);
                codes.into_iter().for_each(&mut lack);
            }
        }
        let day = |d: i64| {
            let (y, m, d) = civil_from_day(d);
            format!("{y:04}.{m:02}.{d:02}")
        };
        let fields = coverage.absent.then(|| {
            (0..=u8::MAX)
                .zip(&lacking)
                .filter_map(|(code, n)| {
                    Some(FieldCount {
                        field: field_name(code)?,
                        games: t.games.saturating_sub(*n),
                    })
                })
                .collect()
        });
        Ok(Content {
            generation: self.generation(),
            games: t.games,
            sources: self.stats()?.sources,
            first_date: t.days.map(|d| day(d.0)),
            last_date: t.days.map(|d| day(d.1)),
            results: RESULTS
                .iter()
                .zip(t.results)
                .filter(|(_, n)| *n > 0)
                .map(|((_, result), games)| ResultCount { result, games })
                .collect(),
            elo: t.elo,
            plies: t.plies,
            fields,
        })
    }
}
