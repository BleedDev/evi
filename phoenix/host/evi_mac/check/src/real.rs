//! The Mac's Phoenix laid out in memory on an arm64 Linux (or qemu), with Evi's own hooks in it, and
//! Phoenix's own code called through them: its message unpacker, its String::clone, its typing request and
//! its event channel. What Phoenix takes from macOS is only what these need: memory and copying it.
//!
//! Not shown by this: that macOS lets a page of code be replaced, and everything an account needs.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::image::Image;
use crate::phoenix::gateway::{clone_with, string_clone, unpacker, CloneFn};
use crate::{gateway, inject, phoenix, typing};

/// Written down, not looked for: Evi itself doesn't need it, so this part is only tried on that build
const BUILD: u64 = 0x51a3_c02c_3b24_375a;
/// What frees an event (it frees one's name and content)
const DROP: usize = 0xbfc_5680;
/// Phoenix's way around for calls from too far away: `b` to the typing request
const TYPING_FROM_AFAR: usize = 0x7c1_b1c8;

type Unpack = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> Unpacked;
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Unpacked {
    tag: usize,
    text: [usize; 3],
}

const EVENT: usize = 0x78 / 8;
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
struct Event([u64; EVENT]);
type Send = unsafe extern "C" fn(*const usize, *const Event) -> Event;

/// tokio's list of values: 32 in a block, then which is its first, the next block, which are filled
#[repr(C)]
struct Block {
    events: [Event; 32],
    first: usize,
    next: *const Block,
    filled: u64,
    rest: u64,
}

/// Memory Phoenix has now
static HELD: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn malloc(n: usize) -> *mut c_void {
    HELD.fetch_add(1, Ordering::Relaxed);
    libc::malloc(n)
}

unsafe extern "C" fn free(at: *mut c_void) {
    if !at.is_null() {
        HELD.fetch_sub(1, Ordering::Relaxed);
    }
    libc::free(at)
}

/// The rest of what Phoenix takes from macOS, by the order it's asked for in
static MISSING: Mutex<Vec<String>> = Mutex::new(Vec::new());

unsafe extern "C" fn missing(i: usize) -> ! {
    eprintln!("Phoenix called {}, which isn't here", MISSING.lock().unwrap()[i]);
    std::process::abort()
}

/// A function that says it isn't here. (For data it's an address all the same, which nothing here reads)
fn stand_in(name: &str) -> usize {
    const MOST: usize = 4096;
    const ROOM: usize = 32;
    static CODE: OnceLock<usize> = OnceLock::new();
    let mut all = MISSING.lock().unwrap();
    let code = *CODE.get_or_init(|| unsafe {
        let (n, all) = (MOST * ROOM, libc::PROT_READ | libc::PROT_WRITE);
        let at = libc::mmap(std::ptr::null_mut(), n, all, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0) as usize;
        let to = missing as *const () as usize;
        for i in 0..MOST {
            // mov w0, i; ldr x16, the address after this; br x16; nop
            let code = [0x5280_0000 | (i as u32) << 5, 0x5800_0070, 0xd61f_0200, 0xd503_201f, to as u32, (to >> 32) as u32, 0, 0];
            ((at + ROOM * i) as *mut [u32; ROOM / 4]).write(code);
        }
        assert_eq!(libc::mprotect(at as *mut _, n, libc::PROT_READ | libc::PROT_EXEC), 0);
        at
    });
    all.push(name.to_string());
    assert!(all.len() <= MOST);
    code + ROOM * (all.len() - 1)
}

