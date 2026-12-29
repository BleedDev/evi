//! Labels plugins put after a message's text (Message Logger's "Deleted 1:05 AM"), drawn by Phoenix
//! itself as the message's "(edited)" marker, so they're laid out and painted with the message in
//! the same frame and never trail it while scrolling. And notes, lines under a message's text
//! (Message Logger's previous versions of an edited message), drawn as more of those markers.
//!
//! Made for Phoenix 2.0.101989 (2.0.101321's shapes are gone: there the content read the message
//! model's own edited pair at +0x530, and notes were Phoenix's rich text; 2.0.101652 had neither).
//!
//! A message's content is built at RVA 0x7f7c7cd (arguments: the message, id at +0x1f8, and its
//! view state, the context at +0x1b8). A callback gives it the message's info, whose +0x30 is an
//! Option<&(String, String)>: the edited pair (the full time for the tooltip, "Edited {time}" for
//! screen readers). When it's Some, the content clones it (0x911655a: (out, Option<&pair>)) and
//! makes the marker (0x809dfb2: (&tooltip, &a11y, context), both Strings moved in), which takes the
//! context's "(edited)" (a SmolStr at +0x128) and hands it to the marker element (0x8174eea:
//! (&tooltip, &a11y, &text, context, line height), the text's address kept at [rbp-0x18]). That reads
//! its colour, chat-text-muted, from the context's copy of the theme's colours (from +0x268 now, so
//! token 170 is at +0x510). The content then names it "message-edited-{id}" (0x992b1a) and
//! "edited-{id}" (0x12c6842). r15 holds the address of the message's id all along.
//!
//! 2.0.102203 (RVA 0x83220b2) does the same with other registers: the id's address is in r14, the
//! context in r15, and in the context the "(edited)" is at +0x160, the theme's colours from +0x2e0.
//!
//! Four patches:
//! - C, where the content reads the pair (`mov rdx,[rbp+0x3c8]`, RVA 0x7f7dcdd): for a labelled
//!   message, Evi's pair instead (the tooltip, then the label), so Phoenix makes a marker even for a
//!   message that was never edited.
//! - D, where the marker element reads its colour (RVA 0x8175031): for that marker,
//!   text-feedback-critical (token 686) and the label's text in place of "(edited)". A label with no
//!   text keeps Phoenix's "(edited)" and colour: only its tooltip is Evi's. A note (restyle 2) gets
//!   its text and Phoenix's muted colour.
//! - E, where the message's text builder (0x7e68cfc, r13 the message, [rbp-0x10] the context)
//!   settles its text style's colour ([rbp+0x70], RVA 0x7e68e28): a labelled message's text is
//!   text-feedback-critical too, as Evi's Message Logger shows deleted text on desktop.
//! - N, where that builder puts the rendered text into the message's column (Div::child, RVA
//!   0x7e6923d): the message's notes go into the column right after it, each a marker of Phoenix's
//!   own (0x809dfb2 with patch D), named "evi-note-<message>-<n>", in a flex column of Evi's. Notes
//!   without a tooltip of their own are Evi's divs instead, made with the marker's setters
//!   (NoteLook), as Message Logger's history looks on desktop.
//!
//! Not covered: a system message's "(edited)" (the content's other branch, 0x7f7d1d8, builds its
//! marker only when a flag of its own is set, so patch C there could leave the flag up for the next
//! marker), and AutoMod's "(reverted)" marker (the message's own pair at +0xf8; such a message's
//! label shows only if it has no AutoMod pair). Notes are plain text: Phoenix renders a message's
//! markdown from a doc parsed when the message arrives (0x8328c52 renders one), and the parser isn't
//! found yet, so a formatted note (an old version's text) shows as its source.
//!
//! Phoenix clones the pair's strings (it only reads their pointer and length), and the label text
//! is handed over inline (SmolStr keeps up to 23 bytes in place) or as a static str that Evi never
//! frees, so nothing Evi owns is ever freed by Phoenix.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};

use windows::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows::Win32::System::Threading::GetCurrentProcess;

use iced_x86::Register;
use retour::GenericDetour;

use crate::log;
use crate::scan::Image;
use crate::tint::{alloc_near, redirect, Asm, Flow};

/// `mov rdx,[rbp+X]; mov byte [rbp+Y],1; lea rcx,[rbp+Z]; call clone; nop; cmp qword [rbp+Z],-1;
/// je none; lea rdx,[rbp+Z+0x18]; mov byte [rbp+Y],1; lea rcx,[rbp+Z]`, then the context in r8 and
/// `call marker`: the content reads the edited pair, clones it and makes the marker (C patches the
/// first 7 bytes, at RVA 0x7f7dcdd; clone call at +0x15)
const PAIR: &str = "48 8b 95 ?? ?? 00 00 c6 85 ?? ?? 00 00 01 48 8d 8d ?? ?? 00 00 e8 ?? ?? ?? ?? 90 48 83 bd ?? ?? 00 00 ff 0f 84 ?? ?? ?? ?? 48 8d 95 ?? ?? 00 00 c6 85 ?? ?? 00 00 01 48 8d 8d ?? ?? 00 00";
/// Where that ends: `mov r8,[rbp+W]`, or `mov r8,REG` in 2.0.102203
const CONTEXT_AT: usize = 0x3e;
/// From the marker's call: its id's format ("message-edited-{id}", a `lea rdx`), the id setter's
/// call and the automation id setter's
const NAME_FMT_AT: usize = 0x2c;
const ID_AT: usize = 0x66;
const AUTOMATION_ID_AT: usize = 0xc5;
/// `mov edx,[rsi+muted]; mov bl,1; mov [rbp-9],bl; mov [rbp-0xa],bl; mov [rbp-0xb],bl; mov rcx,rax;
/// call colour`: the marker element's text colour (D patches the first 6 bytes, at RVA 0x8175031)
const COLOUR: &str = "8b 96 ?? ?? 00 00 b3 01 88 5d f7 88 5d f6 88 5d f5 48 89 c1 e8";
/// `mov [rbp-0x18],r8`: the marker element keeps its text's address there
const TEXT_ARG: [u8; 4] = [0x4c, 0x89, 0x45, 0xe8];
/// `cmovne rsi,rax; movups xmm0,[rsi]; movaps [rbp+S],xmm0; mov rsi,[rbp+C]; mov rax,[rbp];
/// mov cl,[rsi+?]; mov rdx,(16.0, 22.0)`: the message text's style takes its colour (E patches the
/// `movaps; mov rsi` from +7, at RVA 0x7e68e28)
const STYLE: &str = "48 0f 45 f0 0f 10 06 0f 29 45 ?? 48 8b 75 ?? 48 8b 45 00 8a 8e ?? ?? 00 00 48 ba 00 00 80 41 00 00 b0 41";
/// `mov rdx,[r13+0x1f8]`: the text builder passes the message's id to the renderer (r13 is the
/// message)
const R13_ID: [u8; 7] = [0x49, 0x8b, 0x95, 0xf8, 0x01, 0x00, 0x00];
/// `mov r8,rsi; call render`: the message's rich text is rendered (after R13_ID)
const RENDER: [u8; 4] = [0x49, 0x89, 0xf0, 0xe8];
/// `xor ecx,ecx; mov [rbp+?],cl; mov [rbp+?],cl; mov rcx,rsi; mov rdx,rax; call child`: the text goes
/// into the message's column (N patches the `mov rcx,rsi; mov rdx,rax; call`, 11 bytes from +14, at
/// RVA 0x7e6923d), in the text builder after STYLE
const INTO_COLUMN: &str = "31 c9 88 8d ?? ?? 00 00 88 8d ?? ?? 00 00 48 89 f1 48 89 c2 e8";

/// A GPUI style setter on a div: `push rbp; sub rsp,0x30; lea rbp,[rsp+0x30]; mov qword [rbp-8],-2;
/// lea rax,[rbp-0x10]; mov [rax],rcx; mov rcx,rax; call style; nop; mov byte [rax+F],V;
/// mov rax,[rbp-0x10]; add rsp,0x30; pop rbp; ret`
const SETTER_HEAD: [u8; 29] = [
    0x55, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x8d, 0x45, 0xf0, 0x48, 0x89, 0x08, 0x48, 0x89, 0xc1, 0xe8,
];
/// What a setter writes for display: flex and for flex-direction: column (`Some(Flex)`,
/// `Some(Column)`). position: absolute is written as 1 too, on a byte close by.
const FLEX: u8 = 1;
const COLUMN: u8 = 1;

/// The most lines one old version of a message is broken into: Phoenix goes through them every time it
/// draws the message
const MOST_LINES: usize = 200;

/// What patch C hands Phoenix for one message: its pair (two Rust Strings: cap, ptr, len) and the
/// label as a SmolStr
#[repr(C)]
struct Scratch {
    pair: [usize; 6],
    smol: [u8; 24],
    /// 1: Evi's text in red (and the message's text red); 2: Evi's text, Phoenix's colour (a note);
    /// 0: Phoenix's "(edited)", Evi's tooltip
    restyle: u8,
}

/// Written and read only on Phoenix's UI thread, inside one message's content build
struct Slot(std::cell::UnsafeCell<Scratch>);
unsafe impl Sync for Slot {}
static SCRATCH: Slot = Slot(std::cell::UnsafeCell::new(Scratch { pair: [0; 6], smol: [0; 24], restyle: 0 }));
/// The same for the note marker being made (UI thread only)
static NOTE: Slot = Slot(std::cell::UnsafeCell::new(Scratch { pair: [0; 6], smol: [0; 24], restyle: 2 }));

/// Message id -> (label, or None to keep Phoenix's "(edited)"; tooltip), as strings Evi never frees
static LABELS: RwLock<Vec<(u64, Option<&'static str>, &'static str)>> = RwLock::new(Vec::new());

