//! Drawing inside Phoenix's own frame (re/drawing/FINDINGS.md).
//!
//! GPUI (Phoenix's UI library) builds each frame's scene on the UI thread: layout, prepaint and
//! paint (`Window::draw_roots`), then its debug overlay (`DebugFrameOverlay::paint`, which inserts
//! quads like any element), then the sort (`Scene::finish`), then the diff that decides which parts
//! of the window to redraw. Evi hooks the overlay: what it adds there is part of the frame, in the
//! same Present, sorted and diffed with everything else. (The red bar used to be added in
//! `Scene::batches`, after the diff, so it only updated where something else changed.)
//!
//! Message rows plugins tint (tint.rs) carry a code: the tint's colour is a code colour (alpha
//! 0x13, each channel 4k+2) saying which message it is. Here each one becomes the real tint
//! (status-danger at 8%) with its red bar, and the code moves into the low bits of its colour's
//! floats (invisible), so rows GPUI replays from its view cache keep it. Each frame Evi so knows
//! where every tinted message is, exactly, in the frame being drawn.
//!
//! Everything is found by what it is, in every build: draw_roots by the a11y log line it uses most,
//! `Window::draw` as its only caller, `Scene::finish` and the overlay by their source files' panic
//! locations (`discord_scene_sort.rs`, `debug_overlay.rs`) among the calls `Window::draw` makes (the
//! overlay between draw_roots and the sort), and the quad insert as what the overlay calls twice
//! that copies 0xa0 bytes and tags them 3 (Quad).
//!
//! On Linux the overlay is compiled into `Window::draw`, which has no call of its own to hook. The
//! place right after it is the call of `Scene::finish`, so that one is hooked, and `Window::draw` around
//! it to know which window is drawn. Where a window keeps its size and scale is read from the overlay's
//! first steps in `Window::draw`: it takes the three out one after another.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

#[cfg(windows)]
use retour::GenericDetour;

use crate::log;
use crate::scan::Image;

// GPUI's Quad (repr(C), 0xa0 bytes), as the overlay builds it
const QUAD: usize = 0xa0;
const ORDER: usize = 0x00;
const BORDER_STYLE: usize = 0x04;
const BOUNDS: usize = 0x08;
const MASK: usize = 0x18;
const BG_TAG: usize = 0x28;
const SOLID: usize = 0x30;
const BORDER_COLOR: usize = 0x70;
const RADII: usize = 0x80;
const BORDER_WIDTHS: usize = 0x90;

/// A tinted row's code colour alpha, and the tint's own (tint.rs: 0x14 of 0xff)
pub const CODE_A: u8 = 0x13;
const TINT_A: u8 = 0x14;
/// In the low bits of a kept tint's alpha
const KEPT_MAGIC: u32 = 0xa5;
const CODES: usize = 1 << 18;

#[cfg(windows)]
type OverlayFn = unsafe extern "C" fn(*mut u8, *mut u8, f32, f32, f32);
/// Window::draw(self, cx), and what it gives back
#[cfg(target_os = "linux")]
type DrawFn = unsafe extern "C" fn(*mut u8, *mut u8) -> usize;
type InsertFn = unsafe extern "C" fn(*mut u8, *const u8);
type FinishFn = unsafe extern "C" fn(*mut u8) -> usize;

#[cfg(windows)]
static OVERLAY: OnceLock<GenericDetour<OverlayFn>> = OnceLock::new();
#[cfg(windows)]
static FINISH: OnceLock<GenericDetour<FinishFn>> = OnceLock::new();
#[cfg(target_os = "linux")]
static DRAW: OnceLock<DrawFn> = OnceLock::new();
#[cfg(target_os = "linux")]
static FINISH: OnceLock<FinishFn> = OnceLock::new();
/// Where a window has its size (width, height; f32 each) and its scale
#[cfg(target_os = "linux")]
static SIZE_AT: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
/// The window being drawn (0: none; only Phoenix's UI thread draws)
#[cfg(target_os = "linux")]
static WINDOW: AtomicUsize = AtomicUsize::new(0);
static INSERT: AtomicUsize = AtomicUsize::new(0);
/// Where the scene keeps its quads (Vec: cap, ptr, len), plus 1, once learned
static QUADS_AT: AtomicUsize = AtomicUsize::new(0);
static OFF: AtomicBool = AtomicBool::new(false);
static ON: AtomicBool = AtomicBool::new(false);
static FRAME: AtomicU64 = AtomicU64::new(0);

/// Message id for each code (0 = free)
static IDS: [AtomicU64; CODES] = [const { AtomicU64::new(0) }; CODES];

/// Whether drawing in Phoenix's frame works (tint.rs then gives rows codes)
pub fn on() -> bool {
    ON.load(Ordering::Relaxed) && !OFF.load(Ordering::Relaxed)
}

/// Evi hears of each frame once it's complete, before it's sorted
#[cfg(windows)]
pub fn hooked() -> bool {
    OVERLAY.get().is_some()
}

/// Probe mode (a file named `probe` next to evi_core.dll): a test square, a dot on each tinted
/// row, and a log of each step, to check all this live
pub fn probe() -> bool {
    static P: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *P.get_or_init(|| crate::own_dir().is_some_and(|d| d.join("probe").exists()))
}

