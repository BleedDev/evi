//! Text plugins colour, drawn by GPUI itself: a hook on GPUI's `WindowTextSystem::shape_text`, the
//! function every piece of text Phoenix draws goes through (text, font size, and its runs: each run's
//! length, font and colour), not on Phoenix's own code.
//!
//! A plugin marks text by putting `evi_plugin::RED` in it (three rare spaces, U+2005 U+200A U+2005,
//! at the end of each line it wants red: Message Logger does it in a deleted message's text, which it
//! sends Phoenix as data). When the text being shaped has the marker, its runs go to GPUI red. The
//! characters are spaces: at the end of a line they draw as nothing.
//!
//! Found by what GPUI is, not where Phoenix puts things: GPUI's own message "`TextRun`s do not cover
//! the entire to be shaped text" is in the function that shapes one line from the runs; the one
//! function calling it is `shape_text`. Only a new GPUI could move that. Each marked call is checked
//! first (the runs' lengths add up to the text, their colours are colours); if not, the text is left
//! as it is and the log says so once.
//!
//! Not all text is shaped there: a message's text is laid out line by line (`LineLayoutCache`) and
//! its colours only meet it when GPUI paints the line, in `text_system/line.rs`'s line painter. Every
//! caller hands that painter the same block of arguments, the line's text and its paint runs among
//! them (`DecorationRun`s: colour, underline, background, length). So the painter is hooked too:
//! when a line's text has the marker, it gets red paint runs. Found by GPUI's own source files: the
//! functions with line.rs's panic locations (101652, where the painter had some) and the functions
//! text.rs's line loop calls (101989, where it has none: line.rs is only a line splitter there).
//! Of those, the one that takes the block (it multiplies the runs' count at 0x18 by a
//! `DecorationRun`'s size, and reads the text's two words), and only when every caller is seen
//! putting the line's text where the hook reads it: 0x50 on 101652, 0x48 on 101989 (a word less
//! before it), found per build from what the callers store.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

#[cfg(windows)]
use retour::GenericDetour;

use crate::log;
use crate::scan::Image;

/// GPUI's message in the function that shapes a line from its runs
const ANCHOR: &[u8] = b"`TextRun`s do not cover the entire to be shaped text";

/// The marker a plugin puts in text it wants red (evi_plugin::RED)
/// (spaces, so they draw as nothing: Phoenix strips invisible format characters like U+2063 before
/// drawing, and keeps these; checked on 101652 by what reached the line painter)
const RED: &[u8] = "\u{2005}\u{200A}\u{2005}".as_bytes();

/// A `TextRun` in this GPUI: 0x90 bytes, its length (usize) at 0x50, its colour (Hsla: h, s, l, a
/// as f32, each 0..=1) at 0x10 (read where `shape_text` turns runs into the line's paint runs)
const RUN_SIZE: usize = 0x90;
const RUN_LEN: usize = 0x50;
const RUN_COLOR: usize = 0x10;

/// shape_text(out, self, text: &SharedString, font_size, runs, runs_len, wrap_width: Option<Pixels>
/// (tag, value), line_clamp: Option<usize> (two words), a flag): Rust's ABI on x64 Windows, the same
/// slots as C's
#[cfg(windows)]
type ShapeFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *const u8, f32, *const u8, usize, usize, usize, usize, usize, usize) -> *mut c_void;
#[cfg(windows)]
static HOOK: OnceLock<GenericDetour<ShapeFn>> = OnceLock::new();
/// The same on Linux: the font size and the wrap width come in xmm0 and xmm1, the last three (line_clamp
/// and the flag) on the stack, again as C's (read in 2.0.102204: 0x16651380 and its callers)
#[cfg(target_os = "linux")]
type ShapeFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *const u8, f32, *const u8, usize, usize, f32, usize, usize, usize) -> *mut c_void;
#[cfg(target_os = "linux")]
static HOOK: OnceLock<ShapeFn> = OnceLock::new();
static WARNED: AtomicBool = AtomicBool::new(false);
/// For the log, once each: the hook runs, and it coloured marked text
static RAN: AtomicBool = AtomicBool::new(false);
static COLOURED: AtomicBool = AtomicBool::new(false);

