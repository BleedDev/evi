//! Evi with a stand-in for Discord: once Evi's hooks are in, gateway messages, compressed as Discord
//! compresses them, go through Phoenix's own unpacker as its gateway session calls it, on a thread of
//! this library's. Shows in the running client, signed out, that Evi's hook gets them, that plugins do
//! and that what they changed comes back in memory Phoenix takes. Not for users.
//!
//! EVI_FRAMES: a folder with sent.txt (a message a line; evi_core's gateway/tests.rs writes one, and
//! got.txt, what it should come to). Gets got-<way>.txt.
//!   PLUGINS=~/evi-linux/out/phoenix-plugins EXTRA="EVI_FRAMES=FOLDER" run.sh frames 60 libgateway_frames.so
//!
//! EVI_MENUS=1: then menus and rows are made too (stand_ins/menus.rs).
//!
//! EVI_ODD=SECONDS: instead, messages with something wrong (stand_ins/odd.rs) for so long, on two
//! connections. EVI_READ=1: Phoenix's readers of loaded messages, a profile and badges get odd answers
//! too; EVI_TOGGLE=1: plugins go off and on meanwhile; EVI_MENUS=1: menus are made over and over.
//!
//! Only for the Phoenix below: the places and the unpacker's state are written down, not looked for.
#![cfg(target_os = "linux")]

use std::ffi::c_void;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use evi_core::{log, scan::Image};
use zstd::stream::raw::{InBuffer, Operation, OutBuffer};

#[path = "stand_ins/menus.rs"]
mod menus;
#[path = "stand_ins/odd.rs"]
mod odd;

/// 2.0.102204, x64
const PHOENIX: u64 = 0x6741_c172_059e_14e0;
/// The pointers Phoenix calls these through: the unpacker, what takes a message's buffer back once
/// it's read, zlib's start, the typing request
const UNPACK: usize = 0x1b83_b510;
const GIVE_BACK: usize = 0x1b83_b520;
const NEW_ZLIB: usize = 0x1b75_f338;
const TYPING: usize = 0x1b64_53a8;
/// The unpacker itself: what its pointer holds without Evi
const UNPACKER: usize = 0x18c6_36c0;

type Unpack = unsafe extern "C" fn(*mut [usize; 4], *mut c_void, *const u8, usize) -> *mut [usize; 4];
type GiveBack = unsafe extern "C" fn(*mut c_void, *mut [usize; 3]);
type NewZlib = unsafe extern "C" fn(*mut [usize; 3], usize);
type NoteTyping = unsafe extern "C" fn(usize, usize, u64, *const u8, usize, usize);

/// What's at a pointer of Phoenix's now
unsafe fn through<F: Copy>(img: &Image, slot: usize) -> F {
    std::mem::transmute_copy(&std::ptr::read_volatile((img.base + slot) as *const usize))
}

/// The unpacker's `self`, as the code that starts a connection (0x18c6f930) makes it: the buffer it keeps
/// (empty), then how messages are compressed
unsafe fn state(img: &Image, way: &str) -> Box<[u64; 9]> {
    let mut s = Box::new([0, 1, 0, 0, 0, 0, 0, 0, 0]);
    if way == "zlib" {
        // What's waiting (an empty Vec), then zlib's own three words
        let mut z = [0; 3];
        through::<NewZlib>(img, NEW_ZLIB)(&mut z, 1);
        (s[3], s[4], s[5]) = (0, 1, 0);
        for (i, w) in z.into_iter().enumerate() {
            s[6 + i] = w as u64;
        }
    } else {
        let z = Box::leak(Box::new([0u64; 0x378 / 8]));
        for (at, v) in [(0x70, 1), (0x88, 1), (0x98, u64::MAX), (0x360, 0x100_0000)] {
            z[at / 8] = v;
        }
        (s[3], s[4]) = (0x8000_0000_0000_0002, z.as_ptr() as u64);
    }
    s
}

