//! `Query::Format`: dates, numbers and lists as `Intl` writes them, by the ICU that comes with Windows.
//! Looked up while running: a Windows without it (before 1903) couldn't load Evi otherwise.
use evi_plugin::extensions::intl::{Format, TimeZone, Unit, Width};
use std::ffi::{c_char, c_void, CString};
use std::mem::transmute;
use std::ptr::null;
use std::sync::OnceLock;
use windows::core::{s, w, PCSTR};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

type Text = *const u16;
/// Below 0 is a warning, above it an error
type Code = i32;
type Handle = *mut c_void;
type Close = unsafe extern "C" fn(Handle);

struct Icu {
    date_open: unsafe extern "C" fn(i32, i32, *const c_char, Text, i32, Text, i32, *mut Code) -> Handle,
    date_format: unsafe extern "C" fn(Handle, f64, *mut u16, i32, *const c_void, *mut Code) -> i32,
    date_close: Close,
    pattern_open: unsafe extern "C" fn(*const c_char, *mut Code) -> Handle,
    pattern_best: unsafe extern "C" fn(Handle, Text, i32, *mut u16, i32, *mut Code) -> i32,
    pattern_close: Close,
    ago_open: unsafe extern "C" fn(*const c_char, Handle, i32, i32, *mut Code) -> Handle,
    ago_format: unsafe extern "C" fn(Handle, f64, i32, *mut u16, i32, *mut Code) -> i32,
    ago_close: Close,
    number_open: unsafe extern "C" fn(Text, i32, *const c_char, *mut Code) -> Handle,
    result_open: unsafe extern "C" fn(*mut Code) -> Handle,
    number_format: unsafe extern "C" fn(Handle, f64, Handle, *mut Code),
    result_text: unsafe extern "C" fn(Handle, *mut u16, i32, *mut Code) -> i32,
    result_close: Close,
    number_close: Close,
    list_open: unsafe extern "C" fn(*const c_char, i32, i32, *mut Code) -> Handle,
    list_format: unsafe extern "C" fn(Handle, *const Text, *const i32, i32, *mut u16, i32, *mut Code) -> i32,
    list_close: Close,
    zone_open: unsafe extern "C" fn(Text, i32, *const c_char, i32, *mut Code) -> Handle,
    zone_id: unsafe extern "C" fn(Handle, *mut u16, i32, *mut Code) -> i32,
    zone_set: unsafe extern "C" fn(Handle, f64, *mut Code),
    zone_get: unsafe extern "C" fn(Handle, i32, *mut Code) -> i32,
    zone_change: unsafe extern "C" fn(Handle, i32, *mut f64, *mut Code) -> i8,
    zone_close: Close,
    sort_open: unsafe extern "C" fn(*const c_char, *mut Code) -> Handle,
    sort_set: unsafe extern "C" fn(Handle, i32, i32, *mut Code),
    sort_key: unsafe extern "C" fn(Handle, Text, i32, *mut u8, i32) -> i32,
    sort_close: Close,
}

fn icu() -> Option<&'static Icu> {
    static ICU: OnceLock<Option<Icu>> = OnceLock::new();
    ICU.get_or_init(|| unsafe {
        let dll = LoadLibraryExW(w!("icu.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let find = |name: PCSTR| GetProcAddress(dll, name);
        Some(Icu {
            date_open: transmute(find(s!("udat_open"))?),
            date_format: transmute(find(s!("udat_format"))?),
            date_close: transmute(find(s!("udat_close"))?),
            pattern_open: transmute(find(s!("udatpg_open"))?),
            pattern_best: transmute(find(s!("udatpg_getBestPattern"))?),
            pattern_close: transmute(find(s!("udatpg_close"))?),
            ago_open: transmute(find(s!("ureldatefmt_open"))?),
            ago_format: transmute(find(s!("ureldatefmt_format"))?),
            ago_close: transmute(find(s!("ureldatefmt_close"))?),
            number_open: transmute(find(s!("unumf_openForSkeletonAndLocale"))?),
            result_open: transmute(find(s!("unumf_openResult"))?),
            number_format: transmute(find(s!("unumf_formatDouble"))?),
            result_text: transmute(find(s!("unumf_resultToString"))?),
            result_close: transmute(find(s!("unumf_closeResult"))?),
            number_close: transmute(find(s!("unumf_close"))?),
            list_open: transmute(find(s!("ulistfmt_openForType"))?),
            list_format: transmute(find(s!("ulistfmt_format"))?),
            list_close: transmute(find(s!("ulistfmt_close"))?),
            zone_open: transmute(find(s!("ucal_open"))?),
            zone_id: transmute(find(s!("ucal_getTimeZoneID"))?),
            zone_set: transmute(find(s!("ucal_setMillis"))?),
            zone_get: transmute(find(s!("ucal_get"))?),
            zone_change: transmute(find(s!("ucal_getTimeZoneTransitionDate"))?),
            zone_close: transmute(find(s!("ucal_close"))?),
            sort_open: transmute(find(s!("ucol_open"))?),
            sort_set: transmute(find(s!("ucol_setAttribute"))?),
            sort_key: transmute(find(s!("ucol_getSortKey"))?),
            sort_close: transmute(find(s!("ucol_close"))?),
        })
    })
    .as_ref()
}

pub(super) fn available() -> bool {
    icu().is_some()
}

struct Open(Handle, Close);

impl Open {
    fn new(handle: Handle, close: Close, code: Code) -> Option<Self> {
        let open = (!handle.is_null()).then(|| Self(handle, close));
        open.filter(|_| code <= 0)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) }
    }
}