/// The code for a message (stable for as long as Phoenix runs); None when the table is full
pub fn code_for(id: u64) -> Option<u32> {
    if id == 0 {
        return None;
    }
    let h = ((id ^ (id >> 23)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 46) as usize;
    for k in 0..64 {
        let i = (h + k) & (CODES - 1);
        match IDS[i].compare_exchange(0, id, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(i as u32),
            Err(v) if v == id => return Some(i as u32),
            Err(_) => {}
        }
    }
    None
}

/// The code colour (RRGGBBAA) for a code
pub fn code_colour(code: u32) -> u32 {
    let c = |shift: u32| ((code >> shift) & 63) * 4 + 2;
    (c(12) << 24) | (c(6) << 16) | (c(0) << 8) | CODE_A as u32
}

fn id_of(code: u32) -> u64 {
    IDS.get(code as usize).map_or(0, |v| v.load(Ordering::Relaxed))
}

// ---- finding -------------------------------------------------------------------------------------

/// Calls a function makes to others of Phoenix's, in order: (call site, target)
#[cfg(target_os = "linux")]
pub(crate) fn calls_in(img: &Image, f: usize) -> Vec<(usize, usize)> {
    let Some((s, e)) = img.function_bounds(f) else { return Vec::new() };
    (s..e).filter_map(|a| Some((a, img.goes_to(a)?))).filter(|c| img.function_start(c.1) == Some(c.1)).collect()
}

/// Direct calls a function makes, in order: (call site, target)
#[cfg(windows)]
pub(crate) fn calls_in(img: &Image, f: usize) -> Vec<(usize, usize)> {
    let Some((s, e)) = img.function_bounds(f) else { return Vec::new() };
    let (ts, tn) = img.text;
    let mut out = Vec::new();
    let mut a = s;
    while a + 5 <= e {
        if unsafe { *(a as *const u8) } == 0xe8 {
            let t = img.rel32_target(a + 1);
            if t >= ts && t < ts + tn && img.function_start(t) == Some(t) {
                out.push((a, t));
                a += 5;
                continue;
            }
        }
        a += 1;
    }
    out
}

/// Functions that use a string (one entry per use): loading it, a table of Rust format pieces
/// (`&[&str]`) with it, or a packed format template ending with it
pub(crate) fn string_users(img: &Image, s: &[u8]) -> Vec<usize> {
    let Some(at) = img.find_rdata(s) else { return Vec::new() };
    let mut targets = vec![at];
    for q in img.find_qwords(at as u64) {
        // A piece is (ptr, len): the len after it must be the string's
        if unsafe { std::ptr::read_unaligned((q + 8) as *const usize) } != s.len() {
            continue;
        }
        targets.extend((0..=12).map(|k| q - 16 * k));
    }
    // Newer rustc's packed format templates: pieces inline, each after its length, so the load
    // points a little before the string (2.0.101652: 1, 25, 49 and 73 bytes)
    targets.extend((1..=0x60).map(|k| at - k));
    img.find_leas(&targets).into_iter().filter_map(|l| img.function_start(l)).collect()
}

/// Functions that load a panic location in a source file
fn panic_users(img: &Image, file: &[u8]) -> Vec<usize> {
    let locs: Vec<usize> = img.panic_locations(file).into_iter().map(|l| l.0).collect();
    if locs.is_empty() {
        return Vec::new();
    }
    let mut v: Vec<usize> = img.find_leas(&locs).into_iter().filter_map(|l| img.function_start(l)).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// `[base+disp]` in the instruction at `code`, `op` being movss's: 0x10 loads one, 0x11 stores one.
/// (the base register, disp, the instruction's length)
#[cfg(target_os = "linux")]
fn movss(code: &[u8], op: u8) -> Option<(u8, usize, usize)> {
    let rex = (*code.get(1)?).wrapping_sub(0x40) < 16;
    let high = if rex { (code[1] & 1) << 3 } else { 0 };
    let c = code.get(1 + rex as usize..)?;
    if code[0] != 0xf3 || *c.first()? != 0x0f || *c.get(1)? != op {
        return None;
    }
    let m = *c.get(2)?;
    let sib = (m & 7 == 4) as usize;
    let d = c.get(3 + sib..)?;
    let (disp, n) = match m >> 6 {
        1 => (*d.first()? as i8 as usize, 1),
        2 => (u32::from_le_bytes(d.get(..4)?.try_into().ok()?) as usize, 4),
        _ => return None,
    };
    Some((m & 7 | high, disp, 1 + rex as usize + 3 + sib + n))
}

/// Where a window has its size and its scale, from Window::draw's code: the overlay's first steps put
/// the width, the height (right after it) and the scale on the stack, one after another
#[cfg(target_os = "linux")]
fn sizes(code: &[u8]) -> Result<[usize; 2], String> {
    const RSP: u8 = 4;
    let mut found = Vec::new();
    for i in 0..code.len() {
        let mut at = i;
        let mut next = || {
            let (base, field, n) = movss(code.get(at..)?, 0x10)?;
            let (stack, _, m) = movss(code.get(at + n..)?, 0x11)?;
            at += n + m;
            (stack == RSP && base != RSP).then_some((base, field))
        };
        let (Some(w), Some(h), Some(scale)) = (next(), next(), next()) else { continue };
        if w.0 == h.0 && w.0 == scale.0 && h.1 == w.1 + 4 && scale.1 != h.1 + 4 {
            found.push([w.1, scale.1]);
        }
    }
    found.dedup();
    match found[..] {
        [one] if one.iter().all(|&o| o < WINDOW_MOST) => Ok(one),
        _ => Err(format!("where GPUI's window has its size: {} candidates", found.len())),
    }
}

/// More than a GPUI window's size: its scene is inside it
#[cfg(target_os = "linux")]
const WINDOW_MOST: usize = 0x10000;

/// [Window::draw, Scene::finish]
#[cfg(target_os = "linux")]
fn search(img: &Image) -> Result<Vec<usize>, String> {
    let sorts = panic_users(img, b"/src/discord_scene_sort.rs");
    let mut found = Vec::new();
    for draw in panic_users(img, b"/src/debug_overlay.rs") {
        let mut finish: Vec<usize> = calls_in(img, draw).into_iter().map(|c| c.1).filter(|f| sorts.contains(f)).collect();
        finish.dedup();
        found.extend(finish.into_iter().map(|f| [draw, f]));
    }
    match found[..] {
        [one] => Ok(one.to_vec()),
        _ => Err(format!("GPUI's Window::draw and Scene::finish: {} candidates", found.len())),
    }
}

#[cfg(target_os = "linux")]
pub fn find(img: &Image) -> Result<[usize; 2], String> {
    let mut err = "GPUI's frame wasn't found".to_string();
    let found = img.memo_found("frame:linux1", |f| img.function_start(f) == Some(f), || search(img).unwrap_or_else(|e| {
        err = e;
        Vec::new()
    }));
    <[usize; 2]>::try_from(found).map_err(|_| err)
}

/// `Window::refresh`, where a window has its invalidator, and where that has its borrow flag: the one
/// function that looks whether the window is drawing, and if not marks it to draw and goes on in
/// the invalidator's own
#[cfg(target_os = "linux")]
pub fn find_refresh(img: &Image) -> Result<[usize; 3], String> {
    let at = img.find_text_hex("48 89 f8 48 8b bf ?? ?? 00 00 48 b9 ff ff ff ff ff ff ff 7f 48 39 4f ?? 73 ?? 0f b6 4f ?? 80 c1 fd 80 f9 fd 77 ?? c6 80 ?? ?? 00 00 01 be 01 00 00 00 e9");
    let [f] = at[..] else { return Err(format!("GPUI's Window::refresh: {} candidates", at.len())) };
    if img.function_start(f) != Some(f) {
        return Err("GPUI's Window::refresh isn't a function's start".into());
    }
    let code = unsafe { img.bytes_at(f, 24) }.ok_or("GPUI's Window::refresh isn't in the program")?;
    Ok([f, u16::from_le_bytes([code[6], code[7]]) as usize, code[23] as usize])
}

/// Where a window has its size and its scale
#[cfg(target_os = "linux")]
pub fn find_sizes(img: &Image, draw: usize) -> Result<[usize; 2], String> {
    let (s, e) = img.function_bounds(draw).ok_or("GPUI's Window::draw has no end")?;
    sizes(unsafe { img.bytes_at(s, e - s) }.ok_or("GPUI's Window::draw isn't in the program")?)
}

#[cfg(target_os = "linux")]
pub unsafe fn install(img: &Image) -> Result<(), String> {
    let [draw, finish] = find(img)?;
    let [size, scale] = find_sizes(img, draw)?;
    SIZE_AT[0].store(size, Ordering::Relaxed);
    SIZE_AT[1].store(scale, Ordering::Relaxed);
    match find_refresh(img) {
        Ok(r) => REFRESH.iter().zip(r).for_each(|(a, v)| a.store(v, Ordering::Relaxed)),
        // (a view that didn't change keeps its old colours until it does)
        Err(e) => log(&format!("frame: Phoenix can't be asked to draw again: {e}")),
    }
    crate::hook::install(&FINISH, img, finish, finish_hook as FinishFn)?;
    // (without this one the other finds no window, and does nothing)
    crate::hook::install(&DRAW, img, draw, draw_hook as DrawFn)?;
    ON.store(true, Ordering::Relaxed);
    log(&format!(
        "frame: drawing in GPUI's frame (draw {:#x}, finish {:#x}; a window's size at +{size:#x}, scale at +{scale:#x}){}",
        draw - img.base,
        finish - img.base,
        if probe() { "; probe on" } else { "" }
    ));
    Ok(())
}

#[cfg(windows)]
fn search(img: &Image) -> Result<[usize; 4], String> {
    let users = string_users(img, b"Sending a11y tree update: ");
    let roots = {
        let mut best = (0, 0);
        for &f in &users {
            let n = users.iter().filter(|&&g| g == f).count();
            if n > best.1 {
                best = (f, n);
            }
        }
        best.0
    };
    if roots == 0 {
        return Err("GPUI's draw_roots wasn't found".into());
    }
    let mut draws: Vec<usize> = img.find_calls(roots).into_iter().filter_map(|c| img.function_start(c)).collect();
    draws.dedup();
    let [draw] = draws[..] else { return Err(format!("GPUI's Window::draw: {} candidates", draws.len())) };
    let calls = calls_in(img, draw);
    let sorts = panic_users(img, b"/src\\discord_scene_sort.rs");
    let finish: Vec<&(usize, usize)> = calls.iter().filter(|c| sorts.contains(&c.1)).collect();
    let (&[&(finish_site, finish)], Some(&(roots_site, _))) = (&finish[..], calls.iter().find(|c| c.1 == roots)) else {
        return Err(format!("GPUI's Scene::finish: {} candidates", finish.len()));
    };
    let overlays = panic_users(img, b"/src\\debug_overlay.rs");
    let mut overlay: Vec<usize> = calls.iter().filter(|c| c.0 > roots_site && c.0 < finish_site && overlays.contains(&c.1)).map(|c| c.1).collect();
    overlay.dedup();
    let [overlay] = overlay[..] else { return Err(format!("GPUI's debug overlay: {} candidates", overlay.len())) };
    // The quad insert: called twice by the overlay; copies 0xa0 bytes and tags them 3 near its start
    let oc = calls_in(img, overlay);
    let mut quad: Vec<usize> = oc
        .iter()
        .map(|c| c.1)
        .filter(|&t| oc.iter().filter(|c| c.1 == t).count() == 2)
        .filter(|&t| {
            let head = unsafe { std::slice::from_raw_parts(t as *const u8, 0x60) };
            let copies = head.windows(6).any(|w| w == [0x41, 0xb8, 0xa0, 0, 0, 0]);
            let tags = head.windows(11).any(|w| w[..3] == [0x48, 0xc7, 0x85] && w[7..] == [3, 0, 0, 0]);
            copies && tags
        })
        .collect();
    quad.sort_unstable();
    quad.dedup();
    // Since 2.0.101989 the overlay inserts through one function for every kind of primitive: no
    // quad insert then (Evi adds nothing to the frame, but still reads it: `draw` stands for none)
    let quad = match quad[..] {
        [q] => q,
        _ => draw,
    };
    Ok([draw, overlay, finish, quad])
}

#[cfg(windows)]
pub fn find(img: &Image) -> Result<[usize; 4], String> {
    let mut err = String::new();
    // (an empty answer isn't kept: 2.0.101989's was, from before GPUI's sources moved)
    let found = img.memo_found(
        "frame:3",
        |f| img.function_start(f) == Some(f),
        || match search(img) {
            Ok(v) => v.to_vec(),
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    match found[..] {
        [a, b, c, d] => Ok([a, b, c, d]),
        _ if !err.is_empty() => Err(err),
        _ => Err("GPUI's frame wasn't found".into()),
    }
}

#[cfg(windows)]
pub unsafe fn install(img: &Image) -> Result<(), String> {
    let [draw, overlay, finish, quad] = find(img)?;
    INSERT.store(if quad == draw { 0 } else { quad }, Ordering::Relaxed);
    crate::hook::install(&OVERLAY, std::mem::transmute::<usize, OverlayFn>(overlay), overlay_hook as OverlayFn)?;
    if probe() {
        let _ = crate::hook::install(&FINISH, std::mem::transmute::<usize, FinishFn>(finish), finish_hook as FinishFn);
    }
    ON.store(true, Ordering::Relaxed);
    log(&format!(
        "frame: drawing in GPUI's frame (draw {:#x}, overlay {:#x}, finish {:#x}, quad insert {:#x}){}",
        draw - img.base,
        overlay - img.base,
        finish - img.base,
        quad - img.base,
        if probe() { "; probe on" } else { "" }
    ));
    Ok(())
}

// ---- each frame ----------------------------------------------------------------------------------

unsafe fn rd<T: Copy>(p: *const u8, o: usize) -> T {
    std::ptr::read_unaligned(p.add(o) as *const T)
}
unsafe fn wr<T>(p: *mut u8, o: usize, v: T) {
    std::ptr::write_unaligned(p.add(o) as *mut T, v)
}

/// The scene's quads: (ptr, len)
unsafe fn quads(scene: *const u8) -> Option<(*mut u8, usize)> {
    let at = QUADS_AT.load(Ordering::Relaxed);
    if at == 0 {
        return None;
    }
    let (cap, ptr, len): (usize, usize, usize) = (rd(scene, at - 1), rd(scene, at - 1 + 8), rd(scene, at - 1 + 16));
    (ptr >= 0x10000 && ptr % 8 == 0 && len <= cap && cap <= 1 << 22).then_some((ptr as *mut u8, len))
}

#[cfg(target_os = "linux")]
pub(crate) use crate::sys::readable;

/// Whether these `n` bytes can be read
#[cfg(windows)]
pub(crate) fn readable(p: usize, n: usize) -> bool {
    use windows::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS};
    if p < 0x10000 || p.checked_add(n).is_none_or(|e| e > 0x7fff_ffff_ffff) {
        return false;
    }
    let mut at = p;
    while at < p + n {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        if unsafe { VirtualQuery(Some(at as *const std::ffi::c_void), &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
            return false;
        }
        let prot = mbi.Protect.0;
        if mbi.State != MEM_COMMIT || prot == 0 || prot & (PAGE_NOACCESS.0 | PAGE_GUARD.0) != 0 {
            return false;
        }
        let end = mbi.BaseAddress as usize + mbi.RegionSize;
        if end <= at {
            return false;
        }
        at = end;
    }
    true
}

/// Where the scene keeps its quads: the Vec whose first quads include the window's background
/// (the whole viewport), each a plausible quad
/// (+0x6c0 first, 2.0.101652; every candidate's memory checked before it's read: a value that
/// only looked like a pointer crashed Phoenix on 2026-12-17)
unsafe fn learn(scene: *const u8, w: f32, h: f32) -> Option<usize> {
    let mut hits = Vec::new();
    for o in std::iter::once(0x6c0).chain((0..0x1000).step_by(8).filter(|&o| o != 0x6c0)) {
        let (cap, ptr, len): (usize, usize, usize) = (rd(scene, o), rd(scene, o + 8), rd(scene, o + 16));
        if ptr == 0 || ptr % 8 != 0 || len == 0 || len > cap || cap > 1 << 22 || !readable(ptr, len.min(32) * QUAD) {
            continue;
        }
        let q = |i: usize| (ptr + i * QUAD) as *const u8;
        let plausible = (0..len.min(32)).all(|i| {
            let tag: u32 = rd(q(i), BG_TAG);
            tag <= 2 && (0..4).all(|k| (0.0..=1.0).contains(&rd::<f32>(q(i), SOLID + 4 * k)))
        });
        let background = (0..len.min(4)).any(|i| {
            let b: [f32; 4] = rd(q(i), BOUNDS);
            b[0].abs() < 0.5 && b[1].abs() < 0.5 && (b[2] - w).abs() < 1.5 && (b[3] - h).abs() < 1.5
        });
        if plausible && background {
            hits.push(o);
            if o == 0x6c0 {
                break;
            }
        }
    }
    match hits[..] {
        [o] => Some(o),
        _ => None,
    }
}

pub(crate) fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    if s == 0.0 {
        return [l; 3];
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0)]
}

pub(crate) fn rgb_to_hsl(r: f32, g: f32, b: f32) -> [f32; 3] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return [0.0, 0.0, l];
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [h / 6.0, s, l]
}

/// The Hsla for an RRGGBBAA colour with another alpha
fn hsla(rgba: u32, a: f32) -> [f32; 4] {
    let c = |shift: u32| ((rgba >> shift) & 0xff) as f32 / 255.0;
    let [h, s, l] = rgb_to_hsl(c(24), c(16), c(8));
    [h, s, l, a]
}

fn with_bits(v: f32, bits: u32, n: u32) -> f32 {
    let m = (1u32 << n) - 1;
    f32::from_bits((v.to_bits() & !m) | (bits & m))
}

/// A fresh code colour's code (alpha 0x13, channels 4k+2). Its alpha is exactly 0x13 / 255, as GPUI
/// turns Evi's RGBA into Hsla: near it isn't enough, as Discord's hover animations fade backgrounds
/// in from nothing, and a frame of one that passed near 7.5% (in about 4 of 10 colours) was taken
/// for a tinted row, a red flash with a red bar on buttons
fn fresh_code(c: [f32; 4]) -> Option<u32> {
    if c[3].to_bits() != (CODE_A as f32 / 255.0).to_bits() {
        return None;
    }
    let rgb = hsl_to_rgb(c[0], c[1], c[2]);
    let mut code = 0;
    for v in rgb {
        let x = (v * 255.0).round() as i32;
        let k = (x - 2 + 2).div_euclid(4);
        if !(0..64).contains(&k) || (x - (4 * k + 2)).abs() > 1 {
            return None;
        }
        code = (code << 6) | k as u32;
    }
    Some(code)
}

/// A kept tint's code (in its floats' low bits). Its alpha is exactly the one written (the tint's,
/// KEPT_MAGIC in its low bits): GPUI replays cached quads as they are
fn kept_code(c: [f32; 4]) -> Option<u32> {
    if c[3].to_bits() != with_bits(TINT_A as f32 / 255.0, KEPT_MAGIC, 8).to_bits() {
        return None;
    }
    Some((c[1].to_bits() & 0x1ff) | ((c[2].to_bits() & 0x1ff) << 9))
}

/// A tinted row in this frame
#[derive(Clone, Copy, Debug)]
pub struct Marker {
    pub id: u64,
    /// Device pixels
    pub bounds: [f32; 4],
    pub mask: [f32; 4],
    pub order: u32,
}

struct Stats {
    last: Option<std::time::Instant>,
    frames: u64,
    markers: u64,
    fresh: u64,
    near: u64,
    finish_same: u64,
    finish_other: u64,
    inserted: u64,
    not_inserted: u64,
}
static STATS: Mutex<Stats> = Mutex::new(Stats { last: None, frames: 0, markers: 0, fresh: 0, near: 0, finish_same: 0, finish_other: 0, inserted: 0, not_inserted: 0 });
/// The scene the overlay saw last (for the probe's check that finish sorts the same one next)
static LAST_SCENE: AtomicUsize = AtomicUsize::new(0);

#[cfg(target_os = "linux")]
unsafe extern "C" fn draw_hook(window: *mut u8, cx: *mut u8) -> usize {
    let before = WINDOW.swap(window as usize, Ordering::Relaxed);
    let r = DRAW.get().unwrap()(window, cx);
    WINDOW.store(before, Ordering::Relaxed);
    refresh_asked(window);
    r
}

/// Phoenix's `Window::refresh` (0: not found), where a window has what says it must draw, and that
/// one's borrow flag
#[cfg(target_os = "linux")]
static REFRESH: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];
/// How often a redraw was asked for
#[cfg(target_os = "linux")]
static REDRAWS: AtomicU64 = AtomicU64::new(0);

