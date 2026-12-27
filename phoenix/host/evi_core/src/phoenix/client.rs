//! Phoenix's `Client` (one for each signed-in account) on Linux: what lays out the open chat and draws
//! the user panel with it, what loads messages and marks a channel read, and where it keeps whose it is
//! (used by native_ui/history_ops.rs and discord_ops.rs; Windows' are among places/).
//!
//! Found by the source locations the functions name and by which calls which. Only functions are kept
//! (scans.rs): the fields Evi reads are taken from their code at every start.

use std::collections::{BTreeSet, HashMap, HashSet};

use iced_x86::{Code, Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};

use crate::scan::Image;

const HISTORY: &[u8] = b"crates/client/src/ops/history.rs";
const THREADS: &[u8] = b"crates/client/src/ops/thread_start.rs";
const STATE: &[u8] = b"crates/client/src/client/state_access.rs";
const READ_ACK: &[u8] = b"crates/client/src/ops/read_ack.rs";
const SELECTORS: &[u8] = b"desktop/discord-desktop-shared/src/selectors.rs";
const CHAT: &[u8] = b"src/chat/history_pane.rs";
const PANEL: &[u8] = b"src/frame_regions/user_panel.rs";

pub(crate) struct Client {
    /// `ops::history::ensure_window(&Client, channel, flag) -> bool`
    pub(crate) ensure_window: usize,
    /// (start, end) of what lays out the chat on screen, which calls it
    pub(crate) chat: (usize, usize),
    /// What the user panel's render does first with the client of the account it shows: `(&Client)`
    pub(crate) panel: usize,
    /// `ops::history::preload_channel(&Client, channel, guild known, guild) -> bool`
    pub(crate) preload: usize,
    /// `RawRwLock::unlock_shared_slow(&self)`
    pub(crate) unlock: usize,
    pub(crate) fields: Fields,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fields {
    /// In a client: its cache. The lock is `LOCK` into that, and what follows is counted from there
    pub(crate) cache: usize,
    /// 0 while the cache may be read
    pub(crate) barrier: usize,
    /// Whether it's known whose cache it is (2: no), and who
    pub(crate) tag: usize,
    pub(crate) id: usize,
}

pub(crate) const LOCK: usize = 0x10;

/// A function's instructions
fn code(img: &Image, f: usize) -> Option<Vec<Instruction>> {
    let (start, end) = img.function_bounds(f)?;
    let bytes = unsafe { img.bytes_at(start, end - start) }?;
    Some(Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE).into_iter().collect())
}

/// The addresses in Phoenix a function names
fn named(img: &Image, f: usize) -> HashSet<usize> {
    let is = |i: &Instruction| i.code() == Code::Lea_r64_m && i.memory_base() == Register::RIP;
    code(img, f).into_iter().flatten().filter(is).map(|i| i.memory_displacement64() as usize).collect()
}

fn locations(img: &Image, path: &[u8]) -> HashSet<usize> {
    img.panic_locations(path).into_iter().map(|l| l.0).collect()
}

fn one(what: &str, found: BTreeSet<usize>) -> Result<usize, String> {
    match found.len() {
        1 => Ok(*found.first().unwrap()),
        n => Err(format!("{n} places look like {what}")),
    }
}

/// `field` when `i` is `op reg,[from+field]` or `op [from+field],..`
fn field(i: &Instruction, op: Mnemonic, from: Register) -> Option<usize> {
    let memory = (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory);
    (memory && i.mnemonic() == op && i.memory_base() == from && i.memory_index() == Register::None).then(|| i.memory_displacement64() as usize)
}

fn immediate(i: &Instruction) -> Option<u64> {
    i.try_immediate(1).ok()
}

