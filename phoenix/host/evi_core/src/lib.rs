//! evi_core: Evi inside Discord Phoenix.
//!
//! Adds an "Evi" section to Phoenix's own User Settings sidebar, right above Billing, with
//! Evi's pages as rows (Plugins, Themes, General, Advanced), as Evi does in Discord.
//!
//! Phoenix builds the sidebar from a static table of six sections, each a list of page ids,
//! and drops pages that `is_visible(page, ctx)` rejects. A normal account never sees the
//! "Staff Only" section, so Evi takes its slot in the table and borrows its staff-only page
//! ids for its rows: it makes them visible and names them. Phoenix then draws the heading
//! and rows itself, so hover, selection, focus and scrolling are native.
//!
//! Most addresses are discovered from strings and instruction shapes. Native row and UI
//! adapters also require an exact build and their instruction/layout checks to match.

pub mod scan;
pub mod scans;
mod chain;
mod comp;
mod cover;
mod composer;
mod data;
mod discord;
mod frame;
mod glass;
mod gateway;
mod gpui_abi;
mod inject;
mod media;
mod menus;
mod stand_in;
mod gpui_text;
mod bars;
mod handoff;
mod host;
mod label;
mod messages;
pub mod places;
pub mod plugins;
mod net;
pub(crate) mod util;
mod tabs;
mod icons;
pub mod paint;
pub mod preview;
mod redraw;
mod render;
mod svgpath;
mod tint;
mod under;
pub mod colours;
pub mod backdrop;
mod stream;
mod pulls;
mod native_commands;
mod native_rows;
mod native_ui;
mod notices;
mod on_screen;
mod badges;
mod history;
mod hook;
mod trace;
mod cost;
mod feel;
mod secret;
mod sounds;
pub(crate) mod stores;
mod timers;
pub mod ui;
mod pages;
mod page_body;
mod page_element;
mod in_frame;
pub mod update;

use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};

use retour::GenericDetour;
use windows::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows::Win32::System::Memory::{VirtualProtect, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
use windows::Win32::System::Threading::GetCurrentProcess;

use scan::Image;

/// The log, kept open: opening and closing it for every line took half a millisecond, at times far more
static LOG: OnceLock<std::fs::File> = OnceLock::new();
/// A log over this is put aside at start, as evi_phoenix.log.1 (one is kept)
const LOG_MOST: u64 = 5 << 20;

/// A line in Evi's log. Each is one write to the end of the file, so lines from several threads and
/// processes stay whole, and Windows has them even if Phoenix crashes right after.
pub fn log(msg: &str) {
    use std::io::Write;
    let Some(mut f) = LOG.get().or_else(|| {
        // Unit tests don't write into the log of the Evi that's in use
        let name = if cfg!(test) { "evi_phoenix_tests.log" } else { "evi_phoenix.log" };
        let path = std::env::var_os("EVI_PHOENIX_LOG").map_or_else(|| std::env::temp_dir().join(name), std::path::PathBuf::from);
        let f = open_log(&path, LOG_MOST).ok()?;
        Some(LOG.get_or_init(|| f))
    }) else {
        return;
    };
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let _ = f.write_all(format!("[{t}] {msg}\n").as_bytes());
}

fn open_log(path: &std::path::Path, most: u64) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    if std::fs::metadata(path).is_ok_and(|m| m.len() > most) {
        let mut old = path.as_os_str().to_os_string();
        old.push(".1");
        // Fails while another Discord has it open, which then goes on in the same file
        let _ = std::fs::rename(path, old);
    }
    // FILE_SHARE_READ | FILE_SHARE_WRITE: others read it and write to it, but don't rename it away
    std::fs::OpenOptions::new().create(true).append(true).share_mode(3).open(path)
}

/// Holds a lock, also one a panic was caught under (`catch_unwind`): that panic cost one call, and
/// mustn't cost every call after it
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The same without waiting: None only while someone else holds it
pub(crate) fn try_lock<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Says in the log what went wrong and where, for every panic. One under a `catch_unwind` ends there
/// and what it guards goes off or is skipped; one that gets as far as an `extern "C"`/`"system"` hook
/// aborts, as nothing may unwind into Phoenix. Functions Phoenix calls as Rust's would let it through:
/// those (native_ui/rest.rs, native_ui/requests.rs) do all of Evi's own work under a `catch_unwind`
fn log_panics() {
    std::panic::set_hook(Box::new(|p| {
        let thread = std::thread::current();
        log(&format!("evi_core: panic on thread {:?}: {}", thread.name().unwrap_or("?"), p.to_string().replace('\n', " ")));
    }));
}

#[cfg(test)]
mod log_tests {
    use super::*;

    #[test]
    fn a_big_log_is_put_aside_unless_it_is_open() {
        let dir = std::env::temp_dir().join(format!("evi-log-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, old) = (dir.join("evi.log"), dir.join("evi.log.1"));
        std::fs::write(&path, "first\n".repeat(10)).unwrap();
        std::fs::write(&old, "older").unwrap();
        let held = open_log(&path, 1000).unwrap();
        // Another Discord's start: the first goes on in the file it has
        let second = open_log(&path, 10).unwrap();
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "older");
        // The starter's lines get in while both have it open
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&path).unwrap(), b"starter\n").unwrap();
        drop((held, second));
        drop(open_log(&path, 10).unwrap());
        assert!(std::fs::read_to_string(&old).unwrap().ends_with("first\nstarter\n"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "run by a_panic_is_in_the_log"]
    fn panics() {
        log_panics();
        panic!("on\npurpose");
    }

    #[test]
    fn a_panic_is_in_the_log() {
        let file = std::env::temp_dir().join(format!("evi-panic-test-{}.log", std::process::id()));
        let r = std::process::Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "log_tests::panics"]).env("EVI_PHOENIX_LOG", &file).output().unwrap();
        assert!(!r.status.success());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("evi_core: panic on thread") && text.contains("lib.rs:") && text.trim_end().ends_with("on purpose"), "{text}");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn a_caught_panic_doesnt_cost_the_lock() {
        let m = Mutex::new(1);
        let caught = std::panic::catch_unwind(|| {
            let mut g = lock(&m);
            *g = 2;
            panic!("on purpose, holding the lock");
        });
        assert!(caught.is_err() && m.is_poisoned());
        assert_eq!(*lock(&m), 2);
        assert_eq!(try_lock(&m).map(|g| *g), Some(2));
        let _held = lock(&m);
        assert!(try_lock(&m).is_none(), "someone holds it");
    }
}