/// Every GPUI window draws all of itself again, right after the frame it draws next: what's drawn from
/// kept views (GPUI reuses those that didn't change) is made anew then. Only noted here: a window
/// is asked on its own thread, where it can't have closed
#[cfg(target_os = "linux")]
pub(crate) fn redraw() {
    REDRAWS.fetch_add(1, Ordering::Relaxed);
}

/// A window has drawn, on Phoenix's UI thread: once for each `redraw`, it's to draw again
#[cfg(target_os = "linux")]
unsafe fn refresh_asked(window: *mut u8) {
    /// The windows, and the redraw each last had
    static HAD: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
    let [f, cell, flag] = [&REFRESH[0], &REFRESH[1], &REFRESH[2]].map(|a| a.load(Ordering::Relaxed));
    let asked = REDRAWS.load(Ordering::Relaxed);
    let Ok(mut had) = HAD.try_lock() else { return };
    if f == 0 || asked == 0 || had.iter().any(|h| *h == (window as usize, asked)) {
        return;
    }
    // (borrowed: GPUI is still at it, and would end Phoenix. The next frame asks again)
    let invalidator: *const u8 = rd(window, cell);
    if invalidator.is_null() || rd::<usize>(invalidator, flag) != 0 {
        return;
    }
    had.retain(|h| h.0 != window as usize && h.1 == asked);
    had.push((window as usize, asked));
    std::mem::transmute::<usize, unsafe extern "C" fn(*mut u8)>(f)(window);
}

