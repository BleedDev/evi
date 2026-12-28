//! Phoenix's right-click menus (re/menus/FINDINGS.md): plugins' items, after Discord's, knowing
//! what was right-clicked from the menu's item ids and what its actions hold.
//!
//! Every app menu is a `Vec<MenuItem>` from a builder. Phoenix draws it one of two ways:
//! - the menu view: the Vec goes through one conversion as an iterator (`collect` below), custom
//!   rows (sliders, checkboxes: DM, channel and server menus) included. Evi grows the Vec with
//!   Phoenix's own reserve and appends its items there.
//! - leyline rows: `discord-desktop-workspace/src/menu.rs`'s `to_leyline(out, items, len, prefix,
//!   prefix_len)`, which turns down any menu with a custom row. Found by what it is: the one large
//!   function (over 0x800 bytes) that at least three functions with panic locations in that file
//!   call. Evi adds its items to a copy there, unless they're in already.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use retour::GenericDetour;

use crate::gpui_abi::{self, rd, read_smol, DynVt};
use crate::log;
use crate::native_ui::menu as native;
use crate::scan::Image;
mod tree;
pub(crate) use tree::{can_make, menu, Entry};

type ToLeylineFn = unsafe extern "C" fn(*mut u8, *const u8, usize, *const u8, usize) -> *mut u8;
static HOOK: OnceLock<GenericDetour<ToLeylineFn>> = OnceLock::new();
/// A MenuItem's size, from the function's first `imul` by a constant
static ITEM: AtomicUsize = AtomicUsize::new(0);

fn search(img: &Image) -> Result<usize, String> {
    let locs: Vec<usize> = img.panic_locations(b"discord-desktop-workspace/src\\menu.rs").into_iter().map(|l| l.0).collect();
    if locs.is_empty() {
        return Err("menu.rs's panic locations weren't found".into());
    }
    let mut users: Vec<usize> = img.find_leas(&locs).into_iter().filter_map(|l| img.function_start(l)).collect();
    users.sort_unstable();
    users.dedup();
    let mut count: Vec<(usize, usize)> = Vec::new();
    for &f in &users {
        let mut seen: Vec<usize> = crate::frame::calls_in(img, f).into_iter().map(|c| c.1).collect();
        seen.sort_unstable();
        seen.dedup();
        for t in seen {
            match count.iter_mut().find(|c| c.0 == t) {
                Some(c) => c.1 += 1,
                None => count.push((t, 1)),
            }
        }
    }
    let big: Vec<usize> = count.into_iter().filter(|c| c.1 >= 3 && img.function_bounds(c.0).is_some_and(|(s, e)| e - s > 0x800)).map(|c| c.0).collect();
    match big[..] {
        [f] => Ok(f),
        _ => Err(format!("menu.rs's to_leyline: {} candidates", big.len())),
    }
}

/// The first `imul r64, r64, imm32` with an immediate 0x100..0x800 in the function's first 0x600 bytes
fn item_size(f: usize) -> Option<usize> {
    let code = unsafe { std::slice::from_raw_parts(f as *const u8, 0x600) };
    code.windows(7).find_map(|w| {
        let imm = u32::from_le_bytes([w[3], w[4], w[5], w[6]]) as usize;
        (w[0] & 0xf8 == 0x48 && w[1] == 0x69 && w[2] & 0xc0 == 0xc0 && (0x100..0x800).contains(&imm)).then_some(imm)
    })
}

pub fn find(img: &Image) -> Result<usize, String> {
    // (a kept answer has to look like what search looks for)
    let ok = |f: usize| img.function_bounds(f).is_some_and(|(s, e)| s == f && e - s > 0x800) && item_size(f).is_some();
    img.memo_one("menus:to_leyline1", "menu.rs's to_leyline", ok, || search(img))
}

/// A search's answer with the place in Phoenix's code that gave it, kept per build (scans.rs):
/// `ok(answer, place)` looks at that place again, instead of searching all the code each start.
/// The keys' numbers go up whenever their searches change.
fn witnessed(img: &Image, key: &str, ok: impl Fn(usize, usize) -> bool, find: impl FnOnce() -> Option<(usize, usize)>) -> Option<usize> {
    let at = |o: u64| Some(img.base.checked_add(o as usize)?).filter(|&a| a >= img.text.0 && a < img.text.0 + img.text.1);
    let v = crate::scans::get(
        img.id,
        key,
        |v| match *v {
            [] => true,
            [f, site] => at(f).zip(at(site)).is_some_and(|(f, site)| ok(f, site)),
            _ => false,
        },
        || find().map(|(f, site)| [(f - img.base) as u64, (site - img.base) as u64]).into_iter().flatten().collect(),
    );
    v.first().map(|&f| img.base + f as usize)
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let f = find(img)?;
    let size = item_size(f).ok_or("a menu item's size wasn't found")?;
    ITEM.store(size, Ordering::Relaxed);
    crate::hook::install(&HOOK, std::mem::transmute::<usize, ToLeylineFn>(f), hook as ToLeylineFn).map_err(|e| format!("hook: {e}"))?;
    log(&format!("menus: watching Phoenix's menus at {:#x} (items {size:#x} bytes)", f - img.base));
    match calibrate(img, size) {
        Ok(m) => {
            log(&format!(
                "menus: items made with Phoenix's functions (row new {:#x}, id {:#x}, subtext {:#x}, tone {:#x}); label at +{:#x}, id +{:#x}, subtext +{:#x}",
                m.row_new - img.base, m.with_id - img.base, m.with_sub - img.base, m.tone - img.base, m.label, m.id, m.sub
            ));
            let _ = MAKE.set(m);
            crate::host::able("attach_menu", native::available());
        }
        Err(e) => log(&format!("menus: plugins' menu items are off on this Phoenix: {e}")),
    }
    install_collect(img);
    Ok(())
}

unsafe fn smol(p: *const u8) -> Option<String> {
    read_smol(p, 200)
}