/// GPUI's line painter: paint(window, args), args a block the callers fill: the line's paint runs
/// (ptr, len) at 0x10, its text (ptr, len) at one of TEXT_AT (0x50 on 101652, 0x48 on 101989:
/// the painter reads [args+0x48], [args+0x50] into the call that walks the wrap boundaries there; as
/// 101989 on Linux's 102204)
type PaintFn = unsafe extern "C" fn(*mut c_void, *mut u8) -> *mut c_void;
#[cfg(windows)]
static PAINT: OnceLock<GenericDetour<PaintFn>> = OnceLock::new();
#[cfg(target_os = "linux")]
static PAINT: OnceLock<PaintFn> = OnceLock::new();
const ARGS_RUNS: usize = 0x10;
const TEXT_AT: [usize; 2] = [0x48, 0x50];
/// Where this build's painter has the line's text (set before the hook is enabled)
static ARGS_TEXT: AtomicUsize = AtomicUsize::new(0);
/// A `DecorationRun`: 0x5c bytes, its length (u32) at 0x48, its colour (Hsla) at 0x4c (101989 too:
/// the painter walks runs with `add r,0x5c`, adds `[run+0x48]` (u32) to the glyph index, and takes
/// the colour from `[run+0x4c]`, `[run+0x54]`; the line shaper pushes each with the TextRun's
/// length, capped, at 0x48 and its colour, from TextRun+0x10, at 0x4c)
const DEC_SIZE: usize = 0x5c;
const DEC_LEN: usize = 0x48;
const DEC_COLOR: usize = 0x4c;
/// GPUI's file with the line painter on 101652 (its panic locations)
#[cfg(windows)]
const LINE_RS: &[u8] = b"/src\\text_system\\line.rs";
#[cfg(not(windows))]
const LINE_RS: &[u8] = b"/src/text_system/line.rs";
/// GPUI's text element, whose line loop calls the painter for each line (each call followed by
/// its `.log_err()`, a text.rs location)
#[cfg(windows)]
const TEXT_RS: &[u8] = b"/src\\elements\\text.rs";
#[cfg(not(windows))]
const TEXT_RS: &[u8] = b"/src/elements/text.rs";
static PAINT_RAN: AtomicBool = AtomicBool::new(false);
static PAINTED: AtomicBool = AtomicBool::new(false);
static PAINT_WARNED: AtomicBool = AtomicBool::new(false);

/// GPUI's shape_text in this Phoenix
pub fn find(img: &Image) -> Result<usize, String> {
    let s = img.find_rdata(ANCHOR).ok_or("GPUI's TextRun message isn't in this Phoenix")?;
    let lea = img.find_lea(s).ok_or("nothing uses GPUI's TextRun message")?;
    let helper = img.function_start(lea).ok_or("the line shaper has no unwind entry")?;
    let mut callers: Vec<usize> = img.find_calls(helper).into_iter().filter_map(|c| img.function_start(c)).collect();
    callers.sort();
    callers.dedup();
    match callers.as_slice() {
        [f] => Ok(*f),
        other => Err(format!("the line shaper has {} callers, not just shape_text", other.len())),
    }
}

/// `mov [base+disp], reg` (reg rax = 0 or rdx = 2; base rsp or rbp), as a compiler writes it
fn store(rbp: bool, disp: i32, reg: u8) -> Vec<u8> {
    let short = (-128..128).contains(&disp);
    let modrm = (if short { 0x40 } else { 0x80 }) | reg << 3 | if rbp { 5 } else { 4 };
    let mut v = vec![0x48, 0x89, modrm];
    if !rbp {
        v.push(0x24);
    }
    if short {
        v.push(disp as i8 as u8);
    } else {
        v.extend_from_slice(&disp.to_le_bytes());
    }
    v
}

/// The register the painter's block is in (its 2nd argument), as a `lea` of it has it
#[cfg(windows)]
const BLOCK: u8 = 2 << 3;
#[cfg(not(windows))]
const BLOCK: u8 = 6 << 3;

