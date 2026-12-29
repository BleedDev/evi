//! What cover.rs goes by in Phoenix's frames: DM rows, server bar bubbles, chat headers, DM calls
//! and the picture viewer's picture, sender and thumbnails. As Phoenix builds one, Evi adds a box all over it
//! whose background says whose it is; frame.rs reads them back and makes them unseen. Each gets one,
//! so a chat named later is found in what Phoenix draws again from its cache.

use super::*;
use crate::cover::Kind;
use crate::native_rows::{self, lists::Arena};

static READY: AtomicBool = AtomicBool::new(false);
/// Everything on the screen was made with its box. On a Phoenix that has to be searched, frames can
/// only be read a while after it started: then it's all made again once
static WHOLE: AtomicBool = AtomicBool::new(false);
static AGAIN: AtomicBool = AtomicBool::new(false);
static BROKEN: AtomicBool = AtomicBool::new(false);
static PLANTED: AtomicBool = AtomicBool::new(false);
/// The viewer's boxes need an id, as the others have their channel's
const NO_CHANNEL: u64 = 1;

/// Where a row, a bubble's line, the viewer's sender and its thumbnails become elements: `(out, div)`
const ROW_ANY: usize = 0x0cff_cad0;
const BUBBLE_ANY: usize = 0x0b61_2f00;
const AUTHOR_ANY: usize = 0x0cff_dc80;
/// Where a header, a call and the viewer's picture get a child: `(out, div, child)`
const HEADER_CHILD: usize = 0x0b1e_50f0;
/// Where their builders keep the channel's id. A header's is an `Option`: 1 before it when there's one
const ROW_CHANNEL: usize = 0x015a_dc69;
const BUBBLE_CHANNEL: usize = 0x026b_6e6f;
const HEADER_SOME: usize = 0x0677_908c;
const HEADER_CHANNEL: usize = 0x0677_9093;
const CALL_CHANNEL: usize = 0x047f_9691;

pub(super) fn group() -> Group {
    Group {
        name: "native_stream_entries",
        active: &READY,
        sites: vec![
            Site::with(0x015b_2947, ROW_ANY, row as *const (), &[Extra::Value(Arg::R8, ROW_CHANNEL)]),
            Site::with(0x026b_8365, BUBBLE_ANY, bubble as *const (), &[Extra::Value(Arg::R8, BUBBLE_CHANNEL)]),
            Site::with(0x0677_e0a2, HEADER_CHILD, header as *const (), &[Extra::Address(Arg::R9, HEADER_SOME)]),
            Site::with(0x047f_b80b, HEADER_CHILD, call as *const (), &[Extra::Value(Arg::R9, CALL_CHANNEL)]),
            Site::new(0x0548_ba60, HEADER_CHILD, picture as *const ()),
            Site::new(0x0548_3f7d, AUTHOR_ANY, viewer_part as *const ()),
            Site::new(0x0549_04a3, AUTHOR_ANY, viewer_part as *const ()),
        ],
        hook: None,
        uses: &[],
        layout: Layout { apart: &[(HEADER_SOME, HEADER_CHANNEL)], ..Default::default() },
        data: &[(0x1427_3180, b"dm-row-frame"), (0x143c_8fd8, b"rail-dm-{}-{}"), (0x14b2_8fe9, b"channel-header"), (0x1470_9335, b"dm-call-tray-controls"), (0x1485_fee8, b"media-viewer-media"), (0x1485_f114, b"media-viewer-author-styled"), (0x1486_3da9, b"media-viewer-gallery-scroll")],
        evidence: &[
            // The DM row: its channel, and its outer box getting its content and being returned
            (0x015a_dc65, &[0x48, 0x8b, 0x41, 0x58, 0x48, 0x89, 0x85, 0x20, 0x17, 0, 0]),
            (0x015b_290e, &[0x48, 0x8d, 0x8d, 0x50, 7, 0, 0, 0x48, 0x8d, 0x95, 0x50, 0x15, 0, 0, 0x49, 0x89, 0xf0]),
            (0x015b_2939, &[0x48, 0x8d, 0x95, 0x50, 7, 0, 0, 0x48, 0x8b, 0x8d, 0x20, 0x16, 0, 0]),
            // The server bar's DM: its channel and count, and the line its bubble is put in
            (0x026b_6e62, &[0x49, 0x8b, 0, 0x41, 0x8b, 0x48, 8, 0x89, 0x8d, 0x18, 6, 0, 0, 0x48, 0x89, 0x85, 8, 6, 0, 0]),
            (0x026b_833f, &[0x48, 0x8d, 0x4d, 0x58, 0x48, 0x8d, 0x95, 0xc0, 1, 0, 0, 0x49, 0x89, 0xf0]),
            (0x026b_835a, &[0x48, 0x8d, 0x8d, 0xe0, 4, 0, 0, 0x48, 0x8d, 0x55, 0x58]),
            // The chat's header: its channel, and its box being what's returned
            (0x0677_908c, &[0x4c, 0x89, 0x85, 0xc0, 0x1e, 0, 0, 0x4c, 0x89, 0x8d, 0xc8, 0x1e, 0, 0]),
            (0x0677_9253, &[0x48, 0x8b, 0x85, 0xc8, 0x1e, 0, 0, 0x48, 0x8d, 0x95, 0xc0, 0x13, 0, 0, 0x48, 0x89, 0x85, 0xa8, 0x1e, 0, 0]),
            (0x0677_e094, &[0x48, 0x8d, 0x95, 0x10, 8, 0, 0, 0x48, 0x8b, 0x8d, 0xd0, 0x1e, 0, 0]),
            // The DM call: its channel, and the box that gets its controls
            (0x047f_968d, &[0x49, 0x8b, 0x40, 0x48, 0x48, 0x89, 0x85, 0x88, 0x0c, 0, 0]),
            (0x047f_b7f6, &[0x48, 0x8d, 0x8d, 0x90, 6, 0, 0, 0x48, 0x8d, 0x95, 0xd0, 3, 0, 0, 0x4c, 0x8d, 0x85, 0x30, 9, 0, 0]),
            // The viewer: the box around its picture getting it, and its sender's box becoming an element
            (0x0548_ba52, &[0x48, 0x8d, 0x8d, 0xc0, 2, 0, 0, 0x48, 0x8d, 0x95, 0x60, 6, 0, 0]),
            (0x0548_3f6f, &[0x48, 0x8d, 0x8d, 0x80, 0, 0, 0, 0x48, 0x8d, 0x95, 0x40, 2, 0, 0]),
            // Its strip of thumbnails becoming an element
            (0x0549_0495, &[0x48, 0x8d, 0x8d, 0xa0, 1, 0, 0, 0x48, 0x8d, 0x95, 0x58, 2, 0, 0]),
        ],
    }
}