/// The GPUI window being drawn (its address, 0: none)
#[cfg(target_os = "linux")]
pub(crate) fn window() -> usize {
    WINDOW.load(Ordering::Relaxed)
}

/// The size (in logical pixels) and scale of a GPUI window, on Phoenix's UI thread
#[cfg(target_os = "linux")]
pub(crate) unsafe fn window_size(window: usize) -> Option<[f32; 3]> {
    let [size, scale] = [&SIZE_AT[0], &SIZE_AT[1]].map(|a| a.load(Ordering::Relaxed));
    if window == 0 || size == 0 {
        return None;
    }
    let ([w, h], scale): ([f32; 2], f32) = (rd(window as *const u8, size), rd(window as *const u8, scale));
    (w > 0.0 && h > 0.0 && w < 1e5 && h < 1e5 && scale > 0.1 && scale < 20.0).then_some([w, h, scale])
}

/// GPUI has painted a window's scene and sorts it now. (Sorting one with others inside calls this for
/// each of them, and Phoenix has a few that are no window's frame: only the drawn window's own counts)
#[cfg(target_os = "linux")]
unsafe extern "C" fn finish_hook(scene: *mut u8) -> usize {
    let window = window();
    if window != 0 && (scene as usize).wrapping_sub(window) < WINDOW_MOST && !OFF.load(Ordering::Relaxed) {
        crate::cost::frame_done();
        crate::cost::ui_thread_is_this();
        if let Some([w, h, scale]) = window_size(window) {
            crate::cost::time(&crate::cost::FRAME, || crate::cost::ui(crate::cost::Group::Frame, || frame(scene, w, h, scale)));
        }
    }
    FINISH.get().unwrap()(scene)
}