// Phoenix's internal functions use the platform calling convention for these
// scalar/pointer signatures (args in rcx, rdx, r8, r9; return in rax).
type LabelFn = extern "system" fn(out: *mut u8, page: u8) -> *mut u8;
type VisibleFn = extern "system" fn(page: u8, ctx: u64) -> bool;
type StringFromFn = extern "system" fn(out: *mut u8, ptr: *const u8, len: usize);
/// The sidebar list builder (9 arguments). Its 7th and 8th are the settings route path.
type SidebarFn = extern "system" fn(u64, u64, u64, u64, u64, u64, *const u8, usize, u64, u64, u64, u64) -> u64;

static LABEL: OnceLock<GenericDetour<LabelFn>> = OnceLock::new();
static VISIBLE: OnceLock<GenericDetour<VisibleFn>> = OnceLock::new();
static SIDEBAR: OnceLock<GenericDetour<SidebarFn>> = OnceLock::new();
static STRING_FROM: OnceLock<StringFromFn> = OnceLock::new();

/// Evi's rows, in order: (borrowed page id, label). Set once by install.
pub static ROWS: OnceLock<Vec<(u8, &'static str)>> = OnceLock::new();
/// Settings route Phoenix last drew the sidebar for (e.g. "…/appearance").
pub static ROUTE: Mutex<String> = Mutex::new(String::new());

/// Evi's section heading. Used as both message key and English fallback, so Phoenix shows
/// "Evi" whether or not it finds a translation.
const EVI_HEADING: &str = "Evi";
const EVI_HEADING_HASH: u64 = 0x4576_6920_5068_786e;
/// Evi's settings pages in Discord, in sidebar order. Developers shows only for evi.rest's admins
/// (visible_hook), as Evi's Developers page does in Discord.
const EVI_ROWS: [&str; 5] = ["Plugins", "Themes", "General", "Advanced", "Developers"];

fn evi_row(page: u8) -> Option<&'static str> {
    ROWS.get()?.iter().find(|r| r.0 == page).map(|r| r.1)
}

/// Who asks for which page's name (trace, 2026-12-17): to find where Phoenix's settings names the
/// page it's showing, so Evi hears of a page switch from Phoenix itself. Per caller (return
/// address, RVA): the pages it asked for, and the last one. Only in probe mode (`frame::probe`: a
/// file named `probe` beside the DLL), for finding that place again in a new Phoenix build
static LABEL_CALLERS: Mutex<Vec<(usize, Vec<u8>, u8)>> = Mutex::new(Vec::new());
static LABEL_LOGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[link(name = "kernel32")]
extern "system" {
    fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut *mut c_void, hash: *mut u32) -> u16;
}
static LABEL_STACKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The calls that led here, as RVAs in Discord.exe (trace)
fn stack_rvas(base: usize) -> String {
    let mut frames = [std::ptr::null_mut::<c_void>(); 28];
    let n = unsafe { RtlCaptureStackBackTrace(2, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut()) } as usize;
    frames[..n].iter().map(|&f| (f as usize).wrapping_sub(base)).filter(|&r| r < 0x2000_0000).map(|r| format!("{r:#x}")).collect::<Vec<_>>().join(" ")
}

fn label_trace(page: u8, ret: usize) {
    let base = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.map_or(0, |h| h.0 as usize);
    let rva = ret.wrapping_sub(base);
    let Some(mut g) = try_lock(&LABEL_CALLERS) else { return };
    let say = |m: String| {
        if LABEL_LOGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 400 {
            log(&m);
        }
    };
    match g.iter_mut().find(|c| c.0 == rva) {
        None => {
            say(format!("trace: page names: {rva:#x} asks for page {page} ({})", evi_row(page).unwrap_or("")));
            g.push((rva, vec![page], page));
        }
        Some(c) => {
            // Callers that ask for a few pages (not the sidebar's every row): each switch
            if c.2 != page && c.1.len() < 10 {
                let stack = if LABEL_STACKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 60 { stack_rvas(base) } else { String::new() };
                say(format!("trace: page names: {rva:#x} now asks for page {page} ({}) from {stack}", evi_row(page).unwrap_or("")));
            }
            if !c.1.contains(&page) {
                c.1.push(page);
            }
            c.2 = page;
        }
    }
}

/// Settings' header for a page: (out, page) -> out. Phoenix builds it each time settings shows a
/// page (opening, or a press on a row), on its UI thread, before that frame is drawn: so Phoenix
/// itself says which page it's switching to (trace, 2026-12-17: Developers, Plugins and Phoenix's
/// own pages, ~120 ms after the press, as the page changed)
type HeaderFn = extern "system" fn(out: *mut u8, page: u8) -> *mut u8;
static HEADER: OnceLock<GenericDetour<HeaderFn>> = OnceLock::new();

extern "system" fn header_hook(out: *mut u8, page: u8) -> *mut u8 {
    page_body::shows(page);
    let r = HEADER.get().unwrap().call(out, page);
    static HEADER_LOGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if frame::probe() && evi_row(page).is_none() && HEADER_LOGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 300 {
        let base = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.map_or(0, |h| h.0 as usize);
        let stack = stack_rvas(base);
        log(&format!("settings: header for Phoenix's page {page} (from {})", stack.split(' ').take(4).collect::<Vec<_>>().join(" ")));
    }
    let _ = std::panic::catch_unwind(|| crate::pages::phoenix_shows(evi_row(page)));
    r
}

/// A page's rows under its own in the sidebar (out, ctx, page, ?, ?) -> out: Developer Options'
/// Overrides and Logging, ... Page 24 (Themes' borrowed page) has two, which pushed the rows under
/// it down while Themes was open, so a press on General landed on Logging (2026-12-19). Borrowed
/// pages get none: Phoenix's own answer for a page without any (page 0 goes straight to it)
type SubnavFn = extern "system" fn(out: usize, ctx: usize, page: usize, a: usize, b: usize) -> usize;
static SUBNAV: OnceLock<GenericDetour<SubnavFn>> = OnceLock::new();

extern "system" fn subnav_hook(out: usize, ctx: usize, page: usize, a: usize, b: usize) -> usize {
    let page = if evi_row(page as u8).is_some() { page & !0xff } else { page };
    SUBNAV.get().unwrap().call(out, ctx, page, a, b)
}

