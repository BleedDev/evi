//! Evidence for porting to a new Phoenix build: who calls a function, and whether text a plugin
//! marked reaches it. Off unless %TEMP%\evi_trace.txt lists functions (one RVA per line, hex), so
//! it never runs for people using Evi; a developer lists the functions a port is unsure about,
//! restarts Phoenix once, does the thing in Phoenix, and reads the log.
//!
//! Each listed function gets a stub in front of it that keeps every register and the stack as they
//! are, calls `seen`, then runs the function. `seen` logs the first calls' call stacks (unwound
//! with Windows' own unwinder from the function's entry, so Phoenix's frames are walked exactly),
//! and any argument (or a pointer in the first 0x80 bytes an argument points to) that is a string
//! with `evi_plugin::HIDE` in it: which argument, where, and the string's shape (never its text).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use retour::RawDetour;
use windows::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS};

use crate::log;
use crate::scan::Image;
use crate::tint::{alloc_near, Asm};

/// The marker plugins put before text Phoenix shows but must never edit (evi_plugin::HIDE)
const HIDE: &[u8] = "\u{2005}\u{2005}\u{200A}".as_bytes();

struct Traced {
    rva: usize,
    calls: AtomicU32,
    marked: AtomicU32,
}

static LIST: OnceLock<Vec<Traced>> = OnceLock::new();
static PHX: OnceLock<(usize, usize, usize)> = OnceLock::new();
/// Kept so the detours stay in place
static mut HOOKS: Vec<RawDetour> = Vec::new();

/// How many calls of each function get their stack logged, and how many marked calls
const STACKS: u32 = 3;
const MARKS: u32 = 6;
/// Calls of a function after which its arguments are no longer searched (a function drawn every
/// frame shouldn't slow Phoenix down for the rest of the session)
const SEARCHED: u32 = 50_000;

#[repr(C)]
struct RuntimeFunction {
    begin: u32,
    end: u32,
    unwind: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, history: *mut c_void) -> *const RuntimeFunction;
    fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut *mut c_void, hash: *mut u32) -> u16;
    fn RtlVirtualUnwind(kind: u32, base: u64, pc: u64, f: *const RuntimeFunction, ctx: *mut Ctx, data: *mut *mut c_void, frame: *mut u64, ptrs: *mut c_void) -> *mut c_void;
}

/// Windows' CONTEXT on x64 (only the fields read here are named)
#[repr(C, align(16))]
struct Ctx {
    head: [u64; 6],
    flags: u32,
    mxcsr: u32,
    segs: [u16; 6],
    eflags: u32,
    dr: [u64; 6],
    rax: u64,
    rcx: u64,
    rdx: u64,
    rbx: u64,
    rsp: u64,
    rbp: u64,
    rsi: u64,
    rdi: u64,
    r: [u64; 8],
    rip: u64,
    rest: [u8; 976],
}

/// The functions listed in %TEMP%\evi_trace.txt, as RVAs
fn wanted() -> Vec<usize> {
    let Ok(s) = std::fs::read_to_string(std::env::temp_dir().join("evi_trace.txt")) else { return vec![] };
    s.lines()
        .filter_map(|l| {
            let l = l.split('#').next()?.trim();
            usize::from_str_radix(l.trim_start_matches("0x"), 16).ok()
        })
        .collect()
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let rvas = wanted();
    if rvas.is_empty() {
        return Ok(());
    }
    let _ = PHX.set((img.base, img.text.0, img.text.0 + img.text.1));
    let list: Vec<Traced> = rvas.iter().map(|&rva| Traced { rva, calls: AtomicU32::new(0), marked: AtomicU32::new(0) }).collect();
    let _ = LIST.set(list);
    let mut done = Vec::new();
    for (i, &rva) in rvas.iter().enumerate() {
        match hook(img, i, rva) {
            Ok(()) => done.push(format!("{rva:#x}")),
            Err(e) => log(&format!("trace: {rva:#x} not traced: {e}")),
        }
    }
    log(&format!("trace: tracing {}", done.join(", ")));
    Ok(())
}

unsafe fn hook(img: &Image, i: usize, rva: usize) -> Result<(), String> {
    on_entry(img, img.base + rva, i as u32, seen)
}

/// What `on_entry` calls: (tag, the function's entry rsp (its return address at [rsp]), rbp, the
/// argument registers kept by the stub, from its lowest address: r9, r8, rdx, rcx)
pub(crate) type EntryFn = unsafe extern "win64" fn(u32, usize, usize, *const usize);

