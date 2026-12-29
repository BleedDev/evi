//! Messages plugins tint (Message Logger's deleted ones), drawn by Phoenix itself as part of the row.
//!
//! Every message row in Phoenix has a "jump flash" tint: a layer over the whole row in
//! the theme's highlight colour, shown or faded out by the row's flash state (Option<bool>, from the
//! chat host; None = no layer) (`message-flash-tint`). The row render (2.0.101321: RVA 0xc02fcd0;
//! 2.0.101652: 0xd1c5330) loads that state, and later the tint's colour, from the theme's colour
//! table. Two small patches there send
//! each row's message id to Evi: for a tinted message the state is Some(STATE) and its colour is the
//! theme's status-danger at 8%, as in Evi's Message Logger on desktop.
//!
//! Some(false) doesn't show the layer (2026-12-13: a deleted row stayed black), so a tinted row's
//! state is Some(true). Phoenix lays it out and paints it with the row, in the same frame, so it
//! moves exactly with the message while scrolling; nothing is drawn over Phoenix.
//!
//! What differs between builds is found when Evi starts: the frame offset in the patched loads,
//! where the row keeps its message id, and status-danger's place in the theme table.
//!
//! Since 2.0.101989 the row render (0x7f7c7cd) gets its flash state in its props (2nd argument,
//! rbx: the state at +0x168, 2 = None, with a "no flash" byte at +0x269) and the tint's colour
//! too (+0x180), and hands both to a small builder (0x7f7bf86: the state's address and the colour
//! as its 5th argument), which packs them into a u64 for the tint's own element (0x7e403a0,
//! `message-flash-tint`). Two patches again (`Row`):
//! - A, where the render loads the state: it asks Evi about the message (the render's first
//!   argument, kept in r13, or in rsi since 2.0.102203: `Flow` says which; its id at +0x1f8, as the
//!   render formats `message-avatar-trigger-{id}`);
//!   for a tinted one the state is Some(STATE), past the "no flash" check, and the colour is worked
//!   out there: status-danger from the theme's colours in the props' context (+0x1b8; its colours
//!   start at +0x268, +0x2e0 since 2.0.102203, as the render passes them to the system message icon, whose group-leave
//!   icon is status-danger) at 8%, or the row's code colour (frame.rs).
//! - B, at the builder's start: is this a tinted row's state (MARK and its colour in the state's
//!   first 8 bytes, which A writes)?
//! - C, in the builder, where it calls Phoenix's animated tint (`jump-flash-tint`, a flash that
//!   fades out, so a tinted row only blinked red when it was drawn anew, as when hovered): for a
//!   tinted row, Evi's own layer instead, the plain div that animation fades (no animation, no
//!   flash), in the row's colour. Rows Phoenix flashes itself keep their animation.
//! Nothing carries over from one row to the next: B and C run in the same builder call.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock};

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfo, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};
use windows::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows::Win32::System::Memory::{VirtualAlloc, VirtualProtect, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS};
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::log;
use crate::scan::Image;

/// `lea rcx,[rbp+X]; mov r13b,[rcx+8]; mov rax,[rbp+Y]`: the row's flash state, just loaded by
/// the chat host. The patch covers the two loads (11 bytes).
const FLASH: &str = "48 8d 8d ?? ?? 00 00 44 8a 69 08 48 8b 85 ?? ?? 00 00";
/// `xor r13b,1; mov rcx,[rax+0x40]; mov rax,[rax+0x48]; ...`: the theme's colours for the tint
/// (at RVA 0xc0320a1); `mov r8d,[rax+0x6e4]` (message-highlight-background-default) is at +0x20
const COLOUR: [u8; 16] = [0x41, 0x80, 0xf5, 0x01, 0x48, 0x8b, 0x48, 0x40, 0x48, 0x8b, 0x40, 0x48, 0x48, 0x85, 0xc9, 0x74];

/// 2.0.101989: `mov al,[rbx+STATE]; cmp al,2; je none; cmp byte [rbx+NOFLASH],0; jne none;
/// mov rcx,[rbx+STATE-8]; mov [rbp+X],rcx; mov [rbp+X+8],al; mov eax,[rbx+STATE+1]`: the row's
/// flash state, from its props (patch A covers the first load, 6 bytes; a shown state is stored
/// from +19, where rax and rcx are written before they're read)
const ROW_FLASH: &str = "8a 83 ?? ?? 00 00 3c 02 74 ?? 80 bb ?? ?? 00 00 00 75 ?? 48 8b 8b ?? ?? 00 00 48 89 8d ?? ?? 00 00 88 85 ?? ?? 00 00 8b 83 ?? ?? 00 00";
/// The tint builder's start: `movzx ebx,byte [rdx+8]; cmp rbx,2`, the state's flag (2 = None)
/// (patch B, 8 bytes)
const ROW_START: &str = "0f b6 5a 08 48 83 fb 02";
/// In the builder, Phoenix's animated tint: `lea rcx,["jump-flash-tint"]` then `mov edx,LEN;
/// xor r8d,r8d; call ANIMATED` (patch C swaps the call's target)
const ROW_ANIMATED: &str = "ba ?? 00 00 00 45 31 c0 e8";
/// The builder hands the animation its layer's maker: `lea rax,[MAKER]; mov [rsp+0x28],rax`
const ROW_MAKER: &str = "48 8d 05 ?? ?? ?? ?? 48 89 44 24 28";
/// The maker: `push rsi; sub rsp,0x30; mov rsi,rcx; shr rsi,0x20; and esi,1; mov rdx,rcx;
/// shr rdx,0x28; and edx,1; call PLAIN`: PLAIN(colour, 0) is the layer itself, a div over the whole
/// row in that colour, with no animation
const ROW_PLAIN: &str = "56 48 83 ec 30 48 89 ce 48 c1 ee 20 83 e6 01 48 89 ca 48 c1 ea 28 83 e2 01 e8";
/// A tinted row's flash state starts with this in its high half and the tint's colour in its low
/// half, where Phoenix's own flashes have an Instant's seconds (small: they count from boot)
const MARK: u32 = 0x4556_4954; // "EVIT"

/// Its alpha for the tint: 8%
const ALPHA: u8 = 0x14;
/// status-danger when a row's props have no context (Discord's dark theme), with the tint's alpha
const DANGER_FALLBACK: u32 = 0xda37_3c00;

/// Message ids to tint, sorted (read on Phoenix's UI thread for every row it renders)
static TINTED: RwLock<Vec<u64>> = RwLock::new(Vec::new());

/// The flash state a tinted row gets (the byte in the cave), once installed
static STATE_AT: AtomicUsize = AtomicUsize::new(0);
/// This row's code colour (u32 RRGGBBAA, 0 = none) and the theme's status-danger as Phoenix last
/// loaded it, in the cave (frame.rs)
static CODE_AT: AtomicUsize = AtomicUsize::new(0);
static DANGER_AT: AtomicUsize = AtomicUsize::new(0);

/// The theme's status-danger (RRGGBBAA), once a tinted row was drawn; 0 before
pub fn danger() -> u32 {
    let at = DANGER_AT.load(Ordering::Relaxed);
    if at == 0 { 0 } else { unsafe { std::ptr::read_volatile(at as *const u32) } }
}
/// Rows Phoenix asked about, and how many were tinted (for the log)
static ASKED: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU64 = AtomicU64::new(0);