/// One line under a message: (text, tooltip, formatted)
type NoteLine = (&'static str, &'static str, bool);

/// Message id -> its notes, in order
static NOTES: RwLock<Vec<(u64, Vec<NoteLine>)>> = RwLock::new(Vec::new());

/// Phoenix's functions the notes call, and the flag and pointer patch D reads (set by install)
struct Calls {
    /// Clones an Option<&(String, String)>: (out, the pair or null)
    clone: unsafe extern "win64" fn(*mut usize, *const usize),
    /// parent.child(element) -> parent
    child: unsafe extern "win64" fn(usize, usize) -> usize,
    /// element.id(String, moved) -> element: the id hover and tooltips keep their state under
    /// (Phoenix gives its "(edited)" one, "message-edited-<id>", right after making it)
    id: unsafe extern "win64" fn(usize, *mut usize) -> usize,
    /// The same for screen readers' automation id ("edited-<id>" on Phoenix's)
    automation_id: unsafe extern "win64" fn(usize, *mut usize) -> usize,
    /// The "(edited)" marker: (&tooltip, &screen readers' label, both moved in, context) -> element
    marker: unsafe extern "win64" fn(*mut usize, *mut usize, usize) -> usize,
    /// div() -> element
    div: unsafe extern "win64" fn() -> usize,
    /// display: flex; flex-direction: column
    flex: unsafe extern "win64" fn(usize) -> usize,
    column: unsafe extern "win64" fn(usize) -> usize,
    /// Hsla from a theme colour: (out, colour)
    hsla: unsafe extern "win64" fn(*mut [f32; 4], u32),
    /// Patch D's flag (a byte) and pointer to the Scratch it uses
    flag: usize,
    ptr_slot: usize,
    /// text-feedback-critical's offset in the context
    critical: u32,
    /// What styled notes are made with, or why it wasn't found: then every note is a marker
    look: Result<NoteLook, String>,
}

/// The setters Phoenix makes its "(edited)" marker with, for lines of Evi's own: each takes a div
/// and gives it back
struct NoteLook {
    /// Phoenix's spacing (0 to 255) at the density in use
    space: unsafe extern "win64" fn(u8) -> f32,
    /// margin-left, font-size and line-height, in px
    left: unsafe extern "win64" fn(usize, f32) -> usize,
    size: unsafe extern "win64" fn(usize, f32) -> usize,
    height: unsafe extern "win64" fn(usize, f32) -> usize,
    /// The text colour, a theme colour
    colour: unsafe extern "win64" fn(usize, u32) -> usize,
    /// Text into a div (a SmolStr, moved in)
    text: unsafe extern "win64" fn(usize, *const [u8; 24]) -> usize,
    /// How much chat text is scaled: `scale(scales.0)`, times `scale(scales.1)` unless `flag()`
    flag: unsafe extern "win64" fn() -> u8,
    scale: unsafe extern "win64" fn(usize) -> f32,
    scales: (usize, usize),
    /// overflow: hidden, so that long text wraps next to its time instead of pushing out of the row
    hidden: unsafe extern "win64" fn(usize) -> usize,
    /// chat-text-muted's offset in the context
    muted: u32,
    /// The line down their left, or why it wasn't found: then they're drawn without it
    bar: Result<Bar, String>,
}

/// A line down the left
struct Bar {
    /// A 1 px border on the left
    border: unsafe extern "win64" fn(usize) -> usize,
    /// The border's colour, a theme colour
    colour: unsafe extern "win64" fn(usize, u32) -> usize,
    /// border-subtle's offset in the context
    subtle: u32,
}
static CALLS: std::sync::OnceLock<Calls> = std::sync::OnceLock::new();

/// The most texts kept for good, and their bytes together. An old version of a message can be
/// thousands of bytes, so this is room for a long session's.
const MOST_KEPT: usize = 65_536;
const MOST_KEPT_BYTES: usize = 32 << 20;
/// Shown in place of a text there's no room for
const NO_ROOM: &str = "…";

/// Texts that are never freed, up to a limit
#[derive(Default)]
struct Kept {
    seen: HashSet<&'static str>,
    bytes: usize,
}

impl Kept {
    /// `s`, kept for good. None if it isn't kept yet and there's no room for it.
    fn intern(&mut self, s: &str, most: usize, most_bytes: usize) -> Option<&'static str> {
        if let Some(&k) = self.seen.get(s) {
            return Some(k);
        }
        if self.seen.len() >= most || s.len() > most_bytes.saturating_sub(self.bytes) {
            return None;
        }
        let k: &'static str = Box::leak(s.to_string().into_boxed_str());
        self.bytes += k.len();
        self.seen.insert(k);
        Some(k)
    }
}

/// `s`, kept for good: Phoenix may hold on to a static str, so none is ever freed. None once there's
/// no room for more.
fn intern(s: &str) -> Option<&'static str> {
    static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
    static FULL: AtomicBool = AtomicBool::new(false);
    let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Kept::default).intern(s, MOST_KEPT, MOST_KEPT_BYTES);
    if kept.is_none() && !FULL.swap(true, Ordering::Relaxed) {
        log("labels: no room to keep more texts; new ones show as \"…\"");
    }
    kept
}

/// The labels plugins want now: (message id, text, tooltip)
pub fn set(labels: Vec<(u64, String, String)>) {
    let mut by_id: HashMap<u64, (String, String)> = HashMap::new();
    for (id, text, tip) in labels {
        if text.trim().is_empty() && tip.trim().is_empty() {
            continue;
        }
        // A label with text wins over a tooltip-only one for the same message
        if !by_id.get(&id).is_some_and(|(t, _)| !t.trim().is_empty()) {
            by_id.insert(id, (text, tip));
        }
    }
    let mut v: Vec<(u64, Option<&'static str>, &'static str)> = by_id
        .into_iter()
        .filter_map(|(id, (t, tip))| {
            let (t, tip) = (t.trim(), tip.trim_end());
            let text = (!t.is_empty()).then(|| intern(t).unwrap_or(NO_ROOM));
            // Without a tooltip, or room for it, its text. Only a tooltip there's no room for: no label.
            let tip = if tip.trim().is_empty() { text } else { intern(tip).or(text) };
            Some((id, text, tip?))
        })
        .collect();
    v.sort_unstable_by_key(|e| e.0);
    if LABELS.read().is_ok_and(|g| *g == v) {
        return;
    }
    if let Ok(mut g) = LABELS.write() {
        *g = v;
    }
}

/// A note's text as it's shown. A plain note is one line. A formatted one (an old version's text)
/// keeps its lines and their indentation, without blank lines around them; past MOST_LINES the last
/// one goes on with the rest.
fn note_text(text: &str, formatted: bool) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if !formatted {
        return text.replace(['\n', '\t'], " ").trim().to_string();
    }
    let text = text.replace('\t', "    ");
    let lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    let Some(first) = lines.iter().position(|l| !l.is_empty()) else { return String::new() };
    let last = lines.iter().rposition(|l| !l.is_empty()).unwrap_or(first);
    let lines = &lines[first..=last];
    if lines.len() <= MOST_LINES {
        return lines.join("\n");
    }
    let (kept, rest) = lines.split_at(MOST_LINES - 1);
    let rest: Vec<&str> = rest.iter().map(|l| l.trim_start()).filter(|l| !l.is_empty()).collect();
    format!("{}\n{}", kept.join("\n"), rest.join(" "))
}

/// The notes plugins want now: (message id, text, tooltip, formatted), each message's in order
pub fn set_notes(notes: Vec<(u64, String, String, bool)>) {
    let mut v: Vec<(u64, Vec<NoteLine>)> = Vec::new();
    for (id, text, tip, formatted) in notes {
        let text = note_text(&text, formatted);
        if text.is_empty() {
            continue;
        }
        let tip = tip.trim_end();
        let text = intern(&text).unwrap_or(NO_ROOM);
        let tip = if tip.trim().is_empty() { text } else { intern(tip).unwrap_or(text) };
        let entry = (text, tip, formatted);
        match v.last_mut() {
            Some((last, lines)) if *last == id => lines.push(entry),
            _ => v.push((id, vec![entry])),
        }
    }
    v.sort_by_key(|e| e.0);
    if NOTES.read().is_ok_and(|g| *g == v) {
        return;
    }
    let summary: Vec<String> = v.iter().take(6).map(|(id, l)| format!("{id}: {} lines", l.len())).collect();
    log(&format!("notes: plugins want lines under {} messages {summary:?}", v.len()));
    if let Ok(mut g) = NOTES.write() {
        *g = v;
    }
}

/// Messages whose notes were drawn, each logged once (to see Phoenix asked for them)
static DRAWN: Mutex<Option<HashSet<u64>>> = Mutex::new(None);

/// One line of a message's notes, as it's shown
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    /// A small line on its own
    Caption(&'static str),
    /// An old version's text without a time
    Body(&'static str),
    /// When an old version was written, what that says on hover (itself, if nothing else), and what
    /// the version said
    Version { at: &'static str, tip: &'static str, body: &'static str },
    /// A line with something else on hover: Phoenix's marker, which has the tooltip
    Marker(&'static str, &'static str),
}

/// A plain note followed by a formatted one is that version's time and its text; any other note is
/// a line of its own
fn shown(lines: &[NoteLine]) -> Vec<Shown> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let (text, tip, formatted) = lines[i];
        i += 1;
        out.push(match lines.get(i) {
            Some(&(body, _, true)) if !formatted => {
                i += 1;
                Shown::Version { at: text, tip, body }
            }
            _ if tip != text => Shown::Marker(text, tip),
            _ if formatted => Shown::Body(text),
            _ => Shown::Caption(text),
        });
    }
    out
}