/// A call of the painter puts the line's text (ptr from rax, len from rdx: what GPUI's SharedString
/// gives back) at `text_at` of the block it passes in rdx (Linux: rsi)
unsafe fn passes_text(call: usize, text_at: usize) -> bool {
    let code = std::slice::from_raw_parts(call.saturating_sub(0x200) as *const u8, 0x200);
    // lea rdx, [rsp+d8 | rsp+d32 | rbp+d8 | rbp+d32], at most 0x20 bytes before the call
    let lea = (code.len() - 0x20..=code.len() - 4).rev().find_map(|i| match [code[i], code[i + 1], code[i + 2] ^ BLOCK] {
        [0x48, 0x8d, 0x44] if i + 5 <= code.len() && code[i + 3] == 0x24 => Some((i, false, code[i + 4] as i8 as i32)),
        [0x48, 0x8d, 0x84] if code[i + 3] == 0x24 && i + 8 <= code.len() => Some((i, false, i32::from_le_bytes(code[i + 4..i + 8].try_into().ok()?))),
        [0x48, 0x8d, 0x45] => Some((i, true, code[i + 3] as i8 as i32)),
        [0x48, 0x8d, 0x85] if i + 7 <= code.len() => Some((i, true, i32::from_le_bytes(code[i + 3..i + 7].try_into().ok()?))),
        _ => None,
    });
    let Some((at, rbp, x)) = lea else { return false };
    let before = &code[..at];
    let has = |pat: Vec<u8>| before.windows(pat.len()).any(|w| w == pat.as_slice());
    let text = x + text_at as i32;
    // The text from a SharedString (ptr in rax, len in rdx), or none (an empty &str: ptr 1, len 0)
    (has(store(rbp, text, 0)) && has(store(rbp, text + 8, 2))) || (has(store_imm(rbp, text, 1)) && has(store_imm(rbp, text + 8, 0)))
}

/// `mov qword [base+disp], imm32`
fn store_imm(rbp: bool, disp: i32, imm: i32) -> Vec<u8> {
    let mut v = store(rbp, disp, 0);
    v[1] = 0xc7;
    v.extend_from_slice(&imm.to_le_bytes());
    v
}

/// The functions with panic locations in GPUI's source file `suffix`
fn fns_of(img: &Image, suffix: &[u8]) -> Vec<usize> {
    let locs: Vec<usize> = img.panic_locations(suffix).into_iter().map(|l| l.0).collect();
    let mut fns: Vec<usize> = if locs.is_empty() { vec![] } else { img.find_leas(&locs).into_iter().filter_map(|a| img.function_start(a)).collect() };
    fns.sort();
    fns.dedup();
    fns
}

/// The functions `f` calls
#[cfg(not(windows))]
fn callees(img: &Image, f: usize) -> Vec<usize> {
    crate::frame::calls_in(img, f).into_iter().map(|c| c.1).collect()
}

/// The functions `f` calls directly (E8 rel32 to the start of a function)
#[cfg(windows)]
fn callees(img: &Image, f: usize) -> Vec<usize> {
    let Some((s, e)) = img.function_bounds(f) else { return vec![] };
    let (ts, tn) = img.text;
    let mut out = Vec::new();
    for a in s..e.saturating_sub(5) {
        if unsafe { *(a as *const u8) } == 0xe8 {
            let t = img.rel32_target(a + 1);
            if t >= ts && t < ts + tn && !out.contains(&t) && img.function_start(t) == Some(t) {
                out.push(t);
            }
        }
    }
    out
}