/// ICU says how long a text is; a longer one than there's room for is asked for again
fn text(mut write: impl FnMut(*mut u16, i32, *mut Code) -> i32) -> Option<String> {
    let mut buffer = vec![0u16; 128];
    for _ in 0..2 {
        let mut code = 0;
        let len = usize::try_from(write(buffer.as_mut_ptr(), buffer.len() as i32, &mut code)).ok()?;
        if len <= buffer.len() && code <= 0 {
            return String::from_utf16(&buffer[..len]).ok();
        }
        buffer.resize(len.checked_add(1).filter(|&n| n > buffer.len() && n < 1 << 20)?, 0);
    }
    None
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn unit_name(unit: Unit) -> &'static str {
    match unit {
        Unit::Year => "year",
        Unit::Month => "month",
        Unit::Week => "week",
        Unit::Day => "day",
        Unit::Hour => "hour",
        Unit::Minute => "minute",
        Unit::Second => "second",
        Unit::Percent => "percent",
        Unit::Byte => "byte",
        Unit::Kilobyte => "kilobyte",
        Unit::Megabyte => "megabyte",
        _ => "gigabyte",
    }
}

const PATTERN: i32 = -2;
const NONE: i32 = -1;

impl Icu {
    /// Chromium writes the time's narrow space as an ordinary one
    unsafe fn date(&self, locale: *const c_char, at_ms: i64, (date, time): (i32, i32), pattern: &[u16]) -> Option<String> {
        let mut code = 0;
        let f = (self.date_open)(time, date, locale, null(), -1, pattern.as_ptr(), pattern.len() as i32, &mut code);
        let f = Open::new(f, self.date_close, code)?;
        text(|to, room, code| (self.date_format)(f.0, at_ms as f64, to, room, null(), code)).map(|t| t.replace('\u{202f}', " "))
    }

    unsafe fn write(&self, locale: *const c_char, format: &Format) -> Option<String> {
        let mut code = 0;
        // 0 wide, 1 short, 2 narrow
        let of_three = |w: Width| match w {
            Width::Full | Width::Long => 0,
            Width::Narrow => 2,
            _ => 1,
        };
        match format {
            Format::Date { at_ms, date, time } => {
                let style = |w: &Option<Width>| match w {
                    None => NONE,
                    Some(Width::Full) => 0,
                    Some(Width::Long) => 1,
                    Some(Width::Medium) => 2,
                    Some(_) => 3,
                };
                self.date(locale, *at_ms, (style(date), style(time)), &[])
            }
            Format::Fields { at_ms, skeleton } => {
                let g = Open::new((self.pattern_open)(locale, &mut code), self.pattern_close, code)?;
                let skeleton = wide(skeleton);
                let pattern = text(|to, room, code| (self.pattern_best)(g.0, skeleton.as_ptr(), skeleton.len() as i32, to, room, code))?;
                self.date(locale, *at_ms, (PATTERN, PATTERN), &wide(&pattern))
            }
            Format::Ago { value, unit, width } => {
                const AS_IT_IS: i32 = 256;
                let f = Open::new((self.ago_open)(locale, std::ptr::null_mut(), of_three(*width), AS_IT_IS, &mut code), self.ago_close, code)?;
                let unit = match unit {
                    Unit::Year => 0,
                    Unit::Month => 2,
                    Unit::Week => 3,
                    Unit::Day => 4,
                    Unit::Hour => 5,
                    Unit::Minute => 6,
                    Unit::Second => 7,
                    _ => return None,
                };
                text(|to, room, code| (self.ago_format)(f.0, *value as f64, unit, to, room, code))
            }
            Format::Number { value, unit, width, digits } => {
                let mut how = if *digits == 0 { "precision-integer".to_string() } else { format!(".{}", "#".repeat(usize::from(*digits))) };
                how.push_str(" rounding-mode-half-up");
                if let Some(unit) = unit {
                    how.push_str(&format!(" unit/{} {}", unit_name(*unit), ["unit-width-full-name", "unit-width-short", "unit-width-narrow"][of_three(*width) as usize]));
                }
                let how = wide(&how);
                let f = Open::new((self.number_open)(how.as_ptr(), how.len() as i32, locale, &mut code), self.number_close, code)?;
                let r = Open::new((self.result_open)(&mut code), self.result_close, code)?;
                (self.number_format)(f.0, *value, r.0, &mut code);
                (code <= 0).then(|| text(|to, room, code| (self.result_text)(r.0, to, room, code)))?
            }
            Format::List { items, width } => {
                const UNITS: i32 = 2;
                let f = Open::new((self.list_open)(locale, UNITS, of_three(*width), &mut code), self.list_close, code)?;
                let items: Vec<Vec<u16>> = items.iter().map(|i| wide(i)).collect();
                let (at, long): (Vec<Text>, Vec<i32>) = items.iter().map(|i| (i.as_ptr(), i.len() as i32)).unzip();
                text(|to, room, code| (self.list_format)(f.0, at.as_ptr(), long.as_ptr(), at.len() as i32, to, room, code))
            }
            _ => None,
        }
    }
}