/// Has `f(tag, ...)` called each time Phoenix's function `target` is, before it runs, with every
/// register and the stack as they were (so stack arguments stay where the function looks for them)
pub(crate) unsafe fn on_entry(img: &Image, target: usize, tag: u32, f: EntryFn) -> Result<(), String> {
    if img.function_start(target) != Some(target) {
        return Err("not a function's start".into());
    }
    let i = tag;
    let cave = alloc_near(img.base).ok_or("no memory near Phoenix's code")? as usize;
    let seen_slot = cave + 0x800;
    let tramp_slot = cave + 0x808;
    *(seen_slot as *mut usize) = f as usize;
    let mut a = Asm { base: cave, buf: Vec::new() };
    // On entry rsp is 8 off 16. Keep the argument registers, rax, r10, r11 (7 pushes: aligned)
    a.raw(&[0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x50, 0x41, 0x52, 0x41, 0x53]);
    a.raw(&[0x48, 0x81, 0xec, 0x80, 0x00, 0x00, 0x00]); // sub rsp,0x80
    for (n, off) in [(0u8, 0x20u8), (1, 0x30), (2, 0x40), (3, 0x50)] {
        a.raw(&[0xf3, 0x0f, 0x7f, 0x44 | (n << 3), 0x24, off]); // movdqu [rsp+off],xmmN
    }
    // seen(index, entry rsp, rbp, args): the entry rsp is rsp + 0x80 + 7*8
    a.raw(&[0xb9]);
    a.raw(&i.to_le_bytes()); // mov ecx,tag
    a.raw(&[0x48, 0x8d, 0x94, 0x24, 0xb8, 0x00, 0x00, 0x00]); // lea rdx,[rsp+0xb8]
    a.raw(&[0x49, 0x89, 0xe8]); // mov r8,rbp
    a.raw(&[0x4c, 0x8d, 0x8c, 0x24, 0x98, 0x00, 0x00, 0x00]); // lea r9,[rsp+0x98]: the kept rcx..r9
    a.rip(&[0xff, 0x15], seen_slot, &[])?; // call [seen]
    for (n, off) in [(0u8, 0x20u8), (1, 0x30), (2, 0x40), (3, 0x50)] {
        a.raw(&[0xf3, 0x0f, 0x6f, 0x44 | (n << 3), 0x24, off]); // movdqu xmmN,[rsp+off]
    }
    a.raw(&[0x48, 0x81, 0xc4, 0x80, 0x00, 0x00, 0x00]); // add rsp,0x80
    a.raw(&[0x41, 0x5b, 0x41, 0x5a, 0x58, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59]);
    a.rip(&[0xff, 0x25], tramp_slot, &[])?; // jmp [trampoline]
    std::ptr::copy_nonoverlapping(a.buf.as_ptr(), cave as *mut u8, a.buf.len());
    let d = RawDetour::new(target as *const (), cave as *const ()).map_err(|e| e.to_string())?;
    *(tramp_slot as *mut usize) = d.trampoline() as *const () as usize;
    d.enable().map_err(|e| e.to_string())?;
    #[allow(static_mut_refs)]
    HOOKS.push(d);
    Ok(())
}

/// The registers kept by the stub, from its lowest address: r9, r8, rdx, rcx (pushed rcx first)
unsafe extern "win64" fn seen(i: u32, rsp: usize, rbp: usize, regs: *const usize) {
    let Some(t) = LIST.get().and_then(|l| l.get(i as usize)) else { return };
    let n = t.calls.fetch_add(1, Ordering::Relaxed);
    if n < STACKS {
        log(&format!("trace: {:#x} call {} from {}", t.rva, n + 1, stack(rsp, rbp)));
    } else if n < 200_000 {
        // Each new path (its first 12 frames) after those, up to 60: a rare caller shows up even
        // when the function is called all the time
        use std::collections::HashSet;
        use std::sync::Mutex;
        static PATHS: Mutex<Option<HashSet<String>>> = Mutex::new(None);
        let st = stack(rsp, rbp);
        let key: String = st.split(' ').take(12).collect::<Vec<_>>().join(" ");
        if let Ok(mut g) = PATHS.lock() {
            let set = g.get_or_insert_with(HashSet::new);
            if set.len() < 60 && set.insert(key) {
                log(&format!("trace: {:#x} call {} from a new path: {}", t.rva, n + 1, st));
            }
        }
    }
    if n >= SEARCHED || t.marked.load(Ordering::Relaxed) >= MARKS {
        return;
    }
    let args = [*regs.add(3), *regs.add(2), *regs.add(1), *regs];
    let names = ["rcx", "rdx", "r8", "r9"];
    for (k, &arg) in args.iter().enumerate() {
        if let Some(found) = marked_at(arg) {
            if t.marked.fetch_add(1, Ordering::Relaxed) < MARKS {
                log(&format!("trace: {:#x} gets marked text in {}{found} (call {}), from {}", t.rva, names[k], n + 1, stack(rsp, rbp)));
            }
            return;
        }
    }
}