/// A line as one of Phoenix's markers, which is a single line: its text and its tooltip
fn as_marker(line: Shown) -> (String, &'static str) {
    match line {
        Shown::Caption(t) | Shown::Body(t) => (t.replace('\n', " "), t),
        Shown::Marker(t, tip) => (t.replace('\n', " "), tip),
        Shown::Version { at, tip, body } => (format!("{at}\u{a0}\u{a0}{}", body.replace('\n', " ")), tip),
    }
}

/// Adds a message's notes to `parent` (the column its text just went into), in a column of their
/// own. Gives `parent` back; never blocks Phoenix.
unsafe fn add_notes(parent: usize, id: u64, ctx: usize) -> usize {
    let Some(c) = CALLS.get() else { return parent };
    let lines = {
        let Ok(g) = NOTES.try_read() else { return parent };
        let Ok(i) = g.binary_search_by_key(&id, |e| e.0) else { return parent };
        g[i].1.clone()
    };
    if DRAWN.try_lock().is_ok_and(|mut g| g.get_or_insert_with(HashSet::new).insert(id)) {
        log(&format!("notes: drew {} lines under {id}", lines.len()));
    }
    let lines = shown(&lines);
    match &c.look {
        Ok(l) if ctx != 0 && !lines.iter().any(|x| matches!(x, Shown::Marker(..))) => styled(c, l, parent, &lines, ctx, id),
        _ => {
            let mut list = (c.column)((c.flex)((c.div)()));
            for (n, &line) in lines.iter().enumerate() {
                let (text, tip) = as_marker(line);
                if let Some(m) = marker(c, intern(&text).unwrap_or(NO_ROOM), tip, ctx, id, n) {
                    list = (c.child)(list, m);
                }
            }
            (c.child)(parent, list)
        }
    }
}

/// The notes as Message Logger's history looks on desktop: a line down the left, then a 12 px
/// caption and each version at 14 px after its 12 px time, muted, 2 px apart. A time with something
/// else on hover is Phoenix's marker, as only that has a tooltip.
unsafe fn styled(c: &Calls, l: &NoteLook, parent: usize, lines: &[Shown], ctx: usize, id: u64) -> usize {
    let colour = |at: u32| *((ctx + at as usize) as *const u32);
    let muted = colour(l.muted);
    let mut zoom = (l.scale)(l.scales.0);
    if (l.flag)() == 0 {
        zoom *= (l.scale)(l.scales.1);
    }
    let text = |s: &'static str, size: f32, height: f32| {
        let el = (l.colour)((l.height)((l.size)((c.div)(), size * zoom), height * zoom), muted);
        let s = smol(s);
        (c.child)(el, (l.text)((c.div)(), &s))
    };
    let column = || (c.column)((c.flex)((c.div)()));
    // An empty line of `px`: the space between things
    let gap = |px: f32| text("\u{a0}", 1.0, px);
    // What a version said. One element, however long: GPUI's shape_text breaks it at its line breaks
    // and keeps the lines it shaped.
    let said = |body: &'static str| (c.child)((l.hidden)(column()), text(body, 14.0, 20.0));

    let mut list = column();
    for (n, line) in lines.iter().enumerate() {
        if n > 0 {
            list = (c.child)(list, gap(2.0));
        }
        let el = match *line {
            Shown::Caption(t) | Shown::Marker(t, _) => text(t, 12.0, 16.0),
            Shown::Body(body) => said(body),
            Shown::Version { at, tip, body } => {
                let hover = if tip != at { marker(c, at, tip, ctx, id, n) } else { None };
                let time = hover.unwrap_or_else(|| text(at, 12.0, 20.0));
                let row = (c.child)((c.flex)((c.div)()), time);
                (c.child)(row, (l.left)(said(body), (l.space)(6)))
            }
        };
        list = (c.child)(list, el);
    }
    // The line is 2 px: a 1 px border in another
    let list = (l.left)(list, (l.space)(8));
    let list = match &l.bar {
        Ok(b) => {
            let subtle = colour(b.subtle);
            let edge = |inner: usize| (c.child)((b.colour)((b.border)((c.div)()), subtle), inner);
            edge(edge(list))
        }
        Err(_) => list,
    };
    (c.child)((c.child)((c.child)(parent, gap(4.0)), list), gap(4.0))
}

/// Phoenix's "(edited)" marker with `text` (patch D, restyle 2: Phoenix's muted colour) and `tip`
/// on hover, named "evi-note-<message>-<n>"
unsafe fn marker(c: &Calls, text: &'static str, tip: &str, ctx: usize, id: u64, n: usize) -> Option<usize> {
    // Its tooltip and screen readers' label, and its ids, as Phoenix's own strings (moved in)
    let src = [tip.len(), tip.as_ptr() as usize, tip.len(), text.len(), text.as_ptr() as usize, text.len()];
    let mut pair = [0usize; 6];
    (c.clone)(pair.as_mut_ptr(), src.as_ptr());
    let name = format!("evi-note-{id}-{n}");
    let src = [name.len(), name.as_ptr() as usize, name.len(), name.len(), name.as_ptr() as usize, name.len()];
    let mut ids = [0usize; 6];
    (c.clone)(ids.as_mut_ptr(), src.as_ptr());
    if pair[0] == usize::MAX || ids[0] == usize::MAX {
        return None;
    }
    let s = &mut *NOTE.0.get();
    s.smol = smol(text);
    s.restyle = 2;
    *(c.ptr_slot as *mut usize) = s as *mut Scratch as usize;
    *(c.flag as *mut u8) = 1;
    let m = (c.marker)(pair.as_mut_ptr(), pair.as_mut_ptr().add(3), ctx);
    // Patch D took it (it clears the flag); never leave it up for Phoenix's next marker
    *(c.flag as *mut u8) = 0;
    if m == 0 {
        return None;
    }
    let m = (c.id)(m, ids.as_mut_ptr());
    Some((c.automation_id)(m, ids.as_mut_ptr().add(3)))
}

/// A SmolStr of `s`: inline (length byte, then the bytes) up to 23 bytes, else static (tag 24)
fn smol(s: &'static str) -> [u8; 24] {
    let mut out = [0u8; 24];
    if s.len() < 24 {
        out[0] = s.len() as u8;
        out[1..1 + s.len()].copy_from_slice(s.as_bytes());
    } else {
        out[0] = 0x18;
        out[8..16].copy_from_slice(&(s.as_ptr() as usize).to_le_bytes());
        out[16..24].copy_from_slice(&s.len().to_le_bytes());
    }
    out
}

/// Called by patch C for each message whose content Phoenix builds (never blocks it): Evi's pair
/// for a labelled message, else null
unsafe extern "C" fn label_for(id: u64) -> *const Scratch {
    let Ok(g) = LABELS.try_read() else { return std::ptr::null() };
    let Ok(i) = g.binary_search_by_key(&id, |e| e.0) else { return std::ptr::null() };
    let (_, text, tip) = g[i];
    drop(g);
    let s = &mut *SCRATCH.0.get();
    // (tooltip, screen readers' label)
    let a11y = text.unwrap_or(tip);
    s.pair = [tip.len(), tip.as_ptr() as usize, tip.len(), a11y.len(), a11y.as_ptr() as usize, a11y.len()];
    s.smol = smol(text.unwrap_or(""));
    s.restyle = text.is_some() as u8;
    s
}

/// Called by patch E with the message's text style's colour, just settled: text-feedback-critical
/// for a message with a label's text
unsafe extern "win64" fn text_colour(id: u64, colour: *mut [f32; 4], ctx: usize) {
    let Some(c) = CALLS.get() else { return };
    // Not timed (cost.rs): the patch doesn't save the xmm registers
    let labelled = LABELS.try_read().is_ok_and(|g| g.binary_search_by_key(&id, |e| e.0).is_ok_and(|i| g[i].1.is_some()));
    if labelled && ctx != 0 {
        (c.hsla)(colour, *((ctx + c.critical as usize) as *const u32));
    }
}

/// Phoenix's .text (start, end) and image base, for call stacks in the log
static PHX: std::sync::OnceLock<(usize, usize, usize)> = std::sync::OnceLock::new();
static TRACED: Mutex<Option<HashSet<(char, u64)>>> = Mutex::new(None);

#[link(name = "kernel32")]
extern "system" {
    fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut *mut std::ffi::c_void, hash: *mut u32) -> u16;
}

