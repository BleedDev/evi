//! Timezones: the time in each, and finding one by city, country, abbreviation or offset.

use std::sync::OnceLock;

use crate::table::RULES;

/// Cuba stays on summer time this winter (tzdata 2026f): its offset until this moment (Unix
/// seconds, March 14, 2027), and its rule after
const CUBA: (&str, i64, i32) = ("America/Havana", 1_805_000_400, -240);

#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    /// "America/New_York"
    pub id: &'static str,
    rule: Rule,
}

/// Standard time, and summer time where there is one. Offsets are minutes ahead of UTC
#[derive(Clone, Debug, PartialEq)]
struct Rule {
    name: &'static str,
    offset: i32,
    summer: Option<Summer>,
}

#[derive(Clone, Debug, PartialEq)]
struct Summer {
    name: &'static str,
    offset: i32,
    start: Turn,
    end: Turn,
}

/// The `week`th `day` (0 for Sunday) of a month, 5 for the last, and the minutes after its midnight
#[derive(Clone, Copy, Debug, PartialEq)]
struct Turn {
    month: i64,
    week: i64,
    day: i64,
    at: i64,
}

/// Days since 1970-01-01 (Howard Hinnant's days_from_civil)
fn days(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn year_of(minutes: i64) -> i64 {
    let day = minutes.div_euclid(1440);
    let guess = 1970 + day.div_euclid(365);
    (guess - 2..=guess).rev().find(|y| days(*y, 1, 1) <= day).unwrap_or(guess)
}

impl Turn {
    /// "M3.2.0" or "M10.5.0/3"
    fn parse(s: &str) -> Option<Turn> {
        let (date, at) = s.strip_prefix('M')?.split_once('/').map_or((s.strip_prefix('M')?, Some(120)), |(d, t)| (d, minutes(t)));
        let mut n = date.split('.').map(|n| n.parse::<i64>().ok());
        Some(Turn { month: n.next()??, week: n.next()??, day: n.next()??, at: at?.into() })
    }

    /// In that year, as minutes since 1970 of the clock before it
    fn local(self, year: i64) -> i64 {
        let first = days(year, self.month, 1);
        let weekday = (first + 4).rem_euclid(7);
        let mut day = first + (self.day - weekday).rem_euclid(7) + (self.week - 1) * 7;
        let next = if self.month == 12 { days(year + 1, 1, 1) } else { days(year, self.month + 1, 1) };
        if day >= next {
            day -= 7;
        }
        day * 1440 + self.at
    }
}

/// "3", "-5:30" and the like, in minutes
fn minutes(s: &str) -> Option<i32> {
    let (sign, s) = s.strip_prefix('-').map_or((1, s.strip_prefix('+').unwrap_or(s)), |s| (-1, s));
    let (h, m) = s.split_once(':').unwrap_or((s, "0"));
    Some(sign * (h.parse::<i32>().ok()? * 60 + m.parse::<i32>().ok()?))
}

/// The name a rule starts with and the rest: "EST" of "EST5", "+03" of "<+03>-3"
fn name(s: &'static str) -> Option<(&'static str, &'static str)> {
    match s.strip_prefix('<') {
        Some(s) => s.split_once('>'),
        None => Some(s.split_at(s.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(s.len()))),
    }
}

impl Rule {
    /// "EST5EDT,M3.2.0,M11.1.0". Its offsets count west, ours east
    fn parse(s: &'static str) -> Option<Rule> {
        let mut parts = s.split(',');
        let (standard, rest) = name(parts.next()?)?;
        let split = rest.find(|c: char| c == '<' || c.is_ascii_alphabetic()).unwrap_or(rest.len());
        let offset = -minutes(&rest[..split])?;
        let summer = match (parts.next(), parts.next()) {
            (Some(start), Some(end)) => {
                let (summer, own) = name(&rest[split..])?;
                let ahead = if own.is_empty() { offset + 60 } else { -minutes(own)? };
                Some(Summer { name: summer, offset: ahead, start: Turn::parse(start)?, end: Turn::parse(end)? })
            }
            _ => None,
        };
        Some(Rule { name: standard, offset, summer })
    }

    fn offset(&self, unix: i64) -> i32 {
        let Some(s) = &self.summer else { return self.offset };
        let now = unix.div_euclid(60);
        let year = year_of(now + i64::from(self.offset));
        let start = s.start.local(year) - i64::from(self.offset);
        let end = s.end.local(year) - i64::from(s.offset);
        let summer = if start < end { (start..end).contains(&now) } else { !(end..start).contains(&now) };
        if summer { s.offset } else { self.offset }
    }
}

impl Zone {
    /// Minutes ahead of UTC at that moment
    pub fn offset(&self, unix: i64) -> i32 {
        if self.id == CUBA.0 && unix < CUBA.1 {
            return CUBA.2;
        }
        self.rule.offset(unix)
    }

    /// "Buenos Aires"
    pub fn city(&self) -> String {
        self.id.rsplit('/').next().unwrap_or(self.id).replace('_', " ")
    }

    /// "America · Argentina", empty for UTC
    pub fn region(&self) -> String {
        self.id.rsplit_once('/').map_or_else(String::new, |(r, _)| r.replace('_', " ").replace('/', " · "))
    }
}

/// Every zone, by id
pub fn all() -> &'static [Zone] {
    static ALL: OnceLock<Vec<Zone>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all: Vec<Zone> = RULES
            .iter()
            .filter_map(|(rule, ids)| Some((Rule::parse(rule)?, ids)))
            .flat_map(|(rule, ids)| ids.split(' ').map(move |id| Zone { id, rule: rule.clone() }))
            .collect();
        all.sort_by_key(|z| z.id);
        all
    })
}

