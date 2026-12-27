//! Dates, numbers and lists as `Intl` writes them: only by the ICU that comes with Windows so far.
use evi_plugin::extensions::intl::{Format, TimeZone};

pub(super) fn available() -> bool {
    false
}

pub(super) fn zone(_id: Option<&str>, _since_ms: i64) -> Option<TimeZone> {
    None
}

pub(super) fn write(_language: &str, _formats: &[Format]) -> Option<Vec<String>> {
    None
}

pub(super) fn sort_keys(_language: &str, _texts: &[String]) -> Option<Vec<String>> {
    None
}
