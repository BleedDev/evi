//! Windows: the functions themselves are changed, and Phoenix goes to a borrowed page, which Evi's
//! pages cover.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use retour::GenericDetour;
use windows::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows::Win32::System::Memory::{VirtualProtect, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
use windows::Win32::System::Threading::GetCurrentProcess;

use super::{evi_row, evi_sections, icon_ids, table_copies, Section, EVI_ROWS, ROWS};
use crate::scan::Image;
use crate::{frame, hook, lock, log, try_lock};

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
/// Settings route Phoenix last drew the sidebar for (e.g. "…/appearance").
pub static ROUTE: Mutex<String> = Mutex::new(String::new());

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
    crate::page_body::shows(page);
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
pub unsafe fn install() -> Result<(), String> {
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
    let sections = evi_sections(&img, f.table, &f.borrowed, f.billing_page)?;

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
            if let Err(e) = crate::page_body::install(&img) {
                log(&format!("settings: Discord's own page stays under Evi's: {e}"));
            } else if let Err(e) = crate::pulls::hook(&img, "page-in-frame", || crate::in_frame::install(&img)) {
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