/// Snowflake-sized numbers in an action's closure (what it would act on)
unsafe fn snowflakes(item: *const u8) -> Vec<u64> {
    if rd::<u64>(item, 8) != 0 {
        return Vec::new();
    }
    let (rc, vt): (usize, usize) = (rd(item, 0x10), rd(item, 0x18));
    if !crate::frame::readable(rc, 0x10) || !crate::frame::readable(vt, 0x10) {
        return Vec::new();
    }
    let size = rd::<usize>(vt as *const u8, 8).min(0x200);
    let data = rc.saturating_add(16);
    if size == 0 || !crate::frame::readable(data, size) {
        return Vec::new();
    }
    (0..size / 8)
        .map(|k| rd::<u64>(data as *const u8, k * 8))
        .filter(|&v| (1u64 << 50..1u64 << 62).contains(&v))
        .take(4)
        .collect()
}

static LAST: Mutex<(String, u32)> = Mutex::new((String::new(), 0));

unsafe extern "C" fn hook(out: *mut u8, items: *const u8, len: usize, prefix: *const u8, prefix_len: usize) -> *mut u8 {
    let orig = HOOK.get().unwrap();
    if prefix_len != 0 || items.is_null() || len == 0 || len >= 200 {
        return orig.call(out, items, len, prefix, prefix_len);
    }
    if crate::frame::probe() {
        let _ = std::panic::catch_unwind(|| describe(items, len));
    }
    // Plugins' items, after Discord's: the menu copied (Phoenix only borrows it) with them added
    let more = match crate::cost::ui(crate::cost::Group::Menu, || std::panic::catch_unwind(|| ours(items, len))) {
        Ok(m) => m,
        Err(e) => {
            let why = e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned()).unwrap_or_default();
            log(&format!("menus: building plugins' items panicked: {why}"));
            Vec::new()
        }
    };
    if more.is_empty() {
        return orig.call(out, items, len, prefix, prefix_len);
    }
    let size = ITEM.load(Ordering::Relaxed);
    let mut buf: Vec<u64> = vec![0; (len + more.len() + 1) * size / 8 + 1];
    let b = buf.as_mut_ptr() as *mut u8;
    std::ptr::copy_nonoverlapping(items, b, len * size);
    *(b.add(len * size) as *mut u64) = 4; // a separator
    for (k, it) in more.iter().enumerate() {
        std::ptr::copy_nonoverlapping(it.as_ptr() as *const u8, b.add((len + 1 + k) * size), size);
    }
    let r = orig.call(out, b, len + 1 + more.len(), prefix, prefix_len);
    // Only the extra items belong to us. The original Vec is borrowed.
    tree::release(&more);
    drop(buf);
    r
}

// ---- plugins' items ---------------------------------------------------------------------------

/// Phoenix's RawVec reserve(vec, len, additional, align, elem size) -> usize::MAX when it worked,
/// found through MenuItem's grow_one: `sub rsp,0x28; mov rdx,[rcx]; mov qword [rsp+0x20],<size>;
/// mov r8d,1; mov r9d,8; call reserve`
type ReserveFn = unsafe extern "C" fn(*mut u8, usize, usize, usize, usize) -> usize;
static RESERVE: AtomicUsize = AtomicUsize::new(0);

fn find_reserve(img: &Image, size: usize) -> Option<usize> {
    let mut pat = vec![0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x11, 0x48, 0xc7, 0x44, 0x24, 0x20];
    pat.extend_from_slice(&(size as u32).to_le_bytes());
    pat.extend_from_slice(&[0x41, 0xb8, 1, 0, 0, 0, 0x41, 0xb9, 8, 0, 0, 0, 0xe8]);
    let start = img.text.0;
    let c = code(img);
    // The function called at a grow_one like that
    let called = |i: usize| c[i..].starts_with(&pat).then(|| rel_call(c, i + pat.len() - 1, start)).flatten();
    witnessed(img, "menus:reserve1", |f, site| called(site - start) == Some(f), || {
        crate::scan::walk();
        (0..c.len()).find_map(|i| if c[i] == pat[0] { called(i).map(|f| (f, start + i)) } else { None })
    })
}

/// The menu view's item conversion (out, &mut vec::IntoIter<MenuItem>): what every menu builder's
/// items go through before Phoenix draws them, custom rows (sliders, checkboxes) included, which
/// to_leyline turns down. Phoenix calls a menu's builder, then hands its Vec to it as an iterator:
/// `imul rdx,[rbx+0x10],<item size>` (the end) and the next call. Every such call has to agree.
type CollectFn = unsafe extern "C" fn(*mut u8, *mut u8, usize, usize) -> *mut u8;
static COLLECT: OnceLock<GenericDetour<CollectFn>> = OnceLock::new();

fn find_collect(img: &Image, size: usize) -> Result<usize, String> {
    let mut pat = vec![0x48, 0x69, 0x53, 0x10];
    pat.extend_from_slice(&(size as u32).to_le_bytes());
    let start = img.text.0;
    let c = code(img);
    // The call after an `imul` like that
    let called = |i: usize| {
        let at = i + pat.len();
        c[i..].starts_with(&pat).then(|| (at..(at + 0x28).min(c.len() - 5)).find(|&j| c[j] == 0xe8).and_then(|j| rel_call(c, j, start))).flatten()
    };
    let mut err = String::from("the menu view's item conversion wasn't found");
    let ok = |f, site| called(site - start) == Some(f) && img.function_start(f) == Some(f);
    witnessed(img, "menus:collect2", ok, || {
        crate::scan::walk();
        let votes: Vec<(usize, usize)> = (0..c.len()).filter(|&i| c[i] == pat[0]).filter_map(|i| called(i).map(|f| (f, start + i))).collect();
        let mut fns: Vec<usize> = votes.iter().map(|v| v.0).collect();
        fns.sort_unstable();
        fns.dedup();
        match fns[..] {
            [f] if img.function_start(f) == Some(f) => Some(votes[0]),
            [_] => {
                err = "the menu view's item conversion isn't a function start".into();
                None
            }
            _ => {
                err = format!("the menu view's item conversion: {} candidates", fns.len());
                None
            }
        }
    })
    .ok_or(err)
}

