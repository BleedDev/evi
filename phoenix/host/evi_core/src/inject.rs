//! Gateway events of Evi's own, sent to Phoenix as if Discord had sent them (re/inject/FINDINGS.md).
//!
//! Phoenix's gateway task hands every event to the client over a tokio unbounded channel
//! (`UnboundedSender<GatewayEvent>::send`). Evi hooks that send: the first event through it tells
//! Evi the channel (one per account), and Evi keeps the channel alive (one more strong count on its
//! Arc). A plugin's event then goes in with the same send, from any thread, whenever it wants: a
//! Dispatch (tag 7) with no sequence number, its name and its JSON in strings of Phoenix's own
//! allocator (`String::clone`, as gateway.rs does), which the client frees as it frees Discord's.
//!
//! Found in every build by what it is: the function that logs "gateway: client behind, reading
//! paused" adds each event's size to the backpressure counter (`lock add [r+0x30],r`), then tags
//! the event 7 and calls the send; every such place must call the same function, and that function
//! must load the channel from its second argument and reach its semaphore (`mov rdi,[rdx]; lea
//! rbx,[rdi+0x1c0]`; on Linux `mov r15,[rsi]; lea r12,[r15+0x1c0]`). Anything else and Evi sends nothing.
//! (On the Mac: phoenix/event_send.rs.)
//!
//! The event is laid out the same on all systems, and the channel on Windows and Linux (read on
//! 2.0.102204, and on the Mac's 2.0.102170, in what makes the event, sends it, takes its size off the
//! counter and drops it).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::log;
use crate::phoenix::gateway::{clone_with, CloneFn};
use crate::scan::Image;

const EVENT: usize = 0x78;
const DISPATCH: u64 = 7;

/// `(out, holder, event)`
#[cfg(not(mac))]
type SendFn = unsafe extern "C" fn(*mut u8, *const usize, *const u8) -> *mut u8;
/// On the Mac `out` has a register of its own (x8): that's returning it whole
#[cfg(mac)]
type SendFn = unsafe extern "C" fn(*const usize, *const u8) -> std::mem::MaybeUninit<Event>;
#[cfg(mac)]
#[repr(C)]
struct Event([u64; EVENT / 8]);
#[cfg(windows)]
static SEND: OnceLock<retour::GenericDetour<SendFn>> = OnceLock::new();
#[cfg(not(windows))]
static SEND: OnceLock<SendFn> = OnceLock::new();
static CLONE: AtomicUsize = AtomicUsize::new(0);

/// A client's event channel
struct Chan {
    /// The channel's ArcInner (Evi holds one strong count)
    arc: usize,
    /// The READY that went through it last (discord.rs's READY_SEQ): whose it is
    seq: u64,
    /// READY or RESUMED went through it: the client takes dispatches
    ready: bool,
    last: Instant,
    dead: bool,
    events: u64,
}

static CHANS: Mutex<Vec<Chan>> = Mutex::new(Vec::new());

/// `lock add [r+0x30],r` with what follows it, and the event's tag (7) written to the stack
#[cfg(windows)]
const COUNTS: &[&str] = &["f0 48 01 ?? 30 48 8b 85 ?? ?? ?? ?? 48 8b 90 ?? ?? ?? ??"];
#[cfg(windows)]
const TAGS: &str = "48 c7 85 ?? ?? ?? ?? 07 00 00 00";
/// The same (the counter's register is one of either half), then the channel: `mov rsi,[rbx+..]`
#[cfg(elf)]
const COUNTS: &[&str] = &["f0 48 01 ?? 30 48 8b b3 ?? ?? ?? ??", "f0 49 01 ?? 30 48 8b b3 ?? ?? ?? ??"];
#[cfg(elf)]
const TAGS: &str = "48 c7 84 24 ?? ?? ?? ?? 07 00 00 00";

