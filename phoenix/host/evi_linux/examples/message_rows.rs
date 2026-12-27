//! Evi with a stand-in for message rows, which a signed out client never shows: Message Logger gets
//! made-up gateway messages, then Phoenix's own functions put rows together from inside the one that
//! builds a row, called from the places it calls them, with a context as Phoenix's. Shows in the running
//! client that Evi's hooks know the row, what they answer, that Phoenix's functions take it, and what
//! the elements they make then say. Not for users.
//!
//! EVI_FRAMES: a folder with sent.txt, as for gateway_frames. EVI_ODD=TIMES: then as often again, each
//! time with messages that have something wrong (stand_ins/odd.rs)
//!   PLUGINS=~/evi-linux/out/phoenix-plugins EXTRA="EVI_FRAMES=FOLDER" run.sh rows 40 libmessage_rows.so
//!
//! Only for the Phoenix below: the places are written down, not looked for.
#![cfg(target_os = "linux")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use evi_core::{log, plugins, scan::Image};

#[path = "stand_ins/odd.rs"]
mod odd;

/// 2.0.102204, x64
const PHOENIX: u64 = 0x6741_c172_059e_14e0;
/// Builds a message's row, and what it puts it on when it's jumped to
const ROW: usize = 0x1133_7ce2;
const FLASH: usize = 0x1133_76f0;
/// Calls: of the edited pair's clone and the marker in the row, of what puts the text into it, and of
/// div() in the flash
const CLONES: usize = 0x1133_9793;
const MARKS: usize = 0x1133_97b9;
const TEXTS: usize = 0x1126_cc3a;
const DIVS: usize = 0x1133_7726;
/// Gives back an element
const DROPS: usize = 0x1133_77b8;
/// Where they keep things
const MESSAGE_ID: usize = 0x1f8;
const EDITED: usize = 0x128;
const COLOURS: usize = 0x268;

static BASE: AtomicUsize = AtomicUsize::new(0);

/// What a `call [pointer]` of Phoenix's leads to now
unsafe fn at_call<F: Copy>(place: usize) -> F {
    let at = BASE.load(Ordering::Relaxed) + place;
    let slot = (at + 6).wrapping_add_signed(((at + 2) as *const i32).read_unaligned() as isize);
    std::mem::transmute_copy(&std::ptr::read_volatile(slot as *const usize))
}

type Row = unsafe extern "C" fn(*const u8, *const u8, usize, usize, usize, usize, *const usize, usize) -> usize;
type Flash = unsafe extern "C" fn(usize, *const [u64; 2], usize, u32, f32) -> usize;
type Clone = unsafe extern "C" fn(*mut [usize; 6], *const [usize; 6]) -> usize;
type Marker = unsafe extern "C" fn(*mut usize, *mut usize, *const u8) -> usize;
type Text = unsafe extern "C" fn(usize, *const [usize; 11]) -> usize;

/// What `find` says of the memory an element is made of, its own first, then what that points to and so
/// on: (how far away it was, what it said). Some of it is memory others had before, so what's looked for
/// has to be new each time, and this thread's own stack and the stand-in's context aren't read
fn seek<T>(from: usize, find: impl Fn(&[u8]) -> Option<T>) -> Option<(usize, T)> {
    let mut seen = std::collections::HashSet::from([from]);
    let here = &raw const seen as usize;
    let context = CONTEXT.load(Ordering::Relaxed);
    let mut layer = vec![from];
    for away in 0..6 {
        let mut next = Vec::new();
        for at in layer {
            // (what can be read is asked of the kernel, a piece at a time)
            let mut b = vec![0u8; 0x600];
            let mut n = 0;
            while n < b.len() {
                let (to, at) = (libc::iovec { iov_base: b[n..].as_mut_ptr().cast(), iov_len: 0x100 }, libc::iovec { iov_base: (at + n) as *mut _, iov_len: 0x100 });
                if unsafe { libc::process_vm_readv(libc::getpid(), &to, 1, &at, 1, 0) } != 0x100 {
                    break;
                }
                n += 0x100;
            }
            if let Some(f) = find(&b[..n]) {
                return Some((away, f));
            }
            let points = b[..n].chunks_exact(8).map(|p| usize::from_le_bytes(p.try_into().unwrap()));
            next.extend(points.filter(|&p| p > 0x10000 && p % 8 == 0 && p < 0x7fff_ffff_f000 && p.abs_diff(here) > 4 << 20 && !(context.wrapping_sub(0x600)..context + 0x2000).contains(&p) && seen.insert(p)));
        }
        next.truncate(50_000);
        layer = next;
    }
    None
}

/// `what`, looked for turned over, so that no copy of the stand-in's own is what's found
fn holds(from: usize, what: impl Iterator<Item = u8>) -> String {
    let what: Vec<u8> = what.map(|b| !b).collect();
    match seek(from, |b| b.windows(what.len()).any(|w| w.iter().zip(&what).all(|(a, b)| *a == !b)).then_some(())) {
        Some((away, _)) => format!("yes ({away} away)"),
        None => "no".into(),
    }
}