/// For the log every 5 minutes (cost.rs): rows Phoenix asked about since, and how many were tinted
pub fn summary() -> Option<String> {
    let (asked, hits) = (ASKED.swap(0, Ordering::Relaxed), HITS.swap(0, Ordering::Relaxed));
    (asked > 0).then(|| format!("Phoenix asked about {asked} chat rows, {hits} tinted ({} ids)", TINTED.read().map_or(0, |v| v.len())))
}

/// The messages plugins want tinted now (ids as text)
pub fn set(ids: &[String]) {
    let mut v: Vec<u64> = ids.iter().filter_map(|s| s.parse().ok()).collect();
    v.sort_unstable();
    v.dedup();
    if let Ok(g) = TINTED.read() {
        if *g == v {
            return;
        }
    }
    if let Ok(mut g) = TINTED.write() {
        *g = v;
    }
}

/// Called by the patch for each message row Phoenix renders (never blocks it)
unsafe extern "C" fn is_tinted(id: u64) -> u8 {
    ASKED.fetch_add(1, Ordering::Relaxed);
    // Not timed (cost.rs): the patch doesn't save the xmm registers
    let hit = TINTED.try_read().is_ok_and(|g| g.binary_search(&id).is_ok());
    if hit {
        HITS.fetch_add(1, Ordering::Relaxed);
        // With drawing in GPUI's frame, the row's tint says which message it is (frame.rs)
        let code = CODE_AT.load(Ordering::Relaxed);
        if code != 0 {
            let c = if crate::frame::on() { crate::frame::code_for(id).map_or(0, crate::frame::code_colour) } else { 0 };
            std::ptr::write_volatile(code as *mut u32, c);
        }
    }
    hit as u8
}

/// Executable memory within ±2 GB of Phoenix's code (for rel32 jumps both ways)
pub(crate) unsafe fn alloc_near(base: usize) -> Option<*mut u8> {
    let mut at = base.saturating_sub(0x10_0000) & !0xffff;
    while at > base.saturating_sub(0x7000_0000) {
        let p = VirtualAlloc(Some(at as *const c_void), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
        if !p.is_null() {
            return Some(p as *mut u8);
        }
        at -= 0x10000;
    }
    None
}

pub(crate) fn rel32(from_end: usize, to: usize) -> Option<[u8; 4]> {
    let d = to as i64 - from_end as i64;
    i32::try_from(d).ok().map(|d| d.to_le_bytes())
}

/// Code being assembled into the cave
pub(crate) struct Asm {
    pub(crate) base: usize,
    pub(crate) buf: Vec<u8>,
}

impl Asm {
    pub(crate) fn here(&self) -> usize {
        self.base + self.buf.len()
    }
    pub(crate) fn raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }
    /// `op [rip+disp32] (rest)`, with disp to `target`
    pub(crate) fn rip(&mut self, op: &[u8], target: usize, rest: &[u8]) -> Result<(), String> {
        let end = self.here() + op.len() + 4 + rest.len();
        let d = rel32(end, target).ok_or("too far")?;
        self.raw(op);
        self.raw(&d);
        self.raw(rest);
        Ok(())
    }
    pub(crate) fn jmp(&mut self, target: usize) -> Result<(), String> {
        self.rip(&[0xe9], target, &[])
    }
}

/// Phoenix's code as it was where `redirect` changed it: (address, bytes)
static BEFORE: Mutex<Vec<(usize, Vec<u8>)>> = Mutex::new(Vec::new());

/// Overwrites `len` bytes at `at` with a jump to `to` (rest nops)
pub(crate) unsafe fn redirect(at: usize, len: usize, to: usize) -> Result<(), String> {
    let d = rel32(at + 5, to).ok_or("cave too far from Phoenix's code")?;
    let mut patch = vec![0x90u8; len];
    patch[0] = 0xe9;
    patch[1..5].copy_from_slice(&d);
    let mut old = PAGE_PROTECTION_FLAGS(0);
    VirtualProtect(at as *const c_void, len, PAGE_EXECUTE_READWRITE, &mut old).map_err(|e| e.to_string())?;
    BEFORE.lock().unwrap_or_else(|e| e.into_inner()).push((at, std::slice::from_raw_parts(at as *const u8, len).to_vec()));
    std::ptr::copy_nonoverlapping(patch.as_ptr(), at as *mut u8, len);
    let _ = VirtualProtect(at as *const c_void, len, old, &mut old);
    let _ = FlushInstructionCache(GetCurrentProcess(), Some(at as *const c_void), len);
    Ok(())
}

/// A Phoenix function's instructions, each with the ones that can run after it: to know which
/// register a value is in at some place, whatever way Phoenix got there. Which registers it uses
/// changes with every build, and a patch reading the wrong one crashes Discord.
pub(crate) struct Flow {
    start: usize,
    steps: HashMap<usize, (Instruction, Vec<usize>)>,
    /// Places in the frame (from rbp) whose address the function takes: a pointer can write there
    taken: HashSet<i64>,
}

impl Flow {
    /// The function around `pc`; None when part of it can't be followed
    pub(crate) unsafe fn of(img: &Image, pc: usize) -> Option<Flow> {
        let (start, end) = img.function_bounds(pc)?;
        Self::read(img, start, end)
    }

    unsafe fn read(img: &Image, start: usize, end: usize) -> Option<Flow> {
        let mut code = std::slice::from_raw_parts(start as *const u8, end - start).to_vec();
        // Evi's own patches lead out of the function: Phoenix's code from before them
        for (at, bytes) in BEFORE.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            if *at >= start && at + bytes.len() <= end {
                code[at - start..][..bytes.len()].copy_from_slice(bytes);
            }
        }
        let mut flow = Flow { start, steps: HashMap::new(), taken: HashSet::new() };
        let mut decoder = Decoder::with_ip(64, &code, start as u64, DecoderOptions::NONE);
        let mut todo = vec![start];
        while let Some(at) = todo.pop() {
            if flow.steps.contains_key(&at) {
                continue;
            }
            decoder.set_position(at - start).ok()?;
            decoder.set_ip(at as u64);
            let i = decoder.decode();
            let (after, to) = (i.next_ip() as usize, i.near_branch_target() as usize);
            let mut next = match i.flow_control() {
                _ if i.is_invalid() => return None,
                FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall => vec![after],
                FlowControl::ConditionalBranch => vec![after, to],
                FlowControl::UnconditionalBranch => vec![to],
                FlowControl::IndirectBranch => jump_table(img, &code, start, at)?,
                FlowControl::Return | FlowControl::Exception | FlowControl::Interrupt => vec![],
                FlowControl::XbeginXabortXend => return None,
            };
            // Leaving for another function is an end; for a far part of this one isn't followed
            if next.iter().any(|t| !(start..end).contains(t) && img.function_start(*t) == Some(start)) {
                return None;
            }
            next.retain(|t| (start..end).contains(t));
            if i.mnemonic() == Mnemonic::Lea && i.memory_base() == Register::RBP {
                flow.taken.insert(i.memory_displacement64() as i64);
            }
            todo.extend(&next);
            flow.steps.insert(at, (i, next));
        }
        Some(flow)
    }

    /// The registers that hold, each time `to` is about to run, what `seed` held when `from` last
    /// was. None of them if there's a way to `to` that doesn't pass `from`.
    pub(crate) fn holding(&self, from: usize, to: usize, seed: Register) -> Vec<Register> {
        let mut seen: HashMap<usize, Held> = HashMap::new();
        let mut info = InstructionInfoFactory::new();
        let mut todo = vec![(self.start, Held::default())];
        while let Some((at, mut held)) = todo.pop() {
            if at == from {
                held = Held { regs: vec![seed], slots: Vec::new(), frame: held.frame };
            }
            if let Some(known) = seen.get(&at) {
                // Another way here: only what's held on both
                let both = known.both(&held);
                if both == *known {
                    continue;
                }
                held = both;
            }
            let (i, next) = &self.steps[&at];
            seen.insert(at, held.clone());
            held.step(i, info.info(i), &self.taken);
            todo.extend(next.iter().map(|&n| (n, held.clone())));
        }
        seen.remove(&to).map_or(Vec::new(), |h| h.regs)
    }
}