/// Frames can be read from now on. `early`: before Phoenix made anything
pub(crate) fn frames_read(early: bool) {
    if early {
        WHOLE.store(true, Ordering::Release);
    } else if !WHOLE.load(Ordering::Acquire) {
        AGAIN.store(true, Ordering::Release);
        crate::redraw::everything();
    }
}

/// Phoenix is about to make all of its main window again
pub(crate) fn made_again() {
    if AGAIN.swap(false, Ordering::AcqRel) {
        WHOLE.store(true, Ordering::Release);
    }
}

/// Whether single rows and bubbles can be covered
pub(crate) fn able() -> bool {
    READY.load(Ordering::Acquire) && WHOLE.load(Ordering::Acquire) && native_rows::owns(evi_plugin::Place::DmList) && crate::frame::on() && !broken()
}

/// Whether they can be, or could be once everything is made again
pub(crate) fn will_be_able() -> bool {
    READY.load(Ordering::Acquire) && native_rows::owns(evi_plugin::Place::DmList) && !broken()
}

/// A row may have gone without its box, or frames can't be read
pub(crate) fn broken() -> bool {
    BROKEN.load(Ordering::Acquire) || crate::frame::failed()
}

pub(crate) fn planted() -> bool {
    PLANTED.load(Ordering::Relaxed)
}

pub(crate) fn fail(why: &str) {
    if !BROKEN.swap(true, Ordering::AcqRel) {
        crate::log(&format!("cover: single rows can't be found, so their columns stay covered: {why}"));
        crate::cover::lose();
    }
}

/// Nothing on this way may panic: its callers are `extern "C"` stand-ins for Phoenix's own calls, with
/// no `catch_unwind` around them, so a panic is logged (lib.rs's log_panics) and then aborts there
unsafe fn plant(div: *mut u8, channel: u64, kind: Kind) {
    if !READY.load(Ordering::Acquire) || !native_rows::owns(evi_plugin::Place::DmList) {
        return;
    }
    if crate::frame::failed() {
        return fail("one was built while frames couldn't be drawn");
    }
    // Nothing would make it unseen yet
    if !crate::frame::on() {
        return;
    }
    // A pointer read for a channel would leave that call uncovered
    if kind == Kind::Call && channel >> 52 == 0 {
        return fail("a call's channel isn't where it was");
    }
    match crate::frame::box_colour(channel, kind).filter(|_| !div.is_null() && channel != 0) {
        Some(colour) => {
            Arena::get().cover_box(div, colour);
            PLANTED.store(true, Ordering::Relaxed);
        }
        None => fail("something Evi covers got no box"),
    }
}

type Any = unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8;
type Child = unsafe extern "C" fn(*mut u8, *mut u8, *mut u8) -> *mut u8;

unsafe extern "C" fn call(out: *mut u8, div: *mut u8, child: *mut u8, channel: u64) -> *mut u8 {
    let add: Child = std::mem::transmute(at(HEADER_CHILD));
    let done = add(out, div, child);
    plant(out, channel, Kind::Call);
    done
}

unsafe extern "C" fn picture(out: *mut u8, div: *mut u8, child: *mut u8) -> *mut u8 {
    let add: Child = std::mem::transmute(at(HEADER_CHILD));
    let done = add(out, div, child);
    plant(out, NO_CHANNEL, Kind::Viewer);
    done
}

unsafe extern "C" fn viewer_part(out: *mut u8, div: *mut u8) -> *mut u8 {
    let any: Any = std::mem::transmute(at(AUTHOR_ANY));
    plant(div, NO_CHANNEL, Kind::Viewer);
    any(out, div)
}

/// `channel`: 1 and its id, for a header of a chat
unsafe extern "C" fn header(out: *mut u8, div: *mut u8, child: *mut u8, channel: *const [u64; 2]) -> *mut u8 {
    let add: Child = std::mem::transmute(at(HEADER_CHILD));
    // The builder's frame is still its own: this stands in for a call it makes
    let [some, id] = if channel.is_null() { [0; 2] } else { channel.read_unaligned() };
    let done = add(out, div, child);
    if some as u32 == 1 && id != 0 {
        plant(out, id, Kind::Header);
    }
    done
}

unsafe extern "C" fn row(out: *mut u8, div: *mut u8, channel: u64) -> *mut u8 {
    let any: Any = std::mem::transmute(at(ROW_ANY));
    plant(div, channel, Kind::Row);
    any(out, div)
}

unsafe extern "C" fn bubble(out: *mut u8, div: *mut u8, channel: u64) -> *mut u8 {
    let any: Any = std::mem::transmute(at(BUBBLE_ANY));
    plant(div, channel, Kind::Bubble);
    any(out, div)
}
