//! The red bar down the left of a deleted message, as in Evi's Message Logger on desktop
//! (`box-shadow: inset 2px 0 0 var(--status-danger)`), drawn by GPUI itself.
//!
//! A deleted row's tint (tint.rs: status-danger at 8%) reaches GPUI as a quad: a rectangle with a
//! solid background. Every frame, GPUI's `Scene::batches` hands the renderer the frame's primitives,
//! the quads among them (`Vec<Quad>`, 160 bytes each, `#[repr(C)]`, the layout the quad shader's
//! own reflection gives: bounds at +8, background at +40 (tag, colour space, solid Hsla at +48),
//! border colour at +112, border widths at +144, top/right/bottom/left). A hook there gives each
//! tint quad a 2px left border in status-danger, before the renderer reads it. Replayed (cached)
//! primitives go through it too, so the bar is on every frame the tint is.
//!
//! `Scene::batches` (2.0.101652: RVA 0xa8b7e10) is found by what it does: it multiplies the scene's
//! vectors' lengths by their element sizes (`imul …,0xa8`, then `imul …,0x5c`), sets the batch state
//! to -1 (`mov dword [rax+?],0xffffffff`) and multiplies one length by 160 (`lea r,[r+r*4]; shl r,5`).
//! The quads' place is found on the first frame: the slice in the returned iterator whose start
//! and length (in 160-byte quads) are a vector in the scene.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use retour::GenericDetour;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetClientRect, GetWindowThreadProcessId};

use crate::log;
use crate::scan::Image;

const QUAD: usize = 160;
const SOLID_TAG: usize = 40;
const SOLID: usize = 48;
const BORDER_STYLE: usize = 4;
const BORDER_COLOR: usize = 112;
const BORDER_LEFT: usize = 144 + 12;
/// The tint's alpha (tint.rs: 0x14 of 0xff)
const TINT_A: f32 = 0x14 as f32 / 255.0;
/// The bar, in logical pixels
const WIDTH: f32 = 2.0;

type BatchesFn = unsafe extern "C" fn(*mut u8, *const u8) -> *mut u8;
static HOOK: OnceLock<GenericDetour<BatchesFn>> = OnceLock::new();
/// Where the quads slice (start, end) is in the iterator `Scene::batches` returns, plus 1
static SLICE_AT: AtomicUsize = AtomicUsize::new(0);
/// Gave up on this Phoenix (its quads weren't found)
static OFF: AtomicBool = AtomicBool::new(false);
static BARS: AtomicU64 = AtomicU64::new(0);

/// `Scene::batches`, by what it does (see the top)
pub fn find(img: &Image) -> Result<usize, String> {
    // Kept per Phoenix build (scans.rs); the key's number goes up whenever the search below changes
    // (kept answers are held against the same code)
    let ok = |f: usize| {
        img.function_bounds(f).is_some_and(|(s, e)| s == f && {
            let body = unsafe { std::slice::from_raw_parts(s as *const u8, e - s) };
            (0..body.len()).any(|i| is_batches(body, i))
        })
    };
    let found = img.memo_addrs("bars:batches1", ok, || search(img));
    match found[..] {
        [f] => Ok(f),
        [] => Err("GPUI's Scene::batches wasn't found".into()),
        _ => Err(format!("GPUI's Scene::batches: {} candidates", found.len())),
    }
}

/// The multiplications `Scene::batches` starts its work with, at `text[i]`
fn is_batches(text: &[u8], i: usize) -> bool {
    let rex = |b: u8| b == 0x48 || b == 0x4c;
    let imul8 = |w: &[u8], imm: u8| w.windows(8).any(|x| rex(x[0]) && x[1] == 0x6b && x[2] & 0xc0 == 0x80 && x[7] == imm);
    let unset = |w: &[u8]| w.windows(7).any(|x| x[0] == 0xc7 && x[1] == 0x40 && x[3..] == [0xff; 4]);
    // lea r,[r+r*4] (REX.W 8d, sib scale 4); shl r,5 (REX.W c1 e0+r 05)
    let times160 = |w: &[u8]| {
        w.windows(8).any(|x| x[0] & 0xf8 == 0x48 && x[1] == 0x8d && x[3] & 0xc0 == 0x80 && x[4] & 0xf8 == 0x48 && x[5] == 0xc1 && x[6] & 0xf8 == 0xe0 && x[7] == 5)
    };
    let Some(x) = text.get(i..i + 11) else { return false };
    rex(x[0]) && x[1] == 0x69 && x[2] & 0xc0 == 0x80 && x[7..] == [0xa8, 0, 0, 0] && {
        let w = &text[i..(i + 0x40).min(text.len())];
        let w2 = &text[i..(i + 0x240).min(text.len())];
        imul8(w, 0x5c) && unset(w2) && times160(w2)
    }
}

fn search(img: &Image) -> Vec<usize> {
    crate::scan::walk();
    let text = unsafe { std::slice::from_raw_parts(img.text.0 as *const u8, img.text.1) };
    let mut found = Vec::new();
    for i in 0..text.len() {
        if is_batches(text, i) {
            if let Some(f) = img.function_start(img.text.0 + i) {
                if !found.contains(&f) {
                    found.push(f);
                }
            }
        }
    }
    found
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let f = find(img)?;
    crate::hook::install(&HOOK, std::mem::transmute::<usize, BatchesFn>(f), batches as BatchesFn)?;
    log(&format!("pages: deleted messages get their red bar in GPUI's Scene::batches at {:#x}", f - img.base));
    Ok(())
}