/// Phoenix's frames on the stack now, as RVAs (Evi's own and others as "-")
fn stack() -> String {
    let Some(&(base, lo, hi)) = PHX.get() else { return String::new() };
    let mut frames = [std::ptr::null_mut(); 40];
    let n = unsafe { RtlCaptureStackBackTrace(1, 40, frames.as_mut_ptr(), std::ptr::null_mut()) } as usize;
    frames[..n]
        .iter()
        .map(|&f| f as usize)
        .map(|a| if (lo..hi).contains(&a) { format!("{:#x}", a - base) } else { "-".into() })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Logs (once per site and message) that `site` handled a message with notes, and how it got there
fn diag(site: char, id: u64) {
    let wanted = NOTES.try_read().is_ok_and(|g| g.binary_search_by_key(&id, |e| e.0).is_ok());
    if !wanted {
        return;
    }
    let first = TRACED.try_lock().is_ok_and(|mut g| g.get_or_insert_with(HashSet::new).insert((site, id)));
    if first {
        log(&format!("notes: {site} handles {id}, stack {}", stack()));
    }
}

/// The rich text renderer 0x8328c52: (doc, message id, context, style, 4 more on the stack) ->
/// element. Hooked only to log where a message with notes is rendered from.
type RenderFn = unsafe extern "win64" fn(usize, u64, usize, usize, usize, usize, usize, usize) -> usize;
static RENDER_HOOK: std::sync::OnceLock<GenericDetour<RenderFn>> = std::sync::OnceLock::new();

unsafe extern "win64" fn render_hook(doc: usize, id: u64, ctx: usize, style: usize, a: usize, b: usize, c: usize, d: usize) -> usize {
    if id != 0 {
        diag('R', id);
    }
    RENDER_HOOK.get().map_or(0, |h| h.call(doc, id, ctx, style, a, b, c, d))
}

/// Called by patch N with the column the text just went into: the message's notes after it
unsafe extern "win64" fn notes_into(column: usize, id: u64, ctx: usize) -> usize {
    diag('N', id);
    if CALLS.get().is_none() || column == 0 {
        return column;
    }
    crate::cost::ui(crate::cost::Group::Marks, || add_notes(column, id, ctx))
}

/// How notes look on this build, for the log and `probe`
fn notes_look(look: &Result<NoteLook, String>) -> String {
    match look {
        Ok(NoteLook { bar: Ok(_), .. }) => "styled, with a line down their left".into(),
        Ok(NoteLook { bar: Err(e), .. }) => format!("styled, without a line down their left: {e}"),
        Err(e) => format!("plain markers, not styled: {e}"),
    }
}

/// Finds everything `install` patches, changing nothing (for checking a Phoenix build). Notes that
/// only look plainer still work, so that's printed, not an error.
pub unsafe fn check(img: &Image) -> Result<(), String> {
    setup(img, false)
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    setup(img, true)
}

/// The one place `pat` is in .text
fn one(img: &Image, pat: &str, what: &str) -> Result<usize, String> {
    match img.find_text_hex(pat)[..] {
        [at] => Ok(at),
        [] => Err(format!("{what} wasn't found")),
        _ => Err(format!("{what} was found more than once")),
    }
}

unsafe fn bytes(at: usize, n: usize) -> &'static [u8] {
    std::slice::from_raw_parts(at as *const u8, n)
}

/// A GPUI style setter that writes one byte
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Setter {
    /// The function that gives it the style (each kind of element has its own)
    style: usize,
    /// The byte's place in the style, and what's written there
    field: u16,
    value: u8,
}

/// `f`, if it's such a setter
unsafe fn setter(img: &Image, f: usize) -> Option<Setter> {
    if !img.contains(f) || !img.contains(f + 0x30) || bytes(f, SETTER_HEAD.len()) != SETTER_HEAD {
        return None;
    }
    let (value, field) = setter_tail(bytes(f + 0x21, 12))?;
    Some(Setter { style: past_jumps(img, img.rel32_target(f + 0x1d)), field, value })
}

/// What `nop; mov byte [rax+F],V; mov rax,[rbp-0x10]` writes, and where: (V, F)
fn setter_tail(b: &[u8]) -> Option<(u8, u16)> {
    let known = b.len() == 12 && b[..3] == [0x90, 0xc6, 0x80] && b[5..7] == [0, 0] && b[8..] == [0x48, 0x8b, 0x45, 0xf0];
    known.then(|| (b[7], u16::from_le_bytes([b[3], b[4]])))
}

/// What the call at `at` ends up in, if there's a call there: an e8 inside another instruction
/// mostly points out of Phoenix's code
unsafe fn callee(img: &Image, at: usize) -> Option<usize> {
    let code = img.text.0..img.text.0 + img.text.1;
    if !code.contains(&at) || !code.contains(&(at + 4)) || *(at as *const u8) != 0xe8 {
        return None;
    }
    let f = past_jumps(img, img.rel32_target(at + 1));
    code.contains(&f).then_some(f)
}

/// display: flex among what a function `calls`, in order: the setter called right after `div`.
/// Either can be called through a jump to it (2.0.102203 does that to div). (what's called, the
/// setter itself, what it writes)
unsafe fn find_flex(img: &Image, calls: &[usize], div: usize) -> Option<(usize, usize, Setter)> {
    let div = past_jumps(img, div);
    calls.windows(2).filter(|w| past_jumps(img, w[0]) == div).find_map(|w| {
        let f = past_jumps(img, w[1]);
        setter(img, f).filter(|s| s.value == FLEX).map(|s| (w[1], f, s))
    })
}

/// flex-direction: column among the setters Phoenix calls right after display: flex (`flex`), each
/// with how often: of the ones that write COLUMN to another field of the same style, the one called
/// most by far. Nothing about where the field is: position: absolute looks the same and is as
/// common, but it hardly ever comes right after flex.
fn pick_column(flex: Setter, after: &HashMap<(usize, Setter), usize>) -> Option<usize> {
    let mut v: Vec<(usize, usize)> = after
        .iter()
        .filter(|((_, s), _)| s.style == flex.style && s.field != flex.field && s.value == COLUMN)
        .map(|((f, _), n)| (*n, *f))
        .collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    let (most, f) = *v.first()?;
    let next = v.get(1).map_or(0, |e| e.0);
    (most >= 10 && most >= next * 3).then_some(f)
}

/// The setter for flex-direction: column on the elements `flex` makes a flex box. `flex_fns`: that
/// setter, and the jump to it if there's one. Searches Phoenix's whole code.
unsafe fn column_setter(img: &Image, flex_fns: [usize; 2], flex: Setter) -> Option<usize> {
    let mut after: HashMap<(usize, Setter), usize> = HashMap::new();
    for (site, _) in img.calls_to_any(&HashSet::from(flex_fns)) {
        let next = (site + 5..site + 0x35).filter_map(|a| callee(img, a)).find_map(|f| setter(img, f).map(|s| (f, s)));
        if let Some(next) = next {
            *after.entry(next).or_default() += 1;
        }
    }
    pick_column(flex, &after)
}

/// The style getter a marker's setter calls (`lea rcx,[rbp-?]; call getter`): one per kind of
/// setter, so setters with the same one work on the same elements
unsafe fn style_of(img: &Image, f: usize) -> Option<usize> {
    if !img.contains(f) || !img.contains(f + 0x40) {
        return None;
    }
    (f..f + 0x30).filter(|&a| bytes(a, 3) == [0x48, 0x8d, 0x4d]).find_map(|a| callee(img, a + 4))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x} ")).collect()
}

/// Finds what styled notes are made with, in the marker element (`element..end`, its colour set at
/// `colour`) and around its setters. `div` and `hsla` are past any jumps.
unsafe fn find_look(img: &Image, element: usize, end: usize, colour: usize, div: usize, hsla: usize, flex: Setter, muted: u32, subtle: u32) -> Result<NoteLook, String> {
    // The call right after `prefix`, in the element: (where, what it calls)
    let after = |from: usize, prefix: &[u8]| {
        (from..end - prefix.len() - 5).filter(|&a| bytes(a, prefix.len()) == prefix).find_map(|a| callee(img, a + prefix.len()).map(|f| (a + prefix.len(), f)))
    };
    // `mov cl,4; call space`, then the margin it's given to: `mov rcx,rdi; movaps xmm1,xmm0; call`
    let (at, space) = after(element, &[0xb1, 0x04]).ok_or("the marker's spacing wasn't found")?;
    let (at, left) = after(at, &[0x48, 0x89, 0xf9, 0x0f, 0x28, 0xc8]).ok_or("the marker's margin wasn't found")?;
    // `call flag; nop; mov bl,al`, then the two scales, each `lea rcx,[static]; call scale`
    let flag = (at + 5..end - 8).filter(|&a| matches!(bytes(a + 5, 3), [0x90, 0x88, 0xc3] | [0x90, 0x8a, 0xd8])).find_map(|a| callee(img, a).map(|f| (a, f)));
    let (at, flag) = flag.ok_or("the marker's scale wasn't found")?;
    let statics: Vec<(usize, usize)> = (at..end - 12).filter(|&a| bytes(a, 3) == [0x48, 0x8d, 0x0d]).filter_map(|a| callee(img, a + 7).map(|f| (img.rel32_target(a + 3), f))).collect();
    let [(first, scale), (second, other), ..] = statics[..] else { return Err("the marker's scales weren't found".into()) };
    if scale != other || !img.contains(first) || !img.contains(second) {
        return Err("the marker isn't scaled as this was made for".into());
    }
    // `mov rcx,rdi; movaps xmm1,xmm6; call`: the size, then the line height right before the colour
    let (at, size) = after(at, &[0x48, 0x89, 0xf9, 0x0f, 0x28, 0xce]).ok_or("the marker's text size wasn't found")?;
    let (at, height) = after(at, &[0x48, 0x89, 0xf9, 0x0f, 0x28, 0xce]).ok_or("the marker's line height wasn't found")?;
    if at + 6 != colour {
        return Err("the marker's line height isn't where this was made for".into());
    }
    let set_colour = callee(img, colour + 0x14).ok_or("the marker's colour isn't set as this was made for")?;
    // The text goes into a second div: `call div; ...; mov rcx,rax; call text`
    let inner = (colour..end - 5).find(|&a| callee(img, a) == Some(div)).ok_or("the marker's text wasn't found")?;
    let (_, text) = after(inner + 5, &[0x48, 0x89, 0xc1]).ok_or("the marker's text wasn't found")?;

    // The marker's setters are all of one kind
    let kind = style_of(img, left).ok_or("the marker's margin isn't set as this was made for")?;
    if [size, height].iter().any(|&f| style_of(img, f) != Some(kind)) {
        return Err("the marker's setters aren't the ones this was made for".into());
    }

    // overflow: hidden, both ways, on the same kind of style as `flex`
    let pat = format!("{}?? ?? ?? ?? 90 c6 80 ?? ?? 00 00 02 48 8d 4d f0 e8 ?? ?? ?? ?? 90 c6 80 ?? ?? 00 00 02 48 8b 45 f0", hex(&SETTER_HEAD));
    let field = |a: usize| std::ptr::read_unaligned(a as *const u16);
    let hidden: Vec<usize> = img.find_text_hex(&pat).into_iter().filter(|&f| callee(img, f + 0x1c) == Some(flex.style) && field(f + 0x35) == field(f + 0x24).wrapping_add(1)).collect();
    let [hidden] = hidden[..] else { return Err(format!("overflow: hidden: {} found", hidden.len())) };

    let px = |f: usize| std::mem::transmute::<usize, unsafe extern "win64" fn(usize, f32) -> usize>(f);
    Ok(NoteLook {
        space: std::mem::transmute::<usize, unsafe extern "win64" fn(u8) -> f32>(space),
        left: px(left),
        size: px(size),
        height: px(height),
        colour: std::mem::transmute::<usize, unsafe extern "win64" fn(usize, u32) -> usize>(set_colour),
        text: std::mem::transmute::<usize, unsafe extern "win64" fn(usize, *const [u8; 24]) -> usize>(text),
        flag: std::mem::transmute::<usize, unsafe extern "win64" fn() -> u8>(flag),
        scale: std::mem::transmute::<usize, unsafe extern "win64" fn(usize) -> f32>(scale),
        scales: (first, second),
        hidden: std::mem::transmute::<usize, unsafe extern "win64" fn(usize) -> usize>(hidden),
        muted,
        bar: find_bar(img, kind, set_colour, hsla, subtle),
    })
}

