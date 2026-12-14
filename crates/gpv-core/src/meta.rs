//! Typed game metadata (DQ04, DQ05).
//!
//! Every value is typed *and* the raw tags stay available. Nothing is
//! invented: an absent or unreadable value is `Unknown`, a non-standard
//! spelling is mapped with a note, and no value is deduced from a name
//! (event name, player name). Derivations are declared, versioned rules
//! ([`NATURE_RULE`], [`SpeedScheme`]).

use unicode_normalization::UnicodeNormalization;

use crate::date::PgnDate;

/// Version of the document-nature rule of [`GameMeta::extract`].
pub const NATURE_RULE: &str = "nature-v1";

/// Declared result (DQ04).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameResult {
    /// 1-0.
    WhiteWins,
    /// 0-1.
    BlackWins,
    /// ½-½.
    Draw,
    /// `*`: unfinished or unknown in the document (not "a legal game in
    /// progress").
    Unfinished,
    /// No usable value.
    Unknown,
}

/// Typed termination (`Termination` tag).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Termination {
    /// Normal end (mate, resignation, agreement...).
    Normal,
    /// Lost on time.
    Time,
    /// Game abandoned.
    Abandoned,
    /// Forfeit or game not played.
    Forfeit,
    /// Adjudication.
    Adjudication,
    /// Decision of an arbiter (including the PGN values `death` and
    /// `emergency`).
    ArbiterDecision,
    /// Breach of the rules.
    RulesInfraction,
    /// Not terminated.
    Unterminated,
    /// Absent or unknown value.
    Unknown,
}

/// Mode of play (`Mode` tag, or a declared tag mapping).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Over the board.
    Otb,
    /// Online server.
    Online,
    /// Correspondence (paper mail, e-mail).
    Correspondence,
    /// Unknown.
    Unknown,
}

/// Nature of one side (`WhiteType` / `BlackType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideNature {
    /// Human.
    Human,
    /// Program.
    Program,
    /// Unknown.
    Unknown,
}

/// Nature of the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentNature {
    /// A game (default scope of explorer and statistics).
    Game,
    /// A game not played (forfeit).
    Unplayed,
    /// A composition or study (set by curation).
    Composition,
    /// An analysis (set by curation).
    Analysis,
    /// Unknown.
    Unknown,
}

/// Rating system.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum RatingSystem {
    /// FIDE Elo.
    Fide,
    /// A national federation's rating, named.
    National(String),
    /// Lichess Glicko-2.
    LichessGlicko2,
    /// Not declared: the value is kept but must not be mixed with others.
    #[default]
    Unspecified,
}

/// A typed rating.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rating {
    /// System; filters and averages use a single declared system.
    pub system: RatingSystem,
    /// Value.
    pub value: u16,
    /// Provisional (written with a trailing `?` or `P`).
    pub provisional: bool,
}

/// One period of a time control (PGN standard §9.6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Period {
    /// Moves of the period, `None` for the rest of the game.
    pub moves: Option<u32>,
    /// Seconds.
    pub seconds: u32,
    /// Increment per move, in seconds.
    pub increment: u32,
}

/// Parsed `TimeControl` tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimeControl {
    /// `?` or absent.
    Unknown,
    /// `-`: no time control.
    None,
    /// `*N`: sandclock of N seconds.
    Sandclock(u32),
    /// Periods.
    Periods(Vec<Period>),
    /// Not readable (raw tag kept).
    Invalid,
}

/// Speed category.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    /// Lichess ultrabullet.
    UltraBullet,
    /// Bullet.
    Bullet,
    /// Blitz.
    Blitz,
    /// Rapid.
    Rapid,
    /// Classical / standard.
    Classical,
}

/// Declared, versioned speed classification functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeedScheme {
    /// `fide-v1`: t = base + 60 × increment of the first period;
    /// t ≤ 10 min blitz, t < 60 min rapid, otherwise classical
    /// (FIDE Laws 2023, appendices A and B).
    FideV1,
    /// `lichess-v1`: t = base + 40 × increment; < 30 s ultrabullet,
    /// < 3 min bullet, < 8 min blitz, < 25 min rapid, otherwise classical.
    LichessV1,
}

