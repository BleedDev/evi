//! Evi's section in Phoenix's own settings sidebar: its heading, rows and icons (lib.rs says how).
//! On Windows Phoenix goes to the page of a row that's pressed and Evi draws over it; on Linux the
//! press opens Evi's own window instead (surface/), and Discord stays where it is.

use std::sync::OnceLock;

use crate::scan::Image;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use self::linux::{check, install, locate, Found};
#[cfg(windows)]
pub use self::windows::{find_header, find_party_badge, find_subnav, install, locate, Found, ROUTE};

/// Evi's rows, in order: (borrowed page id, label). Set once by install.
pub static ROWS: OnceLock<Vec<(u8, &'static str)>> = OnceLock::new();

/// Evi's section heading. Used as both message key and English fallback, so Phoenix shows
/// "Evi" whether or not it finds a translation.
const EVI_HEADING: &str = "Evi";
const EVI_HEADING_HASH: u64 = 0x4576_6920_5068_786e;
/// Evi's settings pages in Discord, in sidebar order. Developers shows only for evi.rest's admins
/// (visible_hook), as Evi's Developers page does in Discord.
const EVI_ROWS: [&str; 5] = ["Plugins", "Themes", "General", "Advanced", "Developers"];

pub(crate) fn evi_row(page: u8) -> Option<&'static str> {
    ROWS.get()?.iter().find(|r| r.0 == page).map(|r| r.1)
}

/// One entry of Phoenix's static settings section table (0x40 bytes).
/// `heading` is [0 = has heading / 1 = none, key ptr, key len, English ptr, English len, key hash].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Section {
    pub heading: [u64; 6],
    pub pages: *const u8,
    pub len: usize,
}

/// Phoenix's icon ids (its icon enum, alphabetical) closest to Evi's own sidebar icons,
/// in EVI_ROWS order: puzzle piece, paintbrush, sliders, wrench, analytics.
pub const EVI_ICON_NAMES: [&str; 5] = ["PuzzlePiece", "PaintbrushThin", "FiltersHorizontal", "Wrench", "Analytics"];

/// Icon ids for EVI_ICON_NAMES. Phoenix's icon id indexes its icon table: one entry per icon, each
/// starting with the icon's name (&str), its SVG path (`icons/<name>.svg`) right after the name.
/// The table is found from PuzzlePiece's entry and read from its first entry.
///
/// (Phoenix also has a space-separated list of icon names, but it isn't in the table's order: on
/// 2.0.101652 its ids were 3 too high, so General showed a flag and Advanced the X logo.)
pub unsafe fn icon_ids(img: &Image) -> Result<[u16; 5], String> {
    let text = img.find_rdata(b"PuzzlePieceicons/PuzzlePiece.svg").ok_or("no PuzzlePiece icon")?;
    // A name (&str) in the table: (pointer, length), an alphanumeric name in the image
    let name = |at: usize| -> Option<&'static str> {
        if !img.contains(at) || !img.contains(at + 16) {
            return None;
        }
        let (p, n) = (std::ptr::read(at as *const usize), std::ptr::read((at + 8) as *const usize));
        if !(1..64).contains(&n) || !img.contains(p) || !img.contains(p + n) {
            return None;
        }
        let s = std::str::from_utf8(std::slice::from_raw_parts(p as *const u8, n)).ok()?;
        s.bytes().all(|c| c.is_ascii_alphanumeric()).then_some(s)
    };
    let mut found = None;
    for at in img.find_qwords(text as u64) {
        if name(at) != Some("PuzzlePiece") {
            continue;
        }
        // The entry size: the next entry is PuzzlePieceMinus and the one before PrivacyAndSafety
        let stride = (16..=256).step_by(8).find(|&d| name(at + d) == Some("PuzzlePieceMinus") && name(at - d) == Some("PrivacyAndSafety"));
        if let Some(d) = stride {
            if found.replace((at, d)).is_some() {
                return Err("two icon tables".into());
            }
        }
    }
    let (at, stride) = found.ok_or("no icon table")?;
    let mut first = at;
    while name(first - stride).is_some() {
        first -= stride;
    }
    let mut out = [0u16; 5];
    for (o, want) in out.iter_mut().zip(EVI_ICON_NAMES) {
        *o = (0..2000).take_while(|&i| name(first + i * stride).is_some()).position(|i| name(first + i * stride) == Some(want)).ok_or(format!("no {want} icon"))? as u16;
    }
    Ok(out)
}

