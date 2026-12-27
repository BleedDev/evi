//! Names of months and days in Discord's language, from the C library's locales. Linux only has those
//! that are installed, so there are fewer than on Windows: Evi's own English ones fill in.

use std::ffi::{CStr, CString};

#[cfg(not(target_os = "macos"))]
use libc::nl_langinfo_l;
#[cfg(target_os = "macos")]
unsafe extern "C" {
    // (Rust's libc doesn't name it for the Mac)
    fn nl_langinfo_l(item: libc::nl_item, locale: libc::locale_t) -> *mut std::ffi::c_char;
}

/// The locale dates are shown in: de_DE.UTF-8
fn system() -> String {
    ["LC_ALL", "LC_TIME", "LANG"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.is_empty()).unwrap_or_default()
}

/// The language and country dates are written in, as "de-DE"
pub(crate) fn region() -> Option<String> {
    tag(&system())
}

fn tag(locale: &str) -> Option<String> {
    let name = locale.split(['.', '@']).next()?.replace('_', "-");
    (!matches!(name.as_str(), "" | "C" | "POSIX")).then_some(name)
}

/// The locales that can have a language's names, best first
fn locales(language: &str, system: &str) -> Vec<String> {
    let (tongue, region) = language.split_once('-').unwrap_or((language, ""));
    let mut out = Vec::new();
    if !region.is_empty() {
        out.push(format!("{tongue}_{region}.UTF-8"));
    }
    if system.split(['_', '.', '@']).next() == Some(tongue) {
        out.push(system.to_string());
    }
    out.push(format!("{tongue}_{}.UTF-8", tongue.to_ascii_uppercase()));
    out
}

fn name(language: &str, item: libc::nl_item) -> Option<String> {
    locales(language, &system()).into_iter().find_map(|l| {
        let l = CString::new(l).ok()?;
        unsafe {
            let locale = libc::newlocale(libc::LC_TIME_MASK | libc::LC_CTYPE_MASK, l.as_ptr(), std::ptr::null_mut());
            if locale.is_null() {
                return None;
            }
            let text = nl_langinfo_l(item, locale);
            let text = (!text.is_null()).then(|| CStr::from_ptr(text).to_str().ok().map(str::to_string)).flatten();
            libc::freelocale(locale);
            text.filter(|t| !t.is_empty())
        }
    })
}

/// January is 0
pub(crate) fn month_name(language: &str, month: u32) -> Option<String> {
    name(language, libc::MON_1 + month as libc::nl_item)
}

/// Its shortest name; Sunday is 0
pub(crate) fn day_name(language: &str, day: u32) -> Option<String> {
    Some(name(language, libc::ABDAY_1 + day as libc::nl_item)?.chars().take(2).collect())
}

/// The day weeks begin with; Sunday is 0
pub(crate) fn first_day(language: &str) -> u32 {
    first(language, &system())
}

fn first(language: &str, system: &str) -> u32 {
    let (tongue, mut region) = language.split_once('-').unwrap_or((language, ""));
    let mut own = system.split(['_', '.', '@']);
    if own.next() == Some(tongue) && system.contains('_') {
        region = own.next().unwrap_or(region);
    }
    let sunday = match region {
        "" => ["en", "ja", "ko", "he", "hi", "th"].contains(&tongue),
        r => ["US", "CA", "MX", "BR", "CO", "PE", "VE", "JP", "KR", "TW", "HK", "IL", "IN", "TH", "PH", "ID", "ZA", "SA"].contains(&r),
    };
    !sunday as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locale_is_a_language_and_a_country() {
        assert_eq!(["de_DE.UTF-8", "en_GB@euro", "tr", "C.UTF-8", "POSIX", ""].map(tag), [Some("de-DE".into()), Some("en-GB".into()), Some("tr".into()), None, None, None]);
    }

    #[test]
    fn a_language_has_its_locales_and_first_day() {
        assert_eq!(locales("en-US", "de_DE.UTF-8"), ["en_US.UTF-8", "en_EN.UTF-8"]);
        assert_eq!(locales("de", "de_AT.UTF-8"), ["de_AT.UTF-8", "de_DE.UTF-8"]);
        assert_eq!([("en-US", "C.UTF-8"), ("en-GB", ""), ("de", "de_AT.UTF-8"), ("en-US", "en_GB.UTF-8"), ("ja", ""), ("pt-BR", "")].map(|(l, s)| first(l, s)), [0, 1, 1, 1, 0, 0]);
    }
}