impl SpeedScheme {
    /// Name of the scheme.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::FideV1 => "fide-v1",
            Self::LichessV1 => "lichess-v1",
        }
    }
}

impl TimeControl {
    /// Parses a `TimeControl` value.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let raw = raw.trim();
        match raw {
            "" | "?" => return Self::Unknown,
            "-" => return Self::None,
            _ => {}
        }
        if let Some(rest) = raw.strip_prefix('*') {
            return rest.parse().map_or(Self::Invalid, Self::Sandclock);
        }
        let mut periods = Vec::new();
        for part in raw.split(':') {
            let (moves, time) = match part.split_once('/') {
                Some((m, t)) => match m.parse::<u32>() {
                    Ok(m) if m > 0 => (Some(m), t),
                    _ => return Self::Invalid,
                },
                None => (None, part),
            };
            let (seconds, increment) = match time.split_once('+') {
                Some((s, i)) => (s.parse::<u32>(), i.parse::<u32>()),
                None => (time.parse::<u32>(), Ok(0)),
            };
            let (Ok(seconds), Ok(increment)) = (seconds, increment) else {
                return Self::Invalid;
            };
            periods.push(Period {
                moves,
                seconds,
                increment,
            });
        }
        Self::Periods(periods)
    }

    /// Speed category under `scheme`, `None` if not computable.
    #[must_use]
    pub fn speed(&self, scheme: SpeedScheme) -> Option<Speed> {
        let (base, inc) = match self {
            Self::Sandclock(s) => (u64::from(*s), 0),
            Self::Periods(p) => {
                let first = p.first()?;
                (u64::from(first.seconds), u64::from(first.increment))
            }
            _ => return None,
        };
        Some(match scheme {
            SpeedScheme::FideV1 => {
                let t = base.saturating_add(inc.saturating_mul(60));
                if t <= 600 {
                    Speed::Blitz
                } else if t < 3600 {
                    Speed::Rapid
                } else {
                    Speed::Classical
                }
            }
            SpeedScheme::LichessV1 => {
                let t = base.saturating_add(inc.saturating_mul(40));
                match t {
                    0..30 => Speed::UltraBullet,
                    30..180 => Speed::Bullet,
                    180..480 => Speed::Blitz,
                    480..1500 => Speed::Rapid,
                    _ => Speed::Classical,
                }
            }
        })
    }
}

/// An external identifier `namespace:value` (CUR01).
#[derive(
    Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct ExternalId {
    /// Namespace (`fide`, `lichess`...).
    pub namespace: String,
    /// Value.
    pub value: String,
}

/// A name as written on one side of a game (CH: mentions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    /// Name as written (decoded).
    pub raw: String,
    /// Search normalisation: NFC, trimmed, inner spaces collapsed. Never an
    /// identity.
    pub normalized: String,
    /// Order on its side (consultation games list several names).
    pub order: usize,
    /// External identifiers taken from the headers.
    pub external: Vec<ExternalId>,
}

/// One side of a game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    /// Mentions; empty if the name is unknown (`?`).
    pub mentions: Vec<Mention>,
    /// Nature.
    pub nature: SideNature,
    /// Rating, if given.
    pub rating: Option<Rating>,
}

/// A note produced while typing metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MetaNote {
    /// Non-standard result spelling mapped (`1/2`, `+/-`...).
    ResultMapped {
        /// As written.
        raw: String,
    },
    /// Unreadable value, kept raw.
    Unreadable {
        /// Tag.
        tag: String,
        /// Value.
        raw: String,
    },
    /// A date with a day but no month: only the year is used.
    DayWithoutMonth {
        /// Tag.
        tag: String,
    },
}

/// Context of extraction, declared per source.
#[derive(Clone, Debug)]
pub struct MetaContext {
    /// Rating system of `WhiteElo`/`BlackElo` when not otherwise declared.
    pub rating_system: RatingSystem,
    /// Date rule of the base (DQ05): when `Date` gives no usable date, the
    /// date of the game is read from `UTCDate` (the Lichess dumps of 2013
    /// carry only that tag). `false` for a base created under the former
    /// rule, whose indexes were built on `Date` alone.
    pub utc_date_fallback: bool,
}

