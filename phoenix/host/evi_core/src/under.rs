//! A line under people's names in Phoenix's DM list, from plugins (`Plugin::under_name`: Last
//! Seen's "Last seen 3h ago"), drawn by Phoenix itself where it puts a group DM's "2 Members".
//!
//! Each DM row asks one small function for that line: (out, is a group, member count, system DM
//! kind) -> Option<SharedString> (None: out's first byte 0xff). It's the one function with both
//! the members line ("{members, plural, =0 {No Members} ...") and the system DM lines
//! ("SYSTEM_DM_CHANGELOG_STATUS") in it, so it's found by Discord's own strings, on any build.
//! Evi wraps it: when Phoenix has no line for a 1:1 DM, plugins may give one, handed back as a
//! Phoenix-owned SmolStr on the verified build. Older clients get bounded static strings.
//!
//! Who the row is for: the row's own function (the line's one caller) is seen on entry (its third
//! argument is the row's model, as Phoenix reads it there), and the model holds the DM's channel
//! id; Discord's READY and channel events say who each 1:1 DM is with (discord.rs). Found once by
//! value, not by offset: the first ids in the model that are a known DM, or someone you have a
//! DM with.
//!
//! On Linux the row's function isn't seen on entry (all calls of it are direct ones, and only
//! pointers are changed there). It puts its model on the stack first thing and takes it from there
//! right before it asks for the line, so the line's hook reads it from there. Where that is, is read
//! from the row's code (`model_slot`).

#[cfg(windows)]
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicUsize;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::log;
use crate::scan::Image;

const MEMBERS: &[u8] = b"{members, plural, =0 {No Members}";
const SYSTEM: &[u8] = b"SYSTEM_DM_CHANGELOG_STATUS";

/// (out, is a group, member count, system DM kind) -> out
#[cfg(windows)]
type LineFn = unsafe extern "win64" fn(*mut u8, usize, usize, usize) -> *mut u8;
#[cfg(windows)]
static LINE: OnceLock<retour::GenericDetour<LineFn>> = OnceLock::new();
#[cfg(target_os = "linux")]
type LineFn = unsafe extern "C" fn(*mut u8, usize, usize, usize) -> *mut u8;
#[cfg(target_os = "linux")]
static LINE: OnceLock<LineFn> = OnceLock::new();

/// Where the row keeps its model on the stack while it asks for the line
#[cfg(target_os = "linux")]
static MODEL_AT: AtomicUsize = AtomicUsize::new(0);
/// Where a row's model has its channel's id, plus 1, once one was found there by value (0: not yet)
#[cfg(target_os = "linux")]
static CHANNEL_AT: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
thread_local! {
    /// The row being built on this thread: its model
    static ROW: Cell<usize> = const { Cell::new(0) };
}

static WORKS: AtomicBool = AtomicBool::new(false);
static SAID: AtomicBool = AtomicBool::new(false);