/// What the line painter does with its block, in its first 0x1000 bytes: `imul r64, [base+0x18],
/// 0x5c` (the paint runs' end: their count times a `DecorationRun`'s size, so (ptr, len) at 0x10),
/// and, of TEXT_AT, each `at` it reads two words from off that same base (`mov r64, [base+at]` and
/// `[base+at+8]`). Empty when it isn't that.
fn block_reads(code: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    for i in 0..code.len().saturating_sub(5) {
        let (rex, m) = (code[i], code[i + 2]);
        // REX.W (B for r8..r15), imul r64, r/m64, imm8 with [base+disp8] (no SIB)
        if rex & 0xfa != 0x48 || code[i + 1] != 0x6b || m >> 6 != 1 || m & 7 == 4 || code[i + 3] != ARGS_RUNS as u8 + 8 || code[i + 4] != DEC_SIZE as u8 {
            continue;
        }
        let reads = |d: usize| code.windows(4).any(|w| w[0] & 0xfb == rex & 0xfb && w[1] == 0x8b && w[2] >> 6 == 1 && w[2] & 7 == m & 7 && w[3] as usize == d);
        for at in TEXT_AT {
            if reads(at) && reads(at + 8) && !out.contains(&at) {
                out.push(at);
            }
        }
    }
    out
}

unsafe fn reads_block(img: &Image, f: usize) -> Vec<usize> {
    match img.function_bounds(f) {
        Some((s, e)) if s == f => block_reads(std::slice::from_raw_parts(f as *const u8, (e - f).min(0x1000))),
        _ => vec![],
    }
}

/// GPUI's line painter in this Phoenix, and where its block has the line's text: of the functions
/// with line.rs's panic locations or that text.rs's functions call, the ones that use a block as
/// the painter does (`block_reads`), and of those the one every caller hands the line's text
/// where it reads it (paint_line_background gets the text elsewhere, and no runs' count at 0x18),
/// and only if exactly one function and one place fit
pub fn find_painter(img: &Image) -> Result<(usize, usize), String> {
    let mut fns = fns_of(img, LINE_RS);
    let text = fns_of(img, TEXT_RS);
    if fns.is_empty() && text.is_empty() {
        return Err("GPUI's line.rs and text.rs aren't in this Phoenix".into());
    }
    for &f in &text {
        fns.extend(callees(img, f));
    }
    fns.sort();
    fns.dedup();
    let alike: Vec<(usize, Vec<usize>)> = fns.iter().filter_map(|&f| Some((f, unsafe { reads_block(img, f) })).filter(|(_, at)| !at.is_empty())).collect();
    if alike.is_empty() {
        return Err(format!("none of the {} functions in GPUI's line.rs or called from text.rs takes the line painter's block", fns.len()));
    }
    let mut painters = Vec::new();
    for (f, ats) in &alike {
        let calls = img.find_calls(*f);
        for &at in ats {
            if !calls.is_empty() && calls.iter().all(|&c| unsafe { passes_text(c, at) }) {
                painters.push((*f, at));
            }
        }
    }
    match painters.as_slice() {
        [p] => Ok(*p),
        [] => Err(format!("none of the {} functions that look like GPUI's line painter is called with the line's text as expected", alike.len())),
        more => Err(format!("{} functions (or places for the text) look like GPUI's line painter", more.len())),
    }
}

/// (each hook on its own: text that's shaped with its runs, and lines that are painted with theirs)
#[cfg(target_os = "linux")]
pub unsafe fn install(img: &Image) -> Result<(), String> {
    match find(img).and_then(|f| crate::hook::install(&HOOK, img, f, shape_hook as ShapeFn).map(|_| f)) {
        Ok(f) => log(&format!("pages: colouring plugins' text in GPUI's shape_text at {:#x}", f - img.base)),
        Err(e) => log(&format!("pages: GPUI's shape_text isn't hooked: {e}")),
    }
    let (f, at) = find_painter(img)?;
    ARGS_TEXT.store(at, Ordering::Relaxed);
    crate::hook::install(&PAINT, img, f, paint_hook as PaintFn)?;
    log(&format!("pages: colouring plugins' text in GPUI's line painter at {:#x} (text at {at:#x})", f - img.base));
    Ok(())
}