#[cfg(not(mac))]
fn search(img: &Image) -> Result<usize, String> {
    let s = img.find_rdata(b"gateway: client behind, reading paused").ok_or("the gateway's backpressure log line wasn't found")?;
    let mut fns: Vec<usize> = img.find_leas(&[s]).into_iter().filter_map(|l| img.function_start(l)).collect();
    fns.sort_unstable();
    fns.dedup();
    let [f] = fns[..] else { return Err(format!("the gateway task: {} candidates", fns.len())) };
    let (start, end) = img.function_bounds(f).ok_or("the gateway task has no bounds")?;
    let code = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
    let m = |w: &[u8], p: &[Option<u8>]| w.len() >= p.len() && p.iter().zip(w).all(|(p, b)| p.is_none_or(|p| p == *b));
    let h = |s: &str| -> Vec<Option<u8>> { s.split(' ').map(|b| if b == "??" { None } else { u8::from_str_radix(b, 16).ok() }).collect() };
    let counts: Vec<_> = COUNTS.iter().map(|c| h(c)).collect();
    let tag = h(TAGS);
    let mut targets = Vec::new();
    for i in 0..code.len() {
        if !counts.iter().any(|c| m(&code[i..], c)) {
            continue;
        }
        let Some(t) = (i..(i + 0x200).min(code.len())).find(|&k| m(&code[k..], &tag)) else { return Err("an event's tag wasn't found after its size".into()) };
        #[cfg(windows)]
        targets.push(img.next_call(start + t + tag.len() - 1, 0x100).ok_or("no send after an event's tag")?);
        #[cfg(elf)]
        targets.extend(send_after(img, &code[t..(t + 0x100).min(code.len())], start + t)?);
    }
    targets.sort_unstable();
    targets.dedup();
    let [send] = targets[..] else { return Err(format!("the event send: {} candidates", targets.len())) };
    if !is_send(img, send) {
        return Err("the event send isn't the tokio channel send this was made for".into());
    }
    Ok(send)
}

/// Where the first call from `at` on goes. In a loop the send's address can be kept in a register: that
/// says nothing, and the other places have to
#[cfg(elf)]
fn send_after(img: &Image, code: &[u8], at: usize) -> Result<Option<usize>, String> {
    use iced_x86::{Decoder, DecoderOptions, FlowControl, OpKind};
    let call = Decoder::with_ip(64, code, at as u64, DecoderOptions::NONE).into_iter().find(|i| i.flow_control() != FlowControl::Next).ok_or("no send after an event's tag")?;
    match call.flow_control() {
        FlowControl::IndirectCall if call.op0_kind() == OpKind::Register => Ok(None),
        FlowControl::Call | FlowControl::IndirectCall => img.goes_to(call.ip() as usize).map(Some).ok_or("an event's send can't be followed".into()),
        _ => Err("no send after an event's tag".into()),
    }
}

/// The tokio channel send Evi's events are made for, by how it starts
#[cfg(not(mac))]
fn is_send(img: &Image, f: usize) -> bool {
    let Some((start, end)) = img.function_bounds(f) else { return false };
    let head = unsafe { std::slice::from_raw_parts(start as *const u8, 0x100.min(end - start)) };
    start == f && head.windows(10).any(loads_channel)
}

#[cfg(windows)]
fn loads_channel(w: &[u8]) -> bool {
    w == [0x48, 0x8b, 0x3a, 0x48, 0x8d, 0x9f, 0xc0, 0x01, 0x00, 0x00]
}

/// `mov r,[rsi]; lea r2,[r+0x1c0]`, whichever registers it keeps them in
#[cfg(elf)]
fn loads_channel(w: &[u8]) -> bool {
    let &[rex, 0x8b, load, rex2, 0x8d, reach, 0xc0, 0x01, 0x00, 0x00] = w else { return false };
    // The register loaded (its high bit is REX.R) is the one the other counts from (there REX.B)
    let loaded = (load >> 3 & 7) | (rex & 4) << 1;
    rex & 0xfb == 0x48 && load & 0xc7 == 0x06 && rex2 & 0xfa == 0x48 && reach & 0xc0 == 0x80 && loaded == (reach & 7) | (rex2 & 1) << 3
}

#[cfg(mac)]
pub use crate::phoenix::event_send::find;
#[cfg(not(mac))]
pub fn find(img: &Image) -> Result<usize, String> {
    img.memo_one("inject:send1", "the event send", |f| is_send(img, f), || search(img))
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let send = find(img)?;
    let clone = crate::phoenix::gateway::string_clone(img)?;
    CLONE.store(clone, Ordering::Relaxed);
    #[cfg(windows)]
    crate::hook::install(&SEND, std::mem::transmute::<usize, SendFn>(send), send_hook as SendFn)?;
    #[cfg(not(windows))]
    crate::hook::install(&SEND, img, send, send_hook as SendFn)?;
    log(&format!("inject: Phoenix's gateway events go through {:#x}; Evi can send its own", send - img.base));
    Ok(())
}