/// A short text as an element has it: its length, then the text
fn says(from: usize, text: &str) -> String {
    holds(from, std::iter::once(text.len() as u8).chain(text.bytes()))
}

/// The nearest colour as see-through as this
fn colour_with(from: usize, alpha: u8) -> String {
    let alpha = alpha as f32 / 255.0;
    let near = seek(from, |b| {
        let floats: Vec<f32> = b.chunks_exact(4).map(|f| f32::from_le_bytes(f.try_into().unwrap())).collect();
        floats.windows(4).find(|w| w[3] == alpha && w[..3].iter().all(|v| (0.001..=1.0).contains(v))).map(|w| [w[0], w[1], w[2]])
    });
    near.map_or("no".into(), |(away, c)| format!("{c:?} ({away} away)"))
}

fn hsla(c: u32) -> [u8; 16] {
    let [r, g, b, a] = c.to_be_bytes().map(|v| v as f32 / 255.0);
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((hi + lo) / 2.0, hi - lo);
    let h = if d == 0.0 { 0.0 } else if hi == r { ((g - b) / d).rem_euclid(6.0) } else if hi == g { 2.0 + (b - r) / d } else { 4.0 + (r - g) / d };
    let s = if d == 0.0 { 0.0 } else { d / (1.0 - (2.0 * l - 1.0).abs()) };
    let mut out = [0; 16];
    for (o, v) in out.chunks_exact_mut(4).zip([h / 6.0, s, l, a]) {
        o.copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// Each colour of the stand-in's theme says which it is, and for which row
fn colour(token: usize) -> u32 {
    let turn = TURN.load(Ordering::Relaxed) as u32;
    (0x10 + turn * 8) << 24 | (token as u32) << 12 | 0xff
}
static TURN: AtomicUsize = AtomicUsize::new(0);

/// A message no plugin marks, edited and jumped to: all of it is Phoenix's own
const LAST: u64 = 999;

static CONTEXT: AtomicUsize = AtomicUsize::new(0);
static ID: AtomicUsize = AtomicUsize::new(0);

/// What the row's own way of drawing does to a message's text
extern "C" fn same(element: usize, _: usize, _: f32) -> usize {
    element
}

/// The first thing the row calls: here, what it would do with the message
unsafe extern "C" fn inside(out: *mut u8, message: *const u8, _view: *const u8) -> usize {
    let (id, context) = (ID.load(Ordering::Relaxed) as u64, CONTEXT.load(Ordering::Relaxed) as *const u8);
    // The clone of the times it was edited: never, but for the last one
    let mut pair = [usize::MAX; 6];
    let edited = ["The whole time", "Edited then"].map(|s| [s.len(), s.as_ptr() as usize, s.len()]).concat();
    at_call::<Clone>(CLONES)(&mut pair, if id == LAST { edited.as_ptr().cast() } else { std::ptr::null() });
    let mut say = format!("message_rows: {id}:");
    let now = |token: &AtomicUsize| hsla(colour(token.load(Ordering::Relaxed)));
    if pair[0] == usize::MAX {
        say += " no marker";
    } else {
        let text = |p: &[usize]| String::from_utf8_lossy(std::slice::from_raw_parts(p[1] as *const u8, p[2])).into_owned();
        say += &format!(" a marker ({:?}, {:?})", text(&pair[..3]), text(&pair[3..]));
        let shown = plugins::labels().into_iter().find(|l| l.0 == id).map(|l| l.1).unwrap_or_default();
        let [tip, spoken] = pair.as_chunks_mut::<3>().0 else { return 0 };
        let made = at_call::<Marker>(MARKS)(tip.as_mut_ptr(), spoken.as_mut_ptr(), context);
        say += &format!(", says {shown:?}: {}, Phoenix's own: {}, red: {}, grey: {}", if shown.is_empty() { "nothing to say".into() } else { says(made, &shown) }, says(made, &format!("(edit {id})")), holds(made, now(&RED).into_iter()), holds(made, now(&GREY).into_iter()));
        at_call::<unsafe extern "C" fn(*const usize)>(DROPS)(&made);
    }
    // The text: a message without any, so that Phoenix's own drawing of it has nothing to go by
    let (yes, nothing, size, palette, doc, room) = (1usize, 0usize, 16f32, [0x2222_22ffu32; 32], [0usize, 8, 0, 0, 0, 0, 0, 0], [0u64; 0x100]);
    let mut calls = [0usize; 16];
    calls[0x68 / 8] = same as *const () as usize;
    let at = |p: *const u8| p as usize;
    let doc_at = doc.as_ptr() as usize;
    let takes = [at((&raw const yes).cast()), message as usize, at(palette.as_ptr().cast()), at(room.as_ptr().cast()), context as usize, at((&raw const doc_at).cast()), at((&raw const nothing).cast()), at((&raw const size).cast()), at(calls.as_ptr().cast()), 0, 0];
    let content = at_call::<Text>(TEXTS)(at_call::<unsafe extern "C" fn() -> usize>(DIVS)(), &takes);
    say += &format!("; its text red: {}", holds(content, now(&RED).into_iter()));
    let mut lines: Vec<String> = Vec::new();
    for (_, note, _, formatted) in plugins::notes().into_iter().filter(|n| n.0 == id) {
        // (what a message said goes on the line of when it did)
        match lines.last_mut() {
            Some(line) if formatted => *line += &format!("\u{a0}\u{a0}{note}"),
            _ => lines.push(note),
        }
    }
    if !lines.is_empty() {
        say += &format!(", grey: {}", holds(content, now(&GREY).into_iter()));
    }
    for line in lines {
        say += &format!(", a line {line:?}: {}", says(content, &line));
    }
    at_call::<unsafe extern "C" fn(*const usize)>(DROPS)(&content);
    // The tint
    let base = BASE.load(Ordering::Relaxed);
    let row = at_call::<unsafe extern "C" fn() -> usize>(DIVS)();
    let jump = colour(0xfff);
    let made = std::mem::transmute::<usize, Flash>(base + FLASH)(row, &[0, if id == LAST { 1 } else { 2 }], 0, jump, 4.0);
    say += &format!("; on a tint: {}", made != row);
    if made != row {
        say += &format!(", with a code: {}, in the jump's: {}", colour_with(made, 0x13), holds(made, hsla(jump).into_iter()));
    }
    at_call::<unsafe extern "C" fn(*const usize)>(DROPS)(&made);
    log(&say);
    out.write_bytes(0, 0xa8);
    (out as *mut usize).write(2);
    out as usize
}
static RED: AtomicUsize = AtomicUsize::new(0);
static GREY: AtomicUsize = AtomicUsize::new(0);

unsafe fn run() -> Result<(), String> {
    let img = Image::current()?;
    if img.id != PHOENIX {
        return Err(format!("not made for build {:016x}", img.id));
    }
    BASE.store(img.base, Ordering::Relaxed);
    let dir = std::env::var_os("EVI_FRAMES").ok_or("EVI_FRAMES isn't set")?;
    let sent = std::fs::read_to_string(std::path::Path::new(&dir).join("sent.txt")).map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_secs(20));
    for line in sent.lines() {
        plugins::gateway(&mut line.as_bytes().to_vec());
    }
    std::thread::sleep(Duration::from_secs(2));
    rows(&img)?;
    let mut odd = odd::Odd::new(&sent, 5);
    let times: usize = std::env::var("EVI_ODD").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    for _ in 0..times {
        for _ in 0..40 {
            plugins::gateway(&mut odd.message());
        }
        std::thread::sleep(Duration::from_millis(300));
        log(&format!("message_rows: {}", odd::memory()));
        rows(&img)?;
    }
    log("message_rows: done");
    Ok(())
}

unsafe fn rows(img: &Image) -> Result<(), String> {
    let (tinted, labels, notes) = (plugins::tinted(), plugins::labels(), plugins::notes());
    log(&format!("message_rows: tinted {tinted:?}, labels {labels:?}, notes {notes:?}"));
    let token = |n: &[u8]| img.token_index(n).ok_or("no such colour");
    RED.store(token(b"text-feedback-critical")?, Ordering::Relaxed);
    GREY.store(token(b"chat-text-muted")?, Ordering::Relaxed);
    // A context: "(edited)" and the theme
    let mut context = vec![0u64; 0x2000 / 8];
    let c = context.as_mut_ptr() as *mut u8;
    let shapes = Box::leak(Box::new([0u64; 0x100]));
    (c.add(0x1e8) as *mut usize).write(shapes.as_mut_ptr() as usize);
    CONTEXT.store(c as usize, Ordering::Relaxed);
    let (mut message, view) = ([0u64; 0x200], [0u64; 0x200]);
    let calls = [inside as *const () as usize; 8];
    let mut ids: Vec<u64> = tinted.iter().filter_map(|t| t.parse().ok()).chain(labels.iter().map(|l| l.0)).chain(notes.iter().map(|n| n.0)).chain([LAST]).collect();
    ids.sort_unstable();
    ids.dedup();
    for id in ids {
        message[MESSAGE_ID / 8] = id;
        ID.store(id as usize, Ordering::Relaxed);
        TURN.fetch_add(1, Ordering::Relaxed);
        let own = format!("(edit {id})");
        c.add(EDITED).write(own.len() as u8);
        c.add(EDITED + 1).copy_from_nonoverlapping(own.as_ptr(), own.len());
        for t in 0..700 {
            (c.add(COLOURS) as *mut u32).add(t).write(colour(t));
        }
        let made = std::mem::transmute::<usize, Row>(img.base + ROW)(message.as_ptr().cast(), view.as_ptr().cast(), 0, 0, 0, 0, calls.as_ptr(), 0);
        log(&format!("message_rows: {id}: the row came back: {}", made != 0));
        at_call::<unsafe extern "C" fn(*const usize)>(DROPS)(&made);
    }
    Ok(())
}

extern "C" fn entry() {
    if !evi_core::in_phoenix() {
        return;
    }
    evi_core::start();
    std::thread::spawn(|| {
        if let Err(e) = unsafe { run() } {
            log(&format!("message_rows: {e}"));
        }
    });
}

#[used]
#[link_section = ".init_array"]
static ENTRY: extern "C" fn() = entry;
