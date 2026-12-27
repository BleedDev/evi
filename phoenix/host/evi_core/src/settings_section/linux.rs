//! Linux: the pointers to Phoenix's functions are changed, and its tables. Evi's pages aren't drawn in
//! Phoenix's window here, so Phoenix never goes to a borrowed page: a press on one of Evi's rows opens
//! Evi's own window at that page.
//!
//! The way of a row: the sidebar asks for the sections (`sections`), which go through the section table
//! and keep the pages `visible` says yes to. Each page becomes a row with its name (`label`) and icon
//! (a table), then its sub-rows (`subnav`), and all rows share one closure for their presses (`press`).

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::OnceLock;

use super::{evi_row, evi_sections, icon_ids, table_copies, Section, EVI_ROWS, ROWS};
use crate::scan::Image;
use crate::{hook, log};

/// (out: &mut String, page) -> out
type LabelFn = unsafe extern "C" fn(usize, usize) -> usize;
type StringFromFn = unsafe extern "C" fn(usize, *const u8, usize);
/// (page, what the account can see) -> bool
type VisibleFn = unsafe extern "C" fn(usize, usize) -> usize;
/// (out: &mut Vec<..>, what the account can see) -> out
type SectionsFn = unsafe extern "C" fn(usize, usize) -> usize;
/// (out, page, route ptr, route len, ...) -> out
type SubnavFn = unsafe extern "C" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize) -> usize;
/// (the closure, what it's called with). Two more than it takes are passed along
type PressFn = unsafe extern "C" fn(*const u8, usize, usize, usize) -> usize;

static LABEL: OnceLock<LabelFn> = OnceLock::new();
static STRING_FROM: OnceLock<StringFromFn> = OnceLock::new();
static VISIBLE: OnceLock<VisibleFn> = OnceLock::new();
static SECTIONS: OnceLock<SectionsFn> = OnceLock::new();
static SUBNAV: OnceLock<SubnavFn> = OnceLock::new();
static PRESS: OnceLock<PressFn> = OnceLock::new();

thread_local! {
    /// The sidebar's sections are being put together on this thread
    static IN_SIDEBAR: Cell<bool> = const { Cell::new(false) };
}

/// Evi's rows here. Developers is only in Evi's own window: Discord has no fifth page that only its
/// staff sees, and Party Mode's, which Windows borrows, has a picture of its own in the code
const ROWS_HERE: usize = 4;
/// Phoenix's names of the pages Evi borrows, in EVI_ROWS order: a normal account never sees them
const BORROWED: [&[u8]; ROWS_HERE] = [b"Phoenix Dev", b"Developer Options", b"Build Overrides", b"Experiments"];
/// What a press on a row is about: a page (the page's id follows), or Log Out
const ITEM_PAGE: u8 = 0x1a;
const ITEM_LOG_OUT: u8 = 0x1b;

/// Everything Evi needs from Phoenix, found by `locate`
pub struct Found {
    pub label: usize,
    pub string_from: usize,
    pub visible: usize,
    pub sections: usize,
    pub press: usize,
    /// Without it, a borrowed page's sub-rows may show under Evi's rows
    pub subnav: Result<usize, String>,
    pub table: usize,
    pub borrowed: [u8; ROWS_HERE],
    pub billing_page: u8,
    /// Each page's icon id, from page 0
    pub icons: Result<usize, String>,
}

fn one(found: impl IntoIterator<Item = usize>, what: &str) -> Result<usize, String> {
    let found: HashSet<usize> = found.into_iter().collect();
    match found.len() {
        1 => found.into_iter().next().ok_or_else(String::new),
        n => Err(format!("{what}: {n} candidates")),
    }
}

/// The function's code, at most `most` bytes of it
fn code(img: &Image, f: usize, most: usize) -> &'static [u8] {
    match img.function_bounds(f) {
        Some((s, e)) if s == f => unsafe { std::slice::from_raw_parts(s as *const u8, (e - s).min(most)) },
        _ => &[],
    }
}

fn has(code: &[u8], bytes: &[u8]) -> bool {
    code.windows(bytes.len()).any(|w| w == bytes)
}

