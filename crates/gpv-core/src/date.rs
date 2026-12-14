//! Complete, partial and unknown dates (DQ05, closure choice A05).
//!
//! A PGN date (`YYYY.MM.DD` with `??` for unknown parts) keeps its raw text
//! and gets a precision and an interval of days in the proleptic Gregorian
//! calendar (Julian Day Numbers). A calendar indicator, set by curation,
//! declares a date written in the Julian calendar (e.g. Russian games before
//! 1918); its interval is converted. Interval queries answer with
//! three-valued logic: certain membership, certain exclusion, or unknown.

// Derogation (DQ01 still applies to the model): arithmetic below works on
// validated calendar fields (year 1..=9999, month 1..=12, day 1..=31).
#![allow(clippy::arithmetic_side_effects)]

/// Three-valued truth (A05): `WHERE` keeps only `True`; `NOT Unknown` is
/// `Unknown`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Truth {
    /// Certainly true.
    True,
    /// Certainly false.
    False,
    /// Cannot be decided from the data.
    Unknown,
}

impl Truth {
    /// Negation that keeps `Unknown`.
    #[must_use]
    pub const fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }
}

/// Calendar in which a date is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Calendar {
    /// Gregorian (default).
    #[default]
    Gregorian,
    /// Julian, declared by curation.
    Julian,
}

/// Precision of a date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Precision {
    /// Nothing known.
    Unknown,
    /// Year only.
    Year,
    /// Year and month.
    Month,
    /// Complete date.
    Day,
}

/// A date as read from a tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgnDate {
    /// Raw text, always kept.
    pub raw: String,
    /// Year, if known.
    pub year: Option<u16>,
    /// Month, if known.
    pub month: Option<u8>,
    /// Day, if known.
    pub day: Option<u8>,
    /// Calendar of the written date.
    pub calendar: Calendar,
    /// Why the text is not a valid date, if it is not. An invalid date has
    /// unknown precision; its raw text remains.
    pub invalid: Option<&'static str>,
    /// True if a day is given without a month (`1850.??.12`): only the year
    /// is used.
    pub day_without_month: bool,
}

fn is_leap_gregorian(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(year: i64, month: u8, calendar: Calendar) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            let leap = match calendar {
                Calendar::Gregorian => is_leap_gregorian(year),
                Calendar::Julian => year % 4 == 0,
            };
            if leap { 29 } else { 28 }
        }
    }
}

/// Julian Day Number of a date in the given calendar (Fliegel–Van Flandern).
#[must_use]
pub fn day_number(year: i64, month: u8, day: u8, calendar: Calendar) -> i64 {
    let a = (14 - i64::from(month)) / 12;
    let y = year + 4800 - a;
    let m = i64::from(month) + 12 * a - 3;
    let base = i64::from(day) + (153 * m + 2) / 5 + 365 * y + y / 4;
    match calendar {
        Calendar::Gregorian => base - y / 100 + y / 400 - 32045,
        Calendar::Julian => base - 32083,
    }
}

/// Gregorian year, month and day of a Julian Day Number, the inverse of
/// [`day_number`] (Fliegel–Van Flandern).
#[must_use]
pub fn civil_from_day(jdn: i64) -> (i64, u8, u8) {
    let l = jdn + 68_569;
    let n = 4 * l / 146_097;
    let l = l - (146_097 * n + 3) / 4;
    let i = 4000 * (l + 1) / 1_461_001;
    let l = l - 1461 * i / 4 + 31;
    let j = 80 * l / 2447;
    let day = l - 2447 * j / 80;
    let l = j / 11;
    let month = j + 2 - 12 * l;
    let year = 100 * (n - 49) + i + l;
    (
        year,
        u8::try_from(month).unwrap_or(0),
        u8::try_from(day).unwrap_or(0),
    )
}

fn field(text: &str, len: usize) -> Result<Option<u32>, ()> {
    if text.len() != len {
        return Err(());
    }
    if text.bytes().all(|b| b == b'?') {
        return Ok(None);
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse().map(Some).map_err(|_| ());
    }
    Err(())
}