/// A 1 px left border and its colour, among the setters of the marker's `kind`
unsafe fn find_bar(img: &Image, kind: usize, set_colour: usize, hsla: usize, subtle: u32) -> Result<Bar, String> {
    let of_kind = |a: usize| img.function_start(a).filter(|&f| style_of(img, f) == Some(kind));
    let disp = |a: usize| std::ptr::read_unaligned(a as *const u32);

    // A border all around writes four widths of 1 px (top, right, bottom, left, 8 bytes each)
    let px1: [u8; 16] = [0, 0, 0, 0, 0, 0, 0x80, 0x3f, 0, 0, 0, 0, 0, 0, 0x80, 0x3f];
    let all: Vec<u32> = img
        .find_text_hex("0f 28 05 ?? ?? ?? ?? 0f 11 80 ?? ?? 00 00 0f 11 80 ?? ?? 00 00")
        .into_iter()
        .filter(|&a| {
            let v = img.rel32_target(a + 3);
            disp(a + 17) == disp(a + 10).wrapping_add(16) && img.contains(v) && img.contains(v + 16) && bytes(v, 16) == px1 && of_kind(a).is_some()
        })
        .map(|a| disp(a + 10))
        .collect();
    let [widths] = all[..] else { return Err(format!("a border: {} found", all.len())) };
    // The left one alone: `mov rcx,1 px; mov [rax+left],rcx`
    let left = widths.wrapping_add(24);
    let border: Vec<usize> = img.find_text_hex(&format!("48 b9 00 00 00 00 00 00 80 3f 48 89 88 {}", hex(&left.to_le_bytes()))).into_iter().filter_map(of_kind).collect();
    let [border] = border[..] else { return Err(format!("a left border: {} found", border.len())) };

    // Its colour: the setter shaped as the text's colour's (`call hsla; ...; call setter`), whose
    // setter writes a colour (Some, then 16 bytes) of the same kind of style. The only other one.
    let (start, end) = img.function_bounds(set_colour).ok_or("the text's colour has no function")?;
    let shape = bytes(set_colour, (end - start).min(0x60));
    let calls: Vec<usize> = (0..shape.len().saturating_sub(5)).filter(|&i| shape[i] == 0xe8 && shape[i + 5] == 0x90).collect();
    let [first, second] = calls[..] else { return Err("the text's colour isn't set as this was made for".into()) };
    let pat: String = shape.iter().enumerate().map(|(i, b)| if (first + 1..first + 5).contains(&i) || (second + 1..second + 5).contains(&i) { "?? ".into() } else { format!("{b:02x} ") }).collect();
    let writes_colour = |f: usize| {
        let end = img.function_bounds(f).map_or(f, |b| b.1.min(f + 0x100));
        (f..end.saturating_sub(20)).any(|a| {
            let b = bytes(a, 20);
            b[..2] == [0xc7, 0x80] && b[6..10] == [1, 0, 0, 0] && b[10..13] == [0x0f, 0x10, 0x06] && b[13..16] == [0x0f, 0x11, 0x80] && disp(a + 16) == disp(a + 2).wrapping_add(4)
        })
    };
    let colours: Vec<usize> = img
        .find_text_hex(pat.trim())
        .into_iter()
        .filter(|&f| f != set_colour && callee(img, f + first) == Some(hsla))
        .filter(|&f| callee(img, f + second).is_some_and(|to| style_of(img, to) == Some(kind) && writes_colour(to)))
        .collect();
    let [colour] = colours[..] else { return Err(format!("a border's colour: {} found", colours.len())) };
    Ok(Bar {
        border: std::mem::transmute::<usize, unsafe extern "win64" fn(usize) -> usize>(border),
        colour: std::mem::transmute::<usize, unsafe extern "win64" fn(usize, u32) -> usize>(colour),
        subtle,
    })
}

/// What `setup` found
struct Found {
    pair: usize,
    /// The register that holds the address of the message's id at C (r12 to r15)
    id_reg: Register,
    colour: usize,
    style: usize,
    column: usize,
    /// rbp offsets in the text builder: its style, its context
    style_at: u8,
    ctx_at: u8,
    render: Option<usize>,
    calls: Calls,
}

/// Where calling `f` ends up when it's just a jump to another function
unsafe fn past_jumps(img: &Image, mut f: usize) -> usize {
    for _ in 0..4 {
        if !img.contains(f) || *(f as *const u8) != 0xe9 {
            break;
        }
        f = img.rel32_target(f + 1);
    }
    f
}

/// The register that holds the address of the message's id when C runs, one that calls keep. The
/// name's format takes the id through it after the marker (`mov [r8],REG`), and it's set before C
/// (`lea REG,[MSG+0x1f8]`) from the message, the content's first argument.
unsafe fn id_register(img: &Image, pair: usize, marker_at: usize) -> Option<Register> {
    let used = (marker_at + 5..marker_at + 0x25).find(|&a| matches!(bytes(a, 3), [0x4d, 0x89, modrm] if modrm & 0xc7 == 0 && modrm >> 3 >= 4))?;
    let n = *((used + 2) as *const u8) >> 3;
    let reg = Register::R8 + n as u32;
    let set = (pair.saturating_sub(0x300)..pair).rev().find(|&a| match bytes(a, 7) {
        [0x4c | 0x4d, 0x8d, modrm, 0xf8, 0x01, 0x00, 0x00] => modrm & 0xf8 == 0x80 | n << 3 && modrm & 7 != 4,
        _ => false,
    })?;
    let message = Register::RAX + (((*(set as *const u8) & 1) << 3) | (*((set + 2) as *const u8) & 7)) as u32;
    let start = img.function_start(pair)?;
    let flow = Flow::of(img, pair)?;
    let ok = flow.holding(start, set, Register::RCX).contains(&message) && [pair, used].iter().all(|&to| flow.holding(set + 7, to, reg).contains(&reg));
    ok.then_some(reg)
}