/// By its id now or its older one
pub fn find(id: &str) -> Option<&'static Zone> {
    let id = RENAMED.iter().find(|(_, old)| *old == id).map_or(id, |(now, _)| now);
    let all = all();
    all.binary_search_by_key(&id, |z| z.id).ok().map(|i| &all[i])
}

/// "UTC", "UTC+3", "UTC-5:30"
pub fn offset_label(minutes: i32) -> String {
    let (h, m) = (minutes.abs() / 60, minutes.abs() % 60);
    match (minutes, m) {
        (0, _) => "UTC".into(),
        (_, 0) => format!("UTC{}{h}", if minutes < 0 { '-' } else { '+' }),
        _ => format!("UTC{}{h}:{m:02}", if minutes < 0 { '-' } else { '+' }),
    }
}

/// "2h ahead of you", "3h 30m behind you", "same time as you"
pub fn difference(theirs: i32, yours: i32) -> String {
    let diff = theirs - yours;
    let (h, m) = (diff.abs() / 60, diff.abs() % 60);
    let amount = match (h, m) {
        (0, 0) => return "same time as you".into(),
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        _ => format!("{h}h {m}m"),
    };
    format!("{amount} {} you", if diff > 0 { "ahead of" } else { "behind" })
}

/// "utc+3", "gmt-5:30", "+3", "-0530" in minutes
fn offset_query(q: &str) -> Option<i32> {
    let q = q.trim().to_ascii_lowercase();
    let named = q.strip_prefix("utc").or_else(|| q.strip_prefix("gmt"));
    let rest = named.unwrap_or(&q).trim();
    if rest.is_empty() {
        return named.map(|_| 0);
    }
    let (sign, rest) = rest.strip_prefix('+').map(|r| (1, r)).or_else(|| rest.strip_prefix('-').map(|r| (-1, r)))?;
    let rest = rest.trim();
    if !rest.bytes().all(|b| b.is_ascii_digit() || b == b':') {
        return None;
    }
    let (h, m) = match rest.split_once(':') {
        Some((h, m)) => (h, m),
        None if rest.len() > 2 => rest.split_at(rest.len() - 2),
        None => (rest, "0"),
    };
    let (h, m) = (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?);
    (h <= 14 && m < 60).then_some(sign * (h * 60 + m))
}

/// Without accents, in small letters, words split by one space
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let c = match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' | 'Á' | 'À' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'ı' | 'Í' | 'Ì' | 'Î' | 'Ï' | 'İ' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
            'ç' | 'Ç' => 'c',
            'ñ' | 'Ñ' => 'n',
            'ş' | 'Ş' => 's',
            'ğ' | 'Ğ' => 'g',
            '_' | '/' | '-' | '.' | ',' | '(' | ')' => ' ',
            c if c.is_whitespace() => ' ',
            c => c,
        };
        if c != ' ' {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// The zones a search finds, best first: its id, an abbreviation (EST), a place (San Francisco), a
/// city, a word in it, anywhere in it, an offset (UTC+3). Everything by offset for an empty search
pub fn search(query: &str, unix: i64) -> Vec<&'static Zone> {
    let q = plain(query);
    let offset = offset_query(query);
    let mut found: Vec<(i32, &Zone)> = if q.is_empty() && offset.is_none() {
        all().iter().map(|z| (z.offset(unix), z)).collect()
    } else {
        all().iter().filter_map(|z| Some((score(z, query.trim(), &q, offset, unix)?, z))).collect()
    };
    found.sort_by_key(|(score, z)| (*score, z.id));
    found.into_iter().map(|(_, z)| z).collect()
}

