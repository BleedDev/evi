//! What the time is somewhere, in Discord's language: "3:42 PM", "Tue 3:42 PM", "UTC+3", "2h ahead of you".
//!
//! Rows are drawn many times a second and ask here, so Windows is asked for a language's way of writing
//! times and for each zone's past once, off the drawing path (`Clock::learn`); the rest is arithmetic.

use std::collections::HashMap;

use evi_plugin::extensions::intl::{Format, TimeZone};
use evi_plugin::Evi;

use crate::strings::{t, tv};
use crate::zones::{self, Zone};

/// Discord's first message is from this year
const SINCE: i64 = 1_420_070_400_000;
/// From 2026 on the table's rules hold; Windows' own can be older
const RULED: i64 = 1_767_225_600_000;
/// Stand for the hour and the minutes in a pattern
const HOUR: char = '\u{1}';
const MINUTE: char = '\u{2}';

/// How a language writes a time before and after noon, alone and with each weekday (Sunday first)
#[derive(Clone, Debug, PartialEq)]
struct Words {
    short: [String; 2],
    long: [[String; 2]; 7],
}

pub struct Clock {
    /// By 24 hours, or by AM and PM
    h24: bool,
    words: Words,
    /// Where you are
    you: TimeZone,
    /// The offsets of zones in use since `SINCE`: rules change
    past: HashMap<&'static str, TimeZone>,
}

/// A moment somewhere
#[derive(Debug, PartialEq)]
pub struct There {
    /// "3:42 PM"
    pub short: String,
    /// "Tue 3:42 PM"
    pub long: String,
    /// "UTC+3"
    pub offset: String,
    /// "2h ahead of you"
    pub difference: String,
}

impl There {
    /// "Their time: Tue 3:42 PM (UTC+3) · 2h ahead of you"
    pub fn tooltip(&self, label: &str) -> String {
        format!("{label}: {} ({}) · {}", self.long, self.offset, self.difference)
    }
}

impl Words {
    fn english(h24: bool) -> Words {
        let of = |half: &str| if h24 { format!("{HOUR}:{MINUTE}") } else { format!("{HOUR}:{MINUTE} {half}") };
        let short = [of("AM"), of("PM")];
        let long = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"].map(|day| short.clone().map(|time| format!("{day} {time}")));
        Words { short, long }
    }

    /// From times written for the week from Sunday, January 4, 2026, at 11:47 and 23:47
    fn read(evi: Evi, language: &str, h24: bool, you: &TimeZone) -> Option<Words> {
        let (short, long) = if h24 { ("HHmm", "EHHmm") } else { ("hmm", "Ehmm") };
        let fields = |skeleton: &str, day: usize, half: usize| Format::Fields { at_ms: moment(you, day, half), skeleton: skeleton.into() };
        let mut asked: Vec<Format> = (0..2).map(|half| fields(short, 0, half)).collect();
        asked.extend((0..14).map(|n| fields(long, n / 2, n % 2)));
        let told = evi.format(Some(language), asked).ok()?;
        let pattern = |n: usize| {
            let text = told.get(n)?.replace(['\u{202f}', '\u{a0}'], " ").replacen(", ", " ", 1);
            let hour = if h24 && n % 2 == 1 { "23" } else { "11" };
            let pattern = text.replacen("47", &MINUTE.to_string(), 1).replacen(hour, &HOUR.to_string(), 1);
            (pattern.contains(MINUTE) && pattern.contains(HOUR)).then_some(pattern)
        };
        let both = |n: usize| Some([pattern(n)?, pattern(n + 1)?]);
        let days: Option<Vec<_>> = (0..7).map(|day| both(2 + day * 2)).collect();
        Some(Words { short: both(0)?, long: days?.try_into().ok()? })
    }
}

/// 11:47 or 23:47 where you are, on a day of the week from Sunday, January 4, 2026
fn moment(you: &TimeZone, day: usize, half: usize) -> i64 {
    const SUNDAY: i64 = 1_767_484_800_000;
    let local = SUNDAY + ((day * 24 + half * 12 + 11) as i64 * 60 + 47) * 60_000;
    local - i64::from(you.offset(local)) * 60_000
}