unsafe fn find(img: &Image) -> Result<Found, String> {
    let call = |at: usize| img.rel32_target(at + 1);
    let is_call = |at: usize| img.contains(at) && *(at as *const u8) == 0xe8;

    // C: the content's edited pair, its clone, the marker, and the marker's names
    let pair = one(img, PAIR, "the content's edited marker")?;
    let context = pair + CONTEXT_AT;
    let marker_at = match bytes(context, 8) {
        [0x4c, 0x8b, 0x85, .., 0xe8] => context + 7,
        [0x49 | 0x4d, 0x89, modrm, 0xe8, ..] if modrm & 0xc7 == 0xc0 => context + 3,
        _ => return Err("the content's edited marker isn't called as this was made for".into()),
    };
    for at in [pair + 0x15, marker_at, marker_at + ID_AT, marker_at + AUTOMATION_ID_AT] {
        if !is_call(at) {
            return Err("the content's calls aren't the ones this was made for".into());
        }
    }
    let id_reg = id_register(img, pair, marker_at).ok_or("the content doesn't keep the message's id where this was made for")?;
    let fmt = marker_at + NAME_FMT_AT;
    let fmt_ok = bytes(fmt, 3) == [0x48, 0x8d, 0x15] && {
        let s = img.rel32_target(fmt + 3);
        img.contains(s) && bytes(s, 0x20).windows(15).any(|w| w == b"message-edited-")
    };
    if !fmt_ok {
        return Err("the marker isn't named \"message-edited-\" where this was made for".into());
    }
    let clone = call(pair + 0x15);
    let marker = call(marker_at);

    // D: the marker element's colour (in the function the marker calls), and its text's address
    let colour = one(img, COLOUR, "the edited marker's colour")?;
    let element = img.function_start(colour).ok_or("the edited marker's colour has no function")?;
    let marker_end = img.function_bounds(marker).map_or(marker + 0x100, |b| b.1.min(marker + 0x400));
    if !(marker..marker_end).any(|a| is_call(a) && call(a) == element) {
        return Err("the edited marker isn't made as this was made for".into());
    }
    if img.find_back(colour, 0x180, &TEXT_ARG).is_none() {
        return Err("the edited marker's text isn't where this was made for".into());
    }
    let muted = std::ptr::read_unaligned((colour + 2) as *const u32) as usize;
    // Their places in this build's theme colours
    let index = |name: &[u8]| img.token_index(name).ok_or("the theme's colour names weren't found");
    let (muted_i, critical_i) = (index(b"chat-text-muted")?, index(b"text-feedback-critical")?);
    let colours = muted.checked_sub(muted_i * 4).ok_or("the edited marker's colour isn't chat-text-muted")?;
    let critical = u32::try_from(colours + critical_i * 4).map_err(|_| "colour offset")?;
    // The div the marker element starts from (`mov [rbp-0xb],bl; call div`, its first call), and
    // Hsla from a colour (the colour setter's `lea rcx,[rbp+?]; call hsla`). Not next_call: both
    // keep an argument at [rbp-0x18] first, whose encoding ends in an e8 byte.
    let call_after = |from: usize, max: usize, prefix: &[u8]| {
        (from..from + max).find(|&a| bytes(a, prefix.len()) == prefix && is_call(a + prefix.len())).map(|a| call(a + prefix.len()))
    };
    let div = call_after(element, 0x60, &[0x88, 0x5d, 0xf5]).ok_or("the marker element's div wasn't found")?;
    if !is_call(colour + 0x14) {
        return Err("the edited marker's colour isn't set as this was made for".into());
    }
    // `lea rcx,[rbp+disp8]` is 4 bytes
    let set_colour = past_jumps(img, call(colour + 0x14));
    if !img.contains(set_colour) || !img.contains(set_colour + 0x40) {
        return Err("the edited marker's colour isn't set as this was made for".into());
    }
    let hsla = (set_colour..set_colour + 0x30).find(|&a| bytes(a, 3) == [0x48, 0x8d, 0x4d] && is_call(a + 4)).map(|a| call(a + 4));
    let hsla = hsla.ok_or("Hsla from a colour wasn't found")?;

    // E: the message's text style colour, in the text builder (r13 the message)
    let style = one(img, STYLE, "the message text's colour")?;
    let (start, end) = img.function_bounds(style).ok_or("the message text's builder has no function")?;
    let style_at = *((style + 10) as *const u8);
    let ctx_at = *((style + 14) as *const u8);
    let id_read = (style..end.min(style + 0x400)).find(|&a| bytes(a, R13_ID.len()) == R13_ID).ok_or("the message text's id wasn't found")?;
    let render = (id_read..id_read + 0x60).find(|&a| bytes(a, RENDER.len()) == RENDER).map(|a| call(a + 3));

    // N: the text into the message's column, after it's rendered
    let into: Vec<usize> = img.find_text_hex(INTO_COLUMN).into_iter().filter(|&a| a > style && a < end).collect();
    let [into] = into[..] else { return Err("the message's text isn't added to its column as this was made for".into()) };
    let column = into + 14;
    let child = call(into + 20);
    // (2.0.102203 calls div through a jump to it here, not in the marker element)
    let calls = img.calls_in(start, end);
    let has = |f: usize| calls.iter().any(|&c| past_jumps(img, c) == past_jumps(img, f));
    if !has(div) || !has(hsla) {
        return Err("the message text's builder isn't the one this was made for".into());
    }

    // flex: what the text builder calls first on a div it just made; flex-direction: column, what
    // Phoenix calls most right after it
    let (flex_called, flex, flex_is) = find_flex(img, &calls, div).ok_or("display: flex wasn't found")?;
    let is_column = |f: usize| setter(img, f).is_some_and(|s| s.style == flex_is.style && s.field != flex_is.field && s.value == COLUMN);
    let col = img.memo_addrs(&format!("flexcol:{:x}", flex - img.base), is_column, || column_setter(img, [flex_called, flex], flex_is).into_iter().collect());
    let col = *col.first().ok_or("flex-direction: column wasn't found")?;

    // Without these notes are plain markers
    let element_end = img.function_bounds(element).map_or(colour + 0x100, |b| b.1);
    let look = match img.token_index(b"border-subtle").and_then(|i| u32::try_from(colours + i * 4).ok()) {
        Some(subtle) => find_look(img, element, element_end, colour, past_jumps(img, div), past_jumps(img, hsla), flex_is, muted as u32, subtle),
        None => Err("border-subtle wasn't found".into()),
    };

    let t = std::mem::transmute::<usize, unsafe extern "win64" fn(usize) -> usize>;
    let calls = Calls {
        clone: std::mem::transmute::<usize, unsafe extern "win64" fn(*mut usize, *const usize)>(clone),
        child: std::mem::transmute::<usize, unsafe extern "win64" fn(usize, usize) -> usize>(child),
        id: std::mem::transmute::<usize, unsafe extern "win64" fn(usize, *mut usize) -> usize>(call(marker_at + ID_AT)),
        automation_id: std::mem::transmute::<usize, unsafe extern "win64" fn(usize, *mut usize) -> usize>(call(marker_at + AUTOMATION_ID_AT)),
        marker: std::mem::transmute::<usize, unsafe extern "win64" fn(*mut usize, *mut usize, usize) -> usize>(marker),
        div: std::mem::transmute::<usize, unsafe extern "win64" fn() -> usize>(div),
        flex: t(flex),
        column: t(col),
        hsla: std::mem::transmute::<usize, unsafe extern "win64" fn(*mut [f32; 4], u32)>(hsla),
        flag: 0,
        ptr_slot: 0,
        critical,
        look,
    };
    Ok(Found { pair, id_reg, colour, style: style + 7, column, style_at, ctx_at, render, calls })
}

unsafe fn setup(img: &Image, apply: bool) -> Result<(), String> {
    let f = find(img)?;
    let look = notes_look(&f.calls.look);
    log(&format!("notes: {look} (a column is made by {:#x}, {:#x})", f.calls.flex as usize - img.base, f.calls.column as usize - img.base));
    if !apply {
        println!("  notes   {look}");
        return Ok(());
    }
    let cave = alloc_near(img.base).ok_or("no memory near Phoenix's code")? as usize;
    let fn_slot = cave + 0xf00;
    let flag = cave + 0xf08;
    let ptr_slot = cave + 0xf10;
    let colour_slot = cave + 0xf18;
    let child_slot = cave + 0xf20;
    let notes_slot = cave + 0xf28;
    *(fn_slot as *mut usize) = label_for as *const () as usize;
    *(colour_slot as *mut usize) = text_colour as *const () as usize;
    *(child_slot as *mut usize) = f.calls.child as usize;
    *(notes_slot as *mut usize) = notes_into as *const () as usize;
    *(flag as *mut u8) = 0;
    *(ptr_slot as *mut usize) = 0;
    let slots = Slots { label_for: fn_slot, flag, ptr: ptr_slot, colour: colour_slot, child: child_slot, notes: notes_slot };
    let pair_insn: [u8; 7] = bytes(f.pair, 7).try_into().unwrap();
    let style_insns: [u8; 8] = bytes(f.style, 8).try_into().unwrap();
    let code = assemble(cave, &f, pair_insn, style_insns, f.calls.critical, &slots)?;
    let _ = CALLS.set(Calls { flag, ptr_slot, ..f.calls });
    std::ptr::copy_nonoverlapping(code.code.as_ptr(), cave as *mut u8, code.code.len());
    let _ = FlushInstructionCache(GetCurrentProcess(), Some(cave as *const std::ffi::c_void), 0x1000);
    let _ = PHX.set((img.base, img.text.0, img.text.0 + img.text.1));
    // The colour first: patch C only ever sets the flag once D is there to clear it
    redirect(f.colour, 6, code.d)?;
    redirect(f.pair, 7, code.c)?;
    redirect(f.style, 8, code.e)?;
    redirect(f.column, 11, code.n)?;
    // Only to log where a message with notes is rendered from: never stops the rest
    if let Some(r) = f.render {
        if let Err(e) = crate::hook::install(&RENDER_HOOK, std::mem::transmute::<usize, RenderFn>(r), render_hook as RenderFn) {
            log(&format!("notes: the renderer's hook didn't go in: {e}"));
        }
    }
    log(&format!(
        "pages: plugins' message labels and notes are drawn by Phoenix ({:#x}, {:#x}, {:#x}, {:#x})",
        f.pair - img.base,
        f.colour - img.base,
        f.style - img.base,
        f.column - img.base
    ));
    Ok(())
}

/// The cave's data slots
struct Slots {
    label_for: usize,
    flag: usize,
    ptr: usize,
    colour: usize,
    child: usize,
    notes: usize,
}

/// The cave's code and each patch's entry in it
struct Code {
    code: Vec<u8>,
    c: usize,
    d: usize,
    e: usize,
    n: usize,
}

const PUSH: [u8; 11] = [0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]; // push rax rcx rdx r8-r11
const POP: [u8; 11] = [0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58]; // pop r11-r8 rdx rcx rax

fn align(a: &mut Asm) {
    while a.buf.len() % 16 != 0 {
        a.raw(&[0xcc]);
    }
}