fn score(z: &Zone, raw: &str, q: &str, offset: Option<i32>, unix: i64) -> Option<i32> {
    let mut best: Option<i32> = None;
    let mut offer = |score: i32| best = Some(best.map_or(score, |b| b.min(score)));
    let popular = ABBREVIATIONS.iter().any(|(_, z2)| z2.split(' ').any(|id| id == z.id)) || PLACES.iter().any(|(_, id)| *id == z.id);
    let rare = if popular { 0 } else { 30 };
    let abbreviation = ABBREVIATIONS.iter().find(|(a, _)| a.eq_ignore_ascii_case(raw));
    if let Some(i) = abbreviation.and_then(|(_, ids)| ids.split(' ').position(|id| id == z.id)) {
        offer(100 + i as i32);
    }
    if !q.is_empty() {
        for (place, _) in PLACES.iter().filter(|(_, id)| *id == z.id) {
            if *place == q {
                offer(200);
            } else if q.len() >= 3 && place.starts_with(q) {
                offer(450);
            }
        }
        for id in std::iter::once(z.id).chain(RENAMED.iter().filter(|(now, _)| *now == z.id).map(|(_, old)| *old)) {
            let city = plain(id.rsplit('/').next().unwrap_or(id));
            let id = plain(id);
            let len = |s: &str| s.len() as i32;
            if id == q {
                offer(0);
            } else if city == q {
                offer(300);
            } else if city.starts_with(q) {
                offer(400 + rare + len(&city));
            } else if id.starts_with(q) || id.contains(&format!(" {q}")) {
                offer(500 + rare + len(&id));
            } else if id.contains(q) {
                offer(600 + rare + len(&id));
            }
        }
    }
    if offset.is_some_and(|o| z.offset(unix) == o) {
        offer(700 + rare);
    } else if abbreviation.is_none() && (2..=5).contains(&raw.len()) {
        let names = std::iter::once(z.rule.name).chain(z.rule.summer.as_ref().map(|s| s.name));
        if names.into_iter().any(|n| n.eq_ignore_ascii_case(raw)) {
            offer(650);
        }
    }
    best
}

/// (Its name now, its older one)
const RENAMED: [(&str, &str); 17] = [
    ("Asia/Kolkata", "Asia/Calcutta"),
    ("Europe/Kyiv", "Europe/Kiev"),
    ("Asia/Ho_Chi_Minh", "Asia/Saigon"),
    ("Asia/Kathmandu", "Asia/Katmandu"),
    ("Asia/Yangon", "Asia/Rangoon"),
    ("America/Argentina/Buenos_Aires", "America/Buenos_Aires"),
    ("America/Nuuk", "America/Godthab"),
    ("America/Indiana/Indianapolis", "America/Indianapolis"),
    ("America/Kentucky/Louisville", "America/Louisville"),
    ("Atlantic/Faroe", "Atlantic/Faeroe"),
    ("Africa/Asmara", "Africa/Asmera"),
    ("Pacific/Chuuk", "Pacific/Truk"),
    ("Pacific/Pohnpei", "Pacific/Ponape"),
    ("Pacific/Kanton", "Pacific/Enderbury"),
    ("Asia/Thimphu", "Asia/Thimbu"),
    ("Asia/Dhaka", "Asia/Dacca"),
    ("Asia/Ulaanbaatar", "Asia/Ulan_Bator"),
];