impl Default for MetaContext {
    fn default() -> Self {
        Self {
            rating_system: RatingSystem::Unspecified,
            utc_date_fallback: true,
        }
    }
}

/// Typed metadata of a version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameMeta {
    /// Result.
    pub result: GameResult,
    /// Tournament score in half-points (white, black), distinct from the
    /// result (`0-0` double forfeit, `+/-`...).
    pub score: Option<(u8, u8)>,
    /// Termination.
    pub termination: Termination,
    /// Mode.
    pub mode: Mode,
    /// Document nature.
    pub nature: DocumentNature,
    /// White.
    pub white: Side,
    /// Black.
    pub black: Side,
    /// Date of the game: `Date`, or `UTCDate` when `Date` gives no usable
    /// date and the base's rule allows it ([`MetaContext`]).
    pub date: PgnDate,
    /// `date` was read from `UTCDate`.
    pub date_from_utc: bool,
    /// `EventDate`, if present.
    pub event_date: Option<PgnDate>,
    /// Date used by temporal filters: `UTCDate` if valid, else `Date`.
    pub effective_date: PgnDate,
    /// Time control.
    pub time_control: TimeControl,
    /// `Round`, hierarchical (`3.1`); `None` parts unknown; empty if
    /// unknown or not applicable.
    pub round: Vec<Option<u32>>,
    /// `Board`.
    pub board: Option<u32>,
    /// Game identifiers from the headers (Lichess game URL...).
    pub external: Vec<ExternalId>,
    /// Notes.
    pub notes: Vec<MetaNote>,
}

/// Search normalisation of a name: NFC, trimmed, inner spaces collapsed
/// (DQ04). Never an identity.
#[must_use]
pub fn normalize_name(name: &str) -> String {
    normalize(name)
}