/// The functions, in this order: preload_channel, ensure_window, the chat's layout, the panel's, one
/// that reads whose cache it is
fn search(img: &Image) -> Result<[usize; 5], String> {
    let (history, selectors) = (locations(img, HISTORY), locations(img, SELECTORS));
    let paths = [THREADS, CHAT, PANEL, STATE].map(|p| locations(img, p));
    // All at once: this reads all of Phoenix's code
    let mut all: Vec<usize> = paths.iter().flatten().copied().collect();
    all.sort_unstable();
    let mut naming: HashMap<usize, BTreeSet<usize>> = HashMap::new();
    for site in img.find_leas(&all) {
        if let Some(f) = img.function_start(site) {
            naming.entry(img.rel32_target(site + 3)).or_default().insert(f);
        }
    }
    let [threads, chat, panel, state] = paths.map(|p| p.iter().filter_map(|l| naming.get(l)).flatten().copied().collect::<BTreeSet<usize>>());

    // Loading a channel is the one place in history.rs that also begins with a thread's first message
    let preload = one("Phoenix's loading of messages", threads.into_iter().filter(|&f| !named(img, f).is_disjoint(&history)).collect())?;

    let mut layouts = BTreeSet::new();
    let mut ensures = BTreeSet::new();
    for f in chat {
        for (_, to) in calls(img, f) {
            if keeps_channel_and_flag(img, to) && !named(img, to).is_disjoint(&history) {
                layouts.insert(f);
                ensures.insert(to);
            }
        }
    }
    let ensure = one("Phoenix's check of a chat's messages", ensures)?;
    let layout = one("Phoenix's layout of the chat", layouts)?;

    let mut panels = BTreeSet::new();
    for f in panel {
        panels.extend(calls(img, f).into_iter().filter(|&(at, to)| takes_new_client(img, at) && !named(img, to).is_disjoint(&selectors)).map(|c| c.1));
    }
    let panel = one("Phoenix's user panel", panels)?;

    // All of them say the same about where it is
    let mut said: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    for f in state {
        for at in whose(img, f) {
            said.entry(at).or_default().push(f);
        }
    }
    let who = match said.into_values().collect::<Vec<_>>().as_slice() {
        [all] if all.len() >= 3 => all[0],
        many => return Err(format!("{} ways to read whose client it is", many.len())),
    };
    Ok([preload, ensure, layout, panel, who])
}

/// Every call in a function, as (where, to which function)
fn calls(img: &Image, f: usize) -> Vec<(usize, usize)> {
    let Some((start, end)) = img.function_bounds(f) else { return Vec::new() };
    (start..end).filter_map(|at| Some((at, *img.calls_in(at, at + 1).first()?))).filter(|&(_, to)| img.function_start(to) == Some(to)).collect()
}

/// ensure_window's first steps: `mov [rsp+..],rsi; mov [rsp+..],dl`
fn keeps_channel_and_flag(img: &Image, f: usize) -> bool {
    code(img, f).is_some_and(|c| {
        c.windows(2).take(4).any(|w| {
            w[0].code() == Code::Mov_rm64_r64 && w[0].op1_register() == Register::RSI && w[0].memory_base() == Register::RSP
                && w[1].code() == Code::Mov_rm8_r8 && w[1].op1_register() == Register::DL && w[1].memory_base() == Register::RSP
        })
    })
}

/// Whether the call at `at` gets a client that was just cloned: `lock inc [rax]; jle ..; lea rdi,..;
/// mov [rdi],rax` (and at most a flag set in between)
fn takes_new_client(img: &Image, at: usize) -> bool {
    let Some(before) = (unsafe { img.bytes_at(at - 40, 40) }) else { return false };
    let place = |b: &[u8]| before.windows(b.len()).rposition(|w| w == b);
    matches!((place(&[0xf0, 0x48, 0xff, 0x00]), place(&[0x48, 0x89, 0x07])), (Some(clone), Some(kept)) if clone < kept && kept >= 40 - 3 - 8)
}

/// Where a function reads whose cache it is, after `mov r,[rsp+..]` got it: `cmp [r+tag],2`, a jump on
/// that, and `mov ..,[r+id]` on one of its ways
fn whose(img: &Image, f: usize) -> Vec<(usize, usize)> {
    let Some(code) = code(img, f) else { return Vec::new() };
    let mut found = Vec::new();
    for (n, w) in code.windows(4).enumerate() {
        let from = w[0].op0_register();
        if field(&w[0], Mnemonic::Mov, Register::RSP).is_none() || w[0].op0_kind() != OpKind::Register {
            continue;
        }
        let Some(tag) = field(&w[1], Mnemonic::Cmp, from).filter(|_| immediate(&w[1]) == Some(2)) else { continue };
        if w[2].flow_control() != FlowControl::ConditionalBranch {
            continue;
        }
        let there = code[n..].iter().find(|i| i.ip() == w[2].near_branch_target());
        for i in [Some(&w[3]), there].into_iter().flatten() {
            if let Some(id) = field(i, Mnemonic::Mov, from).filter(|_| i.code() == Code::Mov_r64_rm64) {
                found.push((tag, id));
            }
        }
    }
    found
}