#[cfg(windows)]
pub unsafe fn install(img: &Image) -> Result<(), String> {
    // shape_text: text shaped with its runs; colour counts as on when the painter is hooked
    match find(img).and_then(|f| {
        let d = GenericDetour::<ShapeFn>::new(std::mem::transmute::<usize, ShapeFn>(f), shape_hook).map_err(|e| format!("hook: {e}"))?;
        let _ = HOOK.set(d);
        HOOK.get().ok_or("hook: not kept")?.enable().map_err(|e| e.to_string())?;
        Ok(f)
    }) {
        Ok(f) => log(&format!("pages: colouring plugins' text in GPUI's shape_text at {:#x}", f - img.base)),
        Err(e) => log(&format!("pages: GPUI's shape_text isn't hooked: {e}")),
    }
    let (f, at) = find_painter(img)?;
    ARGS_TEXT.store(at, Ordering::Relaxed);
    let d = GenericDetour::<PaintFn>::new(std::mem::transmute::<usize, PaintFn>(f), paint_hook).map_err(|e| format!("hook: {e}"))?;
    let _ = PAINT.set(d);
    PAINT.get().ok_or("hook: not kept")?.enable().map_err(|e| e.to_string())?;
    log(&format!("pages: colouring plugins' text in GPUI's line painter at {:#x} (text at {at:#x})", f - img.base));
    Ok(())
}

/// The text of the SharedString GPUI passes shape_text: on every text of every frame, so unchecked
unsafe fn shared_str<'a>(s: *const u8) -> Option<&'a [u8]> {
    crate::gpui_abi::passed_smol_bytes(s, (1 << 24) - 1)
}

fn has_marker(text: &[u8]) -> bool {
    text.windows(RED.len()).any(|w| w == RED)
}

/// Discord's red for text, as light or dark as the text it replaces (dark theme: light text)
fn red(was: [f32; 4]) -> [f32; 4] {
    let l = if was[2] > 0.5 { 0.66 } else { 0.47 };
    [0.9975, 0.86, l, was[3]]
}