/// Whether times are written with AM and PM in a language
fn counts_to_12(evi: Evi, language: &str, you: &TimeZone) -> bool {
    // Windows still counts Latin America's Spanish to 24, Discord on the desktop to 12
    if language.eq_ignore_ascii_case("es-419") {
        return true;
    }
    let evening = Format::Fields { at_ms: moment(you, 0, 1), skeleton: "j".into() };
    evi.format(Some(language), vec![evening]).map_or(language.starts_with("en"), |told| told.first().is_some_and(|t| !t.contains("23")))
}

impl Clock {
    pub fn new() -> Clock {
        Clock { h24: false, words: Words::english(false), you: TimeZone::new("UTC", vec![(0, 0)]), past: HashMap::new() }
    }

    /// Takes on a language and the format setting. Asks Windows, so not while something is drawn
    pub fn learn(evi: Evi, language: &str, format: &str, zones: impl Iterator<Item = &'static Zone>) -> Clock {
        let you = evi.time_zone(None, SINCE).unwrap_or_else(|_| TimeZone::new("UTC", vec![(0, evi.utc_offset())]));
        let h24 = match format {
            "12h" => false,
            "24h" => true,
            _ => !counts_to_12(evi, language, &you),
        };
        let words = Words::read(evi, language, h24, &you).unwrap_or_else(|| Words::english(h24));
        let mut clock = Clock { h24, words, you, past: HashMap::new() };
        zones.for_each(|zone| clock.meet(evi, zone));
        clock
    }

    /// Finds out about a zone's past. Asks Windows too
    pub fn meet(&mut self, evi: Evi, zone: &'static Zone) {
        if !self.past.contains_key(zone.id) {
            let names = [Some(zone.id), zone.older_name()];
            if let Some(past) = names.into_iter().flatten().find_map(|name| evi.time_zone(Some(name), SINCE).ok()) {
                self.past.insert(zone.id, past);
            }
        }
    }

    /// Minutes ahead of UTC there
    pub fn offset(&self, zone: &Zone, at_ms: i64) -> i32 {
        match self.past.get(zone.id) {
            Some(past) if at_ms < RULED => past.offset(at_ms),
            _ => zone.offset(at_ms.div_euclid(1000)),
        }
    }

    /// Whether you live in this zone
    pub fn yours(&self, zone: &Zone) -> bool {
        zones::find(&self.you.id).is_some_and(|you| you.id == zone.id)
    }

    fn write(&self, minutes: i64, weekday: bool) -> String {
        let m = minutes.rem_euclid(1440);
        let half = usize::from(m >= 720);
        // 1970 began on a Thursday
        let day = (minutes.div_euclid(1440) + 4).rem_euclid(7) as usize;
        let [am, pm] = if weekday { &self.words.long[day] } else { &self.words.short };
        let hour = match m / 60 {
            h if self.h24 => format!("{h:02}"),
            h => (if h % 12 == 0 { 12 } else { h % 12 }).to_string(),
        };
        let pattern = if half == 0 { am } else { pm };
        pattern.replace(HOUR, &hour).replace(MINUTE, &format!("{:02}", m % 60))
    }

    /// "3:42 PM", or "Tue 3:42 PM"
    pub fn time(&self, zone: &Zone, at_ms: i64, weekday: bool) -> String {
        self.write(at_ms.div_euclid(60_000) + i64::from(self.offset(zone, at_ms)), weekday)
    }

    pub fn there(&self, zone: &Zone, at_ms: i64) -> There {
        let theirs = self.offset(zone, at_ms);
        let yours = match zones::find(&self.you.id) {
            Some(you) if at_ms >= RULED => you.offset(at_ms.div_euclid(1000)),
            _ => self.you.offset(at_ms),
        };
        There {
            short: self.time(zone, at_ms, false),
            long: self.time(zone, at_ms, true),
            offset: zones::offset_label(theirs),
            difference: difference(theirs, yours),
        }
    }

    /// A small clock face showing their time
    pub fn face(&self, zone: &Zone, at_ms: i64) -> String {
        let minutes = (at_ms as f64 / 60_000.0 + f64::from(self.offset(zone, at_ms))).rem_euclid(1440.0);
        let hand = |degrees: f64, length: f64| {
            let turn = (degrees - 90.0).to_radians();
            format!("{:.2} {:.2}", 12.0 + turn.cos() * length, 12.0 + turn.sin() * length)
        };
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#949ba4" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="9.5"/><path d="M12 12L{}"/><path d="M12 12L{}"/></svg>"##,
            hand((minutes / 60.0).rem_euclid(12.0) * 30.0, 4.5),
            hand(minutes.rem_euclid(60.0) * 6.0, 6.5),
        )
    }

    #[cfg(test)]
    pub fn at(you: &str, offset: i32, h24: bool) -> Clock {
        Clock { h24, words: Words::english(h24), you: TimeZone::new(you, vec![(0, offset)]), past: HashMap::new() }
    }
}

