//! What Phoenix looks like now: its theme, zoom, colours and fonts.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[path = "../../../pages/src/fonts.rs"]
#[allow(dead_code)]
mod embedded;
#[path = "../../../launcher/src/mana.rs"]
#[allow(dead_code)]
mod mana;

use super::{Colour, Tokens};
use crate::scan::Image;

/// The theme Phoenix draws its settings in (frame.rs saw it): its place in `mana::THEME_IDS`, plus 1
static DRAWN: AtomicUsize = AtomicUsize::new(0);
/// The colours of Evi's pages are to be read again
static STALE: AtomicBool = AtomicBool::new(false);

/// Phoenix draws its settings in this theme (its place in `mana::THEME_IDS`)
pub fn theme_drawn(theme: usize) {
    if DRAWN.swap(theme + 1, Ordering::AcqRel) != theme + 1 {
        recolour();
    }
}
pub fn drawn_theme() -> Option<usize> {
    DRAWN.load(Ordering::Acquire).checked_sub(1)
}
/// Phoenix's theme or its colours changed: Evi's pages take them with their next frame
pub fn recolour() {
    STALE.store(true, Ordering::Release);
    crate::render::wake();
}
pub fn stale() -> bool {
    STALE.swap(false, Ordering::AcqRel)
}

/// Phoenix's appearance: its theme, as it draws it (`theme_drawn`) or, until settings was open once,
/// as it synced it for its dark mode (which isn't always the one it shows), and its zoom.
pub fn appearance() -> (String, f32) {
    // Phoenix's settings are in its data folder, as Message Logger's cache is. Without them Evi drew in
    // plain dark at 100% next to a midnight Phoenix at 90%
    let text = std::iter::once(crate::messages::data_dir())
        .chain(crate::sys::settings_folders().into_iter().map(Some))
        .flatten()
        .find_map(|d| std::fs::read_to_string(d.join("electron-sync").join("synced.json")).ok())
        .unwrap_or_default()
        .replace('\\', "");
    let after = |key: &str| text.find(key).map(|i| &text[i + key.len()..]);
    let theme = after("mode_themes\":")
        .and_then(|s| s.find("\"dark\":\"").map(|i| &s[i + 8..]))
        .and_then(|s| s.split('"').next())
        .filter(|t| mana::THEME_IDS.contains(t))
        .unwrap_or("dark");
    let theme = drawn_theme().map_or(theme, |t| mana::THEME_IDS[t]).to_string();
    let zoom = after("appearance.zoom\":")
        .map(|s| s.trim_start_matches([' ', '"']))
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit() && c != '.').next())
        .and_then(|z| z.parse::<f32>().ok())
        .filter(|z| (50.0..=200.0).contains(z))
        .map_or(1.0, |z| z / 100.0);
    (theme, zoom)
}

/// The colours Phoenix runs with: its embedded token JSON as it is in memory, so with the theme the
/// launcher applied before Phoenix started.
pub fn tokens(img: &Image, theme: &str) -> Tokens {
    let mut out = HashMap::new();
    if let Some(start) = img.find_rdata(b"{\n  \"name\": \"Mana\"") {
        let bytes = unsafe { std::slice::from_raw_parts(start as *const u8, img.rdata_left(start).min(1 << 20)) };
        let end = bytes.windows(2).position(|w| w == b"\n}").map_or(bytes.len(), |e| e + 2);
        let json = mana::ManaJson { file_offset: 0, bytes: bytes[..end].to_vec() };
        if let Some(m) = json.colours().get(theme) {
            for (k, v) in m {
                out.insert(k.clone(), Colour::hex(v));
            }
        }
    }
    // Evi's pages stay solid over a wallpaper, like settings around them
    for (k, v) in crate::colours::solid(theme) {
        out.insert(k, Colour::hex(&format!("{v:08x}")));
    }
    Tokens(out)
}

/// Discord's fonts (gg sans, gg mono), as they are in Phoenix's image, which stays mapped
pub(super) unsafe fn fonts(img: &Image) -> Vec<&'static [u8]> {
    // Where the fonts are (offset, size), kept per Phoenix build (scans.rs): finding them reads
    // all of Phoenix's data. The key's number goes up whenever embedded::scan changes
    let base = img.base;
    let sfnt = |o: u64| img.bytes_at(base.wrapping_add(o as usize), 4).is_some_and(|h| h == [0, 1, 0, 0] || h == b"OTTO");
    let found = crate::scans::get(
        img.id,
        "fonts1",
        |v| v.len() % 2 == 0 && v.chunks(2).all(|c| sfnt(c[0]) && c[1] > 0 && c[1] < img.size() as u64 && img.contains(base + (c[0] + c[1]) as usize - 1)),
        || {
            let mut out = Vec::new();
            for (start, len) in img.data_sections() {
                let bytes = std::slice::from_raw_parts(start as *const u8, len);
                for (_, at, size) in embedded::scan(bytes) {
                    out.extend([(start + at - base) as u64, size as u64]);
                }
            }
            out
        },
    );
    found.chunks_exact(2).map(|c| std::slice::from_raw_parts((base + c[0] as usize) as *const u8, c[1] as usize)).collect()
}