impl PgnDate {
    /// Parses a PGN date in the Gregorian calendar.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        Self::parse_in(raw, Calendar::Gregorian)
    }

    /// Parses a PGN date written in `calendar`.
    #[must_use]
    pub fn parse_in(raw: &str, calendar: Calendar) -> Self {
        let mut date = Self {
            raw: raw.to_string(),
            year: None,
            month: None,
            day: None,
            calendar,
            invalid: None,
            day_without_month: false,
        };
        let parts: Vec<&str> = raw.trim().split('.').collect();
        let (Some(y), Some(m), Some(d), None) =
            (parts.first(), parts.get(1), parts.get(2), parts.get(3))
        else {
            date.invalid = Some("expected YYYY.MM.DD");
            return date;
        };
        let (Ok(year), Ok(month), Ok(day)) = (field(y, 4), field(m, 2), field(d, 2)) else {
            date.invalid = Some("expected digits or ?");
            return date;
        };
        let Some(year) = year else {
            if month.is_some() || day.is_some() {
                date.invalid = Some("month or day without year");
            }
            return date;
        };
        if year == 0 {
            date.invalid = Some("year 0");
            return date;
        }
        date.year = u16::try_from(year).ok();
        if let Some(month) = month {
            if !(1..=12).contains(&month) {
                date.year = None;
                date.invalid = Some("month out of range");
                return date;
            }
            date.month = u8::try_from(month).ok();
            if let Some(day) = day {
                let max = days_in_month(i64::from(year), date.month.unwrap_or(1), calendar);
                if day == 0 || day > u32::from(max) {
                    date.year = None;
                    date.month = None;
                    date.invalid = Some("day out of range");
                    return date;
                }
                date.day = u8::try_from(day).ok();
            }
        } else if day.is_some() {
            date.day_without_month = true;
        }
        date
    }

    /// Precision of the date.
    #[must_use]
    pub const fn precision(&self) -> Precision {
        match (self.year, self.month, self.day) {
            (None, _, _) => Precision::Unknown,
            (Some(_), None, _) => Precision::Year,
            (Some(_), Some(_), None) => Precision::Month,
            (Some(_), Some(_), Some(_)) => Precision::Day,
        }
    }

    /// Inclusive interval of proleptic Gregorian day numbers, `None` if the
    /// date is unknown or invalid.
    #[must_use]
    pub fn interval(&self) -> Option<(i64, i64)> {
        let year = i64::from(self.year?);
        let (m0, m1) = self.month.map_or((1, 12), |m| (m, m));
        let d0 = self.day.unwrap_or(1);
        let d1 = self
            .day
            .unwrap_or_else(|| days_in_month(year, m1, self.calendar));
        Some((
            day_number(year, m0, d0, self.calendar),
            day_number(year, m1, d1, self.calendar),
        ))
    }

    /// Is the date within `[start, end]` (inclusive day numbers)?
    /// `True` if certainly, `False` if certainly not, `Unknown` otherwise.
    #[must_use]
    pub fn within(&self, start: i64, end: i64) -> Truth {
        match self.interval() {
            None => Truth::Unknown,
            Some((a, b)) if a >= start && b <= end => Truth::True,
            Some((a, b)) if b < start || a > end => Truth::False,
            Some(_) => Truth::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn civil_dates_round_trip() {
        for (y, m, d) in [
            (2013, 3, 1),
            (2012, 2, 29),
            (1999, 12, 31),
            (1, 1, 1),
            (9999, 12, 31),
        ] {
            let n = day_number(y, m, d, Calendar::Gregorian);
            assert_eq!(civil_from_day(n), (y, m, d));
        }
    }

    use super::*;

    fn g(y: i64, m: u8, d: u8) -> i64 {
        day_number(y, m, d, Calendar::Gregorian)
    }

    #[test]
    fn precisions() {
        assert_eq!(PgnDate::parse("1858.10.21").precision(), Precision::Day);
        assert_eq!(PgnDate::parse("1858.10.??").precision(), Precision::Month);
        assert_eq!(PgnDate::parse("1858.??.??").precision(), Precision::Year);
        assert_eq!(PgnDate::parse("????.??.??").precision(), Precision::Unknown);
        let odd = PgnDate::parse("1858.??.21");
        assert_eq!(odd.precision(), Precision::Year);
        assert!(odd.day_without_month);
    }

    #[test]
    fn invalid_dates_keep_raw_text() {
        for raw in [
            "1858.13.01",
            "1858.02.30",
            "1900.02.29",
            "18580101",
            "1858-01-01",
            "????.05.??",
            "0000.01.01",
            "",
        ] {
            let d = PgnDate::parse(raw);
            assert!(d.invalid.is_some(), "{raw}");
            assert_eq!(d.raw, raw);
            assert_eq!(d.precision(), Precision::Unknown);
        }
        assert!(PgnDate::parse("2000.02.29").invalid.is_none());
        // 1900 is a leap year in the Julian calendar.
        assert!(
            PgnDate::parse_in("1900.02.29", Calendar::Julian)
                .invalid
                .is_none()
        );
    }

    #[test]
    fn intervals_and_three_valued_logic() {
        let d = PgnDate::parse("1858.10.??");
        assert_eq!(d.interval(), Some((g(1858, 10, 1), g(1858, 10, 31))));
        assert_eq!(d.within(g(1858, 1, 1), g(1858, 12, 31)), Truth::True);
        assert_eq!(d.within(g(1859, 1, 1), g(1859, 12, 31)), Truth::False);
        assert_eq!(d.within(g(1858, 10, 15), g(1858, 12, 31)), Truth::Unknown);
        assert_eq!(
            PgnDate::parse("????.??.??").within(0, i64::MAX),
            Truth::Unknown
        );
        assert_eq!(Truth::Unknown.not(), Truth::Unknown);
    }

    #[test]
    fn julian_dates_are_converted() {
        // 1917-10-25 (Julian) is 1917-11-07 (Gregorian).
        let d = PgnDate::parse_in("1917.10.25", Calendar::Julian);
        assert_eq!(d.interval(), Some((g(1917, 11, 7), g(1917, 11, 7))));
        assert_eq!(g(2000, 1, 1), 2_451_545);
    }
}