/// The quads slice in the iterator: a (start, end) pair whose start and length in quads are a
/// vector's (ptr, len) in the scene
unsafe fn learn(it: *const u8, scene: *const u8) -> Option<usize> {
    let rd = |p: *const u8, o: usize| std::ptr::read_unaligned(p.add(o) as *const usize);
    let mut hits = Vec::new();
    for o in (0..0x1a0).step_by(8) {
        let (p, e) = (rd(it, o), rd(it, o + 8));
        if p == 0 || e <= p || (e - p) % QUAD != 0 {
            continue;
        }
        let n = (e - p) / QUAD;
        if (0..0x1000).step_by(8).any(|s| rd(scene, s) == p && rd(scene, s + 8) == n) {
            hits.push(o);
        }
    }
    // Plausible quads: a known background kind and colours in 0..=1
    let ok = |o: usize| {
        let (p, e) = (rd(it, o), rd(it, o + 8));
        (0..((e - p) / QUAD).min(64)).all(|i| {
            let q = (p + i * QUAD) as *const u8;
            let f = |k: usize| std::ptr::read_unaligned(q.add(k) as *const f32);
            std::ptr::read_unaligned(q.add(SOLID_TAG) as *const u32) <= 2 && (0..4).all(|k| (0.0..=1.0).contains(&f(SOLID + 4 * k)))
        })
    };
    match hits[..] {
        [o] if ok(o) => {
            log(&format!("pages: deleted messages' red bar: GPUI's quads are at +{o:#x} in its batches"));
            Some(o)
        }
        _ => {
            log(&format!("pages: deleted messages' red bar: the quads weren't found in GPUI's scene ({} candidates)", hits.len()));
            None
        }
    }
}

/// GPUI's scale for a window of this (physical) size: the DPI of Phoenix's window with that client size
fn scale(w: f32, h: f32) -> f32 {
    static CACHE: Mutex<Vec<((u32, u32), f32)>> = Mutex::new(Vec::new());
    let key = (w as u32, h as u32);
    if let Ok(c) = CACHE.lock() {
        if let Some(s) = c.iter().find(|e| e.0 == key) {
            return s.1;
        }
    }
    struct Find {
        key: (u32, u32),
        dpi: u32,
    }
    unsafe extern "system" fn each(hwnd: HWND, l: LPARAM) -> BOOL {
        let f = &mut *(l.0 as *mut Find);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != std::process::id() {
            return true.into();
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut cls);
        if String::from_utf16_lossy(&cls[..n.max(0) as usize]) != "Zed::Window" {
            return true.into();
        }
        let mut r = RECT::default();
        if GetClientRect(hwnd, &mut r).is_ok() && ((r.right - r.left) as u32, (r.bottom - r.top) as u32) == f.key {
            f.dpi = GetDpiForWindow(hwnd);
            return false.into();
        }
        true.into()
    }
    let mut f = Find { key, dpi: 0 };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    if f.dpi == 0 {
        return 1.0;
    }
    let s = f.dpi as f32 / 96.0;
    if let Ok(mut c) = CACHE.lock() {
        c.push((key, s));
    }
    s
}

unsafe extern "C" fn batches(out: *mut u8, scene: *const u8) -> *mut u8 {
    let r = HOOK.get().unwrap().call(out, scene);
    if OFF.load(Ordering::Relaxed) {
        return r;
    }
    let mut at = SLICE_AT.load(Ordering::Relaxed);
    if at == 0 {
        match learn(out, scene) {
            Some(o) => {
                at = o + 1;
                SLICE_AT.store(at, Ordering::Relaxed);
            }
            None => {
                OFF.store(true, Ordering::Relaxed);
                return r;
            }
        }
    }
    let p = std::ptr::read_unaligned(out.add(at - 1) as *const usize);
    let e = std::ptr::read_unaligned(out.add(at - 1 + 8) as *const usize);
    if p == 0 || e <= p || (e - p) % QUAD != 0 {
        return r;
    }
    let mut px = 0.0;
    let mut drew = 0u64;
    for i in 0..(e - p) / QUAD {
        let q = (p + i * QUAD) as *mut u8;
        let f = |k: usize| std::ptr::read_unaligned(q.add(k) as *const f32);
        if std::ptr::read_unaligned(q.add(SOLID_TAG) as *const u32) != 0 {
            continue;
        }
        let (h, s, l, a) = (f(SOLID), f(SOLID + 4), f(SOLID + 8), f(SOLID + 12));
        // status-danger (red) at exactly the tint's alpha (0x14 / 255, as GPUI turns Evi's RGBA into
        // Hsla). Not near it: Discord's hover animations fade reddish backgrounds in from nothing, and
        // a frame of one that passed near 8% got the bar, a red flash on buttons
        if a.to_bits() != TINT_A.to_bits() || !(h < 0.05 || h > 0.95) || s < 0.4 {
            continue;
        }
        if px == 0.0 {
            // the window's size: its background, the scene's first quad
            let q0 = p as *const u8;
            let g = |k: usize| std::ptr::read_unaligned(q0.add(k) as *const f32);
            px = (WIDTH * scale(g(16), g(20))).round().max(1.0);
        }
        let w = |k: usize, v: f32| std::ptr::write_unaligned(q.add(k) as *mut f32, v);
        w(BORDER_COLOR, h);
        w(BORDER_COLOR + 4, s);
        w(BORDER_COLOR + 8, l);
        w(BORDER_COLOR + 12, 1.0);
        w(BORDER_LEFT, px);
        std::ptr::write_unaligned(q.add(BORDER_STYLE) as *mut u32, 0);
        drew += 1;
    }
    if drew > 0 && BARS.fetch_add(drew, Ordering::Relaxed) == 0 {
        log(&format!("pages: drew {drew} deleted message bar(s), {px} px wide"));
    }
    r
}