/// The text a page's case in `label` starts with: `lea rax,[text]` and, a little later, its length going
/// into a &str (`mov qword [reg+8],length`), or `lea rsi,[text]; mov edx,length` for a name that isn't
/// translated
fn case_text(img: &Image, case: usize) -> Option<&'static [u8]> {
    let code = unsafe { img.bytes_at(case, 40) }?;
    let number = |at: usize| code.get(at..at + 4)?.try_into().ok().map(|b| u32::from_le_bytes(b) as usize);
    let len = match code[..3] {
        [0x48, 0x8d, 0x05] => number(7 + code[7..].windows(3).position(|w| w == [0xc7, 0x40, 0x08])? + 3)?,
        [0x48, 0x8d, 0x35] if code[7] == 0xba => number(8)?,
        _ => return None,
    };
    unsafe { img.bytes_at(img.rel32_target(case + 3), len.clamp(1, 64)) }
}

/// The page whose name is `name`
fn page_of(names: &[Option<&[u8]>], name: &[u8]) -> Result<u8, String> {
    let mut at = (0..names.len()).filter(|&i| names[i] == Some(name));
    match (at.next(), at.next()) {
        (Some(page), None) => Ok(page as u8),
        _ => Err(format!("no page named {:?}, or more than one", String::from_utf8_lossy(name))),
    }
}

/// Whether six sections are there: each has a list of `pages` or fewer pages, by the pages' ids
fn is_table(img: &Image, at: usize, pages: usize) -> bool {
    let Some(b) = (unsafe { img.bytes_at(at, size_of::<[Section; 6]>()) }).filter(|_| at % 8 == 0) else { return false };
    let sections = unsafe { std::ptr::read(b.as_ptr().cast::<[Section; 6]>()) };
    sections.iter().all(|s| {
        s.heading[0] < 2
            && (1..=pages).contains(&s.len)
            && unsafe { img.bytes_at(s.pages as usize, s.len) }.is_some_and(|p| p.iter().all(|&p| (p as usize) < pages))
    })
}

/// Whether `f` starts by asking which page its 1st argument is: `movzx reg,dil`, then a switch
/// (`lea reg,[table]; movsxd`)
fn switches_on_first(img: &Image, f: usize) -> bool {
    let code = code(img, f, 0x60);
    code.windows(4).any(|w| w[0] == 0x40 && w[1..3] == [0x0f, 0xb6] && w[3] & 0xc7 == 0xc7) && code.windows(3).any(|w| w[0] & 0xf8 == 0x48 && w[1] == 0x63)
}

/// The closure every row's press runs, among what the sidebar's code takes the address of: its vtable
/// (drop, size, align, call once, call mut, call, the last two the same function), and in its code the
/// two things a press can be about, the page's id right after the first, and a call of the 3rd function
/// of another vtable (what the settings page does about it)
fn find_press(img: &Image, sidebar: (usize, usize)) -> Result<usize, String> {
    let word = |at: usize| unsafe { std::ptr::read(at as *const usize) };
    let vtables = img.leas_in(sidebar.0, sidebar.1).into_iter().filter(|&v| v % 8 == 0 && unsafe { img.bytes_at(v, 48) }.is_some());
    let presses = vtables.filter(|&v| word(v + 8) == 0x28 && word(v + 16) == 8).filter_map(|v| {
        // (on a running Phoenix one can be Evi's already)
        let [call_mut, call] = [v + 32, v + 40].map(|slot| crate::hook::original(slot).unwrap_or(word(slot)));
        (call_mut == call).then_some(call)
    });
    one(
        presses.filter(|&f| {
            let code = code(img, f, 0x100);
            has(code, &[0xb0, ITEM_PAGE]) && has(code, &[0xb0, ITEM_LOG_OUT])
                // mov cl,[rsi+1]
                && code.windows(3).any(|w| w[0] == 0x8a && w[1] & 0xc0 == 0x40 && w[2] == 1)
                && code.windows(3).any(|w| w[0] == 0xff && w[1] & 0xf8 == 0x50 && w[2] == 0x28)
        }),
        "a row's press",
    )
}