impl Icu {
    unsafe fn zone(&self, id: Option<&str>, since: i64, until: i64) -> Option<TimeZone> {
        const GREGORIAN: i32 = 1;
        const OFFSET: i32 = 15;
        const SUMMER: i32 = 16;
        const NEXT: i32 = 0;
        const MOST: usize = 512;
        let (mut code, asked) = (0, id.map(wide));
        let (at, long) = asked.as_ref().map_or((null(), 0), |a| (a.as_ptr(), a.len() as i32));
        let zone = Open::new((self.zone_open)(at, long, null(), GREGORIAN, &mut code), self.zone_close, code)?;
        let id = text(|to, room, code| (self.zone_id)(zone.0, to, room, code)).filter(|id| id != "Etc/Unknown")?;
        let mut offsets: Vec<(i64, i32)> = Vec::new();
        let mut at = since;
        while at <= until && offsets.len() < MOST {
            (self.zone_set)(zone.0, at as f64, &mut code);
            let ahead = (self.zone_get)(zone.0, OFFSET, &mut code) + (self.zone_get)(zone.0, SUMMER, &mut code);
            if code > 0 {
                return None;
            }
            let ahead = (f64::from(ahead) / 60_000.0).round() as i32;
            if offsets.last().is_none_or(|(_, before)| *before != ahead) {
                offsets.push((at, ahead));
            }
            let mut next = 0.0;
            if (self.zone_change)(zone.0, NEXT, &mut next, &mut code) == 0 || code > 0 || next as i64 <= at {
                break;
            }
            at = next as i64;
        }
        Some(TimeZone::new(id, offsets))
    }
}

/// From then until two years from now
pub(super) fn zone(id: Option<&str>, since_ms: i64) -> Option<TimeZone> {
    const TWO_YEARS: i64 = 2 * 366 * 86_400_000;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
    // Before 1970 the oldest zones have odd seconds, which nobody asks for
    unsafe { icu()?.zone(id, since_ms.clamp(0, now), now + TWO_YEARS) }
}

pub(super) fn write(language: &str, formats: &[Format]) -> Option<Vec<String>> {
    let (icu, locale) = (icu()?, CString::new(language).ok()?);
    formats.iter().map(|f| unsafe { icu.write(locale.as_ptr(), f) }).collect()
}