/// Where the `jmp rax` at `at` can go: a `match`, compiled to `lea rcx,[table]; movsxd rax,[rcx+rax*4];
/// add rax,rcx; jmp rax`. Entries past the table's end only make `holding` more careful.
unsafe fn jump_table(img: &Image, code: &[u8], start: usize, at: usize) -> Option<Vec<usize>> {
    let c = code.get((at - start).checked_sub(14)?..at - start + 2)?;
    if c[..3] != [0x48, 0x8d, 0x0d] || c[7..] != [0x48, 0x63, 0x04, 0x81, 0x48, 0x01, 0xc8, 0xff, 0xe0] {
        return None;
    }
    let table = img.rel32_target(at - 11);
    let cases: Vec<usize> = (0..256)
        .map(|k| table + 4 * k)
        .take_while(|&e| img.contains(e) && img.contains(e + 3))
        .map(|e| table.wrapping_add_signed(rd32(e) as i32 as isize))
        .take_while(|t| (start..start + code.len()).contains(t))
        .collect();
    (!cases.is_empty()).then_some(cases)
}

/// Where a value is, at one place in a function
#[derive(Clone, Default, PartialEq)]
struct Held {
    regs: Vec<Register>,
    /// 8 bytes in the frame, from rbp
    slots: Vec<i64>,
    /// rbp is the frame's (`lea rbp,[rsp+X]`), so what's read and written from it are its slots
    frame: bool,
}

impl Held {
    fn both(&self, other: &Held) -> Held {
        Held {
            regs: self.regs.iter().copied().filter(|r| other.regs.contains(r)).collect(),
            slots: self.slots.iter().copied().filter(|s| other.slots.contains(s)).collect(),
            frame: self.frame && other.frame,
        }
    }

    /// What `i` leaves of it
    fn step(&mut self, i: &Instruction, info: &InstructionInfo, taken: &HashSet<i64>) {
        let writes = |a: OpAccess| matches!(a, OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite);
        // A whole register copied, stored in the frame, or loaded from there
        let slot = (i.memory_base() == Register::RBP && i.memory_index() == Register::None && i.memory_size().size() == 8).then(|| i.memory_displacement64() as i64);
        let copied = i.mnemonic() == Mnemonic::Mov
            && match i.op1_kind() {
                OpKind::Register => self.regs.contains(&i.op1_register()),
                OpKind::Memory => slot.is_some_and(|s| self.slots.contains(&s)),
                _ => false,
            };
        for m in info.used_memory().iter().filter(|m| writes(m.access())) {
            let (at, size) = (m.displacement() as i64, m.memory_size().size() as i64);
            match (m.base(), m.index()) {
                (Register::RBP, Register::None) if size > 0 => self.slots.retain(|&s| s + 8 <= at || at + size <= s),
                // A call's arguments: rbp isn't below rsp, so [rbp+s] is at [rsp+s] or above it
                (Register::RSP, Register::None) if size > 0 => self.slots.retain(|&s| at + size <= s),
                (Register::RBP | Register::RSP, _) => self.slots.clear(),
                // Through a pointer: not into a slot, as the function takes no slot's address (`taken`).
                // The compiler puts a register aside in a place of its own; 2.0.102203 copies a
                // struct within the frame (`rep movsq`) while the message is only in its slot.
                _ => {}
            }
        }
        for r in info.used_registers().iter().filter(|r| writes(r.access())) {
            let r = r.register().full_register();
            self.regs.retain(|&k| k != r);
            if r == Register::RBP {
                self.slots.clear();
                self.frame = i.mnemonic() == Mnemonic::Lea && i.memory_base() == Register::RSP && i.memory_index() == Register::None && i.memory_displacement64() as i64 >= 0;
            }
        }
        if matches!(i.flow_control(), FlowControl::Call | FlowControl::IndirectCall) {
            use Register::*;
            self.regs.retain(|r| ![RAX, RCX, RDX, R8, R9, R10, R11].contains(r));
        }
        if copied && i.op0_kind() == OpKind::Register {
            self.regs.push(i.op0_register());
        } else if let Some(s) = slot.filter(|s| copied && self.frame && !taken.contains(s)) {
            self.slots.push(s);
        }
    }
}

/// Finds everything `install` patches, changing nothing (for checking a Phoenix build)
pub unsafe fn check(img: &Image) -> Result<(), String> {
    find_any(img).map(|f| {
        if let Found::Row(r) = f {
            log(&format!(
                "tint: row {:#x} (shown at {:#x}), builder {:#x}, layer {:#x} in place of {:#x} (called at {:#x}); id at {:?}+{:#x}, context at +{:#x}, status-danger at +{:#x}",
                r.at_a - img.base,
                r.show - img.base,
                r.at_b - img.base,
                r.plain - img.base,
                r.animated - img.base,
                r.at_c - img.base,
                r.msg,
                r.id,
                r.ctx,
                r.danger
            ));
        }
    })
}

enum Found {
    Old(Sites),
    Row(Row),
}

/// This build's shape: the row's props (2.0.101989 on), else the older chat host load
unsafe fn find_any(img: &Image) -> Result<Found, String> {
    match find_row(img) {
        Ok(Some(r)) => Ok(Found::Row(r)),
        Ok(None) => find(img).map(Found::Old),
        // The row's shape is there but something around it isn't: the older shape, if it's there
        Err(e) => find(img).map(Found::Old).map_err(|_| e),
    }
}

/// What the patches need from a build where the row's props carry its flash state
struct Row {
    /// The state load (6 bytes replaced), and those bytes
    at_a: usize,
    orig_a: [u8; 6],
    /// Where the render stores a shown state (al), past its "no flash" check
    show: usize,
    /// The register that holds the message at `at_a`, and its id's offset in it
    msg: Register,
    id: u32,
    /// The context pointer's offset in the props (rbx)
    ctx: u32,
    /// status-danger's offset from that context (its theme colours' start + 4 * index)
    danger: u32,
    /// The tint builder's start (8 bytes replaced), and those bytes
    at_b: usize,
    orig_b: [u8; 8],
    /// The builder's call to the animated tint, its target, and the plain layer's maker
    at_c: usize,
    animated: usize,
    plain: usize,
}