/// The runs, red, when they're what this GPUI's runs look like for this text
unsafe fn reddened(text: &[u8], runs: *const u8, n: usize) -> Option<Vec<u8>> {
    if runs.is_null() || n == 0 || n > 10_000 {
        return None;
    }
    let mut v = std::slice::from_raw_parts(runs, n * RUN_SIZE).to_vec();
    let mut total = 0usize;
    for r in v.chunks_exact_mut(RUN_SIZE) {
        total = total.checked_add(usize::from_le_bytes(r[RUN_LEN..RUN_LEN + 8].try_into().ok()?))?;
        let mut c = [0f32; 4];
        for (i, x) in c.iter_mut().enumerate() {
            *x = f32::from_le_bytes(r[RUN_COLOR + i * 4..RUN_COLOR + i * 4 + 4].try_into().ok()?);
        }
        if !c.iter().all(|x| (0.0..=1.0).contains(x)) {
            return None;
        }
        for (i, x) in red(c).iter().enumerate() {
            r[RUN_COLOR + i * 4..RUN_COLOR + i * 4 + 4].copy_from_slice(&x.to_le_bytes());
        }
    }
    (total == text.len()).then_some(v)
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn shape_hook(out: *mut c_void, this: *mut c_void, text: *const u8, size: f32, runs: *const u8, n: usize, a7: usize, a8: usize, a9: usize, a10: usize, a11: usize) -> *mut c_void {
    let red = red_runs(text, runs, n);
    // GPUI reads the runs during the call only (it copies what it keeps)
    let runs = red.as_ref().map_or(runs, |v| v.as_ptr());
    HOOK.get().unwrap().call(out, this, text, size, runs, n, a7, a8, a9, a10, a11)
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn shape_hook(out: *mut c_void, this: *mut c_void, text: *const u8, size: f32, runs: *const u8, n: usize, a7: usize, wrap: f32, a9: usize, a10: usize, a11: usize) -> *mut c_void {
    let red = red_runs(text, runs, n);
    let runs = red.as_ref().map_or(runs, |v| v.as_ptr());
    HOOK.get().unwrap()(out, this, text, size, runs, n, a7, wrap, a9, a10, a11)
}

/// The runs GPUI gets instead, when the text to be shaped is marked
unsafe fn red_runs(text: *const u8, runs: *const u8, n: usize) -> Option<Vec<u8>> {
    crate::cost::ui(crate::cost::Group::Text, || std::panic::catch_unwind(|| {
        if !RAN.swap(true, Ordering::Relaxed) {
            log("pages: GPUI is shaping text through Evi");
        }
        let t = shared_str(text)?;
        #[cfg(windows)]
        crate::trace::drawn("shape_text", t);
        if !has_marker(t) {
            return None;
        }
        match reddened(t, runs, n) {
            Some(v) => {
                if !COLOURED.swap(true, Ordering::Relaxed) {
                    log(&format!("pages: coloured marked text red ({n} runs)"));
                }
                Some(v)
            }
            None => {
                if !WARNED.swap(true, Ordering::Relaxed) {
                    log("pages: marked text left as it is: GPUI's text runs don't look as expected here");
                }
                None
            }
        }
    }))
    .ok()
    .flatten()
}

/// The line's paint runs, red, when they're what this GPUI's paint runs look like for this text
unsafe fn reddened_paint(text_len: usize, runs: *const u8, n: usize) -> Option<Vec<u8>> {
    if runs.is_null() || n == 0 || n > 10_000 {
        return None;
    }
    let mut v = std::slice::from_raw_parts(runs, n * DEC_SIZE).to_vec();
    let mut total = 0usize;
    for r in v.chunks_exact_mut(DEC_SIZE) {
        total += u32::from_le_bytes(r[DEC_LEN..DEC_LEN + 4].try_into().ok()?) as usize;
        let mut c = [0f32; 4];
        for (i, x) in c.iter_mut().enumerate() {
            *x = f32::from_le_bytes(r[DEC_COLOR + i * 4..DEC_COLOR + i * 4 + 4].try_into().ok()?);
        }
        if !c.iter().all(|x| (0.0..=1.0).contains(x)) {
            return None;
        }
        for (i, x) in red(c).iter().enumerate() {
            r[DEC_COLOR + i * 4..DEC_COLOR + i * 4 + 4].copy_from_slice(&x.to_le_bytes());
        }
    }
    (total == text_len).then_some(v)
}

unsafe extern "C" fn paint_hook(window: *mut c_void, args: *mut u8) -> *mut c_void {
    #[cfg(windows)]
    let orig = |window, args| PAINT.get().unwrap().call(window, args);
    #[cfg(target_os = "linux")]
    let orig = *PAINT.get().unwrap();
    let replacement = crate::cost::ui(crate::cost::Group::Text, || std::panic::catch_unwind(|| {
        if !PAINT_RAN.swap(true, Ordering::Relaxed) {
            log("pages: GPUI is painting lines through Evi");
        }
        let at = ARGS_TEXT.load(Ordering::Relaxed);
        if args.is_null() || at == 0 {
            return None;
        }
        let text = *(args.add(at) as *const *const u8);
        let len = *(args.add(at + 8) as *const usize);
        if !text.is_null() && len < 1 << 24 {
            #[cfg(windows)]
            crate::trace::drawn("the line painter", std::slice::from_raw_parts(text, len));
        }
        if text.is_null() || len < RED.len() || len >= 1 << 24 || !has_marker(std::slice::from_raw_parts(text, len)) {
            return None;
        }
        let runs = *(args.add(ARGS_RUNS) as *const *const u8);
        let n = *(args.add(ARGS_RUNS + 8) as *const usize);
        match reddened_paint(len, runs, n) {
            Some(v) => {
                if !PAINTED.swap(true, Ordering::Relaxed) {
                    log(&format!("pages: painted a marked line red ({n} runs)"));
                }
                Some(v)
            }
            None => {
                if !PAINT_WARNED.swap(true, Ordering::Relaxed) {
                    log(&format!("pages: marked line left as it is: its {n} paint runs don't cover its {len} bytes as expected"));
                }
                None
            }
        }
    }))
    .ok()
    .flatten();
    if let Some(v) = replacement {
        // The painter reads the runs during the call only; the block is the caller's, so it's put back
        let runs = args.add(ARGS_RUNS) as *mut *const u8;
        let was = *runs;
        *runs = v.as_ptr();
        let r = orig(window, args);
        *runs = was;
        return r;
    }
    orig(window, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_runs_and_calls() {
        let text = "hi \u{2005}\u{200A}\u{2005}".as_bytes();
        let mut r = vec![0u8; DEC_SIZE * 2];
        for (k, len) in [(0usize, 3u32), (1, text.len() as u32 - 3)] {
            let b = k * DEC_SIZE;
            r[b + DEC_LEN..b + DEC_LEN + 4].copy_from_slice(&len.to_le_bytes());
            for (i, x) in [0.6f32, 0.05, 0.3, 1.0].iter().enumerate() {
                r[b + DEC_COLOR + i * 4..b + DEC_COLOR + i * 4 + 4].copy_from_slice(&x.to_le_bytes());
            }
        }
        let v = unsafe { reddened_paint(text.len(), r.as_ptr(), 2) }.unwrap();
        assert_eq!(f32::from_le_bytes(v[DEC_SIZE + DEC_COLOR + 8..DEC_SIZE + DEC_COLOR + 12].try_into().unwrap()), 0.47);
        assert!(unsafe { reddened_paint(text.len() + 1, r.as_ptr(), 2) }.is_none());
        // The two kinds of call on 101652: a [rbp+0x70] block (text at rbp+0xc0), a [rsp+0x40] one (rsp+0x90)
        assert_eq!(store(true, 0xc0, 0), [0x48, 0x89, 0x85, 0xc0, 0, 0, 0]);
        assert_eq!(store(false, 0x98, 2), [0x48, 0x89, 0x94, 0x24, 0x98, 0, 0, 0]);
        assert_eq!(store(false, 0x50, 2), [0x48, 0x89, 0x54, 0x24, 0x50]);
        let mut code = vec![0x90u8; 0x200];
        code[0x100..0x108].copy_from_slice(&store(false, 0x90, 0));
        code[0x110..0x118].copy_from_slice(&store(false, 0x98, 2));
        code[0x1f0..0x1f5].copy_from_slice(&[0x48, 0x8d, 0x44 | BLOCK, 0x24, 0x40]);
        assert!(unsafe { passes_text(code.as_ptr() as usize + code.len(), 0x50) });
        assert!(!unsafe { passes_text(code.as_ptr() as usize + code.len(), 0x48) });
        code[0x110 + 4] = 0xa0;
        assert!(!unsafe { passes_text(code.as_ptr() as usize + code.len(), 0x50) });
        // A line with no text: mov qword [rsp+0x88],1 / mov qword [rsp+0x90],0, block at rsp+0x38
        assert_eq!(store_imm(false, 0x88, 1), [0x48, 0xc7, 0x84, 0x24, 0x88, 0, 0, 0, 1, 0, 0, 0]);
        code.fill(0x90);
        code[0x100..0x10c].copy_from_slice(&store_imm(false, 0x88, 1));
        code[0x110..0x11c].copy_from_slice(&store_imm(false, 0x90, 0));
        code[0x1fb..0x200].copy_from_slice(&[0x48, 0x8d, 0x44 | BLOCK, 0x24, 0x38]);
        assert!(unsafe { passes_text(code.as_ptr() as usize + code.len(), 0x50) });
        // 101989's ShapedLine::paint (0xcf58b00): block at rsp+0x48, text at rsp+0x90 (block+0x48)
        code.fill(0x90);
        code[0x100..0x108].copy_from_slice(&[0x48, 0x89, 0x84, 0x24, 0x90, 0, 0, 0]);
        code[0x108..0x110].copy_from_slice(&[0x48, 0x89, 0x94, 0x24, 0x98, 0, 0, 0]);
        code[0x1f0..0x1f5].copy_from_slice(&[0x48, 0x8d, 0x44 | BLOCK, 0x24, 0x48]);
        assert!(unsafe { passes_text(code.as_ptr() as usize + code.len(), 0x48) });
        assert!(!unsafe { passes_text(code.as_ptr() as usize + code.len(), 0x50) });
    }

    #[test]
    fn painter_block() {
        // 101989's painter (0xb8379f0, args in rsi): imul rax,[rsi+0x18],0x5c ... mov rdx,[rsi+0x48];
        // mov r8,[rsi+0x50] ... mov rax,[rsi+0x58]: both places read, the callers decide
        let mut code = vec![0x90u8; 0x300];
        code[0x231..0x236].copy_from_slice(&[0x48, 0x6b, 0x46, 0x18, 0x5c]);
        code[0x2ce..0x2d2].copy_from_slice(&[0x48, 0x8b, 0x56, 0x48]);
        code[0x2d2..0x2d6].copy_from_slice(&[0x4c, 0x8b, 0x46, 0x50]);
        assert_eq!(block_reads(&code), vec![0x48]);
        code[0x2f0..0x2f4].copy_from_slice(&[0x48, 0x8b, 0x46, 0x58]);
        assert_eq!(block_reads(&code), vec![0x48, 0x50]);
        // The text read off another register (rdi) doesn't count
        code[0x2ce..0x2d2].copy_from_slice(&[0x48, 0x8b, 0x57, 0x48]);
        assert_eq!(block_reads(&code), vec![0x50]);
        // No runs' count times a DecorationRun's size: not the painter
        code[0x231 + 4] = 0x58;
        assert!(block_reads(&code).is_empty());
        // 101652's (args in rdi): imul rax,[rdi+0x18],0x5c; mov rax,[rdi+0x48/0x50/0x58]
        let mut old = vec![0x90u8; 0x200];
        old[0x10..0x15].copy_from_slice(&[0x48, 0x6b, 0x47, 0x18, 0x5c]);
        old[0x40..0x44].copy_from_slice(&[0x48, 0x8b, 0x47, 0x50]);
        old[0x50..0x54].copy_from_slice(&[0x48, 0x8b, 0x47, 0x58]);
        assert_eq!(block_reads(&old), vec![0x50]);
    }

    fn run(len: usize, c: [f32; 4]) -> Vec<u8> {
        let mut r = vec![0u8; RUN_SIZE];
        r[RUN_LEN..RUN_LEN + 8].copy_from_slice(&len.to_le_bytes());
        for (i, x) in c.iter().enumerate() {
            r[RUN_COLOR + i * 4..RUN_COLOR + i * 4 + 4].copy_from_slice(&x.to_le_bytes());
        }
        r
    }

    #[test]
    fn reddens_only_what_fits() {
        let text = "hi \u{2005}\u{200A}\u{2005}".as_bytes();
        assert!(has_marker(text) && !has_marker(b"hi"));
        let runs = [run(3, [0.6, 0.05, 0.9, 1.0]), run(text.len() - 3, [0.6, 0.05, 0.9, 1.0])].concat();
        let v = unsafe { reddened(text, runs.as_ptr(), 2) }.unwrap();
        let l = f32::from_le_bytes(v[RUN_COLOR + 8..RUN_COLOR + 12].try_into().unwrap());
        assert_eq!(l, 0.66);
        assert_eq!(&v[RUN_LEN..RUN_LEN + 8], &3usize.to_le_bytes());
        // Lengths that don't add up, or colours that aren't: left alone
        assert!(unsafe { reddened(text, runs.as_ptr(), 1) }.is_none());
        let odd = run(text.len(), [7.0, 0.0, 0.0, 1.0]);
        assert!(unsafe { reddened(text, odd.as_ptr(), 1) }.is_none());
        // SharedString: inline, and static
        let mut inline = [0u8; 24];
        inline[0] = 2;
        inline[1..3].copy_from_slice(b"ok");
        assert_eq!(unsafe { shared_str(inline.as_ptr()) }, Some(&b"ok"[..]));
        let s: &'static str = "static text";
        let mut st = [0u8; 24];
        st[0] = 0x18;
        st[8..16].copy_from_slice(&(s.as_ptr() as usize).to_le_bytes());
        st[16..24].copy_from_slice(&s.len().to_le_bytes());
        assert_eq!(unsafe { shared_str(st.as_ptr()) }, Some(s.as_bytes()));
    }
}