/// For the build check: the menu view's conversion and Phoenix's reserve
pub fn find_views(img: &Image) -> Result<(usize, usize), String> {
    let f = find(img)?;
    let size = item_size(f).ok_or("a menu item's size wasn't found")?;
    let reserve = find_reserve(img, size).ok_or("Phoenix's Vec reserve wasn't found")?;
    Ok((find_collect(img, size)?, reserve))
}

unsafe fn install_collect(img: &Image) {
    let size = ITEM.load(Ordering::Relaxed);
    let Some(reserve) = find_reserve(img, size) else {
        log("menus: Phoenix's Vec reserve wasn't found");
        return;
    };
    RESERVE.store(reserve, Ordering::Relaxed);
    let f = match find_collect(img, size) {
        Ok(f) => f,
        Err(e) => {
            log(&format!("menus: plugins' items only show in some menus: {e}"));
            return;
        }
    };
    match crate::hook::install(&COLLECT, std::mem::transmute::<usize, CollectFn>(f), collect as CollectFn) {
        Ok(()) => log(&format!("menus: adding to menu views at {:#x} (reserve {:#x})", f - img.base, reserve - img.base)),
        Err(e) => log(&format!("menus: menu view hook: {e}")),
    }
}

unsafe extern "C" fn collect(out: *mut u8, iter: *mut u8, c: usize, d: usize) -> *mut u8 {
    let orig = COLLECT.get().unwrap();
    if !iter.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Menu, || std::panic::catch_unwind(|| add_to_iter(iter)));
    }
    orig.call(out, iter, c, d)
}

static ADDED: AtomicUsize = AtomicUsize::new(0);

/// vec::IntoIter { buf, ptr, cap, end }: plugins' items appended, the buffer grown by Phoenix
unsafe fn add_to_iter(iter: *mut u8) {
    let size = ITEM.load(Ordering::Relaxed);
    let reserve = RESERVE.load(Ordering::Relaxed);
    if size == 0 || reserve == 0 {
        return;
    }
    let (buf, ptr, cap, end): (usize, usize, usize, usize) = (rd(iter, 0), rd(iter, 8), rd(iter, 16), rd(iter, 24));
    if buf == 0 || ptr != buf || end < ptr || (end - ptr) % size != 0 {
        return;
    }
    let len = (end - ptr) / size;
    if len == 0 || len >= 200 || cap < len || !crate::frame::readable(buf, len * size) {
        return;
    }
    let more = ours(buf as *const u8, len);
    if more.is_empty() {
        return;
    }
    let extra = 1 + more.len();
    // RawVec { cap, ptr }
    let mut raw: [usize; 2] = [cap, buf];
    if cap < len + extra {
        let r = std::mem::transmute::<usize, ReserveFn>(reserve)(raw.as_mut_ptr() as *mut u8, len, extra, 8, size);
        if r != usize::MAX || raw[0] < len + extra || raw[1] == 0 {
            tree::release(&more);
            log(&format!("menus: Phoenix couldn't make room for plugins' items ({r:#x})"));
            return;
        }
    }
    let items = raw[1] as *mut u8;
    std::ptr::write_bytes(items.add(len * size), 0, size);
    *(items.add(len * size) as *mut u64) = 4; // a separator
    for (k, it) in more.iter().enumerate() {
        std::ptr::copy_nonoverlapping(it.as_ptr() as *const u8, items.add((len + 1 + k) * size), size);
    }
    *(iter as *mut usize) = raw[1];
    *(iter.add(8) as *mut usize) = raw[1];
    *(iter.add(16) as *mut usize) = raw[0];
    *(iter.add(24) as *mut usize) = raw[1] + (len + extra) * size;
    let n = ADDED.fetch_add(1, Ordering::Relaxed);
    if n < 3 || (crate::frame::probe() && n < 20) {
        log(&format!("menus: {} plugin items added to a menu of {len}", more.len()));
    }
}

// ---- making items with Phoenix's own functions ------------------------------------------------
//
// Plugins' items are made as Discord makes its own: MenuRow::new(label), the click action boxed
// into an item, with_id, the subtext setter ("Only visible to you" under Add Note) and the tone
// setter (2: red, as "Remove from Post"). Each is found through Discord's own code, so no field
// positions are written into Evi; where Evi reads Discord's items (their ids, for what was
// right-clicked) it uses positions measured at startup by making an item with marker strings.

type RowNewFn = unsafe extern "C" fn(*mut u8, *const u8, u8, u8) -> *mut u8;
type WithIdFn = unsafe extern "C" fn(*mut u8, *mut u8, *const u8, usize) -> *mut u8;
type WithSubFn = unsafe extern "C" fn(*mut u8, *mut u8, *const u8) -> *mut u8;
type ToneFn = unsafe extern "C" fn(*mut u8, *mut u8, u8) -> *mut u8;
/// Its last argument is 0 for an item that can't be chosen
type EnabledFn = unsafe extern "C" fn(*mut u8, *mut u8, u8) -> *mut u8;
type SmolNewFn = unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8;

#[derive(Clone, Copy, Debug)]
pub struct Make {
    row_new: usize,
    with_id: usize,
    with_sub: usize,
    tone: usize,
    /// None: plugins' greyed out items look like any other, and still do nothing
    enabled: Option<usize>,
    /// Where an action item keeps its row, and the row's size
    row_at: usize,
    row_size: usize,
    /// Measured: the label's, id's and subtext's places in a row
    label: usize,
    id: usize,
    sub: usize,
}

static MAKE: std::sync::OnceLock<Make> = std::sync::OnceLock::new();
const RED: u8 = 2;