// What a variable each thread has its own of is asked for with: x0 says which, and is where it is. Whoever
// calls it expects all other registers to stay
std::arch::global_asm!(
    "thread_variable:", "sub sp, sp, #544",
    "stp x1, x2, [sp, #0]; stp x3, x4, [sp, #16]; stp x5, x6, [sp, #32]; stp x7, x8, [sp, #48]",
    "stp x9, x10, [sp, #64]; stp x11, x12, [sp, #80]; stp x13, x14, [sp, #96]; stp x15, x16, [sp, #112]",
    "stp x17, x18, [sp, #128]; stp x29, x30, [sp, #144]; stp q0, q1, [sp, #160]; stp q2, q3, [sp, #192]",
    "stp q4, q5, [sp, #224]; stp q6, q7, [sp, #256]; stp q16, q17, [sp, #288]; stp q18, q19, [sp, #320]",
    "stp q20, q21, [sp, #352]; stp q22, q23, [sp, #384]; stp q24, q25, [sp, #416]; stp q26, q27, [sp, #448]",
    "stp q28, q29, [sp, #480]; stp q30, q31, [sp, #512]",
    "bl {find}",
    "ldp x1, x2, [sp, #0]; ldp x3, x4, [sp, #16]; ldp x5, x6, [sp, #32]; ldp x7, x8, [sp, #48]",
    "ldp x9, x10, [sp, #64]; ldp x11, x12, [sp, #80]; ldp x13, x14, [sp, #96]; ldp x15, x16, [sp, #112]",
    "ldp x17, x18, [sp, #128]; ldp x29, x30, [sp, #144]; ldp q0, q1, [sp, #160]; ldp q2, q3, [sp, #192]",
    "ldp q4, q5, [sp, #224]; ldp q6, q7, [sp, #256]; ldp q16, q17, [sp, #288]; ldp q18, q19, [sp, #320]",
    "ldp q20, q21, [sp, #352]; ldp q22, q23, [sp, #384]; ldp q24, q25, [sp, #416]; ldp q26, q27, [sp, #448]",
    "ldp q28, q29, [sp, #480]; ldp q30, q31, [sp, #512]",
    "add sp, sp, #544; ret",
    find = sym thread_variable_of
);
extern "C" {
    fn thread_variable();
}

/// Where those variables' first values are, how many bytes in all, and how many aren't zeros
static VARIABLES: OnceLock<(usize, usize, usize)> = OnceLock::new();

/// `(thunk, key, which byte)`
unsafe extern "C" fn thread_variable_of(which: *const [usize; 3]) -> usize {
    thread_local!(static OWN: usize = {
        let &(from, n, given) = VARIABLES.get().unwrap();
        let own = Box::leak(vec![0u128; n.div_ceil(16)].into_boxed_slice()).as_mut_ptr();
        unsafe { std::ptr::copy_nonoverlapping(from as *const u8, own.cast(), given) };
        own as usize
    });
    OWN.with(|own| own + (*which)[2])
}

/// The program's `__thread_data` and `__thread_bss`, from its load commands
unsafe fn thread_variables(img: &Image) -> (usize, usize, usize) {
    let word = |at: usize| (at as *const u32).read_unaligned() as usize;
    let long = |at: usize| (at as *const usize).read_unaligned();
    let (mut from, mut end, mut given) = (usize::MAX, 0, 0);
    let mut at = img.base + 32;
    for _ in 0..word(img.base + 16) {
        // (LC_SEGMENT_64, its sections)
        for s in (0..if word(at) == 0x19 { word(at + 64) } else { 0 }).map(|i| at + 72 + 80 * i) {
            let (start, n) = (long(s + 32) - (1 << 32) + img.base, long(s + 40));
            // S_THREAD_LOCAL_REGULAR, S_THREAD_LOCAL_ZEROFILL
            if let kind @ (0x11 | 0x12) = word(s + 64) & 0xff {
                (from, end) = (from.min(start), end.max(start + n));
                given = if kind == 0x11 { start + n - from } else { given };
            }
        }
        at += word(at + 4);
    }
    (from, end - from, given)
}

/// A thread's variable that wants to be cleaned up when it ends: left as it is
extern "C" fn no_cleaning() {}

fn macos(name: &str) -> usize {
    match name {
        "_malloc" => malloc as *const () as usize,
        "_free" => free as *const () as usize,
        "_realloc" => libc::realloc as *const () as usize,
        "_memcpy" => libc::memcpy as *const () as usize,
        "_memmove" => libc::memmove as *const () as usize,
        "__tlv_bootstrap" => thread_variable as *const () as usize,
        "__tlv_atexit" => no_cleaning as *const () as usize,
        _ => stand_in(name),
    }
}