/// The sub-rows builder: the function naming Developer Options' sub-rows
/// ("us-developer-options-subnav"), which starts with a switch on the page (`movzx eax,r8b; dec
/// eax; cmp eax,..`)
pub unsafe fn find_subnav(img: &Image) -> Result<usize, String> {
    let s = img.find_rdata(b"us-developer-options-subnav").ok_or("no developer options sub-rows")?;
    let mut found: Vec<usize> = img
        .find_leas(&[s])
        .into_iter()
        .filter_map(|l| img.function_start(l))
        .filter(|&f| {
            let head = std::slice::from_raw_parts(f as *const u8, 0x60);
            let at = |pat: &[u8]| head.windows(pat.len()).position(|w| w == pat);
            matches!((at(&[0x41, 0x0f, 0xb6, 0xc0]), at(&[0xff, 0xc8, 0x83, 0xf8])), (Some(m), Some(d)) if m < d)
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    match found[..] {
        [f] => Ok(f),
        _ => Err(format!("sidebar sub-rows: {} candidates", found.len())),
    }
}

/// Party Mode's row (page 13, Evi's Developers) draws Phoenix's party badge picture instead of its
/// icon. Two places pick it for page 13 just before loading the badge's path: the sidebar's picture
/// for a page (`xor eax,eax; cmp cl,0xd; lea rcx,[badge]; cmove rax,rcx`: the wizard on the row,
/// 2026-12-20) and a row builder (`cmp eax,0xd; jne`). Returns the address of each 0xd, so no page
/// takes the badge and Developers uses the icon table's icon
pub unsafe fn find_party_badge(img: &Image) -> Result<Vec<usize>, String> {
    // (packed after "playgrounds": at any address, and more than one copy)
    let s = img.find_bytes_anywhere(b"web/poggermode/poggermode_settings_badge.svg");
    let mut found: Vec<usize> = img
        .find_leas(&s)
        .into_iter()
        .filter_map(|l| {
            let picture = std::slice::from_raw_parts((l - 3) as *const u8, 3) == [0x80, 0xf9, 0x0d];
            if picture {
                return Some(l - 1);
            }
            let back = std::slice::from_raw_parts((l - 0x40) as *const u8, 0x40);
            back.windows(5).rposition(|w| w == [0x83, 0xf8, 0x0d, 0x0f, 0x85]).map(|i| l - 0x40 + i + 2)
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    // The sidebar's picture is the one that shows
    if !found.iter().any(|&a| std::slice::from_raw_parts((a - 2) as *const u8, 2) == [0x80, 0xf9]) {
        return Err(format!("no sidebar picture check for page 13 ({} other checks)", found.len()));
    }
    Ok(found)
}

/// The header builder: of label's callers, the small one that first asks for the page's parent (a
/// leaf, 0xff for none: `call leaf; cmp al,0xff`) and calls label twice (the parent's name, then the
/// page's): the breadcrumb over the page title
pub unsafe fn find_header(img: &Image, label_fn: usize) -> Result<usize, String> {
    let mut found: Vec<usize> = img
        .find_calls(label_fn)
        .into_iter()
        .filter_map(|c| img.function_start(c))
        .filter(|&f| {
            let Some((s, e)) = img.function_bounds(f) else { return false };
            if e - s > 0x200 {
                return false;
            }
            let calls = crate::frame::calls_in(img, f);
            let labels = calls.iter().filter(|c| c.1 == label_fn).count();
            // (the leaf has no unwind entry, so it isn't among `calls`: matched by its bytes)
            let head = std::slice::from_raw_parts(s as *const u8, 0x40.min(e - s));
            let parent_first = head.windows(7).position(|w| w[0] == 0xe8 && w[5..] == [0x3c, 0xff]).is_some_and(|i| calls.first().is_none_or(|c| c.0 > s + i));
            labels == 2 && parent_first
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    match found[..] {
        [f] => Ok(f),
        _ => Err(format!("settings' header: {} candidates", found.len())),
    }
}

/// Phoenix's label(out, page), with the caller's return address added as a third argument
#[unsafe(naked)]
extern "system" fn label_entry(_out: *mut u8, _page: u8) -> *mut u8 {
    core::arch::naked_asm!("mov r8, [rsp]", "jmp {hook}", hook = sym label_hook)
}

extern "system" fn label_hook(out: *mut u8, page: u8, ret: usize) -> *mut u8 {
    // (dev only: it runs for every row label Phoenix draws)
    if frame::probe() {
        label_trace(page, ret);
    }
    if let (Some(text), Some(f)) = (evi_row(page), STRING_FROM.get()) {
        f(out, text.as_ptr(), text.len());
        return out;
    }
    LABEL.get().unwrap().call(out, page)
}

extern "system" fn visible_hook(page: u8, ctx: u64) -> bool {
    if let Some(row) = evi_row(page) {
        // Developers: only for an Evi linked to one of evi.rest's admins (GET /v1/link, cached; the
        // first look starts it, so the row shows from the next time settings draws its sidebar)
        return row != "Developers" || crate::tabs::developer::is_admin();
    }
    VISIBLE.get().unwrap().call(page, ctx)
}

extern "system" fn sidebar_hook(
    a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, path: *const u8, len: usize, i: u64, j: u64, k: u64, l: u64,
) -> u64 {
    if !path.is_null() && len < 4096 {
        let s = unsafe { std::slice::from_raw_parts(path, len) };
        let s = String::from_utf8_lossy(s).into_owned();
        let mut r = lock(&ROUTE);
        if *r != s {
            log(&format!("settings route: {s}"));
            *r = s;
        }
    }
    SIDEBAR.get().unwrap().call(a, b, c, d, e, f, path, len, i, j, k, l)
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

unsafe fn write_protected<T>(img: &Image, dst: *mut T, val: T) -> Result<(), String> {
    let code = dst as usize >= img.text.0 && (dst as usize) < img.text.0 + img.text.1;
    let mut old = PAGE_PROTECTION_FLAGS(0);
    // Phoenix may be running other code of that page meanwhile
    let open = if code { PAGE_EXECUTE_READWRITE } else { PAGE_READWRITE };
    VirtualProtect(dst as *const c_void, std::mem::size_of::<T>(), open, &mut old).map_err(|e| format!("VirtualProtect: {e}"))?;
    std::ptr::write_unaligned(dst, val);
    let mut tmp = PAGE_PROTECTION_FLAGS(0);
    let _ = VirtualProtect(dst as *const c_void, std::mem::size_of::<T>(), old, &mut tmp);
    if code {
        let _ = FlushInstructionCache(GetCurrentProcess(), Some(dst as *const c_void), std::mem::size_of::<T>());
    }
    Ok(())
}

/// Everything Evi needs from Phoenix, found by `locate`.
pub struct Found {
    pub label_fn: usize,
    pub visible_fn: usize,
    pub sidebar_fn: usize,
    pub string_from: usize,
    /// The section table the code pattern leads to.
    pub table: usize,
    /// Every copy of the section table (Phoenix keeps several identical ones).
    pub tables: Vec<usize>,
    /// Page ids Evi borrows for its rows, in EVI_ROWS order: four staff-only pages, and Party Mode
    /// (shown only to people who turned Party Mode on) for Developers.
    pub borrowed: [u8; 5],
    pub billing_page: u8,
    pub pages: usize,
    /// Every copy of the per-page sidebar icon table, as the address of page 1's entry.
    pub icon_tables: Vec<usize>,
}

/// Phoenix's icon ids (its icon enum, alphabetical) closest to Evi's own sidebar icons,
/// in EVI_ROWS order: puzzle piece, paintbrush, sliders, wrench, analytics.
pub const EVI_ICON_NAMES: [&str; 5] = ["PuzzlePiece", "PaintbrushThin", "FiltersHorizontal", "Wrench", "Analytics"];

pub unsafe fn locate(img: &Image) -> Result<Found, String> {
    // label(page): the function that names settings pages. It switches on the page id
    // through a jump table, and each case starts by loading the page's English text.
    let dev_text = img.find_rdata(b"Phoenix DevDESKTOP_PHOENIX_DEV").ok_or("no \"Phoenix Dev\" label")?;
    let dev_lea = img.find_lea(dev_text).ok_or("no code uses the \"Phoenix Dev\" label")?;
    let label_fn = img.function_start(dev_lea).ok_or("label function has no unwind entry")?;
    let cases = img.switch_cases(label_fn).ok_or("label function isn't a page switch")?;
    // Party Mode's label text also starts "Hide Party ModePOGGERMODE_SETTINGS..." earlier on, so
    // it's found by what's beside it among the page labels: the next page's, or the one before
    let party_mode = || -> Result<u8, String> {
        [(&b"Party ModePOGGERMODESystemSYSTEM"[..], 0), (&b"ACCESSIBILITYParty ModePOGGERMODE"[..], 13)]
            .iter()
            .find_map(|&(needle, skip)| {
                let t = img.find_rdata(needle)? + skip;
                let lea = img.find_lea_in(t, label_fn, label_fn + 0x2000)?;
                cases.iter().position(|&c| c == lea).map(|p| p as u8)
            })
            .ok_or_else(|| "no \"Party Mode\" case".to_string())
    };
    let page_of = |text: &[u8]| -> Result<u8, String> {
        let name = String::from_utf8_lossy(text).into_owned();
        let t = img.find_rdata(text).ok_or(format!("no {name:?} label"))?;
        let lea = img.find_lea_in(t, label_fn, label_fn + 0x2000).ok_or(format!("no {name:?} case"))?;
        cases.iter().position(|&c| c == lea).map(|p| p as u8).ok_or(format!("{name:?} isn't a page"))
    };
    // The staff-only pages a normal account never sees.
    let borrowed = [
        page_of(b"Phoenix DevDESKTOP_PHOENIX_DEV")?,
        page_of(b"Developer OptionsPhoenix Dev")?,
        page_of(b"Build OverridesDeveloper")?,
        page_of(b"ExperimentsDESKTOP_EXPERIMENTS")?,
        // Developers: there's no fifth staff page. Party Mode's row shows only once someone turns
        // Party Mode on (its is_visible case tests a flag), so it's the page nobody else misses
        party_mode()?,
    ];
    let billing_page = page_of(b"BillingBILLING")?;

    // String::from(&str): the staff-only "Build Overrides" case calls it directly.
    let bo_text = img.find_rdata(b"Build OverridesDeveloper").ok_or("no \"Build Overrides\" label")?;
    let bo_lea = img.find_lea_in(bo_text, label_fn, label_fn + 0x2000).ok_or("no \"Build Overrides\" case")?;
    let string_from = img.next_call(bo_lea, 32).ok_or("no String::from after \"Build Overrides\"")?;

    // The section table: the section builder walks 0x180 bytes (6 × 0x40) from `lea r13, [table]`.
    let cmp = img.find_text_pattern(&[0x49, 0x81, 0xfc, 0x80, 0x01, 0x00, 0x00]).ok_or("no section loop")?;
    let lea_r13 = img.find_back(cmp, 64, &[0x4c, 0x8d, 0x2d]).ok_or("no section table load")?;
    let table = img.rel32_target(lea_r13 + 3);

    // is_visible(page, ctx: u64) -> bool. Up to 2.0.101321 the sidebar's filter closure unpacked
    // a 7-byte context and tail-jumped to it; since 2.0.101652 the section loop's page collect
    // (its first call) calls it itself, with the page in cl and the context in rdx.
    let closure = img.find_text_pattern(&[
        0x48, 0x8b, 0x01, 0x8a, 0x0a, 0x48, 0x8b, 0x00, 0x0f, 0xb7, 0x50, 0x04, 0x44, 0x0f, 0xb6, 0x40, 0x06, 0x41,
        0xc1, 0xe0, 0x10, 0x41, 0x09, 0xd0, 0x49, 0xc1, 0xe0, 0x20, 0x8b, 0x10, 0x4c, 0x09, 0xc2, 0xe9,
    ]);
    let visible_fn = match closure {
        Some(c) => img.rel32_target(c + 34),
        None => {
            let collect = img.next_call(cmp, 0x60).ok_or("no page collect in the section loop")?;
            let f = img.next_call(collect, 0x80).ok_or("no page filter in the page collect")?;
            // It switches on the page: movzx from cl near its start
            let head = std::slice::from_raw_parts(f as *const u8, 0x40);
            if !head.windows(3).any(|w| w == [0x0f, 0xb6, 0xc9]) {
                return Err("no page filter".into());
            }
            f
        }
    };

    // The sidebar list builder: the only caller of the row builder, which uses "settings-logout".
    let logout_text = img.find_rdata(b"settings-logout").ok_or("no settings-logout id")?;
    let row_fn = img
        .function_start(img.find_lea(logout_text).ok_or("no row builder")?)
        .ok_or("row builder has no unwind entry")?;
    let callers = img.find_calls(row_fn);
    let sidebar_fn = callers.first().and_then(|&c| img.function_start(c)).ok_or("no sidebar list builder")?;
    let tables = table_copies(img, table)?;

    // The row builder reads each row's icon from a u16 table: `lea rcx, [table];
    // movzx <reg>, word ptr [rcx + rax*2 - 2]` (page 1 is the first entry; eax up to 2.0.101321,
    // edi since 2.0.101652).
    let (rs, re) = img.function_bounds(row_fn).ok_or("row builder has no bounds")?;
    let icon_load = (rs..re.saturating_sub(13)).find(|&a| {
        let b = std::slice::from_raw_parts(a as *const u8, 13);
        let m = if b[7] & 0xf0 == 0x40 { &b[8..12] } else { &b[7..11] };
        b[..3] == [0x48, 0x8d, 0x0d] && m[..2] == [0x0f, 0xb7] && m[2] & 0xc7 == 0x44 && m[3] == 0x41 && (if b[7] & 0xf0 == 0x40 { b[12] } else { b[11] }) == 0xfe
    });
    // Since 2.0.101989 the row builder asks a little function for the icon, indexed by the page
    // itself (entry 0 is page 0): `movzx eax,cl; lea rcx,[table]; movzx eax,word [rcx+rax*2]; ret`
    let icon_leaf = || {
        let mut a = rs;
        while a + 5 <= re {
            if *(a as *const u8) == 0xe8 {
                let t = img.rel32_target(a + 1);
                if img.contains(t) && img.contains(t + 15) {
                    let b = std::slice::from_raw_parts(t as *const u8, 15);
                    if b[..6] == [0x0f, 0xb6, 0xc1, 0x48, 0x8d, 0x0d] && b[10..] == [0x0f, 0xb7, 0x04, 0x41, 0xc3] {
                        return Some(img.rel32_target(t + 6) + 2);
                    }
                }
            }
            a += 1;
        }
        None
    };
    let icon_table = match icon_load {
        Some(l) => img.rel32_target(l + 3),
        None => icon_leaf().ok_or("no icon table load in the row builder")?,
    };
    // Copies differ in some pages (Party Mode), so match the stretch from a few pages before
    // Evi's up to Billing, plus page 1.
    // (the staff pages' stretch: Party Mode is one of the pages the copies differ in)
    let lo = (*borrowed[..4].iter().min().unwrap() as usize).saturating_sub(6).max(1);
    let hi = billing_page as usize;
    let entry = |t: usize, page: usize| std::ptr::read_unaligned((t + (page - 1) * 2) as *const u16);
    let needle = std::slice::from_raw_parts((icon_table + (lo - 1) * 2) as *const u8, (hi - lo + 1) * 2);
    let icon_tables: Vec<usize> = img
        .find_bytes(needle)
        .into_iter()
        .map(|h| h - (lo - 1) * 2)
        .filter(|&t| img.contains(t) && entry(t, 1) == entry(icon_table, 1))
        .collect();
    if !icon_tables.contains(&icon_table) {
        return Err("the icon table isn't among its copies".into());
    }
    Ok(Found {
        label_fn,
        visible_fn,
        sidebar_fn,
        string_from,
        table,
        tables,
        borrowed,
        billing_page,
        pages: cases.len(),
        icon_tables,
    })
}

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
/// section stays last, since Phoenix adds Log Out to the sixth section.
pub unsafe fn evi_sections(img: &Image, f: &Found) -> Result<[Section; 6], String> {
    let old: [Section; 6] = std::ptr::read(f.table as *const [Section; 6]);
    let mut staff = None;
    let mut billing = None;
    for (i, s) in old.iter().enumerate() {
        if s.len == 0 || s.len > 32 || !img.contains(s.pages as usize) {
            return Err(format!("section {i} doesn't look like a page list"));
        }
        let pages = std::slice::from_raw_parts(s.pages, s.len);
        if pages.contains(&f.borrowed[2]) {
            staff = Some(i);
        }
        if pages.contains(&f.billing_page) {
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
        pages: Box::leak(Box::new(f.borrowed)).as_ptr(),
        len: f.borrowed.len(),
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
            std::slice::from_raw_parts(s.pages, s.len).iter().copied().filter(|p| !f.borrowed.contains(p)).collect();
        let kept = Box::leak(kept.into_boxed_slice());
        out.push(Section { heading: s.heading, pages: kept.as_ptr(), len: kept.len() });
    }
    out.try_into().map_err(|_| "section count changed".to_string())
}

unsafe fn install() -> Result<(), String> {
    let img = Image::current()?;
    log(&format!("Phoenix image at {:#x}, .text {} MB", img.base, img.text.1 / (1 << 20)));
    let t0 = std::time::Instant::now();
    let f = locate(&img)?;
    let tables: Vec<String> = f.tables.iter().map(|t| format!("{:#x}", t - img.base)).collect();
    log(&format!(
        "found everything in {} ms: label {:#x}, visible {:#x}, tables {}, sidebar {:#x}, String::from {:#x}, borrowing pages {:?}",
        t0.elapsed().as_millis(),
        f.label_fn - img.base,
        f.visible_fn - img.base,
        tables.join(" "),
        f.sidebar_fn - img.base,
        f.string_from - img.base,
        f.borrowed
    ));
    let sections = evi_sections(&img, &f)?;

    // Hooks first, so the rows never appear without their names.
    let _ = ROWS.set(f.borrowed.iter().copied().zip(EVI_ROWS).collect());
    let _ = STRING_FROM.set(std::mem::transmute::<usize, StringFromFn>(f.string_from));
    hook::install(&LABEL, std::mem::transmute::<usize, LabelFn>(f.label_fn), label_entry as LabelFn).map_err(|e| format!("label: {e}"))?;
    hook::install(&VISIBLE, std::mem::transmute::<usize, VisibleFn>(f.visible_fn), visible_hook as VisibleFn).map_err(|e| format!("is_visible: {e}"))?;
    hook::install(&SIDEBAR, std::mem::transmute::<usize, SidebarFn>(f.sidebar_fn), sidebar_hook as SidebarFn).map_err(|e| format!("sidebar: {e}"))?;
    // Phoenix says which settings page it shows (pages.rs follows it at once)
    match find_header(&img, f.label_fn).and_then(|h| {
        hook::install(&HEADER, std::mem::transmute::<usize, HeaderFn>(h), header_hook as HeaderFn)?;
        Ok(h)
    }) {
        Ok(h) => {
            log(&format!("settings: Phoenix says which page it shows (header at {:#x})", h - img.base));
            if let Err(e) = page_body::install(&img) {
                log(&format!("settings: Discord's own page stays under Evi's: {e}"));
            } else if let Err(e) = pulls::hook(&img, "page-in-frame", || in_frame::install(&img)) {
                log(&format!("pages: Evi's go over Phoenix's frame, not in it: {e}"));
            }
        }
        Err(e) => log(&format!("settings: Phoenix won't say which page it shows: {e}")),
    }
    match find_subnav(&img).and_then(|h| {
        hook::install(&SUBNAV, std::mem::transmute::<usize, SubnavFn>(h), subnav_hook as SubnavFn)?;
        Ok(h)
    }) {
        Ok(h) => log(&format!("settings: Evi's rows have no sub-rows (sub-rows at {:#x})", h - img.base)),
        Err(e) => log(&format!("settings: Evi's rows may show a borrowed page's sub-rows: {e}")),
    }
    match find_party_badge(&img).and_then(|at| at.iter().try_for_each(|&a| write_protected(&img, a as *mut u8, 0xffu8)).map(|_| at)) {
        Ok(at) => log(&format!("settings: Developers uses Evi's icon (Party Mode's badge at {})", at.iter().map(|a| format!("{:#x}", a - img.base)).collect::<Vec<_>>().join(", "))),
        Err(e) => log(&format!("settings: Developers may show Party Mode's badge: {e}")),
    }

    for &t in &f.tables {
        write_protected(&img, t as *mut [Section; 6], sections)?;
    }
    match icon_ids(&img) {
        Ok(ids) => {
            for &t in &f.icon_tables {
                for (page, id) in f.borrowed.iter().zip(ids) {
                    write_protected(&img, (t + (*page as usize - 1) * 2) as *mut u16, id)?;
                }
            }
            log(&format!("row icons set in {} tables: {:?}", f.icon_tables.len(), ids));
        }
        Err(e) => log(&format!("row icons skipped: {e}")),
    }
    log("Evi section added above Billing: Plugins, Themes, General, Advanced, Developers (admins only)");
    Ok(())
}

/// Everything Evi looks for in a Phoenix build, each as found or why not: run on a new build
/// (bin/probe.rs maps its exe without running it) to see what still works before anyone updates.
/// (what it is, the plugin features it brings, the result)
pub unsafe fn check_build(img: &Image, exe: &std::path::Path) -> Vec<(&'static str, &'static str, Result<(), String>)> {
    let answers = badges::find(img);
    let way = match &answers {
        Ok(badges::Way::Seeds(s)) => {
            log(&format!("badges: every answer read at {:#x}", s.text - img.base));
            "Discord's answers, read by one function for every type"
        }
        Ok(badges::Way::Readers(_)) => "Discord's answers, read by a function for each type",
        Err(_) => "Discord's answers",
    };
    let answers = || answers.as_ref().map_err(String::clone);
    let mut checks = vec![
        ("Evi's settings section", "", locate(img).and_then(|f| evi_sections(img, &f)).map(|_| ())),
        ("Phoenix saying which settings page it shows", "", locate(img).and_then(|f| find_header(img, f.label_fn)).map(|h| log(&format!("settings header: {:#x}", h - img.base)))),
        ("Evi's rows' own pages", "", page_body::find(img).map(|b| b.iter().for_each(|b| log(&format!("page body: {:#x}, box {:#x}, id {:#x}, styles {:x?}", b.at - img.base, b.new - img.base, b.id - img.base, b.styles.iter().map(|s| s - img.base).collect::<Vec<_>>()))))),
        ("Evi's pages in GPUI's own frame", "", in_frame::find(img).map(|a| log(&format!("in frame: {}", in_frame::said(img, &a))))),
        ("no sub-rows under Evi's rows", "", find_subnav(img).map(|h| log(&format!("sidebar sub-rows: {:#x}", h - img.base)))),
        ("Developers' icon, not Party Mode's badge", "", find_party_badge(img).map(|at| log(&format!("party badge checks: {}", at.iter().map(|a| format!("{:#x}", a - img.base)).collect::<Vec<_>>().join(", "))))),
        ("Evi's element in Phoenix's pages", "", page_element::find(img).map(|t| log(&format!("page children: {:x?}", t.iter().map(|t| t - img.base).collect::<Vec<_>>())))),
        ("Evi's pages in Phoenix's windows", "", comp::check(img)),
        ("gateway events", "gateway, me", gateway::check(img).map(|_| ())),
        ("replacing gateway events", "rewrite", gateway::string_clone(img).map(|_| ())),
        ("colouring text (GPUI shape_text)", "", gpui_text::find(img).map(|_| ())),
        ("colouring text (GPUI line painter)", "colour", gpui_text::find_painter(img).map(|(f, at)| log(&format!("line painter: {:#x}, text at {at:#x}", f - img.base)))),
        ("deleted messages' red bar (GPUI Scene::batches)", "", bars::find(img).map(|_| ())),
        ("messages on screen", "chat, here", img.find_rdata(b"chat-messages-").map(|_| ()).ok_or_else(|| "no \"chat-messages-\" ids".to_string())),
        ("row tints", "tint", tint::check(img)),
        ("themes (Phoenix's colours)", "", colours::check(img)),
        ("message labels and notes", "labels, notes", label::check(img)),
        ("drawing all of Phoenix's window again", "", redraw::find(img).map(|(f, _)| log(&format!("redraw: everything {:#x}", f - img.base)))),
        ("wallpaper under Phoenix's frames", "", glass::find(img).map(|f| log(&format!("wallpaper: frames drawn at {:#x}", f - img.base)))),
        ("drawing in GPUI's frame", "", frame::find(img).map(|f| log(&format!("frame: {:x?}", f.iter().map(|a| a - img.base).collect::<Vec<_>>())))),
        ("sending Phoenix events", "dispatch", inject::find(img).map(|f| log(&format!("inject: send {:#x}", f - img.base)))),
        ("Enter running plugins' commands", "", native_commands::find(img).and_then(|f| match (f.trigger, f.empties) {
            (Some(_), true) => Ok(()),
            (at, empties) => Err(format!("list closes: {}, message box empties: {empties}", at.is_some())),
        })),
        ("right-click menus", "", menus::find(img).map(|f| log(&format!("menus: to_leyline {:#x}", f - img.base)))),
        ("making plugins' menu items", "", menus::find_make(img).map(|f| log(&format!("menus: row new, with_id, subtext, tone {:x?}", f.iter().map(|a| a - img.base).collect::<Vec<_>>())))),
        ("greying out plugins' menu items", "", menus::find_off(img).map(|f| log(&format!("menus: enabled {:#x}", f - img.base)))),
        ("Discord's sounds by name", "", sounds::check(img)),
        ("lines under names in the DM list", "under_names", under::find(img).map(|(l, r)| log(&format!("under names: line {:#x}, row {:#x}", l - img.base, r - img.base)))),
        ("plugins' menu items", "", menus::find_views(img).map(|(c, r)| log(&format!("menus: views {:#x}, reserve {:#x}", c - img.base, r - img.base)))),
        ("kept attachments standing in", "", stand_in::find(img).map(|f| log(&format!("stand-in: Request::new {:#x}", f - img.base)))),
        (way, "", answers().map(|_| ())),
        ("Evi's badges on profiles", "decorate_profiles", answers().and_then(|w| w.profiles()).map(|f| log(&format!("badges: profiles read at {}", badges::offsets(img, &f))))),
        ("Evi's badges in Phoenix's badge list", "", answers().and_then(|w| w.badges(img)).and_then(|r| badges::find_path(img).map(|p| (r, p))).map(|(r, p)| log(&format!("badges: lists read at {}, path {:#x}", badges::offsets(img, &r), p - img.base)))),
        ("loaded messages to plugins", "", answers().and_then(|w| history::find(img, w)).map(|r| log(&format!("history: messages read at {}", badges::offsets(img, &r))))),
        ("hiding and ordering Evi's badges", "", badges::find_save(img).map(|(f, o, h)| log(&format!("badges: settings lists {:#x} (order {:#x}, hidden {:#x})", f - img.base, o - img.base, h - img.base)))),
    ];
    checks.extend(native_ui::check(img, exe));
    checks
}

/// Installed by Setup (this DLL in %LOCALAPPDATA%\Evi\phoenix, beside evi_starter.exe): points
/// Discord's shortcuts, autostart and discord:// links at the starter again, as Discord can put its
/// own back when it updates. Changes nothing that's already so. Returns whether this is the
/// installed Evi (which then also keeps itself up to date, update.rs).
fn heal() -> bool {
    let Some(dir) = unsafe { own_path() }.and_then(|p| p.parent().map(std::path::Path::to_path_buf)) else { return false };
    let starter = dir.join("evi_starter.exe");
    let installed = std::env::var_os("LOCALAPPDATA").map(|l| std::path::PathBuf::from(l).join(r"Evi\phoenix"));
    let same = installed.as_ref().and_then(|i| std::fs::canonicalize(i).ok()) == std::fs::canonicalize(&dir).ok();
    if same && starter.is_file() {
        if let Err(e) = std::process::Command::new(&starter).arg("--heal").spawn() {
            log(&format!("evi_core: can't check Discord's shortcuts: {e}"));
        }
        return true;
    }
    false
}

/// The folder this DLL is in
pub(crate) fn own_dir() -> Option<std::path::PathBuf> {
    unsafe { own_path() }.and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

/// This DLL's file
unsafe fn own_path() -> Option<std::path::PathBuf> {
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
    let mut h = windows::Win32::Foundation::HMODULE::default();
    GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, windows::core::PCWSTR(heal as *const u16), &mut h).ok()?;
    let mut buf = vec![0u16; 1024];
    let n = GetModuleFileNameW(h, &mut buf) as usize;
    (n > 0).then(|| std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

#[no_mangle]
#[allow(non_snake_case)]
extern "system" fn DllMain(_h: *mut c_void, reason: u32, _r: *mut c_void) -> i32 {
    if reason == 1 {
        log_panics();
        // Before Phoenix runs any of its own code (the launcher loads Evi first): watch it set up
        // its windows' composition, so Evi's pages can draw inside them
        let base = unsafe { Image::current() }.map(|img| {
            // Before the panels are glass: under them Phoenix's frames have to be see-through too
            if backdrop::on_at_start() && img.known() {
                if let Err(e) = pulls::hook(&img, "wallpaper", || unsafe { glass::install(&img) }) {
                    log(&format!("wallpaper: can't show: {e}"));
                }
            }
            // Themes first: Phoenix reads its colours early
            unsafe { colours::early(&img) };
            // These small, versioned UI call sites include hot text layout paths.
            // Verify and bind them before the launcher lets Phoenix draw a frame.
            unsafe { native_ui::install(&img) };
            // Before Phoenix makes anything: each row, header and call then has the box covers go by
            if img.known() {
                match pulls::hook(&img, "frame", || unsafe { frame::install(&img) }) {
                    Ok(()) => native_ui::entries::frames_read(true),
                    Err(e) => log(&format!("pages: no drawing in GPUI's frame: {e}")),
                }
                native_ui::covers_settled(false);
            }
            if let Err(e) = unsafe { comp::hook_imports(&img) } {
                log(&format!("pages: can't draw in Phoenix's windows: {e}"));
            }
            img.base
        });
        // (No DISCORD_GPUI_DAMAGE=verify, even in probe mode: Phoenix then draws every frame twice
        // and reads it back, 114% CPU; it made the user's Discord lag on 2026-12-19)
        if let Ok(base) = base {
            pages::start();
            render::start(base);
        }
        std::thread::spawn(|| {
            log(&format!("evi_core {} ({}) loaded", env!("CARGO_PKG_VERSION"), env!("EVI_BUILD")));
            let started = std::time::Instant::now();
            let answers = unsafe { Image::current() }.ok().filter(|img| !img.known()).map(|img| scans::ask(img.id));
            if let Err(e) = unsafe { chain::install() } {
                log(&format!("starter: can't follow restarts: {e}"));
            }
            // Complete deferred native detours and publish capabilities before loading plugins
            // so Feature::NativePersonRows and scanned native_ui::* are accurate in new().
            if let Ok(img) = unsafe { Image::current() } {
                unsafe { native_ui::finalize(&img) };
                native_ui::read_ahead();
                // A Phoenix build that came out after this Evi: evi.rest usually knows it by now, and
                // the hooks below then need no scanning. Not waited for long: the gateway hook has to
                // be in before Phoenix connects
                if let Some(a) = &answers {
                    let _ = a.recv_timeout(std::time::Duration::from_millis(1500).saturating_sub(started.elapsed()));
                }
                // Before the plugins, which loading Evi's settings starts: that can take over a second,
                // and READY, which says who you are, comes once. The hook holds events until they run
                let gw_ok = pulls::hook(&img, "gateway", || unsafe { gateway::install(&img) }).map_err(|e| log(&format!("plugins: no gateway events: {e}"))).is_ok();
                host::able("gateway", gw_ok);
                host::able("me", gw_ok);
                host::able("ext.stream_cover", gw_ok);
                unsafe { native_ui::install_scanned(&img, true) };
            }
            data::Data::load();
            // evi.rest counts Evi for Phoenix as online while this is open (and says when badges change)
            cost::start();
            stream::start();
            pulls::start();
            notices::start();
            badges::start();
            if let Ok(img) = unsafe { Image::current() } {
                let ok = pulls::hook(&img, "dispatch", || unsafe { inject::install(&img) }).map_err(|e| log(&format!("plugins: can't send Phoenix events: {e}"))).is_ok();
                host::able("dispatch", ok);
                gateway::plugins_started();
                if let Err(e) = pulls::hook(&img, "stand-in", || unsafe { stand_in::install(&img) }) {
                    log(&format!("stand-in: kept attachments can't stand in: {e}"));
                }
                // The rest reads all of Phoenix's code (hundreds of MB): after Phoenix's first
                // frame, so it never holds up the window (on 2026-12-16, with the PC short on
                // memory, it held the first frame 2.5 s and Phoenix kept its startup size, the rest
                // of the window black)
                // A build Evi knows (scans.rs: shipped, from evi.rest, or scanned here before) needs
                // no reading, so everything goes in at once, before Phoenix shows settings
                let t = std::time::Instant::now();
                let mut known = img.known();
                if !known {
                    while comp::FRAMES.load(std::sync::atomic::Ordering::SeqCst) == 0 && t.elapsed() < std::time::Duration::from_secs(20) {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    // (evi.rest's answers, if they're still on their way)
                    if let Some(a) = &answers {
                        let _ = a.recv_timeout(std::time::Duration::from_secs(5).saturating_sub(started.elapsed()));
                    }
                    known = img.known();
                }
                if heal() {
                    std::thread::spawn(update::run);
                }
                if known {
                    log(&format!("scans: Phoenix build {:016x} is known; nothing to scan", img.id));
                } else {
                    log(&format!("pages: Phoenix's first frame is out ({} ms); finding the rest (build {:016x}, scanned once)", t.elapsed().as_millis(), img.id));
                }
                // Evi's settings section first: it's what people look for, and the chat features
                // below took 2.4 s more, so settings showed Phoenix's own sidebar until 4-5 s in
                match pulls::hook(&img, "settings", || unsafe { install() }) {
                    Ok(()) => log("settings section ready"),
                    Err(e) => log(&format!("settings section skipped: {e}")),
                }
                if let Err(e) = pulls::hook(&img, "redraw", || redraw::install(&img)) {
                    log(&format!("themes: new colours show as Phoenix draws things again: {e}"));
                }
                if !glass::ready() && !glass::failed() {
                    match pulls::hook(&img, "wallpaper", || unsafe { glass::install(&img) }) {
                        Ok(()) => backdrop::can_show(),
                        Err(e) => log(&format!("wallpaper: can't show: {e}")),
                    }
                }
                // Before the tint: with it, tinted rows carry which message they are (frame.rs)
                let in_frame = frame::on() || !frame::failed() && pulls::hook(&img, "frame", || unsafe { frame::install(&img) }).map_err(|e| log(&format!("pages: no drawing in GPUI's frame: {e}"))).is_ok();
                let ok = pulls::hook(&img, "tint", || unsafe { tint::install(&img) }).map_err(|e| log(&format!("pages: deleted messages aren't tinted by Phoenix: {e}"))).is_ok();
                host::able("tint", ok);
                let ok = pulls::hook(&img, "labels", || unsafe { label::install(&img) }).map_err(|e| log(&format!("pages: plugins' message labels aren't drawn by Phoenix: {e}"))).is_ok();
                host::able("labels", ok);
                host::able("notes", ok);
                // The red bar: in GPUI's frame (frame.rs), else after the sort
                if !in_frame {
                    if let Err(e) = pulls::hook(&img, "bars", || unsafe { bars::install(&img) }) {
                        log(&format!("pages: deleted messages have no red bar: {e}"));
                    }
                }
                let ok = pulls::hook(&img, "under-names", || unsafe { under::install(&img) }).map_err(|e| log(&format!("under names: off: {e}"))).is_ok();
                host::able("under_names", ok);
                let ok = pulls::hook(&img, "badges", || unsafe { badges::install(&img) }).map_err(|e| log(&format!("badges: Evi's badges aren't on profiles: {e}"))).is_ok();
                host::able("decorate_profiles", ok);
                // Loaded history to plugins (Message Logger keeps deleted messages in it)
                if let Err(e) = pulls::hook(&img, "history", || unsafe { history::install(&img) }) {
                    log(&format!("history: plugins don't see loaded messages: {e}"));
                }
                let ok = pulls::hook(&img, "menus", || unsafe { menus::install(&img) }).map_err(|e| log(&format!("menus: not watched: {e}"))).is_ok();
                host::able("menus", ok);
                unsafe { native_ui::install_scanned(&img, false) };
                native_ui::covers_settled(true);
                if let Err(e) = unsafe { trace::install(&img) } {
                    log(&format!("trace: {e}"));
                }
                // Not yet: a hook keeping HIDE's text out of the edit box. While tracing, on, to find it
                host::able("hide", trace::on());
                let ok = pulls::hook(&img, "colour", || unsafe { gpui_text::install(&img) }).map_err(|e| log(&format!("pages: plugins' text isn't coloured: {e}"))).is_ok();
                host::able("colour", ok);
                let on: Vec<&str> = host::features().into_iter().filter(|f| f.1).map(|f| f.0).collect();
                log(&format!("plugins: features on this Phoenix: {}", on.join(", ")));
                log(&format!("scans: everything in place ({} ms for settings and the chat features, {} searches of Phoenix's code)", t.elapsed().as_millis(), scan::walks()));
                // (a hook left out didn't look for its places)
                scans::finish(img.id, &pulls::left_out());
                // A build this PC scanned: evi.rest gets the answers (if this Evi is one of Evi's developers')
                let id = img.id;
                std::thread::spawn(move || scans::upload(id));
                pulls::tell_hooks();
            }
        });
    }
    1
}