/// Where a client's cache is and what says it may be read, from the function that locks it:
/// `mov a,[rsi]; mov c,[a+cache]; lea ..,[c+0x10]` and `cmp qword [c+0x10+barrier],0`
fn cache(img: &Image, reads: usize) -> Option<(usize, usize)> {
    let code = code(img, reads)?;
    let (at, kept) = code.windows(3).find_map(|w| {
        (field(&w[0], Mnemonic::Mov, Register::RSI)? == 0).then_some(())?;
        let at = field(&w[1], Mnemonic::Mov, w[0].op0_register())?;
        (w[2].code() == Code::Lea_r64_m && w[2].memory_base() == w[1].op0_register() && w[2].memory_displacement64() == LOCK as u64).then(|| (at, w[1].op0_register()))
    })?;
    let mut barriers = code.iter().filter(|i| i.code() == Code::Cmp_rm64_imm8 && immediate(i) == Some(0)).filter_map(|i| field(i, Mnemonic::Cmp, kept));
    let barrier = barriers.next().filter(|_| barriers.next().is_none())?;
    Some((at, barrier.checked_sub(LOCK)?))
}

/// The slow way to give a cache back, in the function that does: `cmp rax,0x12; je slow`, `slow: call ..`
fn unlock(img: &Image, gives_back: usize) -> Option<usize> {
    let code = code(img, gives_back)?;
    let slow = code.windows(3).find_map(|w| {
        let is = w[0].code() == Code::And_rm64_imm8 && immediate(&w[0]).is_some_and(|n| n as u8 == 0xf2) && w[1].code() == Code::Cmp_rm64_imm8 && immediate(&w[1]) == Some(0x12) && w[2].mnemonic() == Mnemonic::Je;
        is.then(|| w[2].near_branch_target() as usize)
    })?;
    img.calls_in(slow, slow + 1).first().copied()
}

/// Everything about clients, or why not
pub(crate) fn find(img: &Image) -> Result<Client, String> {
    let mut why = String::from("Phoenix's clients weren't found");
    let is = |f: usize| img.function_start(f) == Some(f);
    let found = img.memo_found("client:history", is, || search(img).map(|f| f.to_vec()).unwrap_or_else(|e| {
        why = e;
        Vec::new()
    }));
    let [preload, ensure_window, chat, panel, who] = found[..] else { return Err(why) };
    let chat = img.function_bounds(chat).ok_or("the chat's layout has no end")?;
    // It begins with reading the client's cache, which it gives back soon after
    let called = calls(img, preload);
    let (at, barrier) = called.first().and_then(|c| cache(img, c.1)).ok_or("how Phoenix reads a client's cache isn't known")?;
    let unlock = one("Phoenix's slow unlock", called.iter().filter_map(|c| unlock(img, c.1)).collect())?;
    let [(tag, id)] = whose(img, who)[..] else { return Err("where Phoenix keeps whose client it is isn't known".into()) };
    let fields = Fields { cache: at, barrier, tag, id };
    // (what's checked with this before it's read)
    if [at, tag, id, barrier].iter().any(|f| f % 8 != 0 || *f > 0x10000) {
        return Err(format!("odd places for a client's fields: {fields:x?}"));
    }
    Ok(Client { ensure_window, chat, panel, preload, unlock, fields })
}

/// Marking a channel read: `(&Client, channel, message known, message)` are kept, given to what stops
/// the timer that would do it later, then with a place for the result to what does it. The whole
/// function, so the order of the arguments is what's found.
const MARK_READ: &str = "48 83 ec 18 49 89 cf 49 89 d4 49 89 f5 48 89 fd e8 ?? ?? ?? ?? 49 89 c6 48 89 d3 48 89 e7 48 89 ee 4c 89 ea 4c 89 e1 4d 89 f8 e8 ?? ?? ?? ?? 48 8b 04 24 48 83 f8 02 74 ?? a8 01 48 0f 45 5c 24 08";

#[derive(Clone, Copy)]
pub(crate) struct MarkRead {
    /// `(&Client, channel)`
    pub(crate) stop_timer: usize,
    /// `(out, &Client, channel, message known, message)`
    pub(crate) apply: usize,
}

pub(crate) fn mark_read(img: &Image) -> Result<MarkRead, String> {
    let at = one("Phoenix's marking as read", img.find_text_hex(MARK_READ).into_iter().collect())?;
    let to = |call: usize| img.calls_in(at + call, at + call + 1).first().copied().filter(|&f| img.function_start(f) == Some(f));
    let (Some(stop_timer), Some(apply)) = (to(16), to(42)) else { return Err("what marks a channel read isn't known".into()) };
    if named(img, apply).is_disjoint(&locations(img, READ_ACK)) {
        return Err("what looks like Phoenix's marking as read isn't".into());
    }
    Ok(MarkRead { stop_timer, apply })
}