unsafe fn text(at: u64, len: u64) -> String {
    String::from_utf8_lossy(std::slice::from_raw_parts(at as *const u8, len as usize)).into_owned()
}

pub fn run(path: &Path) {
    unsafe {
        let img = Image::map_with(path, macos).expect("map image");
        assert_eq!(img.id, BUILD, "only made for 2.0.102170");
        VARIABLES.set(thread_variables(&img)).unwrap();
        // Its code can be run from here on, and not written to: with the calls out of it, which follow it
        let n = (img.text.0 + img.text.1 + 0x8000).next_multiple_of(0x4000) - img.base;
        assert_eq!(libc::mprotect(img.base as *mut _, n, libc::PROT_READ | libc::PROT_EXEC), 0);
        let unpack = std::mem::transmute::<usize, Unpack>(unpacker(&img).unwrap());
        unpacks(&img, unpack);
        types(&img);
        sends(&img);
        clones(&img);
        // Everything still works with many threads in it at once
        std::thread::scope(|s| (0..4).for_each(|_| drop(s.spawn(|| (0..2000).for_each(|i| unpack_one(unpack, i))))));
        println!("  ok      from four threads at once");
    }
}

/// A frame through Phoenix's unpacker, set to a connection that isn't compressed
unsafe fn unpack_frame(unpack: Unpack, frame: &str) -> (Unpacked, String) {
    let mut connection = [0usize, 1, 0, 1 << 63, 0, 0, 0, 0];
    let r = unpack(connection.as_mut_ptr().cast(), frame.as_ptr(), frame.len());
    assert_eq!((r.tag, connection), (0, [0, 1, 0, 1 << 63, 0, 0, 0, 0]));
    (r, text(r.text[1] as u64, r.text[2] as u64))
}