#[cfg(windows)]
unsafe extern "C" fn finish_hook(scene: *mut u8) -> usize {
    let last = LAST_SCENE.swap(0, Ordering::Relaxed);
    if last != 0 {
        if let Ok(mut s) = STATS.try_lock() {
            if last == scene as usize {
                s.finish_same += 1;
            } else {
                s.finish_other += 1;
            }
        }
    }
    FINISH.get().unwrap().call(scene)
}

#[cfg(windows)]
unsafe extern "C" fn overlay_hook(this: *mut u8, scene: *mut u8, w: f32, h: f32, scale: f32) {
    OVERLAY.get().unwrap().call(this, scene, w, h, scale);
    crate::cost::frame_done();
    if !scene.is_null() {
        crate::cost::ui(crate::cost::Group::Frame, || {
            if std::panic::catch_unwind(|| crate::in_frame::paint_over(scene, scale)).is_err() {
                crate::in_frame::over_off("painting one panicked");
            }
        });
    }
    if OFF.load(Ordering::Relaxed) || scene.is_null() {
        return;
    }
    crate::cost::ui_thread_is_this();
    let r = crate::cost::time(&crate::cost::FRAME, || crate::cost::ui(crate::cost::Group::Frame, || std::panic::catch_unwind(|| frame(scene, w, h, scale))));
    if r.is_err() {
        OFF.store(true, Ordering::Relaxed);
        log("frame: a frame's drawing panicked; drawing in GPUI's frame is off");
    }
}

fn frame(scene: *mut u8, w: f32, h: f32, scale: f32) {
    let n = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 {
        log("frame: GPUI's first frame went through Evi");
    }
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let (dw, dh) = (w * scale, h * scale);
    unsafe {
        if QUADS_AT.load(Ordering::Relaxed) == 0 {
            match learn(scene, dw, dh) {
                Some(o) => {
                    QUADS_AT.store(o + 1, Ordering::Relaxed);
                    log(&format!("frame: the scene's quads are at +{o:#x} (frame {n}, {w}x{h} at {scale})"));
                }
                None if n > 600 => {
                    OFF.store(true, Ordering::Relaxed);
                    log("frame: the scene's quads weren't found in 600 frames; drawing in GPUI's frame is off");
                    return;
                }
                None => return,
            }
        }
        let Some((ptr, len)) = quads(scene) else { return };
        #[cfg(windows)]
        {
            crate::redraw::seen(scene, [dw, dh]);
            if crate::glass::any() {
                let quads: Vec<crate::glass::Quad> = (0..len)
                    .map(|i| ptr.add(i * QUAD) as *const u8)
                    .map(|q| if rd::<u32>(q, BG_TAG) == 0 { crate::glass::Quad { order: rd(q, ORDER), bounds: rd(q, BOUNDS), mask: rd(q, MASK), colour: rd(q, SOLID) } } else { crate::glass::Quad::NONE })
                    .collect();
                for (i, alpha) in crate::glass::frame(&quads, [dw, dh], scale) {
                    wr(ptr.add(i * QUAD), SOLID + 12, alpha);
                }
            }
        }
        look_for_settings(ptr, len, dw, dh, scale, n);
        let danger = crate::tint::danger();
        let bar = (2.0 * scale).round().max(1.0);
        let mut markers: Vec<Marker> = Vec::new();
        let (mut fresh, mut near) = (0u64, 0u64);
        for i in 0..len {
            let q = ptr.add(i * QUAD);
            if rd::<u32>(q, BG_TAG) != 0 {
                continue;
            }
            let c: [f32; 4] = rd(q, SOLID);
            let code = match kept_code(c) {
                Some(k) => k,
                None => match fresh_code(c) {
                    Some(k) if danger != 0 => {
                        // The real tint, the code kept in its low bits, and the red bar
                        let [hh, s, l, _] = hsla(danger, TINT_A as f32 / 255.0);
                        let a = with_bits(TINT_A as f32 / 255.0, KEPT_MAGIC, 8);
                        wr(q, SOLID, [hh, with_bits(s, k, 9), with_bits(l, k >> 9, 9), a]);
                        wr(q, BORDER_COLOR, hsla(danger, 1.0));
                        wr(q, BORDER_WIDTHS, [0.0f32, 0.0, 0.0, bar]);
                        wr(q, BORDER_STYLE, 0u32);
                        fresh += 1;
                        k
                    }
                    _ => {
                        if probe() && (c[3] - CODE_A as f32 / 255.0).abs() > 0.0015 && c[3] < 0.2 && fresh_code([c[0], c[1], c[2], CODE_A as f32 / 255.0]).is_some() {
                            near += 1;
                        }
                        continue;
                    }
                },
            };
            markers.push(Marker { id: id_of(code), bounds: rd(q, BOUNDS), mask: rd(q, MASK), order: rd(q, ORDER) });
        }
        if probe() {
            probe_draw(scene, n, dw, dh, scale, &markers, danger, fresh, near);
        }
        // Plugins drawing next to markers come here (frame API)
        let _ = markers;
    }
}

/// A quad: bounds, mask, colour (Hsla), corner radius (all device pixels)
fn quad(bounds: [f32; 4], mask: [f32; 4], colour: [f32; 4], radius: f32) -> [u8; QUAD] {
    let mut q = [0u8; QUAD];
    unsafe {
        let p = q.as_mut_ptr();
        wr(p, BOUNDS, bounds);
        wr(p, MASK, mask);
        wr(p, SOLID, colour);
        wr(p, RADII, [radius; 4]);
    }
    q
}