unsafe fn rd<T: Copy>(p: *const u8, o: usize) -> T {
    std::ptr::read_unaligned(p.add(o) as *const T)
}

unsafe fn name_of(ev: *const u8) -> String {
    let (ptr, len): (usize, usize) = (rd(ev, 0x20), rd(ev, 0x28));
    if ptr == 0 || len > 64 {
        return String::new();
    }
    String::from_utf8_lossy(std::slice::from_raw_parts(ptr as *const u8, len)).into_owned()
}

#[cfg(not(mac))]
unsafe extern "C" fn send_hook(out: *mut u8, holder: *const usize, ev: *const u8) -> *mut u8 {
    look(holder, ev);
    original(out, holder, ev)
}

#[cfg(mac)]
unsafe extern "C" fn send_hook(holder: *const usize, ev: *const u8) -> std::mem::MaybeUninit<Event> {
    look(holder, ev);
    let mut out = std::mem::MaybeUninit::uninit();
    original(out.as_mut_ptr() as *mut u8, holder, ev);
    out
}

/// What an event on its way to a client says about its channel
unsafe fn look(holder: *const usize, ev: *const u8) {
    if !holder.is_null() && !ev.is_null() && rd::<u64>(ev, 0) == DISPATCH {
        let arc = *holder;
        let name = name_of(ev);
        if let Ok(mut g) = CHANS.lock() {
            let i = match g.iter().position(|c| c.arc == arc) {
                Some(i) => i,
                None => {
                    // One strong count of Evi's own, so the channel outlives the client's sender
                    (*(arc as *const std::sync::atomic::AtomicUsize)).fetch_add(1, Ordering::Relaxed);
                    g.push(Chan { arc, seq: 0, ready: false, last: Instant::now(), dead: false, events: 0 });
                    log(&format!("inject: a client's event channel ({} so far), first event {name}", g.len()));
                    g.len() - 1
                }
            };
            if crate::frame::probe() && (name == "MESSAGE_DELETE" || name == "MESSAGE_UPDATE") {
                // The event's fields (not its content): to compare Discord's events with Evi's
                let words: Vec<String> = (0..EVENT / 8).map(|k| format!("{:x}", rd::<u64>(ev, k * 8))).collect();
                let (pp, pl): (usize, usize) = (rd(ev, 0x40), rd(ev, 0x48));
                let head = if name == "MESSAGE_DELETE" && pp != 0 && pl < 400 { String::from_utf8_lossy(std::slice::from_raw_parts(pp as *const u8, pl.min(24))).into_owned() } else { String::new() };
                log(&format!("inject: probe: channel {} {name} [{}] payload starts {head:?}", i + 1, words.join(" ")));
            }
            let c = &mut g[i];
            c.last = Instant::now();
            c.events += 1;
            if name == "READY" || name == "RESUMED" {
                c.ready = true;
                c.dead = false;
                if name == "READY" {
                    // gateway.rs read READY on its way in (inflate comes before the send)
                    c.seq = crate::discord::READY_SEQ.load(Ordering::SeqCst);
                    log(&format!("inject: READY on channel {}: READY number {}", i + 1, c.seq));
                }
            }
        }
    }
}

/// Phoenix's own send
unsafe fn original(out: *mut u8, holder: *const usize, ev: *const u8) -> *mut u8 {
    // (stored before the hook goes in, and nothing else gets here without it)
    let Some(send) = SEND.get() else { return out };
    #[cfg(windows)]
    return send.call(out, holder, ev);
    #[cfg(elf)]
    return send(out, holder, ev);
    #[cfg(mac)]
    {
        (out as *mut std::mem::MaybeUninit<Event>).write_unaligned(send(holder, ev));
        out
    }
}

/// A copy of `s` in Phoenix's own allocator: (cap, ptr, len), cap == len
unsafe fn phoenix_string(s: &str) -> Option<[usize; 3]> {
    let f = CLONE.load(Ordering::Relaxed);
    if f == 0 || s.is_empty() {
        return None;
    }
    let out = clone_with(std::mem::transmute::<usize, CloneFn>(f), &[s.len(), s.as_ptr() as usize, s.len()]);
    (out[1] != 0 && out[2] == s.len() && out[0] == s.len()).then_some(out)
}

