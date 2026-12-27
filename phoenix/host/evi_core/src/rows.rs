//! What plugins mark in message rows, drawn by Phoenix itself (Linux; Windows: tint.rs, label.rs):
//! deleted messages' tint, a label in place of "(edited)" with the text in red, and lines under the text.
//!
//! Windows' way is patches inside the functions that build a row. Here Evi stands between them instead:
//! the function that builds a row says which message it is, and what it calls while it does is answered
//! for that message.
//! - The tint: a row that's jumped to gets a tint that fades out. A tinted one is told it is, and what
//!   would make the fading tint makes the same one standing still, in Evi's colour (a code when Evi draws
//!   in GPUI's frame: frame.rs turns it into the colour and its red bar).
//! - The label: the clone of the times an edited message says gives Evi's, so Phoenix makes its marker,
//!   also for a message never edited. What draws that marker gets Evi's text, and the theme's red where
//!   it reads the marker's grey. The message's text gets that red in its style.
//! - The lines: more such markers, in a div after the message's text.
//!
//! All of it is on the thread Phoenix draws on. Nothing here waits, and Phoenix gets no memory of Evi's to
//! free: it clones the texts, or has them as text that stays for good.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::cost::{ui, Group};
use crate::gpui_abi::{rd, rgb_to_hsla};
use crate::phoenix::rows::{find, Found, SIZES};
use crate::scan::Image;
use crate::{hook, log, marks};

pub mod label {
    pub use crate::marks::{set_labels as set, set_notes};
}

pub mod tint {
    pub use crate::marks::{set_tinted as set, summary};

    /// The theme's status-danger (RRGGBBAA), once a message was drawn; 0 before
    pub fn danger() -> u32 {
        super::DANGER.load(super::Ordering::Relaxed)
    }
}

/// The tint: status-danger at 8%
const ALPHA: u32 = 0x14;
/// status-danger until a message's text was drawn (Discord's dark theme)
const DANGER_AT_FIRST: u32 = 0xda37_3cff;

static DANGER: AtomicU32 = AtomicU32::new(0);

type Row = unsafe extern "C" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;
type Flash = unsafe extern "C" fn(usize, *const [u64; 2], usize, u32, f32) -> usize;
type Fading = unsafe extern "C" fn(usize, usize, usize, u64, usize, usize) -> usize;
type Still = unsafe extern "C" fn(u32, usize) -> usize;
type ClonePair = unsafe extern "C" fn(*mut [usize; 6], *const [usize; 6]) -> usize;
type Marker = unsafe extern "C" fn(*mut [usize; 3], *mut [usize; 3], usize) -> usize;
type Drawn = unsafe extern "C" fn(usize, usize, *mut [u8; 24], usize, f32) -> usize;
type Text = unsafe extern "C" fn(usize, usize) -> usize;
type Render = unsafe extern "C" fn(usize, u64, usize, *mut [u8; 24], usize, usize, f32, usize) -> usize;
type Child = unsafe extern "C" fn(usize, usize) -> usize;
type Div = unsafe extern "C" fn() -> usize;
type Name = unsafe extern "C" fn(usize, *mut [usize; 3]) -> usize;

static ROW: OnceLock<Row> = OnceLock::new();
static FLASH: OnceLock<Flash> = OnceLock::new();
static FADING: OnceLock<Fading> = OnceLock::new();
static CLONE: OnceLock<ClonePair> = OnceLock::new();
static MARKER: OnceLock<Marker> = OnceLock::new();
static DRAWN: OnceLock<Drawn> = OnceLock::new();
static TEXT: OnceLock<Text> = OnceLock::new();
static RENDER: OnceLock<Render> = OnceLock::new();

/// What the hooks call of Phoenix's, and where its values are
struct Calls {
    still: Still,
    child: Child,
    div: Div,
    names: [Name; 2],
    id: usize,
    /// In a context: status-danger, chat-text-muted, text-feedback-critical
    danger: usize,
    muted: usize,
    critical: usize,
}
static CALLS: OnceLock<Calls> = OnceLock::new();

/// What the next marker shows
#[derive(Clone, Copy)]
struct Shows {
    /// None keeps Phoenix's "(edited)"
    text: Option<&'static str>,
    red: bool,
}

/// The row being built on this thread, and what's meant for the calls to come
#[derive(Clone, Copy)]
struct Now {
    /// Its message (0: none is being built)
    id: u64,
    /// The colour the next fading tint has, standing still
    tint: Option<u32>,
    /// A marker made next is this message's label
    label: Option<Shows>,
    /// What draws a marker was called for this
    marker: Option<Shows>,
    /// The context its text was drawn with
    context: usize,
}

const NOTHING: Now = Now { id: 0, tint: None, label: None, marker: None, context: 0 };