/// Puts a quad in the scene; with `order`, that's its place (else GPUI's: over what it overlaps)
unsafe fn insert(scene: *mut u8, q: &[u8; QUAD], order: Option<u32>) -> bool {
    let f = INSERT.load(Ordering::Relaxed);
    if f == 0 {
        return false;
    }
    let before = quads(scene).map_or(0, |v| v.1);
    std::mem::transmute::<usize, InsertFn>(f)(scene, q.as_ptr());
    let Some((ptr, len)) = quads(scene) else { return false };
    if len != before + 1 {
        return false;
    }
    if let Some(o) = order {
        wr(ptr.add((len - 1) * QUAD), ORDER, o);
    }
    true
}

#[allow(clippy::too_many_arguments)]
unsafe fn probe_draw(scene: *mut u8, n: u64, dw: f32, dh: f32, scale: f32, markers: &[Marker], danger: u32, fresh: u64, near: u64) {
    LAST_SCENE.store(scene as usize, Ordering::Relaxed);
    let viewport = [0.0, 0.0, dw, dh];
    // P1: a square in the bottom right corner whose colour changes every frame
    let hue = (n % 120) as f32 / 120.0;
    let s = (12.0 * scale).round();
    let ok = insert(scene, &quad([dw - 2.0 * s, dh - 2.0 * s, s, s], viewport, [hue, 0.8, 0.5, 1.0], 2.0 * scale), None);
    // P3: a dot at the right of each tinted row, at its place in the stack (menus cover it)
    let mut dots = 0;
    for m in markers {
        let d = (8.0 * scale).round();
        let b = [m.bounds[0] + m.bounds[2] - 3.0 * d, m.bounds[1] + d, d, d];
        if insert(scene, &quad(b, m.mask, hsla(if danger != 0 { danger } else { 0xf23f43ff }, 1.0), d / 2.0), Some(m.order)) {
            dots += 1;
        }
    }
    let Ok(mut st) = STATS.lock() else { return };
    st.frames += 1;
    st.markers += markers.len() as u64;
    st.fresh += fresh;
    st.near += near;
    if ok {
        st.inserted += 1;
    } else {
        st.not_inserted += 1;
    }
    let detail = n <= 5 || st.last.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2));
    if detail {
        let at830: usize = rd(scene, 0x830);
        let first: Vec<String> = markers.iter().take(4).map(|m| format!("{} y {:.0} h {:.0} order {} mask y {:.0}..{:.0}", m.id, m.bounds[1], m.bounds[3], m.order, m.mask[1], m.mask[1] + m.mask[3])).collect();
        log(&format!(
            "frame {n}: scene {:#x}, {} quads, {} markers ({} fresh, {} near misses), {dots} dots, test square {}; since last: {} frames, finish sorted the same scene {} / another {}, inserts ok {} / not {}; [scene+0x830] {at830:#x}; {}",
            scene as usize,
            quads(scene).map_or(0, |v| v.1),
            markers.len(),
            fresh,
            near,
            if ok { "in" } else { "NOT in" },
            st.frames,
            st.finish_same,
            st.finish_other,
            st.inserted,
            st.not_inserted,
            first.join("; ")
        ));
        *st = Stats { last: Some(std::time::Instant::now()), frames: 0, markers: 0, fresh: 0, near: 0, finish_same: 0, finish_other: 0, inserted: 0, not_inserted: 0 };
    }
}

// ---- Phoenix's settings, as its frames draw it ---------------------------------------------------
//
// Phoenix scales and fades its settings in and out (1 -> 0.9 and transparent on close, ~200 ms).
// Evi's pages are on their own layer above Phoenix's frame, so they have to do the same at the same
// time. The frames themselves say where settings is: its window's background is the biggest quad
// centred on Phoenix's window and smaller than it. Looked for only from when Phoenix builds settings'
// header (pages.rs) until settings is closed, so frames with a chat cost nothing.

/// What Phoenix's latest frame shows of its settings window
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Settings {
    /// Not known (its background not seen at rest in this window size yet)
    Unknown,
    /// Not in the frame: closed
    Gone,
    /// Drawn at `s` of its size and `opacity` of its colour's alpha, centred on `centre` (device
    /// px); `rest` is its centre at rest
    Drawn { s: f32, opacity: f32, centre: [f32; 2], rest: [f32; 2] },
}

impl Settings {
    /// Drawn at rest (full size, opaque)
    pub fn at_rest(&self) -> bool {
        matches!(*self, Settings::Drawn { s, opacity, .. } if (s - 1.0).abs() < 0.002 && opacity > 0.998)
    }
}

/// The settings window at rest
struct Rest {
    viewport: [f32; 2],
    /// Device px: x, y, w, h
    rect: [f32; 4],
    /// Its background's alpha when it's not fading
    full: f32,
    /// At its full size but fainter than `full` since
    faint: Option<std::time::Instant>,
}

static LOOKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// When Phoenix began building settings (or its window was resized), and the frames without it since
static ASKED: Mutex<Option<(std::time::Instant, u32)>> = Mutex::new(None);
static REST: Mutex<Option<Rest>> = Mutex::new(None);
/// (viewport, what the frame shows, since when it's gone)
static SETTINGS: Mutex<([f32; 2], Settings, Option<std::time::Instant>)> = Mutex::new(([0.0; 2], Settings::Unknown, None));
static SETTINGS_LOGS: AtomicU64 = AtomicU64::new(0);

/// The GPUI window settings is open in
#[cfg(target_os = "linux")]
static SETTINGS_IN: AtomicUsize = AtomicUsize::new(0);

/// The window with settings, if the frame being drawn (of this size) is that one's: not a popped out
/// chat's
#[cfg(target_os = "linux")]
fn settings_window(_dw: f32, _dh: f32) -> Option<isize> {
    let now = window();
    (now != 0 && now == SETTINGS_IN.load(Ordering::Relaxed)).then_some(now as isize)
}

#[cfg(windows)]
fn settings_window(dw: f32, dh: f32) -> Option<isize> {
    let hwnd = crate::pages::main_hwnd()?;
    let size = crate::comp::client_size(hwnd);
    // Another window's frame (a popped out chat)
    if (size.0 as f32 - dw).abs() > 1.0 || (size.1 as f32 - dh).abs() > 1.0 {
        return None;
    }
    Some(hwnd)
}

/// Phoenix builds settings' header: its window is in the frames from here on (Phoenix's UI thread)
pub fn settings_opening() {
    #[cfg(target_os = "linux")]
    SETTINGS_IN.store(window(), Ordering::Relaxed);
    if !LOOKING.swap(true, Ordering::AcqRel) {
        if let Ok(mut a) = ASKED.try_lock() {
            *a = Some((std::time::Instant::now(), 0));
        }
    }
}

/// Settings is closed for good (pages.rs): no more looking for it
pub fn settings_closed() {
    LOOKING.store(false, Ordering::Release);
}

/// How long settings has been gone from Phoenix's frames, if it is
pub fn settings_gone_for() -> Option<std::time::Duration> {
    SETTINGS.lock().unwrap().2.map(|t| t.elapsed())
}