unsafe fn unpack_one(unpack: Unpack, i: usize) {
    let frame = format!(r#"{{"t":"{}","d":"{}"}}"#, if i % 2 == 0 { "LEAVE" } else { "CHANGE" }, "x".repeat(i % 300));
    let (_, said) = unpack_frame(unpack, &frame);
    assert_eq!(said, if i % 2 == 0 { frame } else { crate::plugins::changed(&frame) });
}

unsafe fn unpacks(img: &Image, unpack: Unpack) {
    let before = HELD.load(Ordering::Relaxed);
    let frame = r#"{"t":"CHANGE","d":1}"#;
    assert_eq!(unpack_frame(unpack, frame).1, frame);
    gateway::install(img).unwrap();
    // A plugin's longer message is in memory of Phoenix's own, made by its String::clone
    let (r, said) = unpack_frame(unpack, frame);
    assert_eq!((said, r.text[0]), (crate::plugins::changed(frame), r.text[2]));
    assert_eq!(HELD.load(Ordering::Relaxed), before + 3);
    assert_eq!(crate::plugins::SEEN.load(Ordering::Relaxed), 1);
    (0..600).for_each(|i| unpack_one(unpack, i));
    println!("  ok      gateway messages: read and replaced in Phoenix's own unpacker");
}

/// Evi only calls this one; that a hook in it works as well. (Last: it isn't found any more then)
unsafe fn clones(img: &Image) {
    static KEPT: OnceLock<CloneFn> = OnceLock::new();
    static CLONES: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn counts(from: *const [usize; 3]) -> phoenix::gateway::Fields {
        CLONES.fetch_add(1, Ordering::Relaxed);
        KEPT.get().unwrap()(from)
    }
    let clone = string_clone(img).unwrap();
    crate::hook::install(&KEPT, img, clone, counts as CloneFn).unwrap();
    for s in ["", "a", "Zoë", &"long ".repeat(9000)] {
        let [cap, at, len] = clone_with(std::mem::transmute::<usize, CloneFn>(clone), &[s.len(), s.as_ptr() as usize, s.len()]);
        assert_eq!((cap, text(at as u64, len as u64).as_str()), (s.len(), s));
        assert!(s.is_empty() || at != s.as_ptr() as usize);
    }
    assert_eq!(CLONES.load(Ordering::Relaxed), 4);
    println!("  ok      String::clone, called and hooked");
}

unsafe fn types(img: &Image) {
    typing::install(img).unwrap();
    // While it's hidden Phoenix's request isn't run: with these arguments it would crash
    crate::plugins::HIDES.store(true, Ordering::Relaxed);
    for at in [phoenix::typing::find(img).unwrap(), img.base + TYPING_FROM_AFAR] {
        let request: unsafe extern "C" fn(usize, usize, usize, usize, usize, usize) = std::mem::transmute(at);
        request(0, 1, 7001, 8, 5, 1);
    }
    println!("  ok      typing request: kept from running, however it's called");
}

/// As evi_linux's own_events.rs: an event channel made up here, that Phoenix's own code sends through
unsafe fn sends(img: &Image) {
    const N: usize = 5000;
    inject::install(img).unwrap();
    let send: Send = std::mem::transmute(phoenix::event_send::find(img).unwrap());
    let free: unsafe extern "C" fn(*mut Event) = std::mem::transmute(img.base + DROP);
    let clone: CloneFn = std::mem::transmute(string_clone(img).unwrap());
    // Its users, the last block and how many were sent (+0x80), who waits (+0x100, nobody), twice how many
    // are in it (+0x1c8; odd: closed)
    let block: &'static Block = Box::leak(Box::new(std::mem::zeroed()));
    let channel: &'static mut [usize; 0x80] = Box::leak(Box::new([0; 0x80]));
    (channel[0], channel[1], channel[0x80 / 8]) = (1, 1, block as *const Block as usize);
    let channel = channel.as_mut_ptr();
    let string = |s: &str| clone_with(clone, &[s.len(), s.as_ptr() as usize, s.len()]).map(|w| w as u64);

    let before = HELD.load(Ordering::Relaxed);
    let (name, d) = (string("READY"), string("{}"));
    let ready = Event([7, 1, 1, name[0], name[1], name[2], 0, 0, d[1], d[2], 0, 0, 0, 0, 0]);
    assert!(inject::dispatch(None, "MESSAGE_DELETE", "{}").is_err());
    assert_eq!(send(&(channel as usize), &ready).0[0], u64::MAX);
    assert!(inject::ready());
    assert_eq!(channel.read_volatile(), 2);
    let json = |i: usize| format!(r#"{{"id":"{i}","channel_id":"86","text":"{}"}}"#, "x".repeat(i % 700));
    let name = |i: usize| if i % 2 == 0 { "MESSAGE_UPDATE" } else { "MESSAGE_DELETE" };
    for i in 1..=N {
        inject::dispatch(None, name(i), &json(i)).unwrap();
    }
    assert_eq!((channel.add(0x1c8 / 8).read_volatile(), channel.add(0x88 / 8).read_volatile()), (2 * (N + 1), N + 1));
    // As the client takes them out
    let mut at: *const Block = block;
    let mut blocks = 0;
    for i in 0..=N {
        if i % 32 == 0 && i > 0 {
            at = std::ptr::read_volatile(&(*at).next);
            blocks += 1;
        }
        assert!(!at.is_null() && (*at).first == i / 32 * 32 && std::ptr::read_volatile(&(*at).filled) >> (i % 32) & 1 == 1, "event {i}");
        let mut ev = (*at).events[i % 32];
        if i == 0 {
            assert_eq!(ev, ready);
        } else {
            let e = ev.0;
            assert_eq!((e[0], e[1], e[7] as u8, text(e[4], e[5]).as_str(), text(e[8], e[9])), (7, 0, 0, name(i), json(i)));
        }
        free(&mut ev);
    }
    // Phoenix freed every name and content; the blocks are the client's to free
    let held = HELD.load(Ordering::Relaxed) - before;
    assert!((blocks..=blocks + 1).contains(&held), "{held} left of {blocks}");
    channel.add(0x1c8 / 8).write_volatile(1);
    assert_eq!(inject::dispatch(None, "MESSAGE_DELETE", "{}"), Err("that Phoenix client is gone".into()));
    println!("  ok      {N} events of Evi's through Phoenix's own channel, and freed by Phoenix");
}