/// Common abbreviations, the likeliest zone of each first
const ABBREVIATIONS: &[(&str, &str)] = &[
    ("UTC", "UTC"),
    ("GMT", "Europe/London UTC"),
    ("BST", "Europe/London"),
    ("WET", "Europe/Lisbon"),
    ("WEST", "Europe/Lisbon"),
    ("IST", "Asia/Kolkata Europe/Dublin Asia/Jerusalem"),
    ("CET", "Europe/Paris Europe/Berlin Europe/Madrid Europe/Rome Europe/Amsterdam Europe/Stockholm Europe/Warsaw Europe/Vienna Europe/Brussels Europe/Prague"),
    ("CEST", "Europe/Paris Europe/Berlin Europe/Madrid Europe/Rome Europe/Amsterdam Europe/Stockholm Europe/Warsaw Europe/Vienna Europe/Brussels Europe/Prague"),
    ("EET", "Europe/Athens Europe/Helsinki Europe/Kyiv Europe/Bucharest Africa/Cairo"),
    ("EEST", "Europe/Athens Europe/Helsinki Europe/Kyiv Europe/Bucharest"),
    ("TRT", "Europe/Istanbul"),
    ("MSK", "Europe/Moscow"),
    ("GST", "Asia/Dubai"),
    ("PKT", "Asia/Karachi"),
    ("ICT", "Asia/Bangkok Asia/Ho_Chi_Minh"),
    ("WIB", "Asia/Jakarta"),
    ("SGT", "Asia/Singapore"),
    ("HKT", "Asia/Hong_Kong"),
    ("PHT", "Asia/Manila"),
    ("CST", "America/Chicago Asia/Shanghai America/Mexico_City"),
    ("CDT", "America/Chicago"),
    ("JST", "Asia/Tokyo"),
    ("KST", "Asia/Seoul"),
    ("AWST", "Australia/Perth"),
    ("ACST", "Australia/Adelaide Australia/Darwin"),
    ("ACDT", "Australia/Adelaide"),
    ("AEST", "Australia/Sydney Australia/Melbourne Australia/Brisbane"),
    ("AEDT", "Australia/Sydney Australia/Melbourne"),
    ("NZST", "Pacific/Auckland"),
    ("NZDT", "Pacific/Auckland"),
    ("EST", "America/New_York America/Toronto America/Detroit"),
    ("EDT", "America/New_York America/Toronto"),
    ("ET", "America/New_York"),
    ("MST", "America/Denver America/Phoenix America/Edmonton"),
    ("MDT", "America/Denver"),
    ("MT", "America/Denver"),
    ("PST", "America/Los_Angeles America/Vancouver America/Tijuana"),
    ("PDT", "America/Los_Angeles"),
    ("PT", "America/Los_Angeles"),
    ("CT", "America/Chicago"),
    ("AKST", "America/Anchorage"),
    ("AKDT", "America/Anchorage"),
    ("HST", "Pacific/Honolulu"),
    ("AST", "America/Halifax Asia/Riyadh"),
    ("NST", "America/St_Johns"),
    ("BRT", "America/Sao_Paulo"),
    ("ART", "America/Argentina/Buenos_Aires"),
    ("SAST", "Africa/Johannesburg"),
    ("WAT", "Africa/Lagos"),
    ("EAT", "Africa/Nairobi"),
];