/// `Query::SortKeys`: ICU's own keys, whose bytes sort as the texts do, written so that text does too
pub(super) fn sort_keys(language: &str, texts: &[String]) -> Option<Vec<String>> {
    const STRENGTH: (i32, i32) = (5, 0); // to letters alone, not accents or case
    const NUMERIC: (i32, i32) = (7, 17);
    let (icu, locale) = (icu()?, CString::new(language).ok()?);
    let mut code = 0;
    let sorter = Open::new(unsafe { (icu.sort_open)(locale.as_ptr(), &mut code) }, icu.sort_close, code)?;
    for (what, value) in [STRENGTH, NUMERIC] {
        unsafe { (icu.sort_set)(sorter.0, what, value, &mut code) };
    }
    if code > 0 {
        return None;
    }
    let mut key = vec![0u8; 256];
    texts
        .iter()
        .map(|t| {
            let t = wide(t);
            let write = |key: &mut Vec<u8>| usize::try_from(unsafe { (icu.sort_key)(sorter.0, t.as_ptr(), t.len() as i32, key.as_mut_ptr(), key.len() as i32) }).ok();
            let mut len = write(&mut key)?;
            if len > key.len() {
                key.resize(len.min(1 << 20), 0);
                len = write(&mut key)?;
            }
            // Its last byte is a 0 that ends it
            Some(key.get(..len)?.split_last()?.1.iter().map(|b| format!("{b:02x}")).collect())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zones_offsets_through_the_years() {
        const Y2015: i64 = 1_420_070_400_000;
        let zone = |id: &str| zone(Some(id), Y2015);
        let berlin = zone("Europe/Berlin").unwrap();
        assert_eq!((berlin.offsets[0], berlin.offsets[1]), ((Y2015, 60), (1_427_590_800_000, 120)), "March 29, 2015, 1:00 UTC");
        assert!(berlin.offsets.len() > 20);
        // For good since September 2016
        let istanbul = zone("Europe/Istanbul").unwrap();
        assert_eq!([1_450_000_000_000, 1_460_000_000_000, 1_798_372_800_000].map(|at| istanbul.offset(at)), [120, 180, 180]);
        assert_eq!(zone("Asia/Calcutta").unwrap().offsets, [(Y2015, 330)]);
        assert_eq!(zone("UTC").unwrap().offsets, [(Y2015, 0)]);
        assert!(zone("Nowhere/Else").is_none());
        let own = super::zone(None, Y2015).unwrap();
        assert!(!own.id.is_empty() && !own.offsets.is_empty());
    }

    #[test]
    fn sorts_as_a_collator_does() {
        let sorted = |language: &str, texts: &[&str]| {
            let keys = sort_keys(language, &texts.iter().map(|t| t.to_string()).collect::<Vec<_>>()).unwrap();
            let mut all: Vec<_> = keys.into_iter().zip(texts.iter().copied()).collect();
            all.sort_by(|a, b| a.0.cmp(&b.0));
            all.into_iter().map(|(_, t)| t).collect::<Vec<_>>().join(" ")
        };
        // The same in Chromium: new Intl.Collator("en", { sensitivity: "base", numeric: true })
        assert_eq!(sorted("en", &["b", "Zoe", "\u{e9}lan", "a10", "Elan", "A2", "\u{444}", ""]), " A2 a10 b \u{e9}lan Elan Zoe \u{444}");
        assert_eq!(sorted("sv", &["\u{f6}", "z", "o"]), "o z \u{f6}");
        let long = "x".repeat(1000);
        assert_eq!(sort_keys("en", &[long.clone(), long]).unwrap().iter().map(|k| k.len()).min().unwrap() > 1000, true);
    }

    #[test]
    fn writes_as_intl_does() {
        let said = |language: &str, f: Format| write(language, &[f]).unwrap().remove(0);
        // Noon UTC, the same day in most time zones
        let at = 1_796_904_000_000;
        assert_eq!(said("de", Format::date(at, Width::Medium)), "10.12.2026");
        assert_eq!(said("en-US", Format::date(at, Width::Medium)), "Dec 10, 2026");
        assert_eq!(said("en-US", Format::Fields { at_ms: at, skeleton: "MMMd".into() }), "Dec 10");
        assert_eq!(said("de", Format::Fields { at_ms: at, skeleton: "MMMd".into() }), "10. Dez.");
        assert!(!said("en-US", Format::date(at, Width::Full).time(Width::Short)).contains('\u{202f}'));
        assert_eq!([said("en-US", Format::ago(-1, Unit::Day)), said("de", Format::ago(-3, Unit::Hour))], ["yesterday", "vor 3 Stunden"]);
        assert_eq!([said("en-US", Format::amount(1.5, Unit::Second, Width::Short)), said("de", Format::number(12874.0))], ["1.5 sec", "12.874"]);
        assert_eq!(said("en-US", Format::Number { value: 0.25, unit: None, width: Width::Short, digits: 1 }), "0.3", "Intl rounds a half up");
        let names = |n: usize| Format::List { items: vec!["Robin".into(); n], width: Width::Short };
        assert_eq!([said("en-US", names(3)), said("en-US", names(0))], ["Robin, Robin, Robin", ""]);
        assert_eq!(said("de", names(200)).matches("Robin").count(), 200, "longer than there was room for");
        assert_eq!(said("xx-none", Format::number(1.0)), "1", "an unknown language");
    }
}