pub fn settings_drawn() -> bool {
    matches!(SETTINGS.lock().unwrap().1, Settings::Drawn { .. })
}

/// Phoenix's settings in its latest frame for a window of `viewport` (device px)
pub fn settings(viewport: (u32, u32)) -> Settings {
    let g = SETTINGS.lock().unwrap();
    if (g.0[0] - viewport.0 as f32).abs() > 1.0 || (g.0[1] - viewport.1 as f32).abs() > 1.0 {
        return Settings::Unknown;
    }
    g.1
}

/// The number of the frame Phoenix is drawing; stands still when this is off
pub fn number() -> u64 {
    FRAME.load(Ordering::Relaxed)
}

/// The same, for telling whether two things are in one frame: 0 when that can't be told
pub fn current() -> u64 {
    if OFF.load(Ordering::Relaxed) { 0 } else { number() }
}

fn settings_log(msg: String) {
    if SETTINGS_LOGS.fetch_add(1, Ordering::Relaxed) < 150 {
        log(&msg);
    }
}

/// The settings window's (bounds, alpha) among a frame's plain-coloured quads: the biggest one centred
/// on the viewport and smaller than it both ways; the most opaque of those the same size (its shadows
/// are). With `rest`, only one that size and shape, or scaled with the animation
pub(crate) fn window_quad(quads: impl Iterator<Item = ([f32; 4], f32)>, viewport: [f32; 2], scale: f32, rest: Option<[f32; 4]>) -> Option<([f32; 4], f32)> {
    let mut best: Option<([f32; 4], f32)> = None;
    for (b, alpha) in quads {
        let [x, y, w, h] = b;
        let centred = (x + w / 2.0 - viewport[0] / 2.0).abs() <= 3.0 && (y + h / 2.0 - viewport[1] / 2.0).abs() <= 3.0;
        if !centred || !(alpha > 0.0) || w >= viewport[0] - 4.0 || h >= viewport[1] - 4.0 {
            continue;
        }
        let fits = match rest {
            Some(r) => w >= r[2] * 0.5 && w <= r[2] * 1.05 + 3.0 && (w / h - r[2] / r[3]).abs() <= r[2] / r[3] * 0.03,
            None => w >= 400.0 * scale && h >= viewport[1] * 0.6,
        };
        let better = best.is_none_or(|(o, a)| if (w - o[2]).abs() <= 0.6 && (h - o[3]).abs() <= 0.6 { alpha > a } else { w * h > o[2] * o[3] });
        if fits && better {
            best = Some((b, alpha));
        }
    }
    best
}

/// What a frame with this settings quad shows, and whether `rest` changed with it. `waited`: since
/// Phoenix began building settings
fn follow(rest: &mut Option<Rest>, quad: Option<([f32; 4], f32)>, viewport: [f32; 2], waited: std::time::Duration, now: std::time::Instant) -> (Settings, bool) {
    let centre = |r: [f32; 4]| [r[0] + r[2] / 2.0, r[1] + r[3] / 2.0];
    let Some(r) = rest else {
        // First seen: once it has faded in (a theme's see-through settings never does)
        let Some((b, alpha)) = quad.filter(|q| q.1 >= 0.98 || waited >= std::time::Duration::from_millis(400)) else { return (Settings::Unknown, false) };
        *rest = Some(Rest { viewport, rect: b, full: alpha, faint: None });
        return (Settings::Drawn { s: 1.0, opacity: 1.0, centre: centre(b), rest: centre(b) }, true);
    };
    let Some((b, alpha)) = quad else {
        r.faint = None;
        return (Settings::Gone, false);
    };
    // Settled fainter: its colour changed (a theme, a wallpaper), it isn't fading
    if alpha < r.full - 0.002 && (b[2] - r.rect[2]).abs() < 1.0 {
        if now.duration_since(*r.faint.get_or_insert(now)) >= std::time::Duration::from_millis(300) {
            (r.full, r.faint) = (alpha, None);
        }
    } else {
        r.faint = None;
    }
    // Bigger is nearer to rest (it scales in), and its spring overshoots by a px or two
    let mut changed = false;
    if alpha >= r.full - 0.002 && b[2] >= r.rect[2] - 4.0 && (0..4).any(|k| (b[k] - r.rect[k]).abs() > 0.25) {
        r.rect = b;
        changed = true;
    }
    r.full = r.full.max(alpha);
    let s = b[2] / r.rect[2];
    (Settings::Drawn { s, opacity: (alpha / r.full).clamp(0.0, 1.0), centre: centre(b), rest: centre(r.rect) }, changed)
}