/// The icon table, from the little function the row builder asks for a page's icon:
/// `movzx eax,dil; lea rcx,[table]; movzx eax,word [rcx+rax*2]; ret`
fn find_icons(img: &Image, row: (usize, usize), pages: usize) -> Result<usize, String> {
    let leaves = (row.0..row.1).filter(|&a| unsafe { img.bytes_at(a, 1) } == Some(&[0xe8])).filter_map(|a| {
        let t = img.rel32_target(a + 1);
        let b = unsafe { img.bytes_at(t, 16) }?;
        (b[..7] == [0x40, 0x0f, 0xb6, 0xc7, 0x48, 0x8d, 0x0d] && b[11..] == [0x0f, 0xb7, 0x04, 0x41, 0xc3]).then(|| img.rel32_target(t + 7))
    });
    let table = one(leaves, "the rows' icons")?;
    if unsafe { img.bytes_at(table, 2 * pages) }.is_some() { Ok(table) } else { Err("the rows' icons aren't in the image".into()) }
}

pub unsafe fn locate(img: &Image) -> Result<Found, String> {
    // label(page), which names the pages: a switch on the page, one case of which is Phoenix Dev
    let named = |f: usize| -> Vec<Option<&'static [u8]>> { img.switch_cases(f).unwrap_or_default().into_iter().map(|c| case_text(img, c)).collect() };
    let labels = img.fns_referencing(b"DESKTOP_PHOENIX_DEV").into_iter().filter(|&f| named(f).contains(&Some(b"Phoenix Dev")));
    let label = one(labels, "the pages' names")?;
    let names = named(label);
    let mut borrowed = [0; ROWS_HERE];
    for (page, name) in borrowed.iter_mut().zip(BORROWED) {
        *page = page_of(&names, name)?;
    }
    let billing_page = page_of(&names, b"Billing")?;

    // String::from(&str): what the name that isn't translated is given to
    let build_overrides = img.switch_cases(label).and_then(|c| c.get(borrowed[2] as usize).copied()).ok_or("no \"Build Overrides\" case")?;
    if img.bytes_at(build_overrides, 3) != Some(&[0x48, 0x8d, 0x35]) {
        return Err("Build Overrides is translated".into());
    }
    let string_from = img.next_call(build_overrides, 32).ok_or("no String::from after \"Build Overrides\"")?;

    // The row builder names pages and knows Log Out; only the sidebar's list builder calls it
    let bounds = |f: usize| img.function_bounds(f).ok_or("a function without an end");
    let rows = img.fns_referencing(b"settings-logout").into_iter().filter(|&f| img.function_bounds(f).is_some_and(|(s, e)| img.calls_in(s, e).contains(&label)));
    let row = one(rows, "the row builder")?;
    let sidebar = one(img.find_calls(row).into_iter().filter_map(|c| img.function_start(c)), "the sidebar")?;
    let sidebar = bounds(sidebar)?;
    let from_sidebar: HashSet<usize> = img.calls_in(sidebar.0, sidebar.1).into_iter().collect();

    // The sections: what the sidebar calls that goes through 0x180 bytes (6 of 0x40): `cmp reg,0x180`
    let sections = one(
        from_sidebar.iter().copied().filter(|&f| code(img, f, 0x400).windows(7).any(|w| w[0] & 0xfe == 0x48 && w[1] == 0x81 && w[2] & 0xf8 == 0xf8 && w[3..] == [0x80, 1, 0, 0])),
        "the sections",
    )?;
    let (start, end) = bounds(sections)?;
    let table = one(img.leas_in(start, end).into_iter().filter(|&t| is_table(img, t, names.len())), "the section table")?;
    if table_copies(img, table)? != [table] {
        return Err("there's more than one section table".into());
    }

    // visible(page, ..): what goes through one section's pages loads its pointer once, for all of them
    let through: HashSet<usize> = img.calls_in(start, end).into_iter().collect();
    let asked = through.into_iter().filter_map(|f| img.function_bounds(f).filter(|b| b.0 == f && b.1 - b.0 <= 0x400));
    let visible = one(asked.flat_map(|(s, e)| img.loads_in(s, e)).filter(|&f| switches_on_first(img, f)), "which pages show")?;

    // A page's sub-rows: what the sidebar calls that starts with a switch on its 2nd argument, a page
    // (`movzx eax,sil; add eax,-first; cmp eax,last; ja`)
    let subnav = one(
        from_sidebar.iter().copied().filter(|&f| {
            let head = code(img, f, 0x40);
            head.windows(12).any(|w| w[..6] == [0x40, 0x0f, 0xb6, 0xc6, 0x83, 0xc0] && w[7..9] == [0x83, 0xf8] && w[10..] == [0x0f, 0x87])
        }),
        "the sub-rows",
    );
    Ok(Found {
        label,
        string_from,
        visible,
        sections,
        press: find_press(img, sidebar)?,
        subnav,
        table,
        borrowed,
        billing_page,
        icons: find_icons(img, bounds(row)?, names.len()),
    })
}