/// The cave's code at `cave`. `pair_insn` is C's `mov rdx,[rbp+X]`, `style_insns` E's
/// `movaps [rbp+S],xmm0; mov rsi,[rbp+C]`.
fn assemble(cave: usize, f: &Found, pair_insn: [u8; 7], style_insns: [u8; 8], critical: u32, s: &Slots) -> Result<Code, String> {
    let mut a = Asm { base: cave, buf: Vec::new() };
    // C: the edited pair's address goes in rdx; a labelled message gets Evi's instead. id_reg is
    // the address of the message's id.
    let c = a.here();
    a.raw(&PUSH);
    a.raw(&[0x48, 0x83, 0xec, 0x28]); // sub rsp,0x28
    // mov rcx,[id_reg]: the message id
    a.raw(match f.id_reg {
        Register::R12 => &[0x49, 0x8b, 0x0c, 0x24],
        Register::R13 => &[0x49, 0x8b, 0x4d, 0x00],
        Register::R14 => &[0x49, 0x8b, 0x0e],
        Register::R15 => &[0x49, 0x8b, 0x0f],
        _ => return Err("the message's id is in a register this wasn't made for".into()),
    });
    a.rip(&[0xff, 0x15], s.label_for, &[])?; // call [label_for]
    a.raw(&[0x48, 0x83, 0xc4, 0x28]); // add rsp,0x28
    a.rip(&[0x48, 0x89, 0x05], s.ptr, &[])?; // mov [ptr],rax
    a.raw(&POP);
    a.rip(&[0x48, 0x83, 0x3d], s.ptr, &[0x00])?; // cmp qword [ptr],0
    a.raw(&[0x74, 7 + 7 + 5]); // je none
    a.rip(&[0x48, 0x8b, 0x15], s.ptr, &[])?; // mov rdx,[ptr]: Evi's pair
    a.rip(&[0xc6, 0x05], s.flag, &[0x01])?; // mov byte [flag],1
    a.jmp(f.pair + 7)?;
    // none:
    a.raw(&pair_insn); // mov rdx,[rbp+X]: Phoenix's
    a.rip(&[0xc6, 0x05], s.flag, &[0x00])?; // mov byte [flag],0
    a.jmp(f.pair + 7)?;

    // D: the marker's colour; for Evi's, red and the label's text in place of "(edited)" (the
    // marker's third argument, a SmolStr Phoenix moves into the marker: its address is at [rbp-0x18])
    align(&mut a);
    let d = a.here();
    a.raw(bytes_of(f.colour, 6)); // mov edx,[rsi+muted]
    a.rip(&[0x80, 0x3d], s.flag, &[0x00])?; // cmp byte [flag],0
    let je_at = a.buf.len();
    a.raw(&[0x74, 0x00]); // je back (its distance is filled in below)
    let body = a.buf.len();
    a.rip(&[0xc6, 0x05], s.flag, &[0x00])?; // mov byte [flag],0
    a.raw(&[0x50]); // push rax
    a.rip(&[0x48, 0x8b, 0x05], s.ptr, &[])?; // mov rax,[ptr]
    a.raw(&[0x80, 0x78, 0x48, 0x00]); // cmp byte [rax+0x48],0: tooltip only?
    let je2_at = a.buf.len();
    a.raw(&[0x74, 0x00]); // je done (filled in below)
    let body2 = a.buf.len();
    a.raw(&[0x80, 0x78, 0x48, 0x02]); // cmp byte [rax+0x48],2: a note, Phoenix's colour
    a.raw(&[0x74, 0x06]); // je text
    a.raw(&[0x8b, 0x96]); // mov edx,[rsi+critical]
    a.raw(&critical.to_le_bytes());
    // text:
    a.raw(&[0x51, 0x41, 0x50]); // push rcx r8
    a.raw(&[0x48, 0x8b, 0x4d, 0xe8]); // mov rcx,[rbp-0x18]
    a.raw(&[0x4c, 0x8b, 0x40, 0x30, 0x4c, 0x89, 0x01]); // mov r8,[rax+0x30]; mov [rcx],r8
    a.raw(&[0x4c, 0x8b, 0x40, 0x38, 0x4c, 0x89, 0x41, 0x08]); // mov r8,[rax+0x38]; mov [rcx+8],r8
    a.raw(&[0x4c, 0x8b, 0x40, 0x40, 0x4c, 0x89, 0x41, 0x10]); // mov r8,[rax+0x40]; mov [rcx+0x10],r8
    a.raw(&[0x41, 0x58, 0x59]); // pop r8 rcx
    a.buf[je2_at + 1] = u8::try_from(a.buf.len() - body2).map_err(|_| "jump too far")?;
    // done:
    a.raw(&[0x58]); // pop rax
    a.buf[je_at + 1] = u8::try_from(a.buf.len() - body).map_err(|_| "jump too far")?;
    a.jmp(f.colour + 6)?;

    // E: the text style's colour is settled; a labelled message's text is red. r13 is the message.
    align(&mut a);
    let e = a.here();
    a.raw(&style_insns); // movaps [rbp+S],xmm0; mov rsi,[rbp+C]: rsi is the context
    a.raw(&PUSH);
    a.raw(&[0x48, 0x83, 0xec, 0x28]); // sub rsp,0x28
    a.raw(&[0x49, 0x8b, 0x8d, 0xf8, 0x01, 0x00, 0x00]); // mov rcx,[r13+0x1f8]: the message id
    a.raw(&[0x48, 0x8d, 0x55, f.style_at]); // lea rdx,[rbp+S]: the colour
    a.raw(&[0x49, 0x89, 0xf0]); // mov r8,rsi
    a.rip(&[0xff, 0x15], s.colour, &[])?; // call [text_colour]
    a.raw(&[0x48, 0x83, 0xc4, 0x28]); // add rsp,0x28
    a.raw(&POP);
    a.jmp(f.style + 8)?;

    // N: the text (rax) goes into the column (rsi); then the message's notes after it. Nothing
    // else is live across the original call, so after it only rax counts.
    align(&mut a);
    let n = a.here();
    a.raw(&[0x48, 0x89, 0xf1, 0x48, 0x89, 0xc2]); // mov rcx,rsi; mov rdx,rax
    a.rip(&[0xff, 0x15], s.child, &[])?; // call [child]: rax = the column, the text in it
    a.raw(&[0x48, 0x89, 0xc1]); // mov rcx,rax
    a.raw(&[0x49, 0x8b, 0x95, 0xf8, 0x01, 0x00, 0x00]); // mov rdx,[r13+0x1f8]: the message id
    a.raw(&[0x4c, 0x8b, 0x45, f.ctx_at]); // mov r8,[rbp+C]: the context
    a.rip(&[0xff, 0x15], s.notes, &[])?; // call [notes_into]: rax = the column
    a.jmp(f.column + 11)?;
    if a.buf.len() > 0xf00 {
        return Err("cave too big".into());
    }
    Ok(Code { code: a.buf, c, d, e, n })
}