/// Each frame while settings may be open (Phoenix's UI thread: never waits on a lock)
unsafe fn look_for_settings(ptr: *mut u8, len: usize, dw: f32, dh: f32, scale: f32, n: u64) {
    if !LOOKING.load(Ordering::Acquire) {
        return;
    }
    let Some(hwnd) = settings_window(dw, dh) else { return };
    let (Ok(mut g), Ok(mut asked)) = (REST.try_lock(), ASKED.try_lock()) else { return };
    let now = std::time::Instant::now();
    let viewport = [dw, dh];
    if g.as_ref().is_some_and(|r| (r.viewport[0] - dw).abs() > 1.0 || (r.viewport[1] - dh).abs() > 1.0) {
        *g = None;
    }
    let q = |i: usize| ptr.add(i * QUAD) as *const u8;
    let solid = || (0..len).filter(|&i| rd::<u32>(q(i), BG_TAG) == 0).map(|i| (rd::<[f32; 4]>(q(i), BOUNDS), rd::<[f32; 4]>(q(i), SOLID)[3]));
    let quad = window_quad(solid(), viewport, scale, g.as_ref().map(|r| r.rect));
    // Its colour says which theme Phoenix is in, once it isn't fading or see-through
    if let Some((b, a)) = quad.filter(|q| q.1 >= 0.98) {
        let it = (0..len).map(q).find(|&q| rd::<u32>(q, BG_TAG) == 0 && rd::<[f32; 4]>(q, BOUNDS) == b && rd::<[f32; 4]>(q, SOLID)[3] == a);
        if let Some(q) = it {
            let c: [f32; 4] = rd(q, SOLID);
            let rgb = hsl_to_rgb(c[0], c[1], c[2]).map(|v| (v * 255.0).round() as u32 & 0xff);
            crate::colours::settings_painted(rgb[0] << 16 | rgb[1] << 8 | rgb[2]);
        }
    }
    let asked = asked.get_or_insert((now, 0));
    let (state, changed) = follow(&mut g, quad, viewport, now.duration_since(asked.0), now);
    if state == Settings::Unknown {
        asked.1 += 1;
        if asked.1 == 60 {
            // What is there, for the next look (big quads centred on the window)
            let list: Vec<String> = solid()
                .filter(|(b, _)| (b[0] + b[2] / 2.0 - dw / 2.0).abs() < 40.0 && (b[1] + b[3] / 2.0 - dh / 2.0).abs() < 40.0 && b[3] > dh * 0.4)
                .take(8)
                .map(|(b, a)| format!("{b:?} alpha {a}"))
                .collect();
            settings_log(format!("frame: settings' window not found in 60 frames of {dw}x{dh}; centred quads: {}", list.join("; ")));
        }
    }
    let rect = g.as_ref().map(|r| r.rect);
    drop(g);
    if let (true, Some(rect)) = (changed, rect) {
        crate::pages::settings_at(hwnd, rect, scale);
    }
    let before = {
        let Ok(mut s) = SETTINGS.try_lock() else { return };
        let before = s.1;
        let gone = if state == Settings::Gone { s.2.or(Some(now)) } else { None };
        *s = (viewport, state, gone);
        before
    };
    if state != before {
        let kind = |s: &Settings| match s {
            Settings::Unknown => "unknown",
            Settings::Gone => "gone",
            s if s.at_rest() => "at rest",
            _ => "moving",
        };
        if kind(&state) != kind(&before) {
            settings_log(format!("frame: settings {} in frame {n}: {:?}", kind(&state), state));
        }
        // Settings left this frame: Evi's page goes with it (when Phoenix commits it)
        if state == Settings::Gone {
            crate::comp::off_with_phoenix(hwnd);
        }
        crate::render::wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: [f32; 2] = [2560.0, 1540.0];
    const WINDOW: [f32; 4] = [492.0, 81.0, 1575.0, 1378.0];

    /// Window::draw's code in 2.0.102204: the width, the height and the scale, each put on the stack
    #[cfg(target_os = "linux")]
    #[test]
    fn where_a_window_has_its_size() {
        let code: Vec<u8> = "90 f3 41 0f 10 87 40 3c 00 00 f3 0f 11 44 24 40 f3 41 0f 10 87 44 3c 00 00 f3 0f 11 44 24 48 f3 41 0f 10 87 d8 43 00 00 f3 0f 11 44 24 10 c3"
            .split(' ')
            .map(|b| u8::from_str_radix(b, 16).unwrap())
            .collect();
        assert_eq!(sizes(&code), Ok([0x3c40, 0x43d8]));
        // r15, and rsp
        assert_eq!(movss(&code[1..], 0x10), Some((15, 0x3c40, 9)));
        assert_eq!(movss(&code[10..], 0x11), Some((4, 0x40, 6)));
        // Twice, in two places: not known which
        let mut two = [code.clone(), code.clone()].concat();
        two[code.len() + 6] = 0x50;
        two[code.len() + 21] = 0x54;
        assert!(sizes(&two).is_err());
        // Cut short anywhere
        for n in 0..code.len() - 1 {
            assert!(sizes(&code[..n]).is_err());
        }
    }

    fn scaled(s: f32) -> [f32; 4] {
        let (w, h) = (WINDOW[2] * s, WINDOW[3] * s);
        [1279.5 - w / 2.0, 770.0 - h / 2.0, w, h]
    }

    /// The quads Phoenix 2.0.101989 drew with settings open (2026-12-18's log)
    #[test]
    fn settings_window_among_its_quads() {
        let quads = [([0.0, 0.0, 2560.0, 1540.0], 0.349), ([400.0, 100.0, 1500.0, 1400.0], 1.0), ([0.0, 0.0, 2560.0, 1540.0], 0.72), (WINDOW, 0.25), (WINDOW, 1.0), (WINDOW, 0.25), ([1080.0, 570.0, 400.0, 400.0], 1.0)];
        assert_eq!(window_quad(quads.into_iter(), VIEW, 1.25, None), Some((WINDOW, 1.0)));
        assert_eq!(window_quad(quads.into_iter(), VIEW, 1.25, Some(WINDOW)), Some((WINDOW, 1.0)));
        // A chat, and a dialog of its own
        assert_eq!(window_quad([quads[0], quads[1], quads[6]].into_iter(), VIEW, 1.25, None), None);
        assert_eq!(window_quad([quads[0], quads[6]].into_iter(), VIEW, 1.25, Some(WINDOW)), None);
    }

    #[test]
    fn settings_followed_open_and_closed() {
        let (t, ms) = (std::time::Instant::now(), std::time::Duration::from_millis);
        let mut rest = None;
        let mut step = |quad, at| follow(&mut rest, quad, VIEW, ms(at), t + ms(at));
        // Fades in the first time: nothing until it's opaque, then its settled place
        assert_eq!(step(Some((scaled(0.92), 0.4)), 20), (Settings::Unknown, false));
        assert!(step(Some((scaled(0.999), 1.0)), 180).1);
        let (state, changed) = step(Some((scaled(1.001), 1.0)), 190);
        assert!(changed && state.at_rest());
        assert!(step(Some((WINDOW, 1.0)), 200).1);
        assert!(!step(Some((WINDOW, 1.0)), 210).1);
        // Closing: smaller and fainter, its place kept, then gone
        let (state, changed) = step(Some((scaled(0.95), 0.5)), 900);
        assert!(!changed && !state.at_rest());
        assert!(matches!(state, Settings::Drawn { s, opacity, .. } if (s - 0.95).abs() < 0.001 && opacity == 0.5));
        assert_eq!(step(None, 950), (Settings::Gone, false));
        // A see-through theme put on while it's open: at rest again, fainter
        assert!(step(Some((WINDOW, 1.0)), 2000).0.at_rest());
        assert!(!step(Some((WINDOW, 0.6)), 2100).0.at_rest());
        assert!(step(Some((WINDOW, 0.6)), 2500).0.at_rest());
    }

    /// A code survives the code colour's trip through GPUI's Hsla, and the kept form
    #[test]
    fn codes_round_trip() {
        for code in [0u32, 1, 63, 64, 4095, 4096, 0x2_aaaa, CODES as u32 - 1] {
            let rgba = code_colour(code);
            let c = hsla(rgba, ((rgba & 0xff) as f32) / 255.0);
            assert_eq!(fresh_code(c), Some(code), "code {code}");
            let [h, s, l, _] = hsla(0xda373cff, TINT_A as f32 / 255.0);
            let kept = [h, with_bits(s, code, 9), with_bits(l, code >> 9, 9), with_bits(TINT_A as f32 / 255.0, KEPT_MAGIC, 8)];
            assert_eq!(kept_code(kept), Some(code));
            assert!((kept[1] - s).abs() < 1e-4 && (kept[2] - l).abs() < 1e-4);
        }
        // The plain tint isn't a code
        assert_eq!(fresh_code(hsla(0xda373c14, 0x14 as f32 / 255.0)), None);
        assert_eq!(kept_code(hsla(0xda373c14, 0x14 as f32 / 255.0)), None);
    }

    #[test]
    fn ids_get_codes() {
        let a = code_for(1_234_567_890_123_456_789).unwrap();
        assert_eq!(code_for(1_234_567_890_123_456_789), Some(a));
        assert_eq!(id_of(a), 1_234_567_890_123_456_789);
        let b = code_for(1_234_567_890_123_456_790).unwrap();
        assert_ne!(a, b);
        assert_eq!(code_for(0), None);
    }
}