/// Whether Evi can send events (the send was found and a client's channel is ready)
pub fn ready() -> bool {
    CHANS.lock().is_ok_and(|g| g.iter().any(|c| c.ready && !c.dead))
}

/// Phoenix gets the dispatch `name` with `d` (JSON), for `user`'s account (or the one events came
/// through last), as if Discord had sent it
pub fn dispatch(user: Option<&str>, name: &str, d: &str) -> Result<(), String> {
    // Message events go to every account's client: which account a channel is in isn't known
    // (Phoenix's READY leaves most channels out), and a client without the message ignores them
    send_to(user, name.starts_with("MESSAGE_"), name, d)
}

/// The same for `user`'s client alone, for something new that no other account should get
pub(crate) fn dispatch_to(user: &str, name: &str, d: &str) -> Result<(), String> {
    if crate::discord::ready_seq_of(user).is_none() {
        return Err("that account isn't connected".into());
    }
    send_to(Some(user), false, name, d)
}

fn send_to(user: Option<&str>, everyone: bool, name: &str, d: &str) -> Result<(), String> {
    if SEND.get().is_none() {
        return Err("this Phoenix can't take Evi's events".into());
    }
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') {
        return Err(format!("{name:?} isn't an event name"));
    }
    if serde_json::from_str::<serde_json::Value>(d).map_or(true, |v| !v.is_object()) {
        return Err("the event's data isn't a JSON object".into());
    }
    let arcs: Vec<usize> = {
        let g = CHANS.lock().map_err(|_| "busy")?;
        let live = g.iter().filter(|c| c.ready && !c.dead);
        if everyone {
            live.map(|c| c.arc).collect()
        } else {
            let pick = match user.and_then(crate::discord::ready_seq_of) {
                Some(s) => live.filter(|c| c.seq == s).max_by_key(|c| c.last),
                None => live.max_by_key(|c| c.last),
            };
            pick.map(|c| c.arc).into_iter().collect()
        }
    };
    if arcs.is_empty() {
        return Err("Phoenix isn't connected yet".into());
    }
    let mut sent = 0;
    let mut last = Ok(());
    for arc in arcs {
        match send_one(arc, user, name, d) {
            Ok(()) => sent += 1,
            Err(e) => last = Err(e),
        }
    }
    if sent > 0 {
        Ok(())
    } else {
        last
    }
}

fn send_one(arc: usize, user: Option<&str>, name: &str, d: &str) -> Result<(), String> {
    unsafe {
        let n = phoenix_string(name).ok_or("no memory for the event")?;
        let p = phoenix_string(d).ok_or("no memory for the event")?;
        let mut ev = [0u8; EVENT];
        let w = |ev: &mut [u8; EVENT], o: usize, v: usize| std::ptr::write_unaligned(ev.as_mut_ptr().add(o) as *mut usize, v);
        w(&mut ev, 0x00, DISPATCH as usize);
        w(&mut ev, 0x08, 0); // seq: None
        w(&mut ev, 0x10, 0);
        w(&mut ev, 0x18, n[0]);
        w(&mut ev, 0x20, n[1]);
        w(&mut ev, 0x28, n[2]);
        w(&mut ev, 0x30, 0); // metrics
        w(&mut ev, 0x38, 0); // payload: owned Box<str>
        w(&mut ev, 0x40, p[1]);
        w(&mut ev, 0x48, p[2]);
        if crate::frame::probe() {
            let idx = CHANS.lock().ok().and_then(|g| g.iter().position(|c| c.arc == arc)).map_or(0, |i| i + 1);
            log(&format!("inject: probe: Evi sends {name} on channel {idx} (for {:?}, READY {:?})", user.map(|u| &u[u.len().saturating_sub(4)..]), user.and_then(crate::discord::ready_seq_of)));
        }
        let mut out = [0u8; EVENT];
        let holder = arc;
        original(out.as_mut_ptr(), &holder, ev.as_ptr());
        if rd::<u64>(out.as_ptr(), 0) != u64::MAX {
            // The client is gone: the event came back (its strings are left; a few bytes)
            if let Ok(mut g) = CHANS.lock() {
                if let Some(c) = g.iter_mut().find(|c| c.arc == arc) {
                    c.dead = true;
                }
            }
            return Err("that Phoenix client is gone".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