thread_local! {
    static NOW: Cell<Now> = const { Cell::new(NOTHING) };
}

fn now() -> Now {
    NOW.get()
}

fn change(f: impl FnOnce(&mut Now)) {
    let mut n = NOW.get();
    f(&mut n);
    NOW.set(n);
}

/// The original of a hook that is on. (hook::install fills it before the first call can come)
fn original<F: Copy>(kept: &OnceLock<F>) -> F {
    match kept.get() {
        Some(f) => *f,
        None => unreachable!("a row's hook without its original"),
    }
}

unsafe extern "C" fn row(message: usize, view: usize, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize) -> usize {
    let id = CALLS.get().map_or(0, |c| rd::<u64>(message as *const u8, c.id));
    // (one inside another goes back to the outer one's)
    let outer = NOW.replace(Now { id, ..NOTHING });
    let made = original(&ROW)(message, view, a, b, c, d, e, f);
    NOW.set(outer);
    made
}

unsafe extern "C" fn flash(row: usize, state: *const [u64; 2], corners: usize, colour: u32, size: f32) -> usize {
    let id = now().id;
    if id == 0 || !marks::is_tinted(id) {
        return original(&FLASH)(row, state, corners, colour, size);
    }
    if DANGER.load(Ordering::Relaxed) == 0 {
        DANGER.store(DANGER_AT_FIRST, Ordering::Relaxed);
    }
    let code = crate::frame::on().then(|| crate::frame::code_for(id)).flatten();
    let colour = code.map_or(tint::danger() & !0xff | ALPHA, crate::frame::code_colour);
    change(|n| n.tint = Some(colour));
    // Being jumped to (the byte that says so is all of it that's read)
    let made = original(&FLASH)(row, &[0, 1], corners, colour, size);
    change(|n| n.tint = None);
    made
}

unsafe extern "C" fn fading(name: usize, len: usize, a: usize, colour: u64, moves: usize, makes: usize) -> usize {
    match (now().tint, CALLS.get()) {
        (Some(tint), Some(c)) => {
            change(|n| n.tint = None);
            (c.still)(tint, 0)
        }
        _ => original(&FADING)(name, len, a, colour, moves, makes),
    }
}

unsafe extern "C" fn clone(out: *mut [usize; 6], pair: *const [usize; 6]) -> usize {
    let id = now().id;
    let Some((text, tip)) = (id != 0).then(|| marks::label(id)).flatten() else { return original(&CLONE)(out, pair) };
    change(|n| n.label = Some(Shows { text, red: true }));
    original(&CLONE)(out, &marks::pair(tip, text.unwrap_or(tip)))
}

unsafe extern "C" fn marker(tip: *mut [usize; 3], says: *mut [usize; 3], context: usize) -> usize {
    let label = now().label;
    change(|n| (n.marker, n.label) = (label, None));
    let made = original(&MARKER)(tip, says, context);
    change(|n| n.marker = None);
    made
}

unsafe extern "C" fn drawn(tip: usize, says: usize, text: *mut [u8; 24], context: usize, height: f32) -> usize {
    let (Some(Shows { text: Some(shown), red }), Some(c)) = (now().marker, CALLS.get()) else { return original(&DRAWN)(tip, says, text, context, height) };
    change(|n| n.marker = None);
    // Phoenix's own text isn't let go of: a count it has stays one too high, which only keeps it
    text.write(marks::smol(shown));
    // It takes the marker's grey from the context, now, and nothing else: for that long it's the red
    let grey = (context + c.muted) as *mut u32;
    let was = grey.read();
    if red {
        grey.write_volatile(((context + c.critical) as *const u32).read());
    }
    let made = original(&DRAWN)(tip, says, text, context, height);
    grey.write_volatile(was);
    made
}

unsafe extern "C" fn render(a: usize, id: u64, context: usize, style: *mut [u8; 24], b: usize, d: usize, size: f32, e: usize) -> usize {
    let n = now();
    // (0 outside a row)
    if let (true, Some(c)) = (n.id != 0 && n.id == id, CALLS.get()) {
        change(|n| n.context = context);
        DANGER.store(rd(context as *const u8, c.danger), Ordering::Relaxed);
        // The style starts with the text's colour, then come the sizes every message has
        if marks::label(id).is_some_and(|l| l.0.is_some()) && rd::<u64>(style.cast(), 16) == SIZES {
            let red: u32 = rd(context as *const u8, c.critical);
            style.cast::<[f32; 4]>().write_unaligned(rgb_to_hsla(red.to_be_bytes()));
        }
    }
    original(&RENDER)(a, id, context, style, b, d, size, e)
}