/// "2h ahead of you", "3h 30m behind you", "same time as you"
fn difference(theirs: i32, yours: i32) -> String {
    let diff = theirs - yours;
    if diff == 0 {
        return t("diff.same").into();
    }
    let (h, m) = ((diff.abs() / 60).to_string(), (diff.abs() % 60).to_string());
    let amount = match (h.as_str(), m.as_str()) {
        ("0", _) => "amount.m",
        (_, "0") => "amount.h",
        _ => "amount.hm",
    };
    let amount = tv(amount, &[("h", &h), ("m", &m)]);
    tv(if diff > 0 { "diff.ahead" } else { "diff.behind" }, &[("amount", &amount)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-29 12:42 UTC, a Tuesday
    const TUESDAY: i64 = 1_798_548_120_000;

    #[test]
    fn a_time_somewhere() {
        let clock = Clock::at("Europe/Berlin", 60, false);
        let there = clock.there(zones::find("Europe/Istanbul").unwrap(), TUESDAY);
        assert_eq!(there.tooltip("Their time"), "Their time: Tue 3:42 PM (UTC+3) · 2h ahead of you");
        assert_eq!(there.short, "3:42 PM");
        let utc = clock.there(zones::find("UTC").unwrap(), TUESDAY + 11 * 3_600_000 + 20 * 60_000);
        assert_eq!((utc.long.as_str(), utc.offset.as_str(), utc.difference.as_str()), ("Wed 12:02 AM", "UTC", "1h behind you"));
        let clock = Clock::at("Asia/Kolkata", 330, true);
        let there = clock.there(zones::find("America/New_York").unwrap(), TUESDAY);
        assert_eq!((there.long.as_str(), there.offset.as_str(), there.difference.as_str()), ("Tue 07:42", "UTC-5", "10h 30m behind you"));
        assert!(clock.yours(zones::find("Asia/Calcutta").unwrap()) && !clock.yours(zones::find("UTC").unwrap()));
    }

    #[test]
    fn differences() {
        assert_eq!([(180, 60), (-150, 60), (45, 0), (60, 60)].map(|(a, b)| difference(a, b)), ["2h ahead of you", "3h 30m behind you", "45m ahead of you", "same time as you"]);
    }

    /// As desktop's clockIcon draws 3 o'clock, and the hour hand moves with the minutes
    #[test]
    fn faces_are_exact() {
        let clock = Clock::at("UTC", 0, false);
        let utc = zones::find("UTC").unwrap();
        let at = |h: i64, m: i64| clock.face(utc, (h * 60 + m) * 60_000);
        assert!(at(15, 0).contains(r#"<path d="M12 12L16.50 12.00"/><path d="M12 12L12.00 5.50"/>"#), "{}", at(15, 0));
        assert_eq!(at(15, 0), at(3, 0));
        assert!(at(6, 30).contains("M12 12L10.84 16.35") && at(6, 30).contains("M12 12L12.00 18.50"), "{}", at(6, 30));
    }

    #[test]
    fn an_older_message_has_its_offset_then() {
        let mut clock = Clock::at("UTC", 0, true);
        let istanbul = zones::find("Europe/Istanbul").unwrap();
        let winter = 1_450_000_000_000;
        assert_eq!(clock.offset(istanbul, winter), 180, "without Windows, today's rule");
        clock.past.insert(istanbul.id, TimeZone::new("Europe/Istanbul", vec![(SINCE, 120), (1_459_036_800_000, 180)]));
        assert_eq!([winter, TUESDAY].map(|at| clock.offset(istanbul, at)), [120, 180]);
    }

    #[test]
    fn the_week_asked_about_is_in_your_own_time() {
        let you = TimeZone::new("America/New_York", vec![(0, -300)]);
        // Sunday, January 4, 2026, 23:47 there
        assert_eq!(moment(&you, 0, 1), 1_767_588_420_000);
    }
}