/// Whether all of it is there and the hooks could go in (probe)
pub unsafe fn check(img: &Image) -> Result<(), String> {
    let f = locate(img)?;
    evi_sections(img, f.table, &f.borrowed, f.billing_page)?;
    for (what, at) in [("names", f.label), ("visible", f.visible), ("sections", f.sections)] {
        img.only_pointer(at).map_err(|e| format!("{what}: {e}"))?;
    }
    img.only_pointers(f.press).map_err(|e| format!("press: {e}"))?;
    let at = |a: &Result<usize, String>| a.as_ref().map_or_else(String::clone, |a| format!("{:#x}", a - img.base));
    let [label, string, visible, sections, press, table] = [f.label, f.string_from, f.visible, f.sections, f.press, f.table].map(|a| a - img.base);
    log(&format!(
        "settings: names {label:#x}, String::from {string:#x}, visible {visible:#x}, sections {sections:#x}, press {press:#x}, table {table:#x}, sub-rows {}, icons {}, borrowing pages {:?}, icons for them {:?}",
        at(&f.subnav),
        at(&f.icons),
        f.borrowed,
        icon_ids(img)
    ));
    let subnav = f.subnav.and_then(|s| hook::way(img, s)).map_err(|e| format!("sub-rows: {e}"));
    let extra = f.icons.and(subnav).map(|_| ());
    extra.and_then(|_| icon_ids(img).map(|_| ()))
}

unsafe extern "C" fn label_hook(out: usize, page: usize) -> usize {
    if let (Some(text), Some(string_from)) = (evi_row(page as u8), STRING_FROM.get()) {
        string_from(out, text.as_ptr(), text.len());
        return out;
    }
    LABEL.get().map_or(out, |f| f(out, page))
}

/// Phoenix asks this for the sidebar, but also for its settings search and links into settings. Only the
/// sidebar is told that Evi's rows are there: elsewhere they'd lead to the borrowed page
unsafe extern "C" fn visible_hook(page: usize, ctx: usize) -> usize {
    if IN_SIDEBAR.try_with(Cell::get).unwrap_or(false) && evi_row(page as u8).is_some() {
        return 1;
    }
    VISIBLE.get().map_or(0, |f| f(page, ctx))
}

unsafe extern "C" fn sections_hook(out: usize, ctx: usize) -> usize {
    let _ = IN_SIDEBAR.try_with(|s| s.set(true));
    let r = SECTIONS.get().map_or(out, |f| f(out, ctx));
    let _ = IN_SIDEBAR.try_with(|s| s.set(false));
    r
}

/// Evi's rows have no sub-rows: Phoenix's own answer for a page without any (page 0)
unsafe extern "C" fn subnav_hook(out: usize, page: usize, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize) -> usize {
    let page = if evi_row(page as u8).is_some() { 0 } else { page };
    SUBNAV.get().map_or(out, |s| s(out, page, a, b, c, d, e, f, g))
}

/// Discord stays where it is: only Evi's window opens
unsafe extern "C" fn press_hook(closure: *const u8, a: usize, b: usize, c: usize) -> usize {
    if let Some(row) = pressed(closure) {
        log(&format!("settings: {row} pressed: Evi's window opens"));
        crate::surface::open(Some(row));
        return 0;
    }
    PRESS.get().map_or(0, |f| f(closure, a, b, c))
}