unsafe extern "C" fn text(content: usize, takes: usize) -> usize {
    change(|n| n.context = 0);
    let made = original(&TEXT)(content, takes);
    let n = now();
    // No text was drawn (it's hidden, or being edited): no lines under it either
    if n.id == 0 || n.context == 0 || made == 0 || !marks::has_notes(n.id) {
        return made;
    }
    ui(Group::Marks, || add_notes(made, n.id, n.context))
}

/// Adds a message's notes to `content` (its text just went into it), under each other in a div of
/// their own
unsafe fn add_notes(content: usize, id: u64, context: usize) -> usize {
    let (Some(c), Some(notes)) = (CALLS.get(), marks::notes(id)) else { return content };
    let mut list = (c.div)();
    for (n, (text, tip)) in marks::drawn(&notes).into_iter().enumerate() {
        if let Some(line) = note(c, text, tip, context, id, n) {
            list = (c.child)(list, line);
        }
    }
    (c.child)(content, list)
}

/// A line of its own: Phoenix's marker with this text and tooltip, named "evi-note-<message>-<n>"
unsafe fn note(c: &Calls, text: &'static str, tip: &str, context: usize, id: u64, n: usize) -> Option<usize> {
    // Phoenix's own Strings (it frees them): [tooltip, what screen readers say], and its two names
    let cloned = |a: &str, b: &str| {
        let mut out = [usize::MAX; 6];
        original(&CLONE)(&mut out, &marks::pair(a, b));
        let [a, b, c, d, e, f] = out;
        (a != usize::MAX).then_some([[a, b, c], [d, e, f]])
    };
    let [mut tip, mut says] = cloned(tip, text)?;
    let name = format!("evi-note-{id}-{n}");
    let [mut first, mut second] = cloned(&name, &name)?;
    change(|n| n.marker = Some(Shows { text: Some(text), red: false }));
    let made = original(&MARKER)(&mut tip, &mut says, context);
    change(|n| n.marker = None);
    let made = (c.names[0])(made, &mut first);
    Some((c.names[1])(made, &mut second))
}

/// Whether all of it is there and every hook could go in (nothing is changed)
pub(crate) fn check(img: &Image) -> Result<(), String> {
    calls(img, &crate::phoenix::rows::check(img)?).map(|_| ())
}

fn calls(img: &Image, f: &Found) -> Result<Calls, String> {
    let colour = |name: &[u8]| unsafe { img.token_index(name) }.map(|i| f.colours + 4 * i).ok_or_else(|| format!("the theme has no {}", String::from_utf8_lossy(name)));
    unsafe {
        Ok(Calls {
            still: std::mem::transmute::<usize, Still>(f.still),
            child: std::mem::transmute::<usize, Child>(f.child),
            div: std::mem::transmute::<usize, Div>(f.div),
            names: f.names.map(|n| std::mem::transmute::<usize, Name>(n)),
            id: f.id,
            danger: colour(b"status-danger")?,
            muted: colour(b"chat-text-muted")?,
            critical: colour(b"text-feedback-critical")?,
        })
    }
}

/// What both parts go by, once: Phoenix's functions, and which message a row is of
unsafe fn prepare(img: &Image) -> Result<&'static Found, String> {
    static READY: OnceLock<Result<Found, String>> = OnceLock::new();
    let ready = || {
        let f = find(img)?;
        CALLS.set(calls(img, &f)?).map_err(|_| "rows: already in")?;
        hook::install(&ROW, img, f.row, row as Row)?;
        Ok(f)
    };
    READY.get_or_init(ready).as_ref().map_err(Clone::clone)
}

pub(crate) unsafe fn install_tint(img: &Image) -> Result<(), String> {
    let f = prepare(img)?;
    // (what the tint is handed to goes in first)
    hook::install(&FADING, img, f.fading, fading as Fading)?;
    hook::install(&FLASH, img, f.flash, flash as Flash)?;
    log(&format!("tint: rows {:#x}, their flash {:#x}, its tint {:#x} in place of {:#x}", f.row - img.base, f.flash - img.base, f.still - img.base, f.fading - img.base));
    Ok(())
}

pub(crate) unsafe fn install_labels(img: &Image) -> Result<(), String> {
    let f = prepare(img)?;
    // Each one before those that count on it
    hook::install(&DRAWN, img, f.drawn, drawn as Drawn)?;
    hook::install(&MARKER, img, f.marker, marker as Marker)?;
    hook::install(&CLONE, img, f.clone, clone as ClonePair)?;
    hook::install(&RENDER, img, f.render, render as Render)?;
    hook::install(&TEXT, img, f.text, text as Text)?;
    log(&format!("label: markers {:#x}, drawn by {:#x}, texts {:#x}, drawn by {:#x}", f.marker - img.base, f.drawn - img.base, f.text - img.base, f.render - img.base));
    Ok(())
}