fn normalize(name: &str) -> String {
    name.nfc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn lichess_game(site: &str) -> Option<String> {
    let id = site
        .strip_prefix("https://lichess.org/")
        .or_else(|| site.strip_prefix("http://lichess.org/"))?;
    let id: String = id.chars().take_while(char::is_ascii_alphanumeric).collect();
    (id.len() == 8).then_some(id)
}

impl GameMeta {
    /// Types the metadata of a game from its decoded tags.
    ///
    /// `termination_marker` is the game termination marker of the movetext;
    /// it is used only if the `Result` tag is absent. `plies` is the number
    /// of main-line moves.
    #[must_use]
    pub fn extract<'a>(
        tags: impl IntoIterator<Item = (&'a str, &'a str)> + Clone,
        termination_marker: Option<&str>,
        plies: usize,
        context: &MetaContext,
    ) -> Self {
        let get = |name: &str| {
            tags.clone()
                .into_iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.trim())
        };
        let mut notes = Vec::new();

        let raw_result = get("Result").or(termination_marker).unwrap_or("");
        let (result, score, forfeit, mapped) = match raw_result {
            "1-0" => (GameResult::WhiteWins, Some((2, 0)), false, false),
            "0-1" => (GameResult::BlackWins, Some((0, 2)), false, false),
            "1/2-1/2" => (GameResult::Draw, Some((1, 1)), false, false),
            "*" => (GameResult::Unfinished, None, false, false),
            "½-½" | "1/2" | "=" | "0.5-0.5" => (GameResult::Draw, Some((1, 1)), false, true),
            "+/-" | "+:-" => (GameResult::WhiteWins, Some((2, 0)), true, true),
            "-/+" | "-:+" => (GameResult::BlackWins, Some((0, 2)), true, true),
            "0-0" | "-/-" | "-:-" => (GameResult::Unknown, Some((0, 0)), true, true),
            "" | "?" => (GameResult::Unknown, None, false, false),
            other => {
                notes.push(MetaNote::Unreadable {
                    tag: "Result".into(),
                    raw: other.into(),
                });
                (GameResult::Unknown, None, false, false)
            }
        };
        if mapped {
            notes.push(MetaNote::ResultMapped {
                raw: raw_result.into(),
            });
        }

        let termination = match get("Termination").map(str::to_ascii_lowercase).as_deref() {
            None | Some("" | "?") => {
                if forfeit {
                    Termination::Forfeit
                } else {
                    Termination::Unknown
                }
            }
            Some("normal") => Termination::Normal,
            Some("time forfeit" | "time") => Termination::Time,
            Some("abandoned") => Termination::Abandoned,
            Some("forfeit" | "unplayed" | "not played") => Termination::Forfeit,
            Some("adjudication") => Termination::Adjudication,
            Some("death" | "emergency" | "arbiter decision") => Termination::ArbiterDecision,
            Some("rules infraction") => Termination::RulesInfraction,
            Some("unterminated") => Termination::Unterminated,
            Some(other) => {
                notes.push(MetaNote::Unreadable {
                    tag: "Termination".into(),
                    raw: other.into(),
                });
                Termination::Unknown
            }
        };

        let site = get("Site").unwrap_or("");
        let lichess = lichess_game(site);
        let mode = match get("Mode").map(str::to_ascii_uppercase).as_deref() {
            Some("OTB") => Mode::Otb,
            Some("ICS") => Mode::Online,
            Some("PM" | "EM") => Mode::Correspondence,
            _ if lichess.is_some() => Mode::Online,
            _ => Mode::Unknown,
        };

        let nature = if termination == Termination::Forfeit || (forfeit && plies == 0) {
            DocumentNature::Unplayed
        } else if plies > 0
            || matches!(
                result,
                GameResult::WhiteWins | GameResult::BlackWins | GameResult::Draw
            )
        {
            DocumentNature::Game
        } else {
            DocumentNature::Unknown
        };

        let rating_system = if lichess.is_some() {
            RatingSystem::LichessGlicko2
        } else {
            context.rating_system.clone()
        };
        let mut side = |name_tag: &str, type_tag: &str, elo_tag: &str, fide_tag: &str| {
            let raw_name = get(name_tag).unwrap_or("");
            let external: Vec<ExternalId> = get(fide_tag)
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .map(|v| ExternalId {
                    namespace: "fide".into(),
                    value: v.into(),
                })
                .into_iter()
                .collect();
            let mentions: Vec<Mention> = if raw_name.is_empty() || raw_name == "?" {
                Vec::new()
            } else {
                // PGN standard §8.1.1.5: several players of one side are
                // separated by colons.
                let names: Vec<&str> = raw_name
                    .split(':')
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .collect();
                let single = names.len() == 1;
                names
                    .into_iter()
                    .enumerate()
                    .map(|(order, n)| Mention {
                        raw: n.into(),
                        normalized: normalize(n),
                        order,
                        external: if single { external.clone() } else { Vec::new() },
                    })
                    .collect()
            };
            let nature = match get(type_tag).map(str::to_ascii_lowercase).as_deref() {
                Some("human") => SideNature::Human,
                Some("program") => SideNature::Program,
                _ => SideNature::Unknown,
            };
            let rating = get(elo_tag).and_then(|raw| {
                if matches!(raw, "" | "?" | "-" | "0") {
                    return None;
                }
                let (digits, provisional) = match raw.strip_suffix(['?', 'P', 'p']) {
                    Some(d) => (d, true),
                    None => (raw, false),
                };
                match digits.parse::<u16>() {
                    Ok(value) => Some(Rating {
                        system: rating_system.clone(),
                        value,
                        provisional,
                    }),
                    Err(_) => {
                        notes.push(MetaNote::Unreadable {
                            tag: elo_tag.into(),
                            raw: raw.into(),
                        });
                        None
                    }
                }
            });
            Side {
                mentions,
                nature,
                rating,
            }
        };
        let white = side("White", "WhiteType", "WhiteElo", "WhiteFideId");
        let black = side("Black", "BlackType", "BlackElo", "BlackFideId");

        let mut date_of = |tag: &str| {
            get(tag).map(|raw| {
                let d = PgnDate::parse(raw);
                if d.day_without_month {
                    notes.push(MetaNote::DayWithoutMonth { tag: tag.into() });
                }
                if let Some(why) = d.invalid
                    && raw != "????.??.??"
                {
                    notes.push(MetaNote::Unreadable {
                        tag: tag.into(),
                        raw: format!("{raw} ({why})"),
                    });
                }
                d
            })
        };
        let tag_date = date_of("Date").unwrap_or_else(|| PgnDate::parse("????.??.??"));
        let event_date = date_of("EventDate");
        let utc = date_of("UTCDate").filter(|d| d.interval().is_some());
        let effective_date = utc.clone().unwrap_or_else(|| tag_date.clone());
        let (date, date_from_utc) = match utc {
            Some(u) if context.utc_date_fallback && tag_date.interval().is_none() => (u, true),
            _ => (tag_date, false),
        };

        let time_control = get("TimeControl").map_or(TimeControl::Unknown, TimeControl::parse);
        if time_control == TimeControl::Invalid {
            notes.push(MetaNote::Unreadable {
                tag: "TimeControl".into(),
                raw: get("TimeControl").unwrap_or("").into(),
            });
        }
        let round = match get("Round") {
            None | Some("" | "?" | "-") => Vec::new(),
            Some(r) => r.split('.').map(|p| p.trim().parse::<u32>().ok()).collect(),
        };
        let board = get("Board").and_then(|b| b.parse().ok());
        let external = lichess
            .map(|id| ExternalId {
                namespace: "lichess".into(),
                value: id,
            })
            .into_iter()
            .collect();

        Self {
            result,
            score,
            termination,
            mode,
            nature,
            white,
            black,
            date,
            date_from_utc,
            event_date,
            effective_date,
            time_control,
            round,
            board,
            external,
            notes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::date::Precision;

    fn meta(tags: &[(&str, &str)], plies: usize) -> GameMeta {
        GameMeta::extract(tags.iter().copied(), None, plies, &MetaContext::default())
    }

    #[test]
    fn pgn_mentor_style_headers() {
        let m = meta(
            &[
                ("Event", "New Orleans"),
                ("Date", "1848.??.??"),
                ("White", "Morphy, Paul "),
                ("Black", "Morphy, Alonzo"),
                ("Result", "1-0"),
                ("WhiteElo", ""),
                ("Round", "?"),
            ],
            61,
        );
        assert_eq!(m.result, GameResult::WhiteWins);
        assert_eq!(m.nature, DocumentNature::Game);
        assert_eq!(m.mode, Mode::Unknown);
        assert_eq!(m.date.precision(), Precision::Year);
        assert_eq!(m.white.mentions[0].raw, "Morphy, Paul");
        assert_eq!(m.white.rating, None);
        assert!(m.round.is_empty());
        assert!(m.notes.is_empty(), "{:?}", m.notes);
    }

    #[test]
    fn utc_date_stands_in_for_a_missing_date() {
        // Lichess 2013 dumps: no `Date`, only `UTCDate`.
        let tags = [("UTCDate", "2013.03.14"), ("Result", "1-0")];
        let m = meta(&tags, 10);
        assert_eq!(m.date.raw, "2013.03.14");
        assert!(m.date_from_utc);
        assert!(m.date.interval().is_some());
        // An unknown `Date` gives way too.
        let m = meta(&[("Date", "????.??.??"), ("UTCDate", "2013.03.14")], 10);
        assert_eq!(m.date.raw, "2013.03.14");
        // An invalid `UTCDate` does not.
        let m = meta(&[("UTCDate", "2013.13.40")], 10);
        assert!(m.date.interval().is_none() && !m.date_from_utc);
        // A base under the former rule reads `Date` alone.
        let old = MetaContext {
            utc_date_fallback: false,
            ..MetaContext::default()
        };
        let m = GameMeta::extract(tags.iter().copied(), None, 10, &old);
        assert!(m.date.interval().is_none() && !m.date_from_utc);
    }

    #[test]
    fn lichess_headers() {
        let m = meta(
            &[
                ("Site", "https://lichess.org/AbCd1234"),
                ("Date", "2026.01.31"),
                ("UTCDate", "2026.02.01"),
                ("WhiteElo", "1850"),
                ("BlackElo", "1500?"),
                ("TimeControl", "180+2"),
                ("Termination", "Time forfeit"),
                ("Result", "0-1"),
            ],
            80,
        );
        assert_eq!(m.mode, Mode::Online);
        assert_eq!(
            m.external,
            vec![ExternalId {
                namespace: "lichess".into(),
                value: "AbCd1234".into()
            }]
        );
        assert_eq!(
            m.white.rating.as_ref().map(|r| (&r.system, r.value)),
            Some((&RatingSystem::LichessGlicko2, 1850))
        );
        assert!(m.black.rating.as_ref().is_some_and(|r| r.provisional));
        assert_eq!(m.termination, Termination::Time);
        assert_eq!(m.effective_date.raw, "2026.02.01");
        // `Date` is usable: it stays the date of the game.
        assert_eq!(m.date.raw, "2026.01.31");
        assert!(!m.date_from_utc);
        assert_eq!(
            m.time_control.speed(SpeedScheme::LichessV1),
            Some(Speed::Blitz)
        );
        assert_eq!(
            m.time_control.speed(SpeedScheme::FideV1),
            Some(Speed::Blitz)
        );
    }

    #[test]
    fn forfeits_and_mapped_results() {
        let m = meta(&[("Result", "+/-")], 0);
        assert_eq!(
            (m.result, m.score, m.termination, m.nature),
            (
                GameResult::WhiteWins,
                Some((2, 0)),
                Termination::Forfeit,
                DocumentNature::Unplayed
            )
        );
        let m = meta(&[("Result", "0-0")], 0);
        assert_eq!((m.result, m.score), (GameResult::Unknown, Some((0, 0))));
        let m = meta(&[("Result", "1/2")], 30);
        assert_eq!(m.result, GameResult::Draw);
        assert_eq!(m.notes, vec![MetaNote::ResultMapped { raw: "1/2".into() }]);
        assert_eq!(meta(&[], 0).nature, DocumentNature::Unknown);
    }

    #[test]
    fn time_controls() {
        assert_eq!(
            TimeControl::parse("40/5400+30:1800+30"),
            TimeControl::Periods(vec![
                Period {
                    moves: Some(40),
                    seconds: 5400,
                    increment: 30
                },
                Period {
                    moves: None,
                    seconds: 1800,
                    increment: 30
                },
            ])
        );
        assert_eq!(TimeControl::parse("*180"), TimeControl::Sandclock(180));
        assert_eq!(TimeControl::parse("-"), TimeControl::None);
        assert_eq!(TimeControl::parse("?"), TimeControl::Unknown);
        assert_eq!(TimeControl::parse("40/"), TimeControl::Invalid);
        assert_eq!(
            TimeControl::parse("60+1").speed(SpeedScheme::LichessV1),
            Some(Speed::Bullet)
        );
        assert_eq!(
            TimeControl::parse("5400+30").speed(SpeedScheme::FideV1),
            Some(Speed::Classical)
        );
        assert_eq!(
            TimeControl::parse("600").speed(SpeedScheme::FideV1),
            Some(Speed::Blitz)
        );
        assert_eq!(TimeControl::None.speed(SpeedScheme::FideV1), None);
    }

    #[test]
    fn mentions_ids_rounds() {
        let m = meta(
            &[
                ("White", "Anderssen, A.:Kieseritzky, L."),
                ("WhiteFideId", "123"),
                ("Black", "Carlsen,  Magnus"),
                ("BlackFideId", "1503014"),
                ("Round", "3.1"),
                ("Board", "2"),
                ("WhiteType", "program"),
            ],
            1,
        );
        assert_eq!(m.white.mentions.len(), 2);
        assert!(m.white.mentions[0].external.is_empty());
        assert_eq!(m.black.mentions[0].normalized, "Carlsen, Magnus");
        assert_eq!(m.black.mentions[0].external[0].value, "1503014");
        assert_eq!(m.round, vec![Some(3), Some(1)]);
        assert_eq!(m.board, Some(2));
        assert_eq!(m.white.nature, SideNature::Program);
        // NFC: "e" + combining acute == "é".
        assert_eq!(normalize("Re\u{301}ti"), "R\u{e9}ti");
    }

    #[test]
    fn unreadable_values_are_noted() {
        let m = meta(
            &[
                ("WhiteElo", "strong"),
                ("Date", "1850.??.12"),
                ("TimeControl", "fast"),
                ("Termination", "boredom"),
            ],
            1,
        );
        assert_eq!(m.notes.len(), 4, "{:?}", m.notes);
    }
}