/// `n` bytes of Phoenix's code at `at` (D's original instruction), or of a made-up layout's in tests
fn bytes_of(at: usize, n: usize) -> &'static [u8] {
    if cfg!(test) {
        &[0x8b, 0x96, 0x10, 0x05, 0x00, 0x00][..n]
    } else {
        unsafe { bytes(at, n) }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn smol_inline_and_static() {
        let s = super::smol("Deleted 6:17 AM");
        assert_eq!(s[0], 15);
        assert_eq!(&s[1..16], b"Deleted 6:17 AM");
        let long: &'static str = "Deleted Saturday, December 13";
        assert_eq!(super::smol(long)[0], 0x18);
    }

    #[test]
    fn kept_texts_are_shared_and_limited() {
        let mut kept = super::Kept::default();
        let a = kept.intern("one", 3, 10).unwrap();
        // The same text is the same str, kept once
        assert!(std::ptr::eq(a, kept.intern(&String::from("one"), 3, 10).unwrap()));
        assert_eq!((kept.seen.len(), kept.bytes), (1, 3));
        // Too many bytes together, then as many as fit
        assert_eq!(kept.intern("12345678", 3, 10), None);
        assert_eq!((kept.seen.len(), kept.bytes), (1, 3));
        assert_eq!(kept.intern("1234567", 3, 10), Some("1234567"));
        assert_eq!(kept.intern("x", 3, 10), None);
        // Too many texts, however short
        assert_eq!(kept.intern("", 3, 10), Some(""));
        for i in 0..100 {
            assert_eq!(kept.intern(&format!("more {i}"), 3, usize::MAX), None);
        }
        assert_eq!((kept.seen.len(), kept.bytes), (3, 10));
        // What's kept is still found when it's full
        assert!(std::ptr::eq(a, kept.intern("one", 3, 10).unwrap()));
    }

    /// Writes the cave for a made-up layout to %TEMP%/evi_label_cave.bin (checked by disassembly)
    #[test]
    fn cave_assembles() {
        let cave = 0x1_4000_0000usize - 0x20_0000;
        // Never called: any non-null address
        let nop = 0x1000usize;
        let calls = super::Calls {
            clone: unsafe { std::mem::transmute::<usize, _>(nop) },
            child: unsafe { std::mem::transmute::<usize, _>(nop) },
            id: unsafe { std::mem::transmute::<usize, _>(nop) },
            automation_id: unsafe { std::mem::transmute::<usize, _>(nop) },
            marker: unsafe { std::mem::transmute::<usize, _>(nop) },
            div: unsafe { std::mem::transmute::<usize, _>(nop) },
            flex: unsafe { std::mem::transmute::<usize, _>(nop) },
            column: unsafe { std::mem::transmute::<usize, _>(nop) },
            hsla: unsafe { std::mem::transmute::<usize, _>(nop) },
            flag: 0,
            ptr_slot: 0,
            critical: 0xd20,
            look: Err(String::new()),
        };
        let f = super::Found { pair: 0x1_47f7_dcdd, id_reg: super::Register::R15, colour: 0x1_4817_5031, style: 0x1_47e6_8e28, column: 0x1_47e6_923d, style_at: 0x70, ctx_at: 0xf0, render: None, calls };
        let s = super::Slots { label_for: cave + 0xf00, flag: cave + 0xf08, ptr: cave + 0xf10, colour: cave + 0xf18, child: cave + 0xf20, notes: cave + 0xf28 };
        let pair = [0x48, 0x8b, 0x95, 0xc8, 0x03, 0x00, 0x00];
        let style = [0x0f, 0x29, 0x45, 0x70, 0x48, 0x8b, 0x75, 0xf0];
        let code = super::assemble(cave, &f, pair, style, 0xd20, &s).unwrap();
        assert_eq!(code.c, cave);
        assert!(code.d > code.c && code.e > code.d && code.n > code.e && code.n < cave + code.code.len());
        std::fs::write(std::env::temp_dir().join("evi_label_cave.bin"), &code.code).unwrap();
        // mov rcx,[r15]; in 2.0.102203 the id's address is in r14, and only that differs
        assert_eq!(code.code[15..18], [0x49, 0x8b, 0x0f]);
        let now = super::assemble(cave, &super::Found { id_reg: super::Register::R14, ..f }, pair, style, 0xd20, &s).unwrap();
        assert_eq!(now.code[15..18], [0x49, 0x8b, 0x0e]);
        assert!(now.code[..15] == code.code[..15] && now.code[18..] == code.code[18..]);
    }

    #[test]
    fn a_version_is_a_time_and_its_text() {
        use super::Shown::*;
        let lines = [("Edited from", "Edited from", false), ("6:57 PM", "6:57 PM", false), ("one\ntwo", "one\ntwo", true)];
        assert_eq!(super::shown(&lines), [Caption("Edited from"), Version { at: "6:57 PM", tip: "6:57 PM", body: "one\ntwo" }]);
        assert_eq!(super::shown(&[("old (edited)", "6:57 PM", false)]), [Marker("old (edited)", "6:57 PM")]);
    }

    #[test]
    fn version_time_keeps_its_tooltip() {
        let lines = [("6:57 PM", "Saturday, December 13", false), ("one\n  two", "one\n  two", true)];
        let version = super::Shown::Version { at: "6:57 PM", tip: "Saturday, December 13", body: "one\n  two" };
        assert_eq!(super::shown(&lines), [version]);
        // As a plain marker too, on one line
        assert_eq!(super::as_marker(version), ("6:57 PM\u{a0}\u{a0}one   two".to_string(), "Saturday, December 13"));
    }

    #[test]
    fn two_notes_in_a_row() {
        use super::Shown::*;
        // Two plain ones: only the one right before the text is its time
        let plain = [("a", "a", false), ("b", "b", false), ("text", "text", true)];
        assert_eq!(super::shown(&plain), [Caption("a"), Version { at: "b", tip: "b", body: "text" }]);
        // Two formatted ones: the second has no time, and keeps its lines
        let formatted = [("b", "b", false), ("text", "text", true), ("x\ny", "x\ny", true)];
        assert_eq!(super::shown(&formatted), [Version { at: "b", tip: "b", body: "text" }, Body("x\ny")]);
        assert_eq!(super::as_marker(Body("x\ny")).0, "x y");
    }

    #[test]
    fn note_text_is_normalised() {
        assert_eq!(super::note_text(" one\r\ntwo\tthree\r", false), "one two three");
        assert_eq!(super::note_text("\r\n \n    let a;\r\n\tlet b;  \r\rend \n\t\n", true), "    let a;\n    let b;\n\nend");
        assert_eq!(super::note_text(" \r\n\t\n", true), "");
        assert_eq!(super::note_text(" \r\n\t\n", false), "");
    }

    #[test]
    fn long_versions_are_whole() {
        let lines = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join("\n");
        assert_eq!(super::note_text(&lines(super::MOST_LINES), true), lines(super::MOST_LINES));
        // The rest goes on in the last line: nothing is left out
        let long = super::note_text(&lines(4000).replace("\n300\n", "\n\n  300\n"), true);
        assert_eq!(long.split('\n').count(), super::MOST_LINES);
        assert_eq!(long.split_whitespace().collect::<Vec<_>>().join("\n"), lines(4000));
        assert!(long.contains("299 300 301"));
    }

    #[test]
    fn a_setter_says_what_it_writes() {
        let tail = [0x90, 0xc6, 0x80, 0x78, 0x02, 0x00, 0x00, 0x01, 0x48, 0x8b, 0x45, 0xf0];
        assert_eq!(super::setter_tail(&tail), Some((1, 0x278)));
        let mut other = tail;
        other[1] = 0xc7;
        assert_eq!(super::setter_tail(&other), None);
        assert_eq!(super::setter_tail(&tail[..11]), None);
    }

    /// The counts are 2.0.102170's; the places are made up, as another build could have them
    #[test]
    fn column_is_what_follows_flex_not_position() {
        let s = |field, value| super::Setter { style: 7, field, value };
        let flex = s(0x30, 1);
        let mut after = std::collections::HashMap::from([
            ((1, s(0x44, 4)), 254), // align-items: center
            ((2, s(0x40, 1)), 227), // flex-direction: column
            ((3, s(0x41, 1)), 40),  // flex-wrap: wrap
            ((4, s(0x12, 1)), 2),   // position: absolute
            ((5, super::Setter { style: 8, field: 0x40, value: 1 }), 900), // another element's
        ]);
        assert_eq!(super::pick_column(flex, &after), Some(2));
        // Not clear: no lines rather than lines in the wrong place
        after.insert((3, s(0x41, 1)), 100);
        assert_eq!(super::pick_column(flex, &after), None);
        assert_eq!(super::pick_column(flex, &std::collections::HashMap::new()), None);
    }

    /// A made-up Phoenix: a PE header and 0x1000 bytes of code at 0x1000
    struct Made(Vec<u8>);

    impl Made {
        const DIV: usize = 0x1100;
        const STYLE: usize = 0x1180;
        const FLEX: usize = 0x1200;
        const COLUMN: usize = 0x1280;
        /// Jumps to those
        const TO_DIV: usize = 0x1300;
        const TO_FLEX: usize = 0x1310;
        const TO_COLUMN: usize = 0x1320;
        const CALLER: usize = 0x1400;

        fn new() -> Made {
            let mut m = Made(vec![0xcc; 0x2000]);
            m.0[..0x1000].fill(0);
            m.put(0x3c, &0x80u32.to_le_bytes());
            m.put(0x80, b"PE\0\0");
            m.put(0x86, &1u16.to_le_bytes()); // sections
            m.put(0x94, &0xf0u16.to_le_bytes()); // the optional header's size
            m.put(0x98 + 56, &0x2000u32.to_le_bytes()); // the image's size
            let section = 0x98 + 0xf0;
            m.put(section, b".text");
            m.put(section + 8, &0x1000u32.to_le_bytes());
            m.put(section + 12, &0x1000u32.to_le_bytes());
            m.put(section + 36, &0x6000_0020u32.to_le_bytes());
            m.setter(Self::FLEX, 0x30);
            m.setter(Self::COLUMN, 0x40);
            m.go(0xe9, Self::TO_DIV, Self::DIV);
            m.go(0xe9, Self::TO_FLEX, Self::FLEX);
            m.go(0xe9, Self::TO_COLUMN, Self::COLUMN);
            m
        }
        fn put(&mut self, at: usize, b: &[u8]) {
            self.0[at..at + b.len()].copy_from_slice(b);
        }
        /// A call (e8) or jump (e9) at `at`
        fn go(&mut self, op: u8, at: usize, to: usize) {
            self.put(at, &[op]);
            self.put(at + 1, &(to as i32 - at as i32 - 5).to_le_bytes());
        }
        /// A setter that writes 1 to `field`
        fn setter(&mut self, at: usize, field: u8) {
            self.put(at, &super::SETTER_HEAD);
            self.go(0xe8, at + 0x1c, Self::STYLE);
            self.put(at + 0x21, &[0x90, 0xc6, 0x80, field, 0, 0, 0, 1, 0x48, 0x8b, 0x45, 0xf0]);
        }
        fn img(&self) -> super::Image {
            unsafe { super::Image::at(self.0.as_ptr() as usize) }.unwrap()
        }
    }

    #[test]
    fn flex_is_found_through_a_jump() {
        for (div, flex, column) in [(Made::DIV, Made::FLEX, Made::COLUMN), (Made::TO_DIV, Made::TO_FLEX, Made::TO_COLUMN)] {
            let mut m = Made::new();
            for i in 0..12 {
                let at = Made::CALLER + i * 0x40;
                m.go(0xe8, at, div);
                m.go(0xe8, at + 8, flex);
                m.go(0xe8, at + 16, column);
            }
            let img = m.img();
            let b = img.base;
            unsafe {
                let calls = img.calls_in(b + Made::CALLER, b + Made::CALLER + 0x40);
                // The marker element calls div itself
                let (called, f, is) = super::find_flex(&img, &calls, b + Made::DIV).unwrap();
                assert_eq!((called, f), (b + flex, b + Made::FLEX));
                assert_eq!(is, super::Setter { style: b + Made::STYLE, field: 0x30, value: 1 });
                assert_eq!(super::column_setter(&img, [called, f], is), Some(b + Made::COLUMN));
            }
        }
    }

    #[test]
    fn targets_outside_the_image_are_ignored() {
        let mut m = Made::new();
        m.go(0xe8, Made::CALLER, Made::DIV);
        // An e8 inside an instruction, between the two
        m.put(Made::CALLER + 5, &[0xe8, 0x00, 0xff, 0xff, 0x7f]);
        m.go(0xe8, Made::CALLER + 10, Made::FLEX);
        let img = m.img();
        let b = img.base;
        unsafe {
            let calls = img.calls_in(b + Made::CALLER, b + Made::CALLER + 0x40);
            assert_eq!(calls, [b + Made::DIV, b + Made::FLEX]);
            assert_eq!(super::find_flex(&img, &calls, b + Made::DIV).map(|f| f.1), Some(b + Made::FLEX));
            assert_eq!(super::callee(&img, b + Made::CALLER), Some(b + Made::DIV));
            assert_eq!(super::callee(&img, b + Made::CALLER + 5), None);
        }
    }

    #[test]
    fn check_says_how_notes_look() {
        assert_eq!(super::notes_look(&Err("no size".into())), "plain markers, not styled: no size");
    }
}