/// Places in [from, to) matching `pat` (hex bytes, `??` for any)
fn hex_in(from: usize, to: usize, pat: &str) -> Vec<usize> {
    let pat: Vec<Option<u8>> = pat.split_whitespace().map(|t| u8::from_str_radix(t, 16).ok()).collect();
    if to < from + pat.len() {
        return Vec::new();
    }
    let code = unsafe { std::slice::from_raw_parts(from as *const u8, to - from) };
    code.windows(pat.len()).enumerate().filter(|(_, w)| pat.iter().zip(w.iter()).all(|(p, b)| p.map_or(true, |p| p == *b))).map(|(i, _)| from + i).collect()
}

unsafe fn rd32(a: usize) -> u32 {
    std::ptr::read_unaligned(a as *const u32)
}

/// A `lea/mov reg,[rip+d]` in [from, to) to a string starting with `s` (strings are merged, so
/// the same text can be in more than one place)
fn lea_to_text(img: &Image, from: usize, to: usize, s: &[u8]) -> Option<usize> {
    (from..to.saturating_sub(7)).find(|&a| unsafe {
        let b = std::slice::from_raw_parts(a as *const u8, 3);
        if (b[0] & 0xfb) != 0x48 || (b[1] != 0x8d && b[1] != 0x8b) || (b[2] & 0xc7) != 0x05 {
            return false;
        }
        let t = img.rel32_target(a + 3);
        img.contains(t) && img.contains(t + s.len()) && std::slice::from_raw_parts(t as *const u8, s.len()) == s
    })
}

/// The row render's flash state in its props (2.0.101989): None when this build isn't shaped so
unsafe fn find_row(img: &Image) -> Result<Option<Row>, String> {
    let at_a = match img.find_text_hex(ROW_FLASH)[..] {
        [a] => a,
        [] => return Ok(None),
        _ => return Err("the row's flash state load is in more than one place".into()),
    };
    let show = at_a + 19;
    let (start, end) = img.function_bounds(at_a).ok_or("the row render's bounds weren't found")?;
    let at = |a: usize, b: &[u8]| std::slice::from_raw_parts(a as *const u8, b.len()) == b;
    let flow = Flow::of(img, at_a).ok_or("the row render has code this can't follow")?;
    // The message's id, just after: mov rax,[MSG+ID]; mov [rbp+?],rax; mov [rbp+?],rax
    let loads: Vec<(usize, Register)> = hex_in(show, show + 0x100, "?? 8b ?? ?? ?? 00 00 48 89 85 ?? ?? 00 00 48 89 85 ?? ?? 00 00")
        .into_iter()
        .filter_map(|a| {
            let (rex, modrm) = (*(a as *const u8), *((a + 2) as *const u8));
            let base = Register::RAX + (((rex & 1) << 3) | (modrm & 7)) as u32;
            (matches!(rex, 0x48 | 0x49) && modrm & 0xf8 == 0x80 && modrm & 7 != 4 && base != Register::RBP).then_some((a, base))
        })
        .collect();
    let [(id_at, msg)] = loads[..] else { return Err("the row's message id wasn't found".into()) };
    let id = rd32(id_at + 3);
    // The message is the render's first argument, in that register from A to where Phoenix itself
    // reads the id through it; the props are its second, in rbx at A
    if !flow.holding(start, at_a, Register::RCX).contains(&msg) || !flow.holding(at_a, id_at, msg).contains(&msg) || !flow.holding(start, at_a, Register::RDX).contains(&Register::RBX) {
        return Err("the row render doesn't keep its message where this expects".into());
    }
    // The props' context, just before: mov r15,[rbx+CTX]
    let ctx_at = (at_a.saturating_sub(0x80)..at_a).rev().find(|&a| at(a, &[0x4c, 0x8b, 0xbb])).ok_or("the props' context wasn't found")?;
    let ctx = rd32(ctx_at + 3);
    // Where its theme colours start: the render passes them to the system message icon, whose
    // group-leave icon is `mov eax,[r9+X]` with X status-danger's place
    let danger_at = img.token_index(b"status-danger").ok_or("there's no status-danger colour")? as u32 * 4;
    let mut colours = None;
    for (site, f) in crate::frame::calls_in(img, start) {
        let Some((fs, fe)) = img.function_bounds(f) else { continue };
        let Some(l) = lea_to_text(img, fs, fe, b"chat/group-leave.svg") else { continue };
        if !at(l - 7, &[0x41, 0x8b, 0x81]) || rd32(l - 4) != danger_at {
            return Err("the theme's colour table isn't laid out as this was made for".into());
        }
        // lea X,[CONTEXT+T] before the call, X its fourth argument (r9)
        colours = (site.saturating_sub(0x30)..site).rev().find_map(|a| {
            let b = std::slice::from_raw_parts(a as *const u8, 3);
            let (rex, modrm) = (b[0], b[2]);
            if !(0x48..=0x4d).contains(&rex) || rex & 2 != 0 || b[1] != 0x8d || modrm & 0xc0 != 0x80 || matches!(modrm & 7, 4 | 5) {
                return None;
            }
            let base = Register::RAX + (((rex & 1) << 3) | (modrm & 7)) as u32;
            let x = Register::RAX + (((rex & 4) << 1) | ((modrm >> 3) & 7)) as u32;
            (flow.holding(ctx_at + 7, a, Register::R15).contains(&base) && flow.holding(a + 7, site, x).contains(&Register::R9)).then(|| rd32(a + 3))
        });
        break;
    }
    let colours = colours.ok_or("the theme's colours in the props' context weren't found")?;
    if colours > 0x4000 {
        return Err("the theme's colours in the props' context aren't where this expects".into());
    }
    // The tint's builder: called with the state's address (lea rdx,[rbp+X])
    let x = rd32(at_a + 29);
    let mut lea = [0x48u8, 0x8d, 0x95, 0, 0, 0, 0];
    lea[3..].copy_from_slice(&x.to_le_bytes());
    let pass = (at_a..end.saturating_sub(7)).find(|&a| at(a, &lea)).ok_or("the tint's builder isn't called")?;
    let builder = img.next_call(pass, 0x40).ok_or("the tint's builder isn't called")?;
    let (bs, be) = img.function_bounds(builder).ok_or("the tint builder's bounds weren't found")?;
    let Some(name) = lea_to_text(img, bs, be, b"jump-flash-tint") else {
        return Err("the row's flash state goes somewhere this doesn't know".into());
    };
    let at_b = match hex_in(bs, bs + 0x40, ROW_START)[..] {
        [b] => b,
        _ => return Err("the tint builder doesn't start as this was made for".into()),
    };
    if hex_in(name + 7, name + 16, ROW_ANIMATED) != [name + 7] {
        return Err("the animated tint isn't called as this was made for".into());
    }
    let at_c = name + 15;
    let animated = img.rel32_target(at_c + 1);
    let maker = match hex_in(at_b, name, ROW_MAKER)[..] {
        [m] => img.rel32_target(m + 3),
        _ => return Err("the tint's maker wasn't found".into()),
    };
    if !img.contains(maker) || hex_in(maker, maker + 26, ROW_PLAIN) != [maker] {
        return Err("the tint's maker isn't shaped as this was made for".into());
    }
    let plain = img.rel32_target(maker + 26);
    if !img.contains(plain) || !img.contains(animated) {
        return Err("the tint's layer is outside Phoenix's code".into());
    }
    Ok(Some(Row {
        at_a,
        orig_a: std::ptr::read(at_a as *const [u8; 6]),
        show,
        msg,
        id,
        ctx,
        danger: colours + danger_at,
        at_b,
        orig_b: std::ptr::read(at_b as *const [u8; 8]),
        at_c,
        animated,
        plain,
    }))
}

