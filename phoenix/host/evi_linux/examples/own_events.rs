//! Evi with an event channel of its own, made as Phoenix's are, that Phoenix's own code sends through:
//! shows in the running client, signed out, that Evi learns a channel from Phoenix's send, that its own
//! events come out of it laid out as Discord's, and that Phoenix can free them. Not for users.
//!
//!   run.sh NAME 30 libown_events.so
//!
//! Only for the Phoenix below: the places are written down, not looked for.
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use evi_core::{inject, log, phoenix::gateway::string_clone, scan::Image};

/// 2.0.102204, x64
const PHOENIX: u64 = 0x6741_c172_059e_14e0;
/// The send, and the one pointer Phoenix calls it through
const SEND: usize = 0x18c6_5840;
const SEND_SLOT: usize = 0x1b80_e238;
/// What frees an event nobody wants (the gateway calls it when a send gives one back)
const DROP: usize = 0x176c_0ca0;

const EVENT: usize = 0x78 / 8;
type Event = [u64; EVENT];
type Send = unsafe extern "C" fn(*mut Event, *const usize, *const Event) -> *mut Event;
type Free = unsafe extern "C" fn(*mut Event);
type Clone = unsafe extern "C" fn(*mut [usize; 3], *const [usize; 3]) -> *mut [usize; 3];

/// tokio's list of values: 32 in a block, then which is its first, the next block, which are filled
#[repr(C)]
struct Block {
    events: [Event; 32],
    first: usize,
    next: *const Block,
    filled: u64,
    rest: u64,
}

unsafe fn text(at: u64, len: u64) -> String {
    String::from_utf8_lossy(std::slice::from_raw_parts(at as *const u8, len as usize)).into_owned()
}

unsafe fn run() -> Result<String, String> {
    let img = Image::current()?;
    if img.id != PHOENIX {
        return Err(format!("not made for build {:016x}", img.id));
    }
    let slot = (img.base + SEND_SLOT) as *const usize;
    let since = Instant::now();
    while slot.read_volatile() == img.base + SEND {
        if since.elapsed() > Duration::from_secs(20) {
            return Err("Evi's hook didn't go in".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let send: Send = std::mem::transmute(slot.read_volatile());
    let free: Free = std::mem::transmute(img.base + DROP);
    let clone: Clone = std::mem::transmute(string_clone(&img)?);

    // The channel: its users, the last block and how many were sent (+0x80), who waits (+0x100, nobody),
    // twice how many are in it (+0x1c0; odd: closed)
    let block: &'static Block = Box::leak(Box::new(std::mem::zeroed()));
    let channel: &'static mut [usize; 0x400 / 8] = Box::leak(Box::new([0; 0x400 / 8]));
    (channel[0], channel[1], channel[0x80 / 8]) = (1, 1, block as *const Block as usize);
    let channel = channel.as_mut_ptr();
    let string = |s: &str| {
        let mut out = [0; 3];
        clone(&mut out, &[s.len(), s.as_ptr() as usize, s.len()]);
        out.map(|w| w as u64)
    };

    // Discord's: READY, the first of the connection
    let (name, d) = (string("READY"), string("{}"));
    let ready = [7, 1, 1, name[0], name[1], name[2], 0, 0, d[1], d[2], 0, 0, 0, 0, 0];
    let mut out = [0; EVENT];
    if inject::dispatch(None, "MESSAGE_DELETE", "{}").is_ok() {
        return Err("Evi sent an event before there was a client".into());
    }
    send(&mut out, &(channel as usize), &ready);
    if out[0] != u64::MAX || !inject::ready() || channel.read_volatile() != 2 {
        return Err(format!("READY: {:x}, ready {}, {} users", out[0], inject::ready(), channel.read_volatile()));
    }

    const N: usize = 5000;
    let json = |i: usize| format!(r#"{{"id":"{i}","channel_id":"86","text":"{}"}}"#, "x".repeat(i % 700));
    for i in 1..=N {
        inject::dispatch(None, if i % 2 == 0 { "MESSAGE_UPDATE" } else { "MESSAGE_DELETE" }, &json(i))?;
    }
    if channel.add(0x1c0 / 8).read_volatile() != 2 * (N + 1) || channel.add(0x88 / 8).read_volatile() != N + 1 {
        return Err("the channel counted something else".into());
    }
    // As the client takes them out
    let mut at: *const Block = block;
    for i in 0..=N {
        if i % 32 == 0 && i > 0 {
            at = std::ptr::read_volatile(&(*at).next);
        }
        if at.is_null() || (*at).first != i / 32 * 32 || std::ptr::read_volatile(&(*at).filled) >> (i % 32) & 1 == 0 {
            return Err(format!("event {i} isn't in the channel"));
        }
        let mut ev = (*at).events[i % 32];
        if i == 0 {
            if ev != ready {
                return Err("READY came out changed".into());
            }
        } else {
            let name = if i % 2 == 0 { "MESSAGE_UPDATE" } else { "MESSAGE_DELETE" };
            if (ev[0], ev[1], ev[7] as u8) != (7, 0, 0) || text(ev[4], ev[5]) != name || text(ev[8], ev[9]) != json(i) {
                return Err(format!("event {i} came out changed: {ev:x?}"));
            }
        }
        free(&mut ev);
    }

    // A client that's gone
    channel.add(0x1c0 / 8).write_volatile(1);
    let gone = inject::dispatch(None, "MESSAGE_DELETE", "{}");
    if gone != Err("that Phoenix client is gone".into()) || inject::ready() {
        return Err(format!("a closed channel: {gone:?}"));
    }
    Ok(format!("{N} events went through Phoenix's send as they should, and Phoenix freed them"))
}

extern "C" fn entry() {
    if !evi_core::in_phoenix() {
        return;
    }
    evi_core::start();
    std::thread::spawn(|| log(&format!("own_events: {}", unsafe { run() }.unwrap_or_else(|e| e))));
}

#[used]
#[link_section = ".init_array"]
static ENTRY: extern "C" fn() = entry;