/// The line's function and the row's (its one caller)
pub fn find(img: &Image) -> Result<(usize, usize), String> {
    let fns = |needle: &[u8]| -> HashSet<usize> {
        let at = img.find_bytes_anywhere(needle);
        if at.is_empty() {
            return HashSet::new();
        }
        img.find_leas(&at).into_iter().filter_map(|a| img.function_start(a)).collect()
    };
    let both: Vec<usize> = fns(MEMBERS).intersection(&fns(SYSTEM)).copied().collect();
    let [line] = both[..] else { return Err(format!("the DM list's line under names wasn't found ({} candidates)", both.len())) };
    let mut rows: Vec<usize> = img.find_calls(line).into_iter().filter_map(|c| img.function_start(c)).collect();
    rows.sort();
    rows.dedup();
    let [row] = rows[..] else { return Err(format!("the DM row isn't the line's one caller ({} callers)", rows.len())) };
    Ok((line, row))
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let mut err = String::new();
    let found = img.memo_addrs(
        "under:dm1",
        |f| img.function_start(f) == Some(f),
        || match find(img) {
            Ok((line, row)) => vec![line, row],
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    let [line, row] = found[..] else { return Err(err) };
    #[cfg(windows)]
    {
        crate::trace::on_entry(img, row, 0, row_entry)?;
        let d = retour::GenericDetour::<LineFn>::new(std::mem::transmute::<usize, LineFn>(line), line_hook).map_err(|e| format!("hook: {e}"))?;
        let _ = LINE.set(d);
        LINE.get().ok_or("hook: not kept")?.enable().map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "linux")]
    {
        let at = find_model(img, line, row)?;
        MODEL_AT.store(at, Ordering::Relaxed);
        crate::hook::install(&LINE, img, line, line_entry as LineFn)?;
        log(&format!("under names: a row's model is at [rsp+{at:#x}]"));
    }
    log(&format!("under names: the DM list's line at {:#x} (rows {:#x})", line - img.base, row - img.base));
    Ok(())
}

/// Where a row's function keeps its model (its third argument) while it asks for the line at `call`:
/// `mov [rsp+n],rdx` before anything else happened to rdx, never written again, with the stack where
/// it was, and read back right before the call. `code` starts at the function's start.
#[cfg(target_os = "linux")]
fn model_slot(code: &[u8], call: usize) -> Option<usize> {
    use iced_x86::{Code, Decoder, DecoderOptions, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};
    let writes = |a: OpAccess| !matches!(a, OpAccess::None | OpAccess::NoMemAccess | OpAccess::Read | OpAccess::CondRead);
    // How far from rsp the 8 bytes are that an instruction moves to (0) or from (1) the stack
    let slot = |i: &Instruction, op: u32| (i.op_kind(op) == OpKind::Memory && i.memory_base() == Register::RSP && i.memory_index() == Register::None).then(|| i.memory_displacement64() as usize);
    let mut info = InstructionInfoFactory::new();
    let mut d = Decoder::with_ip(64, code, 0, DecoderOptions::NONE);
    let mut i = Instruction::default();
    let (mut kept, mut read, mut n) = (None, None, 0usize);
    while d.can_decode() && d.ip() < call as u64 {
        d.decode_out(&mut i);
        n += 1;
        let used = info.info(&i);
        if kept.is_none() {
            kept = slot(&i, 0).filter(|_| i.code() == Code::Mov_rm64_r64 && i.op1_register() == Register::RDX);
            if kept.is_none() && used.used_registers().iter().any(|r| r.register().full_register() == Register::RDX && writes(r.access())) {
                return None;
            }
            continue;
        }
        let at = kept?;
        // (what a call or a return does to the stack it undoes itself)
        let moves = !matches!(i.mnemonic(), Mnemonic::Call | Mnemonic::Ret) && used.used_registers().iter().any(|r| r.register() == Register::RSP && writes(r.access()));
        let over = used.used_memory().iter().any(|m| {
            let (from, len) = (m.displacement() as i64, m.memory_size().size() as i64);
            m.base() == Register::RSP && m.index() == Register::None && writes(m.access()) && from < at as i64 + 8 && at as i64 <= from + len - 1
        });
        // The way out of the function puts the stack back, and the code after it starts anew
        let leaves = matches!(i.mnemonic(), Mnemonic::Pop) || i.code() == Code::Add_rm64_imm32;
        if over || (moves && !leaves) {
            return None;
        }
        if i.code() == Code::Mov_r64_rm64 && slot(&i, 1) == Some(at) {
            read = Some(n);
        }
    }
    // The call is where an instruction starts, and the model was read for it
    (d.ip() == call as u64 && read.is_some_and(|r| n - r < 16)).then_some(kept).flatten()
}

#[cfg(target_os = "linux")]
pub fn find_model(img: &Image, line: usize, row: usize) -> Result<usize, String> {
    let calls: Vec<usize> = img.find_calls(line);
    let [call] = calls[..] else { return Err(format!("the DM row asks for its line in {} places", calls.len())) };
    // Whoever else takes the pointer to call it later has another stack
    let slot = img.only_pointer(line).map_err(|e| format!("the DM row's line: {e}"))?;
    if !img.find_leas(&[slot]).is_empty() {
        return Err("something besides the DM row can ask for its line".into());
    }
    let (s, e) = img.function_bounds(row).ok_or("the DM row has no end")?;
    let code = unsafe { img.bytes_at(s, e - s) }.ok_or("the DM row isn't in the program")?;
    call.checked_sub(s).and_then(|c| model_slot(code, c)).ok_or_else(|| "the DM row doesn't keep its model on the stack".into())
}

/// The line's hook, with where the row's stack is as its fifth argument
#[cfg(target_os = "linux")]
#[unsafe(naked)]
unsafe extern "C" fn line_entry(_: *mut u8, _: usize, _: usize, _: usize) -> *mut u8 {
    // (under the return address)
    std::arch::naked_asm!("lea r8, [rsp + 8]", "jmp {hook}", hook = sym line_hook)
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn line_hook(out: *mut u8, group: usize, count: usize, kind: usize, stack: usize) -> *mut u8 {
    let r = LINE.get().unwrap()(out, group, count, kind);
    // Phoenix's own, live for the call
    let model = crate::gpui_abi::rd::<usize>(stack as *const u8, MODEL_AT.load(Ordering::Relaxed));
    add_line(out, group, model);
    r
}

/// The row function's arguments as the entry stub kept them: r9, r8, rdx, rcx
#[cfg(windows)]
unsafe extern "win64" fn row_entry(_: u32, _: usize, _: usize, regs: *const usize) {
    if !regs.is_null() {
        ROW.with(|r| r.set(*regs.add(1)));
    }
}

#[cfg(windows)]
unsafe extern "win64" fn line_hook(out: *mut u8, group: usize, count: usize, kind: usize) -> *mut u8 {
    let orig = LINE.get().unwrap();
    let r = orig.call(out, group, count, kind);
    add_line(out, group, ROW.with(|r| r.replace(0)));
    r
}

/// A plugin's line, where Phoenix has none for a 1:1 DM (its answer is at `out`)
unsafe fn add_line(out: *mut u8, group: usize, model: usize) {
    if out.is_null() || *out != 0xff || group & 0xff != 0 || model == 0 {
        return;
    }
    if let Ok(Some(text)) = std::panic::catch_unwind(|| crate::cost::ui(crate::cost::Group::Lines, || line_for(model))) {
        if !crate::gpui_abi::write_smol(out, &text, true, |s| crate::gpui_abi::intern_capped(&INTERNED, 512, s, false)) {
            return;
        }
        if !WORKS.swap(true, Ordering::Relaxed) {
            log("under names: Phoenix drew a plugin's line under a name");
        }
    }
}

/// Snowflakes in the model's first 0x100 bytes, and in what the pointers there lead to
unsafe fn ids_in(model: usize) -> Vec<u64> {
    let flake = |v: u64| (1u64 << 50..1u64 << 62).contains(&v);
    let mut out = Vec::new();
    if !crate::frame::readable(model, 0x100) {
        return out;
    }
    for k in 0..0x20 {
        let v = *((model + k * 8) as *const u64);
        if flake(v) {
            out.push(v);
        } else if v % 8 == 0 && crate::frame::readable(v as usize, 0x40) {
            out.extend((0..8).map(|j| *((v as usize + j * 8) as *const u64)).filter(|w| flake(*w)));
        }
    }
    out
}

/// Where in a row's model a DM's channel is, and who that DM is with: in what the row itself reads of
/// its model (up to +0xa4), so it's there in every row's
#[cfg(target_os = "linux")]
unsafe fn channel_in(model: usize) -> Option<(usize, u64)> {
    const READ: usize = 0xa0;
    if model % 8 != 0 || !crate::frame::readable(model, READ) {
        return None;
    }
    (0..READ).step_by(8).find_map(|at| {
        let v = crate::gpui_abi::rd::<u64>(model as *const u8, at);
        (1u64 << 50..1u64 << 62).contains(&v).then(|| crate::discord::dm_user(v)).flatten().map(|user| (at, user))
    })
}

/// Who the row is for
unsafe fn user_of(model: usize) -> Option<u64> {
    #[cfg(target_os = "linux")]
    if let Some((at, user)) = channel_in(model) {
        CHANNEL_AT.store(at + 1, Ordering::Relaxed);
        log(&format!("under names: a DM row's channel is at +{at:#x} of its model"));
        return Some(user);
    }
    let ids = ids_in(model);
    let found = ids.iter().find_map(|&v| crate::discord::dm_user(v)).or_else(|| ids.iter().copied().find(|&v| crate::discord::is_dm_user(v)));
    if !SAID.swap(true, Ordering::Relaxed) {
        log(&format!("under names: a DM row's person {} ({} ids in its model)", if found.is_some() { "found" } else { "not found" }, ids.len()));
    }
    found
}

/// A person's line as plugins last gave it
struct Line {
    text: Option<String>,
    until: Instant,
    /// Plugins had no line this time: the one before is shown a moment longer
    held: bool,
}

impl Line {
    /// The line to show now that plugins were asked again. One that disappears stays for another
    /// second and is asked for once more: a plugin starting, stopping or busy answers with none too,
    /// and the row would blink.
    fn next(old: Option<&Line>, text: Option<String>, now: Instant) -> Line {
        match (old, text) {
            (Some(Line { text: Some(t), held: false, .. }), None) => Line { text: Some(t.clone()), until: now + Duration::from_secs(1), held: true },
            (_, text) => Line { text, until: now + Duration::from_secs(5), held: false },
        }
    }
}

/// Plugins' lines, asked at most every few seconds per person (Phoenix builds rows every frame)
static CACHE: Mutex<Option<HashMap<u64, Line>>> = Mutex::new(None);
static INTERNED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

unsafe fn line_for(model: usize) -> Option<String> {
    // Phoenix's own argument, live for the call: the row's model, which Phoenix reads the channel from
    // at +0x15adc65. Not checked with `readable`, as this runs for every row of every frame.
    let mut fast_user = None;
    // Linux: learned from the first row whose person is known
    #[cfg(target_os = "linux")]
    if let Some(at) = CHANNEL_AT.load(Ordering::Relaxed).checked_sub(1) {
        let channel = crate::gpui_abi::rd::<u64>(model as *const u8, at);
        if let Some(name) = crate::native_ui::sidebar::available().then(|| crate::native_ui::sidebar::label(channel)).flatten() {
            return Some(name);
        }
        fast_user = Some(crate::discord::dm_user(channel)?);
    }
    #[cfg(windows)]
    if crate::native_ui::sidebar::available() {
        let channel = crate::gpui_abi::rd::<u64>(model as *const u8, crate::native_ui::offset(0x015a_dc65, 0x58) as usize);
        if let Some(name) = crate::native_ui::sidebar::label(channel) {
            return Some(name);
        }
        fast_user = crate::discord::dm_user(channel);
    }
    let user = match fast_user {
        Some(u) => u,
        None => user_of(model)?,
    };
    let now = Instant::now();
    if let Some(line) = CACHE.try_lock().ok()?.get_or_insert_with(HashMap::new).get(&user) {
        if now < line.until {
            return line.text.clone();
        }
    }
    let revision=crate::discord::revision();
    let v = crate::plugins::under_name(user).filter(|s| !s.trim().is_empty() && s.len() < 200).map(|s| s.trim().to_owned());
    if let Ok(mut g) = CACHE.try_lock() {
        if revision != crate::discord::revision() { return None; }
        let cache = g.get_or_insert_with(HashMap::new);
        let line = Line::next(cache.get(&user), v, now);
        let text = line.text.clone();
        if cache.len() >= 1024 { cache.clear(); }
        cache.insert(user, line);
        return text;
    }
    v
}

/// Plugins changed what they show: lines are asked again
pub fn refresh() {
    if let Ok(mut g) = CACHE.lock() {
        *g = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_that_disappears_stays_a_second() {
        let (t, s) = (Instant::now(), Duration::from_secs);
        let first = Line::next(None, Some("Last seen 3h ago".into()), t);
        assert_eq!((first.text.as_deref(), first.until), (Some("Last seen 3h ago"), t + s(5)));
        // None once: kept, asked again in a second
        let held = Line::next(Some(&first), None, t + s(5));
        assert_eq!((held.text.as_deref(), held.until), (Some("Last seen 3h ago"), t + s(6)));
        // Still none: it's gone. Back again: as new
        assert_eq!(Line::next(Some(&held), None, t + s(6)).text, None);
        let back = Line::next(Some(&held), Some("Last seen 4h ago".into()), t + s(6));
        assert_eq!((back.text.as_deref(), back.held), (Some("Last seen 4h ago"), false));
        // Someone without a line isn't asked every second
        assert_eq!(Line::next(None, None, t).until, t + s(5));
    }

    /// push rbp; push rbx; sub rsp,0x88; mov [rsp+0x70],rdx; then `middle`; mov rax,[rsp+0x70];
    /// movzx ecx,word [rax+0x98]; call
    #[cfg(target_os = "linux")]
    fn a_row(middle: &[u8]) -> (Vec<u8>, usize) {
        let mut c = vec![0x55, 0x53, 0x48, 0x81, 0xec, 0x88, 0, 0, 0, 0x48, 0x89, 0x54, 0x24, 0x70];
        c.extend(middle);
        c.extend([0x48, 0x8b, 0x44, 0x24, 0x70, 0x0f, 0xb7, 0x88, 0x98, 0, 0, 0]);
        let call = c.len();
        c.extend([0xff, 0x15, 0, 0, 0, 0, 0xc3]);
        (c, call)
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_rows_model_is_read_from_its_code() {
        let slot = |middle: &[u8]| {
            let (c, call) = a_row(middle);
            model_slot(&c, call)
        };
        assert_eq!(slot(&[]), Some(0x70));
        // Something else kept beside it, rdx used again, and an early way out
        assert_eq!(slot(&[0x48, 0x89, 0x4c, 0x24, 0x68, 0x31, 0xd2, 0x48, 0x81, 0xc4, 0x88, 0, 0, 0, 0x5b, 0x5d, 0xc3]), Some(0x70));
        // Written over (by 4 bytes that reach into it), or the stack moved
        assert_eq!(slot(&[0x89, 0x4c, 0x24, 0x74]), None);
        assert_eq!(slot(&[0x48, 0x83, 0xec, 0x20]), None);
        // Too long before the call, and a call that isn't there
        let (c, call) = a_row(&[]);
        assert_eq!(model_slot(&c, call + 1), None);
        let (mut c, call) = a_row(&[]);
        c.splice(call..call, [0x90; 20]);
        assert_eq!(model_slot(&c, call + 20), None);
        // rdx was changed before it was kept
        let (mut c, call) = a_row(&[]);
        c.splice(0..0, [0x31, 0xd2]);
        assert_eq!(model_slot(&c, call + 2), None);
    }

    /// The stub hands over the caller's stack: a "row" that has a model there and calls through it
    #[test]
    #[cfg(target_os = "linux")]
    fn the_hook_sees_the_rows_stack() {
        unsafe extern "C" fn sees(_: *mut u8, a: usize, b: usize, c: usize, stack: usize) -> usize {
            a + b + c + crate::gpui_abi::rd::<usize>(stack as *const u8, 0x10)
        }
        #[unsafe(naked)]
        unsafe extern "C" fn entry(_: *mut u8, _: usize, _: usize, _: usize) -> usize {
            std::arch::naked_asm!("lea r8, [rsp + 8]", "jmp {hook}", hook = sym sees)
        }
        #[unsafe(naked)]
        unsafe extern "C" fn row(_: *mut u8, _: usize, _: usize, _: usize) -> usize {
            std::arch::naked_asm!("sub rsp, 0x28", "mov qword ptr [rsp + 0x10], 1000", "call {line}", "add rsp, 0x28", "ret", line = sym entry)
        }
        assert_eq!(unsafe { row(std::ptr::null_mut(), 1, 20, 300) }, 1321);
    }
}