unsafe fn install_row(img: &Image, r: &Row) -> Result<(), String> {
    let cave = alloc_near(img.base).ok_or("no memory near Phoenix's code")? as usize;
    let s = Slots { fn_slot: cave + 0xf00, flag: cave + 0xf08, state: cave + 0xf10, code: cave + 0xf18, danger: cave + 0xf1c, colour: cave + 0xf20, mark: cave + 0xf24, tint: cave + 0xf28 };
    *(s.fn_slot as *mut usize) = is_tinted as *const () as usize;
    *(s.flag as *mut u8) = 0;
    *(s.state as *mut u8) = 1;
    *(s.code as *mut u32) = 0;
    *(s.danger as *mut u32) = 0;
    *(s.colour as *mut u32) = 0;
    *(s.mark as *mut u8) = 0;
    *(s.tint as *mut u32) = 0;
    STATE_AT.store(s.state, Ordering::Relaxed);
    CODE_AT.store(s.code, Ordering::Relaxed);
    DANGER_AT.store(s.danger, Ordering::Relaxed);
    let (code, cave_a, cave_b, cave_c) = assemble_row(cave, r, &s)?;
    if code.len() > 0xf00 {
        return Err("cave too big".into());
    }
    std::ptr::copy_nonoverlapping(code.as_ptr(), cave as *mut u8, code.len());
    let _ = FlushInstructionCache(GetCurrentProcess(), Some(cave as *const c_void), 0x1000);
    // C and B first: they do nothing until A marks a row
    recall(r.at_c, cave_c)?;
    redirect(r.at_b, 8, cave_b)?;
    redirect(r.at_a, 6, cave_a)?;
    log(&format!(
        "pages: deleted messages are tinted by Evi's own layer (row {:#x}, builder {:#x}, layer {:#x} in place of {:#x}; id at {:?}+{:#x}, context at +{:#x}, status-danger at +{:#x})",
        r.at_a - img.base,
        r.at_b - img.base,
        r.plain - img.base,
        r.animated - img.base,
        r.msg,
        r.id,
        r.ctx,
        r.danger
    ));
    Ok(())
}

/// The cave's data
struct Slots {
    fn_slot: usize,
    flag: usize,
    state: usize,
    code: usize,
    danger: usize,
    colour: usize,
    /// Set by B for a tinted row's builder call, taken by C in the same call, with its colour
    mark: usize,
    tint: usize,
}

/// The cave's code for `Row` at `cave`: (bytes, entries for A, B and C)
fn assemble_row(cave: usize, r: &Row, s: &Slots) -> Result<(Vec<u8>, usize, usize, usize), String> {
    // A: after the state loads (al), ask about this row's message
    let mut a = Asm { base: cave, buf: Vec::new() };
    let cave_a = a.here();
    a.raw(&r.orig_a);
    a.raw(&[0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]); // push rax rcx rdx r8-r11
    a.raw(&[0x48, 0x81, 0xec, 0x88, 0x00, 0x00, 0x00]); // sub rsp,0x88
    for (i, m) in [0x44u8, 0x4c, 0x54, 0x5c, 0x64, 0x6c].iter().enumerate() {
        a.raw(&[0x0f, 0x11, *m, 0x24, 0x20 + 0x10 * i as u8]); // movups [rsp+0x20+16i],xmm(i)
    }
    let msg = r.msg.number() as u8;
    a.raw(&[0x48 | msg >> 3, 0x8b, 0x88 | msg & 7]); // mov rcx,[MSG+ID]: the message id
    a.raw(&r.id.to_le_bytes());
    a.rip(&[0xff, 0x15], s.fn_slot, &[])?; // call [is_tinted]
    a.rip(&[0x88, 0x05], s.flag, &[])?; // mov [flag],al
    for (i, m) in [0x44u8, 0x4c, 0x54, 0x5c, 0x64, 0x6c].iter().enumerate() {
        a.raw(&[0x0f, 0x10, *m, 0x24, 0x20 + 0x10 * i as u8]); // movups xmm(i),[rsp+0x20+16i]
    }
    a.raw(&[0x48, 0x81, 0xc4, 0x88, 0x00, 0x00, 0x00]); // add rsp,0x88
    a.raw(&[0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58]); // pop r11-r8 rdx rcx rax
    a.rip(&[0x80, 0x3d], s.flag, &[0x00])?; // cmp byte [flag],0
    a.raw(&[0x75, 0x05]); // jne tinted
    a.jmp(r.at_a + 6)?; // as Phoenix loaded it
    // tinted: the colour (rax and rcx are written at `show` before they're read)
    a.raw(&[0x48, 0x8b, 0x8b]); // mov rcx,[rbx+CTX]
    a.raw(&r.ctx.to_le_bytes());
    a.raw(&[0xb8]); // mov eax,DANGER_FALLBACK
    a.raw(&DANGER_FALLBACK.to_le_bytes());
    a.raw(&[0x48, 0x85, 0xc9]); // test rcx,rcx
    a.raw(&[0x74, 0x0c]); // je +12
    let from = a.buf.len();
    a.raw(&[0x8b, 0x81]); // mov eax,[rcx+DANGER]
    a.raw(&r.danger.to_le_bytes());
    a.rip(&[0x89, 0x05], s.danger, &[])?; // mov [danger],eax
    if a.buf.len() - from != 0x0c {
        return Err("tint cave: A's jump is off".into());
    }
    a.raw(&[0x25, 0x00, 0xff, 0xff, 0xff]); // and eax,0xffffff00
    a.raw(&[0x83, 0xc8, ALPHA]); // or eax,ALPHA
    a.rip(&[0x83, 0x3d], s.code, &[0x00])?; // cmp dword [code],0
    a.raw(&[0x74, 0x06]); // je +6
    a.rip(&[0x8b, 0x05], s.code, &[])?; // mov eax,[code]
    a.rip(&[0x89, 0x05], s.colour, &[])?; // mov [colour],eax
    // The state's first 8 bytes: MARK and the colour (Phoenix's own `mov rcx,[rbx+STATE-8]` is skipped)
    a.raw(&[0x89, 0xc1]); // mov ecx,eax
    a.raw(&[0x48, 0xb8]); // mov rax,MARK<<32
    a.raw(&((MARK as u64) << 32).to_le_bytes());
    a.raw(&[0x48, 0x09, 0xc1]); // or rcx,rax
    a.rip(&[0x8a, 0x05], s.state, &[])?; // mov al,[state]: Some(state)
    a.jmp(r.show + 7)?; // mov [rbp+X],rcx; mov [rbp+X+8],al; ...

    // B: at the builder's start (rdx the state): a tinted row's? (rax is free here)
    while a.buf.len() % 16 != 0 {
        a.raw(&[0xcc]);
    }
    let cave_b = a.here();
    a.raw(&[0x48, 0x8b, 0x02]); // mov rax,[rdx]
    a.raw(&[0x48, 0xc1, 0xe8, 0x20]); // shr rax,32
    a.raw(&[0x3d]); // cmp eax,MARK
    a.raw(&MARK.to_le_bytes());
    a.raw(&[0x75, 0x11]); // jne not (+17)
    let from = a.buf.len();
    a.raw(&[0x8b, 0x02]); // mov eax,[rdx]: the colour
    a.rip(&[0x89, 0x05], s.tint, &[])?; // mov [tint],eax
    a.rip(&[0xc6, 0x05], s.mark, &[0x01])?; // mov byte [mark],1
    a.raw(&[0xeb, 0x07]); // jmp tail (+7)
    if a.buf.len() - from != 0x11 {
        return Err("tint cave: B's first jump is off".into());
    }
    let from = a.buf.len();
    a.rip(&[0xc6, 0x05], s.mark, &[0x00])?; // not: mov byte [mark],0
    if a.buf.len() - from != 0x07 {
        return Err("tint cave: B's second jump is off".into());
    }
    a.raw(&r.orig_b); // tail: movzx ebx,byte [rdx+8]; cmp rbx,2 (its flags are the builder's je)
    a.jmp(r.at_b + 8)?;

    // C: called in place of the animated tint (its arguments in place): for a tinted row, the plain
    // layer in its colour, else the animation as Phoenix called it. Both return the same kind of
    // div to the call (C only ever tail-jumps, so the return address is the builder's)
    while a.buf.len() % 16 != 0 {
        a.raw(&[0xcc]);
    }
    let cave_c = a.here();
    a.rip(&[0x80, 0x3d], s.mark, &[0x00])?; // cmp byte [mark],0
    a.raw(&[0x75, 0x05]); // jne ours (+5)
    a.jmp(r.animated)?;
    a.rip(&[0xc6, 0x05], s.mark, &[0x00])?; // ours: mov byte [mark],0
    a.rip(&[0x8b, 0x0d], s.tint, &[])?; // mov ecx,[tint]
    a.raw(&[0x31, 0xd2]); // xor edx,edx
    a.jmp(r.plain)?;
    Ok((a.buf, cave_a, cave_b, cave_c))
}

