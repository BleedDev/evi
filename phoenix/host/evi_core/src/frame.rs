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

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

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

type OverlayFn = unsafe extern "C" fn(*mut u8, *mut u8, f32, f32, f32);
type InsertFn = unsafe extern "C" fn(*mut u8, *const u8);
type FinishFn = unsafe extern "C" fn(*mut u8) -> usize;

static mut OVERLAY: Option<GenericDetour<OverlayFn>> = None;
static mut FINISH: Option<GenericDetour<FinishFn>> = None;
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

/// Direct calls a function makes, in order: (call site, target)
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

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let [draw, overlay, finish, quad] = find(img)?;
    INSERT.store(if quad == draw { 0 } else { quad }, Ordering::Relaxed);
    let d = GenericDetour::<OverlayFn>::new(std::mem::transmute::<usize, OverlayFn>(overlay), overlay_hook).map_err(|e| format!("hook: {e}"))?;
    d.enable().map_err(|e| format!("hook: {e}"))?;
    OVERLAY = Some(d);
    if probe() {
        if let Ok(f) = GenericDetour::<FinishFn>::new(std::mem::transmute::<usize, FinishFn>(finish), finish_hook) {
            if f.enable().is_ok() {
                FINISH = Some(f);
            }
        }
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

/// Where the scene keeps its quads: the Vec whose first quads include the window's background
/// (the whole viewport), each a plausible quad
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

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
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

fn rgb_to_hsl(r: f32, g: f32, b: f32) -> [f32; 3] {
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
    #[allow(static_mut_refs)]
    FINISH.as_ref().unwrap().call(scene)
}

unsafe extern "C" fn overlay_hook(this: *mut u8, scene: *mut u8, w: f32, h: f32, scale: f32) {
    #[allow(static_mut_refs)]
    OVERLAY.as_ref().unwrap().call(this, scene, w, h, scale);
    if OFF.load(Ordering::Relaxed) || scene.is_null() {
        return;
    }
    crate::cost::ui_thread_is_this();
    let r = crate::cost::time(&crate::cost::FRAME, || std::panic::catch_unwind(|| frame(scene, w, h, scale)));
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
        look_for_settings(ptr, len, dw, dh, n);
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
// time. UI Automation is too slow for that while Phoenix animates (on 2026-12-17 it gave two answers
// during a close, then nothing for 2 s), so Evi reads it from the frames themselves: the settings
// window's background quad, found where UI Automation saw the window at rest, then found again in
// each frame by its colour and shape: smaller and fainter while it animates, gone once it's closed.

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

struct Rest {
    viewport: [f32; 2],
    /// Where to look at rest (device px: x, y, w, h): the settings window, then its pane
    rects: [[f32; 4]; 2],
    /// The background found at rest: which of `rects`, and its colour (Hsla)
    found: Option<(usize, [f32; 4])>,
    misses: u32,
}

static REST: Mutex<Option<Rest>> = Mutex::new(None);
/// (frame number, viewport, what the frame shows)
static SETTINGS: Mutex<(u64, [f32; 2], Settings)> = Mutex::new((0, [0.0; 2], Settings::Unknown));
static SETTINGS_LOGS: AtomicU64 = AtomicU64::new(0);

/// Settings at rest, as UI Automation sees it (render.rs): the window and its pane, client px
pub fn settings_at_rest(viewport: (u32, u32), frame: windows::Win32::Foundation::RECT, pane: windows::Win32::Foundation::RECT) {
    let r = |r: windows::Win32::Foundation::RECT| [r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32];
    let vp = [viewport.0 as f32, viewport.1 as f32];
    let rects = [r(frame), r(pane)];
    let mut g = REST.lock().unwrap();
    if let Some(x) = g.as_ref() {
        // Within a pixel or two is the same window (UI Automation rounds)
        let same = x.viewport == vp && x.rects.iter().flatten().zip(rects.iter().flatten()).all(|(a, b)| (a - b).abs() <= 2.0);
        if same {
            return;
        }
    }
    *g = Some(Rest { viewport: vp, rects, found: None, misses: 0 });
}

/// Phoenix's settings in its latest frame for a window of `viewport` (device px)
pub fn settings(viewport: (u32, u32)) -> Settings {
    let g = SETTINGS.lock().unwrap();
    if (g.1[0] - viewport.0 as f32).abs() > 1.0 || (g.1[1] - viewport.1 as f32).abs() > 1.0 {
        return Settings::Unknown;
    }
    g.2
}

fn settings_log(msg: String) {
    if SETTINGS_LOGS.fetch_add(1, Ordering::Relaxed) < 150 {
        log(&msg);
    }
}

/// Each frame (Phoenix's UI thread: never waits on a lock)
unsafe fn look_for_settings(ptr: *mut u8, len: usize, dw: f32, dh: f32, n: u64) {
    let Ok(mut g) = REST.try_lock() else { return };
    let Some(rest) = g.as_mut() else { return };
    if (rest.viewport[0] - dw).abs() > 1.0 || (rest.viewport[1] - dh).abs() > 1.0 {
        return;
    }
    let q = |i: usize| ptr.add(i * QUAD) as *const u8;
    let solid = |i: usize| rd::<u32>(q(i), BG_TAG) == 0;
    let centre = |r: [f32; 4]| [r[0] + r[2] / 2.0, r[1] + r[3] / 2.0];
    let state = match rest.found {
        None => {
            // At rest: the first opaque quad on the settings window, else on its pane
            let near = |b: [f32; 4], r: [f32; 4]| (0..4).all(|k| (b[k] - r[k]).abs() <= 2.5);
            let mut hit = None;
            'rects: for (k, r) in rest.rects.iter().enumerate() {
                for i in 0..len {
                    let c: [f32; 4] = rd(q(i), SOLID);
                    if solid(i) && c[3] >= 0.5 && near(rd(q(i), BOUNDS), *r) {
                        hit = Some((k, c, i));
                        break 'rects;
                    }
                }
            }
            match hit {
                Some((k, c, i)) => {
                    rest.found = Some((k, c));
                    settings_log(format!(
                        "frame: settings' background is quad {i} of {len} on its {} {:?}, colour {:?} (frame {n})",
                        if k == 0 { "window" } else { "pane" },
                        rest.rects[k],
                        c
                    ));
                    let r = rest.rects[k];
                    Settings::Drawn { s: 1.0, opacity: 1.0, centre: centre(r), rest: centre(r) }
                }
                None => {
                    rest.misses += 1;
                    if rest.misses == 1 || rest.misses == 30 {
                        // What is there, for the next look (big quads centred on the window)
                        let c0 = centre(rest.rects[0]);
                        let list: Vec<String> = (0..len)
                            .filter(|&i| {
                                let b: [f32; 4] = rd(q(i), BOUNDS);
                                let c = centre(b);
                                (c[0] - c0[0]).abs() < 40.0 && (c[1] - c0[1]).abs() < 40.0 && b[2] > rest.rects[1][2] * 0.5
                            })
                            .take(8)
                            .map(|i| format!("#{i} tag {} {:?} {:?}", rd::<u32>(q(i), BG_TAG), rd::<[f32; 4]>(q(i), BOUNDS), rd::<[f32; 4]>(q(i), SOLID)))
                            .collect();
                        settings_log(format!("frame: settings' background not found ({} misses) at {:?}; centred quads: {}", rest.misses, rest.rects, list.join("; ")));
                    }
                    Settings::Unknown
                }
            }
        }
        Some((k, colour)) => {
            let r = rest.rects[k];
            let (rc, ratio) = (centre(r), r[2] / r[3]);
            let mut best: Option<(f32, [f32; 4], [f32; 4])> = None;
            for i in 0..len {
                if !solid(i) {
                    continue;
                }
                let c: [f32; 4] = rd(q(i), SOLID);
                if (0..3).any(|k| (c[k] - colour[k]).abs() > 0.003) || c[3] > colour[3] + 0.01 {
                    continue;
                }
                let b: [f32; 4] = rd(q(i), BOUNDS);
                if b[3] <= 0.0 || b[2] < r[2] * 0.5 || b[2] > r[2] * 1.05 + 3.0 || ((b[2] / b[3]) - ratio).abs() > ratio * 0.03 {
                    continue;
                }
                let bc = centre(b);
                let d = (bc[0] - rc[0]).abs() + (bc[1] - rc[1]).abs();
                if d > r[2] * 0.15 || best.is_some_and(|(bd, _, _)| bd <= d) {
                    continue;
                }
                best = Some((d, b, c));
            }
            match best {
                Some((_, b, c)) => Settings::Drawn { s: b[2] / r[2], opacity: (c[3] / colour[3]).clamp(0.0, 1.0), centre: centre(b), rest: rc },
                None => {
                    // Its colour changed at rest (a theme, or the panels going solid for settings
                    // over a wallpaper): the opaque quad on the same rect is it, in its new colour
                    let near = |b: [f32; 4]| (0..4).all(|j| (b[j] - r[j]).abs() <= 2.5);
                    let again = (0..len).find(|&i| solid(i) && rd::<[f32; 4]>(q(i), SOLID)[3] >= 0.5 && near(rd(q(i), BOUNDS)));
                    match again {
                        Some(i) => {
                            let c: [f32; 4] = rd(q(i), SOLID);
                            rest.found = Some((k, c));
                            settings_log(format!("frame: settings' background changed colour to {c:?} (frame {n})"));
                            Settings::Drawn { s: 1.0, opacity: 1.0, centre: rc, rest: rc }
                        }
                        None => Settings::Gone,
                    }
                }
            }
        }
    };
    drop(g);
    let before = {
        let Ok(mut s) = SETTINGS.try_lock() else { return };
        let before = s.2;
        *s = (n, [dw, dh], state);
        before
    };
    let moving = matches!(state, Settings::Drawn { .. }) && !state.at_rest();
    if state != before {
        let kind = |s: &Settings| match s {
            Settings::Unknown => "unknown",
            Settings::Gone => "gone",
            s if s.at_rest() => "at rest",
            _ => "moving",
        };
        if kind(&state) != kind(&before) || moving {
            settings_log(format!("frame: settings {} in frame {n}: {:?}", kind(&state), state));
        }
        // Settings left this frame: Evi's page goes with it (when Phoenix commits it)
        if state == Settings::Gone {
            if let Some(h) = crate::uia::main_hwnd() {
                crate::comp::off_with_phoenix(h);
            }
        }
        crate::render::wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