fn code(img: &Image) -> &'static [u8] {
    let (start, len) = img.text;
    unsafe { std::slice::from_raw_parts(start as *const u8, len) }
}

fn rel_call(code: &[u8], at: usize, start: usize) -> Option<usize> {
    (code.get(at) == Some(&0xe8) && at + 5 <= code.len()).then(|| {
        let rel = i32::from_le_bytes([code[at + 1], code[at + 2], code[at + 3], code[at + 4]]);
        (start + at + 5).wrapping_add_signed(rel as isize)
    })
}

/// The most common vote, if it has at least `min` and twice the runner-up's
fn winner(mut votes: Vec<usize>, min: usize) -> Option<usize> {
    votes.sort_unstable();
    let mut counts: Vec<(usize, usize)> = Vec::new();
    for v in votes {
        match counts.last_mut() {
            Some(c) if c.0 == v => c.1 += 1,
            _ => counts.push((v, 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    let first = *counts.first()?;
    let second = counts.get(1).map_or(0, |c| c.1);
    (first.1 >= min && first.1 >= second * 2).then_some(first.0)
}

/// A leaf (no calls before its first ret, within 0x200 bytes)
fn is_leaf(f: usize) -> bool {
    let c = unsafe { std::slice::from_raw_parts(f as *const u8, 0x200) };
    match c.iter().position(|&b| b == 0xc3) {
        Some(r) => !c[..r].contains(&0xe8),
        None => false,
    }
}

/// One of Discord's item constructors at `c[i]`: `lea rcx,[r+<row at>]; ...; mov r8d,<row size>;
/// call memcpy; mov qword [r+8],0 (an Rc<dyn Fn> action) ... mov qword [r],2`: (row at << 16 |
/// row size, what it called shortly before).
fn constructor(c: &[u8], i: usize, start: usize) -> Option<(usize, Vec<usize>)> {
    if i < 0x80 || i + 0x40 >= c.len() || c[i] != 0x41 || c[i + 1] != 0xb8 || c[i + 6] != 0xe8 {
        return None;
    }
    let j = i + 11;
    let rex = c[j];
    if !(rex == 0x48 || rex == 0x49) || c[j + 1] != 0xc7 || c[j + 2] & 0xf8 != 0x40 || c[j + 3] != 8 || c[j + 4..j + 8] != [0, 0, 0, 0] {
        return None;
    }
    let r = c[j + 2] & 7;
    if r == 4 || r == 5 {
        return None;
    }
    // mov qword [r],2 soon after
    if !(j + 8..j + 0x20).any(|k| c[k] == rex && c[k + 1] == 0xc7 && c[k + 2] == r && c[k + 3..k + 7] == [2, 0, 0, 0]) {
        return None;
    }
    let size = u32::from_le_bytes([c[i + 2], c[i + 3], c[i + 4], c[i + 5]]) as usize;
    // lea rcx,[r+disp8] shortly before
    let l = (i.saturating_sub(0x18)..i).rev().find(|&k| c[k] == rex && c[k + 1] == 0x8d && c[k + 2] == 0x48 | r)?;
    let row_at = c[l + 3] as usize;
    let mut seen: Vec<usize> = (l.saturating_sub(0x80)..l).filter_map(|k| rel_call(c, k, start)).collect();
    seen.sort_unstable();
    seen.dedup();
    Some(((row_at << 16) | size, seen))
}

/// MenuRow::new, where an item keeps its row and the row's size: what nearly all of Discord's item
/// constructors called shortly before. Kept with one of them, which is looked at again.
fn find_row_new(img: &Image) -> Option<(usize, usize, usize)> {
    let start = img.text.0;
    let c = code(img);
    let search = || {
        crate::scan::walk();
        let made: Vec<(usize, usize, Vec<usize>)> = (0x80..c.len().saturating_sub(0x40)).filter_map(|i| constructor(c, i, start).map(|(s, called)| (i, s, called))).collect();
        let f = winner(made.iter().flat_map(|m| m.2.iter().copied()).collect(), 20)?;
        let shape = winner(made.iter().map(|m| m.1).collect(), 20)?;
        let site = made.iter().find(|m| m.1 == shape && m.2.contains(&f))?.0;
        is_leaf(f).then_some([(f - img.base) as u64, shape as u64, (start + site - img.base) as u64])
    };
    let ok = |v: &[u64]| match *v {
        [] => true,
        [f, shape, site] => {
            let (f, site) = (img.base + f as usize, (img.base + site as usize).wrapping_sub(start));
            site < c.len() && constructor(c, site, start).is_some_and(|(s, called)| s as u64 == shape && called.contains(&f)) && f >= start && f + 0x200 < start + c.len() && is_leaf(f)
        }
        _ => false,
    };
    let v = crate::scans::get(img.id, "menus:row_new1", ok, || search().into_iter().flatten().collect());
    let [f, shape, _] = v[..] else { return None };
    Some((img.base + f as usize, shape as usize >> 16, shape as usize & 0xffff))
}

/// with_id(out, &item, id.ptr, id.len): what "mark-channel-read" (17 bytes) is passed to
fn find_with_id(img: &Image) -> Option<usize> {
    let (start, _) = img.text;
    let c = code(img);
    let strs = img.find_bytes_anywhere(b"mark-channel-read");
    let mut votes = Vec::new();
    for l in img.find_leas(&strs) {
        let at = l - start;
        if let Some(k) = (at..at + 0x20).find(|&k| c[k..k + 6] == [0x41, 0xb9, 0x11, 0, 0, 0]) {
            if let Some(t) = (k + 6..k + 12).find_map(|m| rel_call(c, m, start)) {
                votes.push(t);
            }
        }
    }
    winner(votes, 1)
}

/// The subtext setter (out, &item, &SmolStr): the first setter called after Add Note's
/// "NOTE_PRIVATE_DISCLAIMER" ("Only visible to you"), after its translation
fn find_with_sub(img: &Image) -> Option<usize> {
    let (start, _) = img.text;
    let c = code(img);
    let strs = img.find_bytes_anywhere(b"NOTE_PRIVATE_DISCLAIMER");
    let mut votes = Vec::new();
    for l in img.find_leas(&strs) {
        let at = l - start;
        // the item kind switch (cmovae) and `add rcx,<subtext>`
        let setter = |t: usize| {
            t >= start && t + 0x80 < start + c.len() && {
                let body = &c[t - start..t - start + 0x80];
                body.windows(4).any(|w| w == [0x48, 0x0f, 0x43, 0xc1]) && body.windows(3).any(|w| w == [0x48, 0x81, 0xc1])
            }
        };
        if let Some(t) = (at..at + 0xa0).filter_map(|k| rel_call(c, k, start)).find(|&t| setter(t)) {
            votes.push(t);
        }
    }
    winner(votes, 1)
}

/// The tone setter (out, &item, tone): called after `mov r8b,2` all over, storing r8b into the
/// item's row (`mov [rdx+rax+..],r8b`), unlike the enabled setter (`xor r8b,1` first)
fn find_tone(img: &Image) -> Option<usize> {
    let (start, _) = img.text;
    let c = code(img);
    let called = |i: usize| {
        if !c[i..].starts_with(&[0x41, 0xb0, RED]) {
            return None;
        }
        let t = rel_call(c, i + 3, start).filter(|&t| t >= start && t + 0x60 < start + c.len())?;
        let body = &c[t - start..t - start + 0x60];
        (body.windows(4).any(|w| w == [0x44, 0x88, 0x84, 0x02]) && !body.windows(4).any(|w| w == [0x41, 0x80, 0xf0, 0x01])).then_some(t)
    };
    witnessed(img, "menus:tone1", |f, site| called(site - start) == Some(f), || {
        crate::scan::walk();
        let votes: Vec<(usize, usize)> = (0..c.len()).filter_map(|i| called(i).map(|t| (t, start + i))).collect();
        let f = winner(votes.iter().map(|v| v.0).collect(), 5)?;
        votes.into_iter().find(|v| v.0 == f)
    })
}

/// The enabled setter (out, &item, enabled): the one function that stores its argument the other way
/// round into the item's row (`xor r8b,1; mov [rdx+rax+..],r8b`)
fn find_enabled(img: &Image) -> Option<usize> {
    const FLIP: [u8; 8] = [0x41, 0x80, 0xf0, 0x01, 0x44, 0x88, 0x84, 0x02];
    let (start, _) = img.text;
    let c = code(img);
    let holds = |i: usize| c.get(i..).is_some_and(|c| c.starts_with(&FLIP)).then(|| img.function_start(start + i)).flatten();
    witnessed(img, "menus:enabled1", |f, site| holds(site - start) == Some(f), || {
        crate::scan::walk();
        let mut all = (0..c.len()).filter_map(|i| if c[i] == FLIP[0] { holds(i).map(|f| (f, start + i)) } else { None });
        all.next().filter(|_| all.next().is_none())
    })
}

/// Where an inline SmolStr holding `s` sits in `buf`
fn place_of(buf: &[u8], s: &str) -> Option<usize> {
    let mut want = vec![s.len() as u8];
    want.extend_from_slice(s.as_bytes());
    let mut hits = buf.windows(want.len()).enumerate().filter(|(_, w)| *w == &want[..]).map(|(i, _)| i);
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}

/// Makes an action item with Phoenix's functions (label, id and subtext of at most 23 bytes are
/// kept inline; longer ones point at Evi's own never-freed copies, as SmolStr's static form).
/// `check`: a tick box, ticked or not. MenuRow::new's last two arguments are (tick box, ticked), as
/// Discord's own tick box items pass them (Hide Muted Channels, Show All Channels: `mov r8b,1;
/// mov r9d,<ticked>` before the call; plain items pass 0, 0).
#[allow(clippy::too_many_arguments)]
unsafe fn make(m: &Make, size: usize, label: &str, id: &str, sub: Option<&str>, red: bool, check: Option<bool>, off: bool, rc: usize, vt: usize) -> Vec<u64> {
    let words = size / 8 + 8;
    let mut row = vec![0u64; m.row_size / 8 + 8];
    let mut lbl = [0u8; 24];
    put_smol(lbl.as_mut_ptr(), label);
    std::mem::transmute::<usize, RowNewFn>(m.row_new)(row.as_mut_ptr() as *mut u8, lbl.as_ptr(), check.is_some() as u8, check.unwrap_or(false) as u8);
    let mut a = vec![0u64; words];
    let p = a.as_mut_ptr() as *mut u8;
    *(p as *mut u64) = 2;
    *(p.add(8) as *mut u64) = 0;
    *(p.add(0x10) as *mut usize) = rc;
    *(p.add(0x18) as *mut usize) = vt;
    std::ptr::copy_nonoverlapping(row.as_ptr() as *const u8, p.add(m.row_at), m.row_size);
    let mut b = vec![0u64; words];
    std::mem::transmute::<usize, WithIdFn>(m.with_id)(b.as_mut_ptr() as *mut u8, p, id.as_ptr(), id.len());
    if let Some(sub) = sub {
        let mut st = [0u8; 24];
        put_smol(st.as_mut_ptr(), sub);
        let mut c = vec![0u64; words];
        std::mem::transmute::<usize, WithSubFn>(m.with_sub)(c.as_mut_ptr() as *mut u8, b.as_mut_ptr() as *mut u8, st.as_ptr());
        b = c;
    }
    if red {
        let mut c = vec![0u64; words];
        std::mem::transmute::<usize, ToneFn>(m.tone)(c.as_mut_ptr() as *mut u8, b.as_mut_ptr() as *mut u8, RED);
        b = c;
    }
    if let Some(enabled) = m.enabled.filter(|_| off) {
        let mut c = vec![0u64; words];
        std::mem::transmute::<usize, EnabledFn>(enabled)(c.as_mut_ptr() as *mut u8, b.as_mut_ptr() as *mut u8, 0);
        b = c;
    }
    b
}

/// Finds Phoenix's item functions and measures where they put things, by making one item
unsafe fn calibrate(img: &Image, size: usize) -> Result<Make, String> {
    let (row_new, row_at, row_size) = find_row_new(img).ok_or("MenuRow::new wasn't found")?;
    if row_at + row_size > size || row_size < 0x100 {
        return Err(format!("menu items aren't laid out as expected (row at {row_at:#x}, {row_size:#x} bytes)"));
    }
    let with_id = find_with_id(img).ok_or("with_id wasn't found")?;
    let with_sub = find_with_sub(img).ok_or("the subtext setter wasn't found")?;
    let tone = find_tone(img).ok_or("the tone setter wasn't found")?;
    // with_id makes its SmolStr with SmolStr::new, its first call. A long string comes back on the
    // heap (0x19), so the static form Evi writes for long text (0x18) is the one before it.
    let c = code(img);
    let w = with_id - img.text.0;
    let smol_new = (w..w + 0x40).find_map(|k| rel_call(c, k, img.text.0)).ok_or("SmolStr::new wasn't found")?;
    let mut heap = [0u8; 24];
    let long = "evi-calibrating-a-long-string";
    std::mem::transmute::<usize, SmolNewFn>(smol_new)(heap.as_mut_ptr(), long.as_ptr(), long.len());
    if heap[0] != 0x19 {
        return Err(format!("SmolStr isn't laid out as expected ({:#x})", heap[0]));
    }
    let mut m = Make { row_new, with_id, with_sub, tone, enabled: find_enabled(img), row_at, row_size, label: 0, id: 0, sub: 0 };
    let plain = make(&m, size, "evi-calib-l", "evi-calib-i", Some("evi-calib-s"), false, None, false, 0, 0);
    let red = make(&m, size, "evi-calib-l", "evi-calib-i", Some("evi-calib-s"), true, None, false, 0, 0);
    let ticked = make(&m, size, "evi-calib-l", "evi-calib-i", Some("evi-calib-s"), false, Some(true), false, 0, 0);
    let off = make(&m, size, "evi-calib-l", "evi-calib-i", Some("evi-calib-s"), false, None, true, 0, 0);
    let row = |v: &Vec<u64>| std::slice::from_raw_parts((v.as_ptr() as *const u8).add(row_at), row_size).to_vec();
    let (pr, rr) = (row(&plain), row(&red));
    m.label = place_of(&pr, "evi-calib-l").ok_or("the label's place wasn't measured")?;
    m.id = place_of(&pr, "evi-calib-i").ok_or("the id's place wasn't measured")?;
    m.sub = place_of(&pr, "evi-calib-s").ok_or("the subtext's place wasn't measured")?;
    let diff: Vec<usize> = (0..row_size).filter(|&k| pr[k] != rr[k]).collect();
    if diff.len() != 1 || rr[diff[0]] != RED {
        return Err(format!("the tone setter changed {} bytes", diff.len()));
    }
    // Tick boxes: a ticked item differs from a plain one in two bytes side by side, both 1 (the tick
    // box and its tick). Otherwise plugins get plain items (`has("checks")` is false)
    let tr = row(&ticked);
    let tdiff: Vec<usize> = (0..row_size).filter(|&k| pr[k] != tr[k]).collect();
    let checks = tdiff.len() == 2 && tdiff[1] == tdiff[0] + 1 && tdiff.iter().all(|&k| tr[k] == 1 && pr[k] == 0);
    crate::host::able("checks", checks);
    if !checks {
        log(&format!("menus: tick boxes off: a ticked item changed {} bytes", tdiff.len()));
    }
    // Greyed out: one byte, 1
    let or = row(&off);
    let odiff: Vec<usize> = (0..row_size).filter(|&k| pr[k] != or[k]).collect();
    if !matches!(odiff[..], [k] if or[k] == 1 && pr[k] == 0) {
        m.enabled = None;
        log(&format!("menus: greyed out items off: one changed {} bytes", odiff.len()));
    }
    Ok(m)
}

/// For the build check (which maps Phoenix without running it): Phoenix's item functions, found;
/// what they put where is measured in Phoenix, at startup
pub fn find_make(img: &Image) -> Result<[usize; 4], String> {
    let (row_new, _, _) = find_row_new(img).ok_or("MenuRow::new wasn't found")?;
    let with_id = find_with_id(img).ok_or("with_id wasn't found")?;
    let with_sub = find_with_sub(img).ok_or("the subtext setter wasn't found")?;
    let tone = find_tone(img).ok_or("the tone setter wasn't found")?;
    Ok([row_new, with_id, with_sub, tone])
}

/// For the build check: what greys an item out
pub fn find_off(img: &Image) -> Result<usize, String> {
    find_enabled(img).ok_or("the enabled setter wasn't found".into())
}

/// Evi's items by number: (plugin, item id, target line); a click names its number
static ENTRIES: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
const MAX_ENTRIES: usize = 256;

/// An Rc<dyn Fn> box that never frees: (strong, weak, its entry's number).
/// `AtomicUsize` provides interior mutability so the static lives in writable `.data`
/// without `static mut`.
#[repr(C)]
struct RcBox {
    strong: AtomicUsize,
    weak: AtomicUsize,
    n: usize,
}

const fn make_boxes() -> [RcBox; MAX_ENTRIES] {
    let mut out = [const {
        RcBox {
            strong: AtomicUsize::new(1 << 40),
            weak: AtomicUsize::new(1 << 40),
            n: 0,
        }
    }; MAX_ENTRIES];
    let mut i = 0;
    while i < MAX_ENTRIES {
        out[i].n = i;
        i += 1;
    }
    out
}

static BOXES: [RcBox; MAX_ENTRIES] = make_boxes();

unsafe extern "C" fn drop_noop(_: *mut u8) {}

/// The closure's call: (its data, and Phoenix's context, window and app, unused)
unsafe extern "C" fn clicked(data: *const usize, _: usize, _: usize, _: usize) {
    let _ = std::panic::catch_unwind(|| {
        if data.is_null() {
            return;
        }
        let revision = crate::discord::revision();
        if revision % 2 != 0 {
            return;
        }
        let Some(account) = crate::discord::confirmed() else {
            return;
        };
        if crate::discord::revision() != revision {
            return;
        }
        let n = *data;
        let Some((plugin, item, target)) = ENTRIES.lock().ok().and_then(|g| g.get(n).cloned()) else {
            return;
        };
        // Off Phoenix's UI thread: the plugin may take its time
        let _ = std::thread::Builder::new().name("Phoenix menu".into()).spawn(move || {
            if crate::discord::confirmed() == Some(account) && crate::discord::revision() == revision {
                crate::plugins::menu_pressed(&plugin, &item, &target);
            }
        });
    });
}

static VT: OnceLock<DynVt> = OnceLock::new();

fn vt() -> usize {
    let v = VT.get_or_init(|| DynVt([drop_noop as *const () as usize, 8, 8, clicked as *const () as usize, clicked as *const () as usize, clicked as *const () as usize]));
    v as *const DynVt as usize
}

/// Labels as SmolStr's static form point at these (kept for good; a few per plugin)
static LABELS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Writes a SmolStr: inline up to 23 bytes, native on verified builds, else static
unsafe fn put_smol(p: *mut u8, s: &str) {
    let native = MAKE.get().is_some_and(|m| tree::ready(m, ITEM.load(Ordering::Relaxed)));
    if !gpui_abi::write_smol(p, s, native, |s| {
        Some(gpui_abi::intern_capped(&LABELS, 512, s, true).unwrap_or("…"))
    }) {
        let _ = gpui_abi::write_smol(p, "…", false, |_| None);
    }
}

/// The ids Discord gave the menu's items, in order
unsafe fn ids_of(items: *const u8, len: usize, size: usize) -> Vec<(String, *const u8)> {
    let Some(m) = MAKE.get() else { return Vec::new() };
    (0..len)
        .filter_map(|i| {
            let it = items.add(i * size);
            let row = match rd::<u64>(it, 0) {
                2 => it.add(m.row_at),
                0 | 1 => it.add(m.row_at + 0x10), // a submenu's item: a second handler first
                _ => return None,
            };
            smol(row.add(m.id)).filter(|s| !s.is_empty()).map(|s| (s, it))
        })
        .collect()
}

/// Who wrote a message, when Evi has seen it (never waits)
fn author(message: &str) -> Option<String> {
    crate::discord::people::header_author(message.parse().ok()?).map(|id| id.to_string())
}

/// What the menu is about, from its items' ids and what their actions hold
unsafe fn target(items: *const u8, len: usize, size: usize) -> evi_plugin::MenuTarget {
    use evi_plugin::{MenuKind, MenuTarget};
    if let Some(target) = crate::native_ui::targets::identify(items, len, size) {
        return target;
    }
    let ids = ids_of(items, len, size);
    let has = |id: &str| ids.iter().any(|(i, _)| i == id);
    // With developer mode, "Copy ... ID" items carry their id
    let dev: Vec<String> = ids.iter().filter_map(|(i, _)| i.strip_prefix("devmode-copy-id-")).filter(|v| crate::discord::id(v).is_some()).map(String::from).collect();
    let mut t = MenuTarget::default();
    if native::available() && (has("upload-file") || has("upload-text") || has("record-voice-message") || has("use-apps")) {
        // Phoenix chat/pane_attach_menu.rs:214-299. Only attach to the
        // composer the user actually opened in a known conversation.
        t.kind=MenuKind::Attach;
        t.channel=crate::pages::here().map(|v|v.0);
        t.guild=t.channel.as_deref().and_then(crate::discord::guild_of).filter(|g|g!="0");
    } else if has("copy-text") || has("reply") || has("quick-0") {
        t.kind = MenuKind::Message;
        // On this build disagreement or a missing current channel is final.
        // Older menus need an unambiguous pair matching the active channel.
        if !crate::native_ui::targets::available() {
            if let Some(channel) = crate::pages::here().and_then(|(id,_)|crate::discord::id(&id)) {
                let mut candidates=ids.iter().filter(|(_,it)|rd::<u64>(*it,0)==2).filter_map(|(_,it)|{
                    let f=snowflakes(*it);
                    match f[..] { [c,m] if c==channel && m!=c => Some(m), _=>None }
                });
                if let Some(msg)=candidates.next().filter(|m|candidates.all(|v|v==*m)) {
                    t.channel=Some(channel.to_string());
                    t.message=Some(msg.to_string());
                    t.guild=crate::discord::known_guild(channel).map(|id|id.to_string());
                }
            }
        }
    } else if has("user-profile") || has("close-dm") {
        t.kind = MenuKind::User;
        t.user = dev.first().cloned();
        if has("close-dm") {
            t.channel = dev.get(1).cloned();
        }
        if t.user.is_none() {
            // Without developer mode: the profile item opens the user's profile, so its action
            // holds their id (the first snowflake in it that isn't a channel or a server)
            let profile = ids.iter().find(|(i, _)| i == "user-profile").map(|(_, it)| *it);
            let found: Vec<u64> = profile.map(|it| deep_snowflakes(it)).unwrap_or_default();
            t.user = found.iter().map(|v| v.to_string()).find(|v| crate::discord::guild_of(v).is_none() && !crate::discord::is_guild(v));
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                log(&format!("menus: a user menu without developer mode: user {:?} from its profile item ({} snowflakes there)", t.user, found.len()));
            }
        }
        if has("close-dm") && t.channel.is_none() {
            t.channel = t.user.as_deref().and_then(|s| s.parse().ok()).and_then(crate::discord::unique_dm).map(|id| id.to_string());
        }
    } else {
        // Channel and server menus: often no item ids; their actions hold the channel or the server,
        // told apart by what Discord sent (READY and channel events, discord.rs)
        let mut seen: Vec<u64> = Vec::new();
        for i in 0..len {
            for v in deep_snowflakes(items.add(i * size)) {
                if !seen.contains(&v) {
                    seen.push(v);
                }
            }
        }
        let ids: Vec<String> = seen.iter().map(|v| v.to_string()).chain(dev).collect();
        if let Some(c) = ids.iter().find(|i| crate::discord::guild_of(i).is_some()) {
            t.kind = MenuKind::Channel;
            t.guild = crate::discord::guild_of(c).filter(|g| g != "0");
            t.channel = Some(c.clone());
        } else if let Some(g) = ids.iter().find(|i| crate::discord::is_guild(i)) {
            t.kind = MenuKind::Guild;
            t.guild = Some(g.clone());
        }
    }
    t
}

/// Snowflakes an action's closure holds, inline or one pointer away (an Arc'd channel, say)
unsafe fn deep_snowflakes(item: *const u8) -> Vec<u64> {
    let tag: u64 = rd(item, 0);
    if tag != 2 || rd::<u64>(item, 8) != 0 {
        return Vec::new();
    }
    let (rc, vt): (usize, usize) = (rd(item, 0x10), rd(item, 0x18));
    if !crate::frame::readable(rc, 0x10) || !crate::frame::readable(vt, 0x10) {
        return Vec::new();
    }
    let size = (rd::<usize>(vt as *const u8, 8)).min(0x200);
    let data = rc + 16;
    if size == 0 || !crate::frame::readable(data, size) {
        return Vec::new();
    }
    let flake = |v: u64| (1u64 << 50..1u64 << 62).contains(&v);
    let mut out = Vec::new();
    for k in 0..size / 8 {
        let v: u64 = rd(data as *const u8, k * 8);
        if flake(v) {
            out.push(v);
        } else if v % 8 == 0 && crate::frame::readable(v as usize, 0x80) {
            out.extend((0..0x10).map(|j| rd::<u64>(v as *const u8, j * 8)).filter(|w| flake(*w)));
        }
    }
    out
}

/// The plugins' items for this menu, as Phoenix makes action items, with Evi's label, id and action
unsafe fn ours(items: *const u8, len: usize) -> Vec<Vec<u64>> {
    let size = ITEM.load(Ordering::Relaxed);
    let Some(m) = MAKE.get() else { return Vec::new() };
    if size == 0 {
        return Vec::new();
    }
    if ids_of(items, len, size).iter().any(|(id, _)| id.starts_with("evi:")) {
        return Vec::new();
    }
    let mut t = target(items, len, size);
    t.user = t.user.or_else(|| author(t.message.as_deref()?));
    let line = t.line();
    let wanted = crate::plugins::menu_items(&line);
    if wanted.is_empty() {
        return Vec::new();
    }
    if tree::ready(m,size) {
        let mut places: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        return wanted
            .into_iter()
            .filter_map(|(plugin, entry)| {
                let place = places.entry(plugin.clone()).or_default();
                let n = std::mem::replace(place, *place + 1);
                tree::build(m, plugin, n, entry, line.clone())
            })
            .collect();
    }
    let mut g = ENTRIES.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for (plugin, item) in wanted {
        if !item.children.is_empty(){continue;}
        let key = (plugin.clone(), item.id.clone(), line.clone());
        let n = match g.iter().position(|e| *e == key) {
            Some(n) => n,
            None => {
                if g.len() >= MAX_ENTRIES {
                    // Never retarget a callback Phoenix might still own.
                    continue;
                }
                g.push(key);
                g.len() - 1
            }
        };
        let rc = &BOXES[n] as *const RcBox as usize;
        // An action (Rc<dyn Fn> in Evi's never-freed box), made as Discord makes its own
        out.push(make(m, size, &item.label, &format!("evi:{n}"), item.subtext.as_deref(), item.danger, item.checked.filter(|_| crate::host::has("checks")), item.disabled, rc, vt()));
    }
    out
}

unsafe fn describe(items: *const u8, len: usize) {
    let Some(m) = MAKE.get() else { return };
    let size = ITEM.load(Ordering::Relaxed);
    let mut parts = Vec::new();
    for i in 0..len {
        let it = items.add(i * size);
        let tag: u64 = rd(it, 0);
        let part = match tag {
            2 => {
                let id = smol(it.add(m.row_at + m.id)).unwrap_or_default();
                let label = smol(it.add(m.row_at + m.label)).unwrap_or_default();
                let ids = snowflakes(it);
                format!("{}[{label}]{}", if id.is_empty() { "-" } else { &id }, if ids.is_empty() { String::new() } else { format!("{ids:?}") })
            }
            0 | 1 => format!("{}+", smol(it.add(m.row_at + 0x10 + m.id)).unwrap_or_else(|| "-".into())),
            4 => "|".into(),
            5 => format!("header[{}]", smol(it.add(8)).map_or(0, |h| h.chars().count())),
            6 => "custom".into(),
            t => format!("?{t}"),
        };
        parts.push(part);
    }
    let line = parts.join(" ");
    let Ok(mut g) = LAST.lock() else { return };
    if g.0 == line || g.1 >= 60 {
        return;
    }
    g.0 = line.clone();
    g.1 += 1;
    let here = crate::pages::here().map(|h| h.0).unwrap_or_default();
    let t = target(items, len, ITEM.load(Ordering::Relaxed)).line().replace(evi_plugin::LABEL_SEP, "/");
    log(&format!("menus: a menu of {len} (open channel {here}, target {t}): {line}"));
}