/// Points the `call rel32` at `at` to `to`
pub(crate) unsafe fn recall(at: usize, to: usize) -> Result<(), String> {
    if *(at as *const u8) != 0xe8 {
        return Err("not a call".into());
    }
    let d = rel32(at + 5, to).ok_or("cave too far from Phoenix's code")?;
    let mut old = PAGE_PROTECTION_FLAGS(0);
    VirtualProtect((at + 1) as *const c_void, 4, PAGE_EXECUTE_READWRITE, &mut old).map_err(|e| e.to_string())?;
    std::ptr::copy_nonoverlapping(d.as_ptr(), (at + 1) as *mut u8, 4);
    let _ = VirtualProtect((at + 1) as *const c_void, 4, old, &mut old);
    let _ = FlushInstructionCache(GetCurrentProcess(), Some(at as *const c_void), 5);
    Ok(())
}

/// What the patches need from a build
struct Sites {
    /// After the flash state loads (11 bytes replaced), and those bytes
    at_a: usize,
    orig_a: [u8; 11],
    /// Puts the row's message id pointer in rcx (run in patch A, before `mov rcx,[rcx]`)
    id_ptr: Vec<u8>,
    /// The tint colour load (7 bytes replaced), and those bytes
    at_b: usize,
    orig_b: [u8; 7],
    /// Byte offset of status-danger in a theme's colour table (u32 RRGGBBAA each)
    danger: u32,
}

/// Where the row's message id pointer is, from the load just before the flash state is asked for
/// (its third argument, r8 = &id): the code to put that pointer in rcx
unsafe fn id_source(flash: usize) -> Option<Vec<u8>> {
    let code = std::slice::from_raw_parts((flash - 0x40) as *const u8, 0x40);
    (0..code.len() - 3).rev().find_map(|i| {
        let w = &code[i..];
        // mov rcx,[rbp+d32]; mov r8,[rcx] (2.0.101321)
        if i >= 7 && w[..3] == [0x4c, 0x8b, 0x01] && code[i - 7..i - 4] == [0x48, 0x8b, 0x8d] {
            return Some(code[i - 7..i].to_vec());
        }
        // mov r8,[reg] for a register calls keep (rbx rsi rdi r12 r14 r15; not r13, which the
        // patched load overwrites): mov rcx,reg
        match w[..3] {
            [0x4c, 0x8b, 0x03] => Some(vec![0x48, 0x89, 0xd9]),
            [0x4c, 0x8b, 0x06] => Some(vec![0x48, 0x89, 0xf1]),
            [0x4c, 0x8b, 0x07] => Some(vec![0x48, 0x89, 0xf9]),
            [0x4d, 0x8b, 0x04] if w[3] == 0x24 => Some(vec![0x4c, 0x89, 0xe1]), // 2.0.101652
            [0x4d, 0x8b, 0x06] => Some(vec![0x4c, 0x89, 0xf1]),
            [0x4d, 0x8b, 0x07] => Some(vec![0x4c, 0x89, 0xf9]),
            _ => None,
        }
    })
}

unsafe fn find(img: &Image) -> Result<Sites, String> {
    let flash = match img.find_text_hex(FLASH)[..] {
        [f] => f,
        [] => return Err("the row's flash state load wasn't found".into()),
        _ => return Err("the row's flash state load is in more than one place".into()),
    };
    let colour = img.find_text_pattern(&COLOUR).ok_or("the row's tint colour load wasn't found")?;
    let at_a = flash + 7; // mov r13b,[rcx+8]; mov rax,[rbp+Y]
    let at_b = colour + 0x20; // mov r8d,[rax+highlight]
    let orig_a: [u8; 11] = std::ptr::read(at_a as *const [u8; 11]);
    let orig_b: [u8; 7] = std::ptr::read(at_b as *const [u8; 7]);
    if orig_b[..3] != [0x44, 0x8b, 0x80] || orig_b[5..] != [0, 0] {
        return Err("the row's tint colour isn't loaded as this was made for".into());
    }
    // The colour it loads is the theme's highlight token: the theme table is laid out as Evi expects
    let highlight = u16::from_le_bytes([orig_b[3], orig_b[4]]) as usize;
    if img.token_index(b"message-highlight-background-default").map(|i| i * 4) != Some(highlight) {
        return Err("the theme's colour table isn't laid out as this was made for".into());
    }
    let danger = img.token_index(b"status-danger").ok_or("there's no status-danger colour")? as u32 * 4;
    let id_ptr = id_source(flash).ok_or("the row's message id wasn't found")?;
    Ok(Sites { at_a, orig_a, id_ptr, at_b, orig_b, danger })
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    match find_any(img)? {
        Found::Row(r) => install_row(img, &r),
        Found::Old(sites) => install_old(img, sites),
    }
}

