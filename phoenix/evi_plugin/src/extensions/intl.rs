//! Dates, numbers and lists in any language, as Discord on the desktop writes them. There plugins have
//! JavaScript's `Intl`; here Windows' own ICU answers, the library behind it.
//!
//! ```ignore
//! let text = evi.format(Some("de"), vec![
//!     Format::date(at_ms, Width::Medium).time(Width::Short), // 10.12.2026, 14:05
//!     Format::ago(-1, Unit::Day),                            // gestern
//!     Format::amount(1.5, Unit::Second, Width::Short),       // 1,5 Sek.
//! ])?;
//! ```
//!
//! Windows' ICU can be another version than Electron's, so a text can differ by a little. Of 384 dates in
//! 32 of Discord's languages 24 did (ICU 72 here, 77 in the Node it was compared with), all in these
//! four:
//!
//! | Language | `Intl` | Here |
//! |---|---|---|
//! | `da` | 10. dec. 2026, 13.05 | 10. dec. 2026 13.05 |
//! | `nl` | 10 dec 2026, 13:05 | 10 dec 2026 13:05 |
//! | `es-419` | 10 dic 2026, 1:05 p.m. | 10 dic 2026, 13:05 |
//! | `bg` | 10.12.2026 г., 13:05 | 10.12.2026 г., 13:05 ч. |
//!
//! `Evi::probe_query` says no on a Windows without it (before version 1903).
use serde::{Deserialize, Serialize};

/// The most asked for at once
pub const MAX_FORMATS: usize = 256;
const MAX_LISTED: usize = 256;
const MAX_TEXT: usize = 1024;

/// Dates have `Full` to `Short`, the others `Long`, `Short` and `Narrow`; each takes the nearest it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Width { Full, Long, Medium, Short, Narrow }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Unit { Year, Month, Week, Day, Hour, Minute, Second, Percent, Byte, Kilobyte, Megabyte, Gigabyte }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Format {
    /// `Intl.DateTimeFormat` with `dateStyle` and `timeStyle`, one of them at least, in this PC's time zone
    Date { at_ms: i64, date: Option<Width>, time: Option<Width> },
    /// `Intl.DateTimeFormat` with single fields, as an ICU skeleton: "MMMd" is `{ month: "short", day:
    /// "numeric" }`, "j" the hour as the language counts it, "Ejmm" a weekday with the time
    Fields { at_ms: i64, skeleton: String },
    /// `Intl.RelativeTimeFormat` with `numeric: "auto"`: `-1` day is "yesterday". Years to seconds.
    Ago { value: i64, unit: Unit, width: Width },
    /// `Intl.NumberFormat`, with `digits` behind the point at most
    Number { value: f64, unit: Option<Unit>, width: Width, digits: u8 },
    /// `Intl.ListFormat` with `type: "unit"`: "Robin, Ash, Kim"
    List { items: Vec<String>, width: Width },
}

impl Format {
    pub fn date(at_ms: i64, width: Width) -> Self { Self::Date { at_ms, date: Some(width), time: None } }
    /// Also the time, for `date`
    pub fn time(mut self, width: Width) -> Self {
        if let Self::Date { time, .. } = &mut self { *time = Some(width) }
        self
    }
    pub fn ago(value: i64, unit: Unit) -> Self { Self::Ago { value, unit, width: Width::Long } }
    pub fn number(value: f64) -> Self { Self::Number { value, unit: None, width: Width::Short, digits: 3 } }
    pub fn amount(value: f64, unit: Unit, width: Width) -> Self { Self::Number { value, unit: Some(unit), width, digits: 3 } }

    fn valid(&self) -> bool {
        match self {
            Self::Date { date, time, .. } => date.is_some() || time.is_some(),
            Self::Fields { skeleton, .. } => (1..=32).contains(&skeleton.len()) && skeleton.bytes().all(|b| b.is_ascii_alphabetic()),
            Self::Ago { unit, .. } => matches!(unit, Unit::Year | Unit::Month | Unit::Week | Unit::Day | Unit::Hour | Unit::Minute | Unit::Second),
            Self::Number { value, digits, .. } => value.is_finite() && *digits <= 10,
            Self::List { items, .. } => items.len() <= MAX_LISTED && items.iter().all(|i| i.len() <= MAX_TEXT),
        }
    }
}

/// A time zone over some years (`Evi::time_zone`)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TimeZone {
    /// "Europe/Berlin". Windows can have an older name ("Asia/Calcutta")
    pub id: String,
    /// (from when in ms since 1970, minutes ahead of UTC), the earliest first and never empty
    pub offsets: Vec<(i64, i32)>,
}

impl TimeZone {
    pub fn new(id: impl Into<String>, offsets: Vec<(i64, i32)>) -> Self { Self { id: id.into(), offsets } }
    /// Minutes ahead of UTC at that moment; before the first one, that one's
    pub fn offset(&self, at_ms: i64) -> i32 {
        let next = self.offsets.partition_point(|(from, _)| *from <= at_ms);
        self.offsets.get(next.saturating_sub(1)).map_or(0, |o| o.1)
    }
}

pub(super) fn zone_valid(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"_+-/".contains(&b))
}

fn known(language: Option<&str>) -> bool {
    language.is_none_or(|l| (2..=35).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

pub(super) fn sortable(language: Option<&str>, texts: &[String]) -> bool {
    known(language) && texts.len() <= MAX_FORMATS && texts.iter().all(|t| t.len() <= MAX_TEXT)
}

pub(super) fn valid(language: Option<&str>, formats: &[Format]) -> bool {
    known(language) && formats.len() <= MAX_FORMATS && formats.iter().all(Format::valid)
}