/// Places people search for that no zone is named after
const PLACES: &[(&str, &str)] = &[
    ("san francisco", "America/Los_Angeles"),
    ("seattle", "America/Los_Angeles"),
    ("california", "America/Los_Angeles"),
    ("boston", "America/New_York"),
    ("miami", "America/New_York"),
    ("washington", "America/New_York"),
    ("atlanta", "America/New_York"),
    ("dallas", "America/Chicago"),
    ("houston", "America/Chicago"),
    ("texas", "America/Chicago"),
    ("montreal", "America/Toronto"),
    ("ottawa", "America/Toronto"),
    ("mumbai", "Asia/Kolkata"),
    ("delhi", "Asia/Kolkata"),
    ("new delhi", "Asia/Kolkata"),
    ("bangalore", "Asia/Kolkata"),
    ("india", "Asia/Kolkata"),
    ("beijing", "Asia/Shanghai"),
    ("china", "Asia/Shanghai"),
    ("japan", "Asia/Tokyo"),
    ("korea", "Asia/Seoul"),
    ("turkey", "Europe/Istanbul"),
    ("ankara", "Europe/Istanbul"),
    ("germany", "Europe/Berlin"),
    ("munich", "Europe/Berlin"),
    ("france", "Europe/Paris"),
    ("spain", "Europe/Madrid"),
    ("barcelona", "Europe/Madrid"),
    ("italy", "Europe/Rome"),
    ("milan", "Europe/Rome"),
    ("netherlands", "Europe/Amsterdam"),
    ("england", "Europe/London"),
    ("uk", "Europe/London"),
    ("manchester", "Europe/London"),
    ("ukraine", "Europe/Kyiv"),
    ("kiev", "Europe/Kyiv"),
    ("russia", "Europe/Moscow"),
    ("saint petersburg", "Europe/Moscow"),
    ("brazil", "America/Sao_Paulo"),
    ("rio de janeiro", "America/Sao_Paulo"),
    ("vietnam", "Asia/Ho_Chi_Minh"),
    ("hanoi", "Asia/Bangkok"),
    ("philippines", "Asia/Manila"),
    ("indonesia", "Asia/Jakarta"),
    ("uae", "Asia/Dubai"),
    ("abu dhabi", "Asia/Dubai"),
    ("israel", "Asia/Jerusalem"),
    ("tel aviv", "Asia/Jerusalem"),
    ("egypt", "Africa/Cairo"),
    ("canberra", "Australia/Sydney"),
    ("new zealand", "Pacific/Auckland"),
    ("wellington", "Pacific/Auckland"),
    ("hawaii", "Pacific/Honolulu"),
    ("alaska", "America/Anchorage"),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-27 12:00 UTC and 2027-07-01 12:00 UTC
    const WINTER: i64 = 1_798_372_800;
    const SUMMER: i64 = 1_814_443_200;

    fn top(query: &str, n: usize) -> Vec<&'static str> {
        search(query, WINTER).into_iter().take(n).map(|z| z.id).collect()
    }

    #[test]
    fn every_rule_is_read() {
        assert_eq!(all().len(), RULES.iter().map(|(_, ids)| ids.split(' ').count()).sum::<usize>());
        assert!(all().len() > 400);
        for id in ABBREVIATIONS.iter().flat_map(|(_, ids)| ids.split(' ')).chain(PLACES.iter().map(|(_, id)| *id)).chain(RENAMED.iter().map(|(now, _)| *now)) {
            assert!(find(id).is_some(), "{id}");
        }
    }

    #[test]
    fn offsets_through_the_year() {
        let at = |id: &str, t| find(id).unwrap().offset(t);
        for (id, winter, summer) in [
            ("UTC", 0, 0),
            ("America/New_York", -300, -240),
            ("Europe/Berlin", 60, 120),
            ("Europe/Dublin", 0, 60),
            ("Europe/Istanbul", 180, 180),
            ("Asia/Calcutta", 330, 330),
            ("Australia/Sydney", 660, 600),
            ("America/St_Johns", -210, -150),
            ("Pacific/Chatham", 825, 765),
            ("America/Santiago", -180, -240),
            ("America/Vancouver", -420, -420),
            ("America/Havana", -240, -240),
        ] {
            assert_eq!((at(id, WINTER), at(id, SUMMER)), (winter, summer), "{id}");
        }
        // The minute it changes: March 14, 2027, 2:00 in New York
        assert_eq!((at("America/New_York", 1_805_007_599), at("America/New_York", 1_805_007_600)), (-300, -240));
        assert_eq!(at("America/Havana", 1_830_000_000), -300, "after November 7, 2027");
    }

    #[test]
    fn searching() {
        assert_eq!(top("istanbul", 1), ["Europe/Istanbul"]);
        assert_eq!(top("İstanbul", 1), ["Europe/Istanbul"]);
        assert_eq!(top("São Paulo", 1), ["America/Sao_Paulo"]);
        assert_eq!(top("EST", 3), ["America/New_York", "America/Toronto", "America/Detroit"]);
        assert_eq!(top("san francisco", 1), ["America/Los_Angeles"]);
        assert_eq!(top("saigon", 1), ["Asia/Ho_Chi_Minh"]);
        assert_eq!(top("new", 1), ["America/New_York"]);
        assert_eq!(top("europe/lon", 1), ["Europe/London"]);
        assert!(top("utc+5:30", 9).contains(&"Asia/Kolkata"));
        assert_eq!(top("+0545", 9), ["Asia/Kathmandu"]);
        assert_eq!(top("utc", 1), ["UTC"]);
        assert_eq!(top("nowhere at all", 9), Vec::<&str>::new());
        assert_eq!(search("", WINTER).len(), all().len());
        for odd in ["+", "utc+99", "+é", "-:", "+5:99", "ß/"] {
            search(odd, WINTER);
        }
    }

    #[test]
    fn words() {
        assert_eq!([0, 180, -330].map(offset_label), ["UTC", "UTC+3", "UTC-5:30"]);
        assert_eq!(difference(180, 60), "2h ahead of you");
        assert_eq!(difference(-150, 60), "3h 30m behind you");
        assert_eq!(difference(45, 0), "45m ahead of you");
        assert_eq!(difference(60, 60), "same time as you");
        let z = find("America/Buenos_Aires").unwrap();
        assert_eq!((z.city().as_str(), z.region().as_str()), ("Buenos Aires", "America · Argentina"));
    }
}