unsafe fn install_old(img: &Image, sites: Sites) -> Result<(), String> {
    let (at_a, at_b) = (sites.at_a, sites.at_b);
    let cave = alloc_near(img.base).ok_or("no memory near Phoenix's code")? as usize;
    // Data: the function to ask, and this row's answer
    let fn_slot = cave + 0xf00;
    let flag = cave + 0xf08;
    let state = cave + 0xf10;
    *(fn_slot as *mut usize) = is_tinted as *const () as usize;
    *(flag as *mut u8) = 0;
    *(state as *mut u8) = 1;
    STATE_AT.store(state, Ordering::Relaxed);
    let (code_slot, danger_slot) = (cave + 0xf18, cave + 0xf1c);
    *(code_slot as *mut u32) = 0;
    *(danger_slot as *mut u32) = 0;
    CODE_AT.store(code_slot, Ordering::Relaxed);
    DANGER_AT.store(danger_slot, Ordering::Relaxed);

    let (code, cave_a, cave_b) = assemble(cave, &sites, fn_slot, flag, state, code_slot, danger_slot)?;
    if code.len() > 0xf00 {
        return Err("cave too big".into());
    }
    std::ptr::copy_nonoverlapping(code.as_ptr(), cave as *mut u8, code.len());
    let _ = FlushInstructionCache(GetCurrentProcess(), Some(cave as *const c_void), 0x1000);
    redirect(at_b, 7, cave_b)?;
    redirect(at_a, 11, cave_a)?;
    log(&format!("pages: deleted messages are tinted by Phoenix ({:#x}, {:#x}; id via {:02x?}, status-danger at {:#x})", at_a - img.base, at_b - img.base, sites.id_ptr, sites.danger));
    Ok(())
}

/// The cave's code at `cave`: (bytes, entry for A, entry for B)
fn assemble(cave: usize, s: &Sites, fn_slot: usize, flag: usize, state: usize, code: usize, danger: usize) -> Result<(Vec<u8>, usize, usize), String> {
    let (at_a, at_b, orig_a, orig_b) = (s.at_a, s.at_b, s.orig_a, s.orig_b);
    // A: after the flash state loads, ask about this row's message
    let mut a = Asm { base: cave, buf: Vec::new() };
    let cave_a = a.here();
    a.raw(&orig_a);
    a.raw(&[0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]); // push rax rcx rdx r8-r11
    a.raw(&[0x48, 0x83, 0xec, 0x28]); // sub rsp,0x28
    a.raw(&s.id_ptr); // rcx = &id
    a.raw(&[0x48, 0x8b, 0x09]); // mov rcx,[rcx]
    a.rip(&[0xff, 0x15], fn_slot, &[])?; // call [is_tinted]
    a.raw(&[0x48, 0x83, 0xc4, 0x28]); // add rsp,0x28
    a.rip(&[0x88, 0x05], flag, &[])?; // mov [flag],al
    a.raw(&[0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58]); // pop r11-r8 rdx rcx rax
    a.rip(&[0x80, 0x3d], flag, &[0x00])?; // cmp byte [flag],0
    a.raw(&[0x74, 0x07]); // je +7
    a.rip(&[0x44, 0x8a, 0x2d], state, &[])?; // mov r13b,[state]: Some(state), the tint shows
    a.jmp(at_a + 11)?;

    // B: the tint's colour: status-danger at 8% for a tinted row, or its code colour when Evi
    // draws in GPUI's frame (frame.rs turns that into the tint)
    while a.buf.len() % 16 != 0 {
        a.raw(&[0xcc]);
    }
    let cave_b = a.here();
    a.raw(&orig_b);
    a.rip(&[0x80, 0x3d], flag, &[0x00])?; // cmp byte [flag],0
    a.raw(&[0x74, 0x30]); // je end (+48)
    let from = a.buf.len();
    a.raw(&[0x44, 0x8b, 0x80]); // mov r8d,[rax+DANGER]
    a.raw(&s.danger.to_le_bytes());
    a.rip(&[0x44, 0x89, 0x05], danger, &[])?; // mov [danger],r8d
    a.raw(&[0x41, 0x81, 0xe0, 0x00, 0xff, 0xff, 0xff]); // and r8d,0xffffff00
    a.raw(&[0x41, 0x83, 0xc8, ALPHA]); // or r8d,ALPHA
    a.rip(&[0x83, 0x3d], code, &[0x00])?; // cmp dword [code],0
    a.raw(&[0x74, 0x07]); // je +7
    a.rip(&[0x44, 0x8b, 0x05], code, &[])?; // mov r8d,[code]
    a.rip(&[0xc6, 0x05], flag, &[0x00])?; // mov byte [flag],0
    if a.buf.len() - from != 0x30 {
        return Err("tint cave: B's jump is off".into());
    }
    a.jmp(at_b + 7)?;

    Ok((a.buf, cave_a, cave_b))
}

#[cfg(test)]
mod tests {
    use super::{Flow, Image, Register};

    /// Writes the cave for a made-up layout to %TEMP%/evi_tint_cave.bin (checked by disassembly)
    #[test]
    fn cave_assembles() {
        let cave = 0x1_4000_0000usize - 0x20_0000;
        let sites = super::Sites {
            at_a: 0x1_4c03_124b,
            orig_a: [0x44, 0x8a, 0x69, 0x08, 0x48, 0x8b, 0x85, 0xf0, 0x12, 0x00, 0x00],
            id_ptr: vec![0x4c, 0x89, 0xe1],
            at_b: 0x1_4c03_20c1,
            orig_b: [0x44, 0x8b, 0x80, 0xe4, 0x06, 0x00, 0x00],
            danger: 628 * 4,
        };
        let (code, a, b) = super::assemble(cave, &sites, cave + 0xf00, cave + 0xf08, cave + 0xf10, cave + 0xf18, cave + 0xf1c).unwrap();
        assert_eq!(a, cave);
        assert!(b > a && b < cave + code.len());
        std::fs::write(std::env::temp_dir().join("evi_tint_cave.bin"), &code).unwrap();
    }

    /// The 2.0.101989 cave, at its real offsets, to %TEMP%/evi_tint_row_cave.bin (checked by
    /// disassembly)
    #[test]
    fn row_cave_assembles() {
        let cave = 0x1_4000_0000usize - 0x20_0000;
        let row = super::Row {
            at_a: 0x1_4000_0000 + 0x7f7c949,
            orig_a: [0x8a, 0x83, 0x68, 0x01, 0x00, 0x00],
            show: 0x1_4000_0000 + 0x7f7c95c,
            msg: Register::R13,
            id: 0x1f8,
            ctx: 0x1b8,
            danger: 0x268 + 628 * 4,
            at_b: 0x1_4000_0000 + 0x7f7bfa6,
            orig_b: [0x0f, 0xb6, 0x5a, 0x08, 0x48, 0x83, 0xfb, 0x02],
            at_c: 0x1_4000_0000 + 0x7f7c03c,
            animated: 0x1_4000_0000 + 0x7e3f8ac,
            plain: 0x1_4000_0000 + 0x7e3f2f6,
        };
        let s = super::Slots { fn_slot: cave + 0xf00, flag: cave + 0xf08, state: cave + 0xf10, code: cave + 0xf18, danger: cave + 0xf1c, colour: cave + 0xf20, mark: cave + 0xf24, tint: cave + 0xf28 };
        let (code, a, b, c) = super::assemble_row(cave, &row, &s).unwrap();
        assert_eq!(a, cave);
        assert!(b > a && c > b && c < cave + code.len());
        std::fs::write(std::env::temp_dir().join("evi_tint_row_cave.bin"), &code).unwrap();
        std::fs::write(std::env::temp_dir().join("evi_tint_row_cave.txt"), format!("{cave:#x} {b:#x} {c:#x}")).unwrap();
        // mov rcx,[r13+0x1f8]; in 2.0.102203 the message is in rsi, and only that differs
        let id_load = 6 + 11 + 7 + 6 * 5;
        assert_eq!(code[id_load..id_load + 7], [0x49, 0x8b, 0x8d, 0xf8, 0x01, 0x00, 0x00]);
        let (now, ..) = super::assemble_row(cave, &super::Row { msg: Register::RSI, ..row }, &s).unwrap();
        assert_eq!(now[id_load..id_load + 7], [0x48, 0x8b, 0x8e, 0xf8, 0x01, 0x00, 0x00]);
        assert!(now[..id_load] == code[..id_load] && now[id_load + 7..] == code[id_load + 7..]);
    }