enum Discord {
    Zlib(flate2::Compress),
    Zstd(zstd::stream::raw::Encoder<'static>),
}

impl Discord {
    fn send(&mut self, message: &[u8]) -> Vec<u8> {
        let mut wire = vec![0; message.len() * 2 + 1024];
        let n = match self {
            Discord::Zlib(z) => {
                let before = z.total_out();
                z.compress(message, &mut wire, flate2::FlushCompress::Sync).unwrap();
                (z.total_out() - before) as usize
            }
            Discord::Zstd(z) => {
                let mut out = OutBuffer::around(&mut wire[..]);
                z.run(&mut InBuffer::around(message), &mut out).unwrap();
                z.flush(&mut out).unwrap();
                out.pos()
            }
        };
        wire.truncate(n);
        wire
    }
}

unsafe fn connection(img: &Image, dir: &Path, way: &str) -> Result<String, String> {
    let sent = std::fs::read_to_string(dir.join("sent.txt")).map_err(|e| e.to_string())?;
    let mut got = std::fs::File::create(dir.join(format!("got-{way}.txt"))).map_err(|e| e.to_string())?;
    let mut discord = match way {
        "zlib" => Discord::Zlib(flate2::Compress::new(flate2::Compression::default(), true)),
        _ => Discord::Zstd(zstd::stream::raw::Encoder::new(3).map_err(|e| e.to_string())?),
    };
    let mut state = state(img, way);
    let this = state.as_mut_ptr() as *mut c_void;
    let (mut messages, mut changed, mut longest) = (0, 0, Duration::ZERO);
    for line in sent.lines() {
        let frame = discord.send(line.as_bytes());
        let mut out = [usize::MAX; 4];
        let t = Instant::now();
        through::<Unpack>(img, UNPACK)(&mut out, this, frame.as_ptr(), frame.len());
        longest = longest.max(t.elapsed());
        let [0, cap, at, len] = out else { return Err(format!("message {messages}: Phoenix couldn't unpack it")) };
        if cap == usize::MAX {
            return Err(format!("message {messages}: Phoenix says it isn't whole"));
        }
        let v = std::slice::from_raw_parts(at as *const u8, len);
        messages += 1;
        changed += (v != line.as_bytes()) as u32;
        got.write_all(v).and_then(|_| got.write_all(b"\n")).map_err(|e| e.to_string())?;
        // Read: Phoenix keeps the buffer for the next message, or frees it
        through::<GiveBack>(img, GIVE_BACK)(this, &mut [cap, at, len]);
    }
    Ok(format!("{messages} messages, {changed} changed, the longest took {} us", longest.as_micros()))
}

/// Odd messages for `long`: Phoenix has to get each as it was sent, or a whole one a plugin made of it
unsafe fn odd_connection(img: &Image, sent: &str, way: &str, seed: u64, long: Duration) -> Result<String, String> {
    let mut discord = match way {
        "zlib" => Discord::Zlib(flate2::Compress::new(flate2::Compression::default(), true)),
        _ => Discord::Zstd(zstd::stream::raw::Encoder::new(3).map_err(|e| e.to_string())?),
    };
    let (mut state, mut odd) = (state(img, way), odd::Odd::new(sent, seed));
    let this = state.as_mut_ptr() as *mut c_void;
    let (since, mut said, mut messages, mut changed, mut longest) = (Instant::now(), 0, 0u64, 0u64, Duration::ZERO);
    while since.elapsed() < long {
        let message = odd.message();
        let frame = discord.send(&message);
        let mut out = [usize::MAX; 4];
        let t = Instant::now();
        through::<Unpack>(img, UNPACK)(&mut out, this, frame.as_ptr(), frame.len());
        longest = longest.max(t.elapsed());
        let short = |v: &[u8]| String::from_utf8_lossy(&v[..v.len().min(300)]).into_owned();
        let [0, cap, at, len] = out else { return Err(format!("message {messages}: Phoenix couldn't unpack it: {}", short(&message))) };
        if cap == usize::MAX {
            return Err(format!("message {messages}: Phoenix says it isn't whole: {}", short(&message)));
        }
        let v = std::slice::from_raw_parts(at as *const u8, len);
        messages += 1;
        if v != message {
            changed += 1;
            if serde_json::from_slice::<serde_json::Value>(v).is_err() {
                log(&format!("gateway_frames: BROKEN: {} became {}", short(&message), short(v)));
            }
        }
        through::<GiveBack>(img, GIVE_BACK)(this, &mut [cap, at, len]);
        if since.elapsed().as_secs() / 15 > said {
            said = since.elapsed().as_secs() / 15;
            log(&format!("gateway_frames: odd, {way}: {messages} messages, {changed} changed, longest {} us; {}", longest.as_micros(), odd::memory()));
        }
        // (busier than any account's, with time for what plugins do elsewhere)
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(format!("{messages} odd messages, {changed} changed, the longest took {} us", longest.as_micros()))
}

/// Phoenix's readers of loaded messages, a profile and a badge list (loaded_answers.rs), given odd ones.
/// What they make is left alone, so memory grows by that
unsafe fn odd_answers(img: &Image, sent: &str, long: Duration) {
    type Read = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> *mut c_void;
    let (since, mut odd, mut n) = (Instant::now(), odd::Odd::new(sent, 77), 0u64);
    while since.elapsed() < long {
        for (reader, about) in [(0x181a_fee0, "messages"), (0x18d0_30c9, "user"), (0x18d0_2fff, "badges")] {
            let mut d = odd.data(if about == "user" { "RELATIONSHIP_ADD" } else { "LOAD_MESSAGES_SUCCESS" });
            if let Some(list) = d.get_mut("messages").filter(|_| about == "messages") {
                d = list.take();
            }
            let json = d.to_string();
            let mut out = vec![0u8; 0x1000];
            std::mem::transmute::<usize, Read>(img.base + reader)(out.as_mut_ptr().cast(), json.as_ptr(), json.len());
            n += 1;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    log(&format!("gateway_frames: {n} odd answers read"));
}

unsafe fn odd_ones(img: &Image, sent: String, long: Duration) {
    let has = |name| std::env::var_os(name).is_some();
    log(&format!("gateway_frames: odd messages for {} s; {}", long.as_secs(), odd::memory()));
    std::thread::scope(|s| {
        for (way, seed) in [("zstd", 11), ("zlib", 12)] {
            let sent = &sent;
            s.spawn(move || log(&format!("gateway_frames: {way}: {}", odd_connection(img, sent, way, seed, long).unwrap_or_else(|e| format!("STOPPED: {e}")))));
        }
        if has("EVI_READ") {
            s.spawn(|| odd_answers(img, &sent, long));
        }
        if has("EVI_TOGGLE") {
            s.spawn(|| {
                let (since, mut n) = (Instant::now(), 0);
                while since.elapsed() < long {
                    for id in ["message-logger", "last-seen", "silent-typing"] {
                        evi_core::plugins::unload(id);
                        std::thread::sleep(Duration::from_millis(150));
                        evi_core::plugins::resync();
                        n += 1;
                    }
                }
                log(&format!("gateway_frames: plugins went off and on {n} times"));
            });
        }
        if has("EVI_MENUS") {
            s.spawn(|| {
                let since = Instant::now();
                while since.elapsed() < long {
                    menus::run(img);
                }
            });
        }
    });
    std::thread::sleep(Duration::from_secs(3));
    log(&format!("gateway_frames: odd messages are over; {}", odd::memory()));
}

unsafe fn run() -> Result<(), String> {
    let img = Image::current()?;
    if img.id != PHOENIX {
        return Err(format!("not made for build {:016x}", img.id));
    }
    let dir = std::env::var_os("EVI_FRAMES").ok_or("EVI_FRAMES isn't set")?;
    let since = Instant::now();
    while through::<usize>(&img, UNPACK) == img.base + UNPACKER {
        if since.elapsed() > Duration::from_secs(30) {
            return Err("Evi's gateway hook didn't go in".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // (and what's said right after it: which features there are)
    std::thread::sleep(Duration::from_secs(5));
    if let Some(long) = std::env::var("EVI_ODD").ok().and_then(|s| s.parse().ok()) {
        let sent = std::fs::read_to_string(Path::new(&dir).join("sent.txt")).map_err(|e| e.to_string())?;
        odd_ones(&img, sent, Duration::from_secs(long));
        return Ok(());
    }
    for way in ["zstd", "zlib"] {
        let r = connection(&img, Path::new(&dir), way);
        log(&format!("gateway_frames: {way}: {}", r.unwrap_or_else(|e| e)));
        if std::env::var_os("EVI_MENUS").is_some() {
            // (what plugins do with the messages is on threads of theirs)
            std::thread::sleep(Duration::from_secs(2));
            menus::run(&img);
            return Ok(());
        }
        // Another run of the same messages starts from nothing
        for id in ["message-logger", "last-seen"] {
            evi_core::plugins::unload(id);
        }
        evi_core::plugins::resync();
    }
    // With Silent Typing on, Phoenix's own never gets this (these arguments would end it)
    log("gateway_frames: a key in a message box");
    through::<NoteTyping>(&img, TYPING)(8, 1, 7001, b"draft".as_ptr(), 5, 0);
    log("gateway_frames: Phoenix's typing request wasn't made");
    Ok(())
}

extern "C" fn entry() {
    if !evi_core::in_phoenix() {
        return;
    }
    evi_core::start();
    std::thread::spawn(|| {
        if let Err(e) = unsafe { run() } {
            log(&format!("gateway_frames: {e}"));
        }
    });
}

#[used]
#[link_section = ".init_array"]
static ENTRY: extern "C" fn() = entry;