unsafe fn page_list(s: &Section) -> &'static [u8] {
    std::slice::from_raw_parts(s.pages, s.len)
}

/// Phoenix compiles the section table into several places. Every copy has the same headings
/// (so the same heading hashes) and the same page lists; find them all from the known one.
unsafe fn table_copies(img: &Image, table: usize) -> Result<Vec<usize>, String> {
    let reference: [Section; 6] = std::ptr::read(table as *const [Section; 6]);
    let (k, hash) = reference
        .iter()
        .enumerate()
        .find(|(_, s)| s.heading[0] == 0)
        .map(|(k, s)| (k, s.heading[5]))
        .ok_or("no section heading")?;
    let mut out = Vec::new();
    for hit in img.find_qwords(hash) {
        let Some(t) = hit.checked_sub(0x40 * k + 0x28) else { continue };
        if !img.contains(t) || !img.contains(t + 0x180) {
            continue;
        }
        let copy: [Section; 6] = std::ptr::read(t as *const [Section; 6]);
        let same = copy.iter().zip(&reference).all(|(a, b)| {
            a.heading[0] == b.heading[0]
                && a.heading[5] == b.heading[5]
                && a.len == b.len
                && img.contains(a.pages as usize)
                && page_list(a) == page_list(b)
        });
        if same {
            out.push(t);
        }
    }
    if !out.contains(&table) {
        return Err("the known section table isn't among its copies".into());
    }
    Ok(out)
}

/// The settings sections with Evi's in place of Staff Only, right above Billing. The last
/// section stays last, since Phoenix adds Log Out to the sixth section. `table`: where they are now,
/// `borrowed`: the pages Evi's rows take, in EVI_ROWS order.
pub unsafe fn evi_sections(img: &Image, table: usize, borrowed: &[u8], billing_page: u8) -> Result<[Section; 6], String> {
    let old: [Section; 6] = std::ptr::read(table as *const [Section; 6]);
    let mut staff = None;
    let mut billing = None;
    for (i, s) in old.iter().enumerate() {
        if s.len == 0 || s.len > 32 || !img.contains(s.pages as usize) {
            return Err(format!("section {i} doesn't look like a page list"));
        }
        let pages = std::slice::from_raw_parts(s.pages, s.len);
        if pages.contains(&borrowed[2]) {
            staff = Some(i);
        }
        if pages.contains(&billing_page) {
            billing = Some(i);
        }
    }
    let staff = staff.ok_or("no Staff Only section")?;
    let billing = billing.ok_or("no Billing section")?;
    if staff == 5 || billing == staff {
        return Err("sections aren't in the expected order".into());
    }
    let evi = Section {
        heading: [0, EVI_HEADING.as_ptr() as u64, 3, EVI_HEADING.as_ptr() as u64, 3, EVI_HEADING_HASH],
        pages: Box::leak(borrowed.to_vec().into_boxed_slice()).as_ptr(),
        len: borrowed.len(),
    };
    let mut out = Vec::with_capacity(6);
    for (i, s) in old.iter().enumerate() {
        if i == staff {
            continue;
        }
        if i == billing {
            out.push(evi);
        }
        // The borrowed pages only show up in Evi's section.
        let kept: Vec<u8> =
            std::slice::from_raw_parts(s.pages, s.len).iter().copied().filter(|p| !borrowed.contains(p)).collect();
        let kept = Box::leak(kept.into_boxed_slice());
        out.push(Section { heading: s.heading, pages: kept.as_ptr(), len: kept.len() });
    }
    out.try_into().map_err(|_| "section count changed".to_string())
}