/// The row of Evi's a press is about: the closure starts with what it's about
unsafe fn pressed(closure: *const u8) -> Option<&'static str> {
    if closure.is_null() || *closure != ITEM_PAGE {
        return None;
    }
    evi_row(*closure.add(1))
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let f = locate(img)?;
    let sections = evi_sections(img, f.table, &f.borrowed, f.billing_page)?;
    let _ = STRING_FROM.set(std::mem::transmute::<usize, StringFromFn>(f.string_from));
    // Until ROWS says which pages are Evi's, all of these only pass on what they're asked
    hook::install_all(&PRESS, img, f.press, press_hook as PressFn).map_err(|e| format!("press: {e}"))?;
    hook::install(&LABEL, img, f.label, label_hook as LabelFn).map_err(|e| format!("names: {e}"))?;
    hook::install(&VISIBLE, img, f.visible, visible_hook as VisibleFn).map_err(|e| format!("visible: {e}"))?;
    hook::install(&SECTIONS, img, f.sections, sections_hook as SectionsFn).map_err(|e| format!("sections: {e}"))?;
    if let Err(e) = f.subnav.and_then(|s| hook::install(&SUBNAV, img, s, subnav_hook as SubnavFn)) {
        log(&format!("settings: Evi's rows may show a borrowed page's sub-rows: {e}"));
    }
    let icons = f.icons.and_then(|table| {
        for (&page, id) in f.borrowed.iter().zip(icon_ids(img)?) {
            hook::write(img, (table + 2 * page as usize) as *mut u16, id)?;
        }
        Ok(())
    });
    if let Err(e) = icons {
        log(&format!("settings: Evi's rows have Phoenix's icons: {e}"));
    }
    ROWS.set(f.borrowed.into_iter().zip(EVI_ROWS).collect()).map_err(|_| "already in")?;
    hook::write(img, f.table as *mut [Section; 6], sections)?;
    log(&format!("settings: Evi's section is above Billing: {}", EVI_ROWS[..ROWS_HERE].join(", ")));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pages_name_is_unique() {
        let names: Vec<Option<&[u8]>> = vec![Some(b"Account"), None, Some(b"Clips"), Some(b"Clips")];
        assert_eq!(page_of(&names, b"Account"), Ok(0));
        assert!(page_of(&names, b"Clips").is_err() && page_of(&names, b"Clip").is_err());
    }

    /// Phoenix's functions behind the hooks, and what reaches them
    #[test]
    fn only_evis_rows_are_evis() {
        unsafe extern "C" fn label(_out: usize, page: usize) -> usize {
            page
        }
        /// The staff pages show for nobody
        unsafe extern "C" fn visible(page: usize, _ctx: usize) -> usize {
            (page < 22) as usize
        }
        /// Asks for a page of Evi's as the sidebar does
        unsafe extern "C" fn sections(out: usize, ctx: usize) -> usize {
            visible_hook(out, ctx)
        }
        unsafe extern "C" fn subnav(_: usize, page: usize, _: usize, _: usize, _: usize, _: usize, _: usize, _: usize, last: usize) -> usize {
            page * 100 + last
        }
        unsafe extern "C" fn press(_: *const u8, a: usize, _: usize, _: usize) -> usize {
            a
        }
        unsafe extern "C" fn string_from(out: usize, at: *const u8, len: usize) {
            *(out as *mut String) = String::from_utf8(std::slice::from_raw_parts(at, len).to_vec()).unwrap();
        }
        let _ = (LABEL.set(label), VISIBLE.set(visible), SECTIONS.set(sections), SUBNAV.set(subnav), PRESS.set(press), STRING_FROM.set(string_from));
        let _ = ROWS.set([25, 24, 23, 22].into_iter().zip(EVI_ROWS).collect());
        unsafe {
            let mut name = String::new();
            let out = &raw mut name as usize;
            // (the page is a byte: what's above it means nothing)
            assert_eq!((label_hook(out, 0xff00 | 24), name.as_str()), (out, "Themes"));
            assert_eq!(label_hook(out, 14), 14);
            // Search and links are told what Phoenix says; only the sidebar gets Evi's rows
            assert_eq!([22, 25, 14].map(|p| visible_hook(p, 0)), [0, 0, 1]);
            assert_eq!([22, 25, 14, 26].map(|p| sections_hook(p, 0)), [1, 1, 1, 0]);
            assert_eq!(visible_hook(22, 0), 0);
            assert_eq!([22, 11].map(|p| subnav_hook(0, p, 1, 2, 3, 4, 5, 6, 7)), [7, 1107]);
            for (item, row) in [([ITEM_PAGE, 23], Some("General")), ([ITEM_PAGE, 1], None), ([ITEM_LOG_OUT, 23], None), ([0, 25], None)] {
                assert_eq!(pressed(item.as_ptr()), row);
                // (one of Evi's would open the window)
                if row.is_none() {
                    assert_eq!(press_hook(item.as_ptr(), 5, 6, 7), 5);
                }
            }
        }
    }
}