    /// What holds rcx's first value where `to` is, in a function made of `parts` (all but the last)
    fn holding(parts: &[&[u8]], to: usize) -> Option<Vec<Register>> {
        let code = parts.concat();
        let at = code.as_ptr() as usize;
        let to = at + parts[..to].concat().len();
        let img = unsafe { Image::current() }.unwrap();
        unsafe { Flow::read(&img, at, at + code.len()) }.map(|f| f.holding(at, to, Register::RCX))
    }

    const FRAME: &[u8] = &[0x48, 0x8d, 0x6c, 0x24, 0x20]; // lea rbp,[rsp+0x20]
    const KEEP: &[u8] = &[0x48, 0x89, 0x4d, 0x40]; // mov [rbp+0x40],rcx
    const CALL: &[u8] = &[0xe8, 0, 0, 0, 0]; // call (the next instruction)
    const LOAD: &[u8] = &[0x48, 0x8b, 0x75, 0x40]; // mov rsi,[rbp+0x40]
    const RET: &[u8] = &[0xc3];

    #[test]
    fn values_are_followed_through_copies_and_the_frame() {
        let to_rdi: &[u8] = &[0x48, 0x89, 0xcf]; // mov rdi,rcx
        assert_eq!(holding(&[to_rdi, RET], 1), Some(vec![Register::RCX, Register::RDI]));
        // A call keeps rdi, not rcx
        assert_eq!(holding(&[to_rdi, CALL, RET], 2), Some(vec![Register::RDI]));
        // Written to, by halves too: mov dil,1
        assert_eq!(holding(&[to_rdi, CALL, &[0x40, 0xb7, 1], RET], 3), Some(vec![]));
        assert_eq!(holding(&[FRAME, KEEP, CALL, LOAD, RET], 4), Some(vec![Register::RSI]));
        // rbp isn't the frame, so [rbp+0x40] is anyone's
        assert_eq!(holding(&[KEEP, CALL, LOAD, RET], 3), Some(vec![]));
        // Written over: mov byte [rbp+0x47],0; mov [rsp+0x40],rax (rsp+0x40 may reach it);
        // mov [rbp+rax],al
        for over in [&[0xc6, 0x45, 0x47, 0][..], &[0x48, 0x89, 0x44, 0x24, 0x40], &[0x88, 0x44, 0x05, 0]] {
            assert_eq!(holding(&[FRAME, KEEP, CALL, over, LOAD, RET], 5), Some(vec![]));
        }
        // Next to it: mov byte [rbp+0x48],0; mov [rsp+0x20],rax (a call's argument)
        for beside in [&[0xc6, 0x45, 0x48, 0][..], &[0x48, 0x89, 0x44, 0x24, 0x20]] {
            assert_eq!(holding(&[FRAME, KEEP, CALL, beside, LOAD, RET], 5), Some(vec![Register::RSI]));
        }
        // Its address is taken (lea rdx,[rbp+0x40]), so the call could write there
        assert_eq!(holding(&[FRAME, KEEP, &[0x48, 0x8d, 0x55, 0x40], CALL, LOAD, RET], 5), Some(vec![]));
    }

    #[test]
    fn every_way_counts() {
        let to_rsi: &[u8] = &[0x48, 0x89, 0xce]; // mov rsi,rcx
        // je past the copy
        assert_eq!(holding(&[&[0x74, 3], to_rsi, RET], 2), Some(vec![Register::RCX]));
        // Both ways copy it: je b; mov rsi,rcx; jmp end; b: mov rsi,rcx
        assert_eq!(holding(&[&[0x74, 5], to_rsi, &[0xeb, 3], to_rsi, RET], 4), Some(vec![Register::RCX, Register::RSI]));
        // Later code jumps back into the middle with another rsi: mov rsi,rcx; nop; xor esi,esi;
        // je (the nop)
        assert_eq!(holding(&[to_rsi, &[0x90], &[0x31, 0xf6], &[0x74, 0xfb], RET], 1), Some(vec![Register::RCX]));
        // Never reached
        assert_eq!(holding(&[RET, &[0x90]], 1), Some(vec![]));
    }

    #[test]
    fn jumps_it_cant_follow_are_refused() {
        // jmp rax
        assert_eq!(holding(&[&[0xff, 0xe0], RET], 1), None);
    }

    /// `mov rsi,rcx`, then a match (lea rcx,[table]; movsxd rax,[rcx+rax*4]; add rax,rcx; jmp rax) with
    /// two cases, `ret` (at 19) and `mov sil,1; ret` (at 20), and its table (at 24), whose third entry,
    /// not its own, leads out of the function
    static MATCH: [u8; 36] = [
        0x48, 0x89, 0xce, 0x48, 0x8d, 0x0d, 14, 0, 0, 0, 0x48, 0x63, 0x04, 0x81, 0x48, 0x01, 0xc8, 0xff, 0xe0, 0xc3, 0x40, 0xb6, 1, 0xc3, 0xfb, 0xff, 0xff, 0xff, 0xfc, 0xff, 0xff, 0xff, 0, 0, 0, 0x40,
    ];

    #[test]
    fn a_matchs_cases_are_followed() {
        let at = MATCH.as_ptr() as usize;
        let flow = unsafe { Flow::read(&Image::current().unwrap(), at, at + 24) }.unwrap();
        let held = |to: usize| flow.holding(at, at + to, Register::RCX);
        assert_eq!((held(19), held(20), held(23)), (vec![Register::RSI], vec![Register::RSI], vec![]));
    }

    /// Labels are looked for after the tint's patch went into the same function
    #[test]
    fn evis_own_patches_are_read_through() {
        unsafe {
            let img = Image::current().unwrap();
            let page = super::alloc_near(img.base).unwrap();
            // mov rsi,rcx; mov al,[rbx+0x168]; ret
            let code = [0x48, 0x89, 0xce, 0x8a, 0x83, 0x68, 0x01, 0, 0, 0xc3];
            std::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len());
            let at = page as usize;
            super::redirect(at + 3, 6, at + 0x800).unwrap();
            assert_eq!(*page.add(3), 0xe9);
            let flow = Flow::read(&img, at, at + code.len()).unwrap();
            assert_eq!(flow.holding(at, at + 9, Register::RCX), [Register::RCX, Register::RSI]);
        }
    }
}