fn readable(p: usize, len: usize) -> bool {
    if p < 0x10000 || p.checked_add(len).is_none() {
        return false;
    }
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    let got = unsafe { VirtualQuery(Some(p as *const c_void), &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
    got != 0
        && mbi.State == MEM_COMMIT
        && (mbi.Protect.0 & (PAGE_NOACCESS.0 | PAGE_GUARD.0)) == 0
        && p + len <= mbi.BaseAddress as usize + mbi.RegionSize
}

/// Where `arg` (a pointer) leads to marked text: "+0x8: (ptr, len) len 40, marker at 12"
unsafe fn marked_at(arg: usize) -> Option<String> {
    if !readable(arg, 0x88) {
        return None;
    }
    for off in (0..0x80).step_by(8) {
        let p = *((arg + off) as *const usize);
        let len = *((arg + off + 8) as *const usize);
        if (HIDE.len()..=0x10000).contains(&len) && readable(p, len) {
            let s = std::slice::from_raw_parts(p as *const u8, len);
            if let Some(at) = s.windows(HIDE.len()).position(|w| w == HIDE) {
                let before = if off >= 8 { *((arg + off - 8) as *const usize) } else { 0 };
                return Some(format!("+{off:#x}: (ptr, len) len {len}, marker at {at}, word before {before:#x}"));
            }
        }
    }
    None
}

/// Phoenix's frames from a function's entry (its return address at [rsp]), as RVAs
unsafe fn stack(rsp: usize, rbp: usize) -> String {
    let Some(&(base, lo, hi)) = PHX.get() else { return String::new() };
    let mut ctx: Ctx = std::mem::zeroed();
    ctx.rip = *(rsp as *const u64);
    ctx.rsp = rsp as u64 + 8;
    ctx.rbp = rbp as u64;
    let mut out = Vec::new();
    for _ in 0..24 {
        let pc = ctx.rip as usize;
        out.push(if (lo..hi).contains(&pc) { format!("{:#x}", pc - base) } else { "-".into() });
        let mut ib = 0u64;
        let f = RtlLookupFunctionEntry(ctx.rip, &mut ib, std::ptr::null_mut());
        if f.is_null() {
            break;
        }
        let mut data = std::ptr::null_mut();
        let mut frame = 0u64;
        RtlVirtualUnwind(0, ib, ctx.rip, f, &mut ctx, &mut data, &mut frame, std::ptr::null_mut());
        if ctx.rip == 0 || !readable(ctx.rsp as usize, 8) {
            break;
        }
    }
    out.join(" ")
}

static DRAWN: AtomicU32 = AtomicU32::new(0);

/// GPUI's text hooks hand every line here when tracing: a line with marked text gets its call
/// stack logged (the first few), to see which of Phoenix's views draws it
pub fn drawn(what: &str, text: &[u8]) {
    if LIST.get().is_none() || text.len() < HIDE.len() || !text.windows(HIDE.len()).any(|w| w == HIDE) {
        return;
    }
    if DRAWN.fetch_add(1, Ordering::Relaxed) >= 8 {
        return;
    }
    let Some(&(base, lo, hi)) = PHX.get() else { return };
    let mut frames = [std::ptr::null_mut(); 40];
    let n = unsafe { RtlCaptureStackBackTrace(1, 40, frames.as_mut_ptr(), std::ptr::null_mut()) } as usize;
    let s: Vec<String> = frames[..n].iter().map(|&f| f as usize).map(|a| if (lo..hi).contains(&a) { format!("{:#x}", a - base) } else { "-".into() }).collect();
    let at = text.windows(HIDE.len()).position(|w| w == HIDE).unwrap_or(0);
    log(&format!("trace: {what} draws marked text ({} bytes, marker at {at}), from {}", text.len(), s.join(" ")));
}

/// Whether a developer is tracing (%TEMP%\evi_trace.txt lists functions)
pub fn on() -> bool {
    LIST.get().is_some()
}
