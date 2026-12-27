//! Headers above a plugin's sections in Phoenix's DM list (`DmSection`) (2.0.101989).
//!
//! The list is a virtual one: Phoenix keeps an id for each row, asks how high it is and then for its
//! element. For a header Evi puts an id of its own among the DMs' (sidebar.rs) and answers those two
//! questions itself, so the DMs' rows stay Phoenix's. The first header takes the place of Phoenix's
//! "Direct Messages" title, the last row above the DMs, and that title is drawn further down, where the
//! sections end. The other hooks keep Phoenix from taking a header for a DM: the arrow keys, scrolling to
//! the open DM and a DM's right-click menu, which here has the plugin's items. Which DMs a folded section
//! still shows is read while the list is made, never while rows are drawn.
use super::{
    header,
    mounts::{self, flex, text, whole_width},
    sidebar::{self, Order, Shown, MADE_UP, TITLE},
    *,
};
use crate::{
    gpui_abi::PhxString,
    native_rows::{
        actions::{group_hover, zoom},
        lists::{fill, px, Arena, Div},
    },
    plugins::{people::token_argb, services::dms::Owner},
};
use evi_plugin::extensions::{menus::Row, ui::DmSection};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    mem::{transmute, MaybeUninit},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{atomic::AtomicU64, Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

static READY: AtomicBool = AtomicBool::new(false);

const ITEM: usize = 0x015c_28ec;
const HEIGHT: usize = 0x11de_a505;
const FOCUS: usize = 0x015b_cc1d;
const SCROLL: usize = 0x11de_b3cf;
const METRICS: usize = 0x11de_7933;
const SYNC: usize = 0x015c_1367;
const DM_MENU: usize = 0x08d7_bcc8;

const UNREAD: usize = 0x0c16_3c40;
const NOW: usize = 0x0c53_25f0;
const OPEN: usize = 0x089b_d132;
const SET_ID: usize = 0x0b7e_b540;
const GROUP: usize = 0x0a5c_1270;
const WEAK_CLONE: usize = 0x0656_3e70;
const OPENER: usize = 0x11dd_a715;
const MENU_ON: usize = 0x015a_433b;

pub(super) fn available() -> bool {
    READY.load(Ordering::Acquire)
        && sidebar::available()
        && crate::native_rows::owns(evi_plugin::Place::DmList)
        && crate::native_rows::actions::ready()
        && mounts::can_draw()
        && header::interactivity_ready()
        && history_ops::available()
        && menu::available()
}

pub(super) fn group() -> Group {
    Group {
        name: "native_dm_headers",
        active: &READY,
        layout: Layout {
            leads: &[(0x0797_2873, NOW), (0x015b_2659, SET_ID), (0x015b_2812, WEAK_CLONE), (0x015b_2885, OPENER), (0x015b_28d8, MENU_ON), (0x02a8_5d46, GROUP)],
            ..Default::default()
        },
        uses: &[UNREAD, NOW, OPEN, SET_ID, GROUP, WEAK_CLONE, OPENER, MENU_ON],
        sites: vec![
            Site::new(0x0159_4f99, HEIGHT, height as *const ()),
            Site::new(0x0159_ba64, ITEM, item as *const ()),
            Site::new(0x015c_18bf, FOCUS, focus as *const ()),
            Site::new(0x015c_2822, SCROLL, scroll as *const ()),
            Site::new(0x11de_b8d7, METRICS, metrics_entry as *const ()),
            Site::new(0x11de_b937, SYNC, sync as *const ()),
            Site::new(0x11de_07fc, DM_MENU, items as *const ()),
            Site::new(0x11de_7581, DM_MENU, items as *const ()),
        ],
        hook: None,
        data: &[],
        evidence: &[
            // The row closure's call that draws a row
            (0x0159_ba50, &[0x48, 0x89, 0x5c, 0x24, 0x30, 0xf, 0x11, 0x44, 0x24, 0x20, 0x48, 0x8d, 0x4d, 0xc0, 0x4c, 0x89, 0xf2, 0x4d, 0x89, 0xe8, 0xe8, 0x83, 0x6e, 2, 0]),
            // What it's called with: the header's info (how many rows are above the DMs), which row
            (0x015c_2931, &[0x48, 0x89, 0x95, 0xc8, 9, 0, 0, 0x48, 0x89, 0xcb, 0x4c, 0x8b, 0xa5, 0x88, 0xa, 0, 0, 0x48, 0x8b, 0x85, 0x80, 0xa, 0, 0, 0x48, 0x8b, 0x70, 0x10]),
            // A row's declared height, and what's done with it
            (0x0159_4f91, &[0x4d, 0x8b, 0x45, 0, 0x48, 0x8b, 0x55, 0xa0, 0xe8, 0x67, 0x55, 0x85, 0x10]),
            (0x0159_4f9f, &[0xf3, 0xf, 0x5f, 0xc6, 0xf3, 0xf, 0x59, 0xc7, 0xe8, 0x74, 0xbd, 0x1d, 0x12]),
            (0x11de_a505, &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x42, 0x10, 0x44, 0xf, 0xb6, 0x4a, 0x18, 0x4c, 1, 0xc8, 0x48, 0xff, 0xc0, 0x48, 0x39, 0xc1]),
            // The rows the arrow keys go to: an iterator with how many rows are above the DMs, a Vec of (key, row)
            (0x015c_18bb, &[0x48, 0x8d, 0x4d, 0xe8, 0xe8, 0x59, 0xb3, 0xff, 0xff]),
            (0x015b_cc4c, &[0x48, 0x8b, 0x52, 0x18, 0x48, 0x8b, 0x12]),
            (0x015b_cc92, &[0x48, 0x89, 6, 0x48, 0xc7, 0x46, 8, 8, 0, 0, 0, 0x48, 0x89, 0x46, 0x10]),
            (0x015b_ccf0, &[0x48, 0x8b, 0x50, 0x10, 0x4c, 0x89, 0x3a, 0x4c, 0x89, 0x72, 8, 0x48, 0x89, 8, 0x48, 0x89, 0x50, 8, 0x48, 0xc7, 0x40, 0x10, 1, 0, 0, 0]),
            // Scrolling to the open DM: (scrolled, height, found, its place among the DMs, rows above)
            (0x015c_280b, &[0xf, 0x57, 0xc9, 0xf3, 0xf, 0x5a, 0xcf, 0x48, 0x89, 0x44, 0x24, 0x20, 0xf, 0x28, 0xc6, 0x4c, 0x8b, 0x44, 0x24, 0x30, 0x4d, 0x89, 0xe9, 0xe8, 0xa8, 0x8b, 0x82, 0x10]),
            (0x11de_b3cf, &[0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x80, 0, 0, 0]),
            (0x11de_b404, &[0x49, 0x83, 0xf8, 1, 0xf, 0x85, 0xd2, 0, 0, 0, 0x4c, 0x89, 0xcf, 0x66, 0xf, 0x28, 0xf1]),
            (0x11de_b43d, &[0x48, 1, 0xfb, 0x66, 0x4c, 0xf, 0x6e, 0xd3]),
            // Whether the list's rows have to be made again: the workspace kept in rsi, sizes compared with `jp`
            (0x11de_b84c, &[0x48, 0x89, 0xce]),
            (0x11de_b8ca, &[0x4c, 0x8b, 0xf, 0x48, 0x8d, 0x4d, 0xe0, 0x48, 0x89, 0xda, 0x4d, 0x89, 0xf0, 0xe8, 0x57, 0xc0, 0xff, 0xff]),
            (0x11de_b8dc, &[0x45, 0x84, 0xff, 0x75, 0x45, 0x4d, 0x85, 0xed, 0x74, 0x40]),
            (0x11de_b926, &[0x48, 0x89, 0x7c, 0x24, 0x20, 0x48, 0x89, 0xf1, 0x48, 0x89, 0xda, 0x45, 0x89, 0xf8, 0x4d, 0x89, 0xf1, 0xe8, 0x2b, 0x5a, 0x7d, 0xef]),
            (0x11de_bad1, &[0xf2, 0x41, 0xf, 0x10, 0x85, 0x88, 0, 0, 0, 0x66, 0xf, 0x2e, 0x45, 0xe0, 0xf, 0x85, 0x41, 0xfe, 0xff, 0xff, 0xf, 0x8a, 0x3b, 0xfe, 0xff, 0xff]),
            // Making them: (workspace, list, whether they changed, window, context)
            (0x015c_1382, &[0x48, 0xc7, 0x85, 0, 2, 0, 0, 0xfe, 0xff, 0xff, 0xff, 0x4c, 0x89, 0x8d, 0xa0, 1, 0, 0, 0x45, 0x89, 0xc5, 0x49, 0x89, 0xd7, 0x48, 0x89, 0x8d, 0xf0, 1, 0, 0, 0x4c, 0x8b, 0xa5, 0x70, 2, 0, 0]),
            // How many unread messages a DM has: (client, id, now, location); and `now`
            (0x0c16_3c40, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x60, 0x48, 0x8d, 0x6c, 0x24, 0x60, 0x48, 0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff, 0x4c, 0x89, 0xc6, 0x49, 0x89, 0xd6, 0x48, 0x8b, 1, 0x48, 0x8b, 0x90, 0xe8, 7, 0, 0]),
            (0x0c16_3c61, &[0x48, 0x8b, 1, 0x48, 0x8b, 0x90, 0xe8, 7, 0, 0, 0x48, 0x83, 0xc2, 0x10, 0x48, 0x8d, 0x4d, 0xd8, 0x4d, 0x89, 0xc8, 0xe8, 0xe5, 0x6f, 0x1f, 1]),
            (0x0797_286c, &[0x48, 0x8b, 0x88, 0xf0, 0, 0, 0, 0xe8, 0x78, 0xfd, 0xbb, 4]),
            // The open channel: (workspace, app) to an Option in two registers
            (0x089b_d13c, &[0x8b, 0x91, 0x30, 0x16, 0, 0, 0x44, 0x8b, 0x81, 0x34, 0x16, 0, 0, 0x48, 0x89, 0xc1, 0xe8, 0x4f, 0, 0xf3, 2]),
            (0x089b_d185, &[0x48, 0x8b, 0x46, 0x78, 0x48, 0x8b, 0x96, 0x80, 0, 0, 0]),
            // Its id, the menu it opens and the workspace for that, as a DM's row has them
            (0x015b_2612, &[0x4c, 0x8d, 0x85, 0x50, 0x15, 0, 0, 0x41, 0xc6, 0x40, 0x10, 0x18, 0x48, 0x8d, 0xd, 0x83, 0xb, 0xcc, 0x12, 0x49, 0x89, 0x48, 0x18, 0x49, 0xc7, 0x40, 0x20, 7, 0, 0, 0, 0x49, 0x89, 0x40, 8, 0x41, 0xc6, 0, 5, 0x88, 0x9d]),
            (0x015b_2659, &[0xe8, 0xe2, 0x8e, 0x23, 0xa]),
            (0x015b_2804, &[0x48, 0x8d, 0x8d, 0x50, 0x16, 0, 0, 0x48, 0x8d, 0x95, 0xf0, 0xc, 0, 0, 0xe8, 0x59, 0x16, 0xfb, 4]),
            (0x015b_2834, &[0x48, 0x8b, 0x85, 0x38, 0xa, 0, 0, 0x4c, 0x8d, 0x85, 0xb0, 0, 0, 0, 0x49, 0x89, 0x40, 0x10, 0xf, 0x10, 0x85, 0x28, 0xa, 0, 0, 0x41, 0xf, 0x29, 0, 0x48, 0x8d, 0x85, 0x98, 0, 0, 0, 0x4c, 0x89, 0x28, 0x4c, 0x8b, 0x8d, 0xa0, 0x16, 0, 0, 0x4c, 0x89, 0x48, 8, 0x48, 0x8b, 0x8d, 0x20, 0x17, 0, 0, 0x48, 0x89, 0x48, 0x10, 0x48, 0x89, 0x44, 0x24, 0x28, 0x4c, 0x89, 0x4c, 0x24, 0x20, 0x48, 0x8d, 0x8d, 0x50, 0x15, 0, 0, 0x4d, 0x89, 0xe9, 0xe8, 0x8b, 0x7e, 0x82, 0x10]),
            (0x015b_288b, &[0xf, 0x10, 0x85, 0x50, 0x16, 0, 0, 0xf, 0x10, 0x8d, 0x60, 0x16, 0, 0, 0x4c, 0x8d, 0x85, 0xb0, 0x11, 0, 0, 0x41, 0xf, 0x11, 0x40, 0x60, 0x41, 0xf, 0x11, 0x48, 0x70, 0x48, 0x8d, 0xb5, 0x50, 0x15, 0, 0, 0xb9, 0xc, 0, 0, 0, 0x4c, 0x89, 0xc7, 0xf3, 0x48, 0xa5, 0x31, 0xc0, 0x88, 0x85, 0x31, 0x17, 0, 0, 0x88, 0x85, 0x30, 0x17, 0, 0, 0x48, 0x8d, 0x8d, 0x50, 0x15, 0, 0, 0x48, 0x8d, 0x95, 0x50, 7, 0, 0, 0xe8, 0x5e, 0x1a, 0xff, 0xff]),
            (0x11dd_a715, &[0x55, 0x56, 0x57, 0x48, 0x83, 0xec, 0x60, 0x48, 0x8d, 0x6c, 0x24, 0x60, 0x48, 0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff]),
            (0x11dd_a752, &[0x48, 0x89, 0x57, 0x30, 0xf, 0x10, 0x45, 0xc8, 0xf, 0x10, 0x4d, 0xd8, 0xf, 0x11, 0x4f, 0x20, 0xf, 0x11, 0x47, 0x10, 0x48, 0x89, 0x47, 0x38, 0x48, 0x8b, 0x45, 0xf0, 0xf, 0x10, 0, 0xf, 0x10, 0x48, 0x10, 0xf, 0x11, 0x47, 0x40, 0xf, 0x11, 0x4f, 0x50, 0x48, 0x89, 0x37, 0x48, 0x89, 0x4f, 8, 0x48, 0x89, 0xf8]),
            (0x0b7e_b540, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x78, 0x48, 0x8d, 0x6c, 0x24, 0x70, 0x48, 0xc7, 0x45, 0, 0xfe, 0xff, 0xff, 0xff]),
            (0x0656_3e70, &[0x8b, 2, 0x44, 0x8b, 0x42, 4, 0x4c, 0x8b, 0x4a, 8, 0x49, 0x83, 0xf9, 0xff, 0x74, 7, 0xf0, 0x49, 0xff, 0x41, 8]),
            (0x015a_433b, &[0x55, 0x56, 0x48, 0x81, 0xec, 0x68, 1, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0, 0x48, 0xc7, 0x85, 0xe0, 0, 0, 0, 0xfe, 0xff, 0xff, 0xff]),
            (0x015a_9557, &[0x48, 0x8b, 0x56, 8, 0x4c, 0x8d, 0x7d, 0xd8, 0x4c, 0x89, 0xf9, 0xe8, 0x39, 2, 0x35, 0xa, 0x4d, 0x89, 0x77, 0xf8, 0x48, 0x8d, 0x45, 0xc8, 0x4c, 0x89, 0x28, 0x48, 0x8d, 0x4d, 0xb0, 0x48, 0x89, 1, 0x48, 0x89, 0x59, 8, 0x48, 0x83, 0xc3, 0x20, 0x4c, 0x89, 0x61, 0x10, 0x48, 0x89, 0x4c, 0x24, 0x20]),
            // The items of a menu with a DM's id, both times it's asked for them
            (0x11de_07b8, &[0x48, 0x8b, 2, 0x83, 0x78, 0x10, 1, 0x75, 0x2f, 0x48, 0x8b, 0x50, 0x18, 0x48, 0x8b, 0x40, 0x20]),
            (0x11de_07f0, &[0x48, 0x8b, 0x50, 0x20, 0x48, 0x8d, 0x4c, 0x24, 0x48, 0x4d, 0x89, 0xc8, 0xe8, 0xc7, 0xb4, 0xf9, 0xf6]),
            (0x11de_7576, &[0x48, 0x8b, 0x50, 0x20, 0x48, 0x8d, 0x4d, 0xd8, 0x4d, 0x89, 0xc8, 0xe8, 0x42, 0x47, 0xf9, 0xf6]),
            (0x11de_0801, &[0x48, 0x8d, 0x54, 0x24, 0x48, 0x48, 0x89, 0xf1, 0xe8, 0xfb, 0xb3, 0xf6, 0xf6]),
            (0x08d7_bcc8, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x88, 0, 0, 0, 0x4c, 0x89, 0xc7]),
            // group(out, Div, name, its length)
            (0x02a8_5d46, &[0xe8, 0x25, 0xb5, 0xb3, 7]),
            (0x0a5c_1270, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x78, 0x48, 0x8d, 0x6c, 0x24, 0x70, 0x48]),
            (0x0a5c_12b8, &[0x48, 0x8d, 0x88, 0xf0, 3, 0, 0]),
            // A style's opacity
            (0x009e_20f5, &[0xc7, 0x80, 0, 1, 0, 0, 1, 0, 0, 0, 0xf3, 0xf, 0x11, 0xb0, 4, 1, 0, 0]),
        ],
    }
}

/// A section's header, as the list was made
pub(super) struct Head {
    pub(super) id: u64,
    section: String,
    pub(super) name: Arc<str>,
    pub(super) count: Option<usize>,
    pub(super) folded: bool,
    menu: Vec<Row>,
    owner: Owner,
    /// How far its arrow was turned when it was last clicked, and since when it turns on
    turning: Cell<Option<(f32, Instant)>>,
}

/// Longer names have no room for sure: they show in full under the mouse
const LONG: usize = 20;
const FOLDED: f32 = -90.0;
const TURN: Duration = Duration::from_millis(150);

impl Head {
    pub(super) fn new(id: u64, owner: &Owner, section: &DmSection, count: usize, folded: bool) -> Self {
        let (counts, menu) = section.header.as_ref().map_or((true, Vec::new()), |h| (h.count, h.menu.clone()));
        Self { id, section: section.id.clone(), name: section.name.as_str().into(), count: counts.then_some(count), folded, menu, owner: owner.clone(), turning: Cell::new(None) }
    }

    fn turned(&self, now: Instant) -> f32 {
        let to = if self.folded { FOLDED } else { 0.0 };
        match self.turning.get() {
            Some((from, since)) => from + (to - from) * ease_out(now.duration_since(since).as_secs_f32() / TURN.as_secs_f32()),
            None => to,
        }
    }

    fn turns(&self, now: Instant) -> bool {
        self.turning.get().is_some_and(|(_, since)| now.duration_since(since) < TURN)
    }
}

/// CSS's `ease-out`: a curve from (0, 0) by (0, 0) and (0.58, 1) to (1, 1)
fn ease_out(x: f32) -> f32 {
    if x >= 1.0 {
        return 1.0;
    }
    let (mut low, mut high) = (0.0f32, 1.0f32);
    for _ in 0..12 {
        let t = (low + high) / 2.0;
        if 3.0 * (1.0 - t) * t * t * 0.58 + t * t * t < x { low = t } else { high = t }
    }
    3.0 * (1.0 - low) * low * low + low * low * low
}

// ---- making the list ---------------------------------------------------------------------------

/// Phoenix makes the list again now
#[derive(Clone)]
pub(super) struct Making {
    /// Its rows can be others than before
    pub(super) changed: bool,
    /// The open channel, 0 for none
    pub(super) open: u64,
}

impl Making {
    /// Of a folded section's DMs, those that show
    pub(super) fn keep(&self, dms: &[u64]) -> HashSet<u64> {
        thread_local! {
            static MISSED: Cell<u32> = const { Cell::new(0) };
        }
        let known = unread(dms);
        MISSED.set(if known.is_some() { 0 } else { MISSED.get() + 1 });
        let mut shown = known.unwrap_or_else(|| {
            // Phoenix's client is busy or not known yet: those that showed, and once more soon
            if MISSED.get() < 20 {
                again();
            }
            sidebar::with(|o| dms.iter().copied().filter(|id| o.rows.contains(id)).collect()).unwrap_or_default()
        });
        shown.extend(dms.iter().copied().filter(|id| *id == self.open));
        shown
    }
}

thread_local! {
    static MAKING: RefCell<Option<Making>> = const { RefCell::new(None) };
}

pub(super) fn making() -> Option<Making> {
    MAKING.try_with(|m| m.try_borrow().ok()?.clone()).ok().flatten()
}

/// What `again` asked for ends then, in ms since `start`; 0: nothing is asked for
static UNTIL: AtomicU64 = AtomicU64::new(0);
const AGAIN: u64 = 900;
/// Which DMs a message or a read one can matter for (the gateway's thread asks)
static WATCHED: LazyLock<Mutex<HashSet<u64>>> = LazyLock::new(Default::default);
static WATCHES: AtomicBool = AtomicBool::new(false);
/// Long names by their headers' ids (the renderer's thread asks)
static NAMES: LazyLock<Mutex<Vec<(u64, Arc<str>)>>> = LazyLock::new(Default::default);

fn ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u64 + 1
}

/// The list is made again within a second, a few times: what Phoenix knows can be a moment behind
pub(super) fn again() {
    UNTIL.store(ms() + AGAIN, Ordering::Release);
    crate::redraw::soon();
}

/// A gateway event on its way to Phoenix: a DM of a folded section can be read or unread now
pub(crate) fn heard(event: &str, buf: &[u8]) {
    if !matches!(event, "MESSAGE_CREATE" | "MESSAGE_ACK") || !WATCHES.load(Ordering::Acquire) {
        return;
    }
    if channel_of(buf).is_some_and(|id| WATCHED.lock().is_ok_and(|w| w.contains(&id))) {
        again();
    }
}

fn channel_of(buf: &[u8]) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct Packet<'a> {
        #[serde(borrow)]
        d: Data<'a>,
    }
    #[derive(serde::Deserialize)]
    struct Data<'a> {
        #[serde(borrow)]
        channel_id: std::borrow::Cow<'a, str>,
    }
    serde_json::from_slice::<Packet>(buf).ok()?.d.channel_id.parse().ok()
}

/// Phoenix's `Option<ChannelId>` for the channel on screen
unsafe fn open_channel(workspace: usize, app: usize) -> u64 {
    match quests::two_words(at(OPEN), [workspace as u64, app as u64]) {
        [tag, id] if tag as u32 == 1 => id,
        _ => 0,
    }
}

fn unread(dms: &[u64]) -> Option<HashSet<u64>> {
    history_ops::with_pinned_client(|client| unsafe {
        let now: unsafe extern "C" fn(*const *const u8) -> u64 = transmute(at(NOW));
        let count: unsafe extern "C" fn(*const *const u8, *const u64, *const u64, *const quests::PhxLocation) -> u64 = transmute(at(UNREAD));
        let now = now(client);
        dms.iter().copied().filter(|id| count(client, id, &now, &quests::EVI_LOCATION) as u32 > 0).collect()
    })
}

thread_local! {
    /// When it was last made for `again`
    static LOOKED: Cell<u64> = const { Cell::new(0) };
}

/// Whether the list isn't what it was made from any more
unsafe fn stale(workspace: usize, app: usize) -> bool {
    let differs = |o: &Order| o.generation != crate::plugins::services::layout_generation() || !o.folded.is_empty() && open_channel(workspace, app) != o.open;
    available() && (sidebar::with(differs).unwrap_or(false) || UNTIL.load(Ordering::Acquire) != 0 && ms() >= LOOKED.get() + 150)
}

/// It's made now
fn looked() {
    let (until, now) = (UNTIL.load(Ordering::Acquire), ms());
    LOOKED.set(now);
    if now < until {
        crate::redraw::soon();
    } else if until != 0 {
        let _ = UNTIL.compare_exchange(until, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
}

/// The new list, before it takes the place of the one from before
pub(super) fn made(before: &Order, order: &Order) {
    let now = Instant::now();
    let still = crate::ui::boxes::reduced_motion();
    for (id, head) in &order.heads {
        if let Some(was) = before.heads.get(id).filter(|_| !still) {
            head.turning.set(if was.folded != head.folded { Some((was.turned(now), now)) } else { was.turning.get().filter(|_| was.turns(now)) });
        }
    }
    if let Ok(mut watched) = WATCHED.lock() {
        *watched = order.folded.iter().copied().collect();
        WATCHES.store(!watched.is_empty(), Ordering::Release);
    }
    if let Ok(mut names) = NAMES.lock() {
        *names = order.heads.values().filter(|h| h.long()).map(|h| (h.id, h.name.clone())).collect();
    }
}

/// The name a header has no room for, by the id its box is tagged with
pub(crate) fn long_name(id: u64) -> Option<Arc<str>> {
    if id & MADE_UP == 0 {
        return None;
    }
    NAMES.lock().ok()?.iter().find(|(of, _)| *of == id).map(|(_, name)| name.clone())
}

unsafe extern "C" fn sync(workspace: usize, list: usize, dirty: u8, window: usize, cx: *const usize) {
    let original: unsafe extern "C" fn(usize, usize, u8, usize, *const usize) = transmute(at(SYNC));
    let mut changed = dirty != 0;
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if available() && !cx.is_null() {
            if stale(workspace, *cx) {
                changed = true;
                looked();
            }
            let making = Making { changed, open: open_channel(workspace, *cx) };
            MAKING.with(|m| m.replace(Some(making)));
        }
    }));
    original(workspace, list, changed.into(), window, cx);
    let _ = catch_unwind(|| MAKING.with(|m| m.replace(None)));
}

/// Phoenix's function has the workspace in rsi there, which the call doesn't pass: a fifth argument
#[unsafe(naked)]
unsafe extern "C" fn metrics_entry() {
    std::arch::naked_asm!(
        ".seh_proc {me}",
        "sub rsp, 56",
        ".seh_stackalloc 56",
        ".seh_endprologue",
        "mov [rsp + 32], rsi",
        "call {metrics}",
        "add rsp, 56",
        "ret",
        ".seh_endproc",
        me = sym metrics_entry,
        metrics = sym metrics,
    )
}

/// The sizes the list was made for: with one that's no number Phoenix makes it again
unsafe extern "C" fn metrics(out: *mut f64, list: usize, window: usize, app: usize, workspace: usize) -> *mut f64 {
    let original: unsafe extern "C" fn(*mut f64, usize, usize, usize) -> *mut f64 = transmute(at(METRICS));
    let result = original(out, list, window, app);
    if catch_unwind(|| stale(workspace, app)).unwrap_or(false) {
        out.write(f64::NAN);
    }
    result
}

// ---- Phoenix's questions about a row -------------------------------------------------------------

/// How many rows are above the DMs, Phoenix's title the last of them
unsafe fn above(info: *const u8) -> usize {
    info.add(0x10).cast::<usize>().read() + usize::from(info.add(0x18).read()) + 1
}

unsafe fn row(ix: usize, info: *const u8) -> (Shown, usize) {
    if info.is_null() {
        return (Shown::Phoenixs, 0);
    }
    let top = above(info);
    (sidebar::with(|o| o.at(ix, top)).unwrap_or(Shown::Phoenixs), top)
}

const HIGH: f32 = 32.0;
/// Phoenix's first row stands this far from the list's edge
const FIRST: f32 = 8.0;

/// Phoenix wants it without the zoom
unsafe extern "C" fn height(ix: usize, info: *const u8, keys: usize) -> f32 {
    let original: unsafe extern "C" fn(usize, *const u8, usize) -> f32 = transmute(at(HEIGHT));
    match row(ix, info) {
        (Shown::Phoenixs, _) => original(ix, info, keys),
        (Shown::Title, top) => original(top - 1, info, keys),
        (Shown::Head(_), _) => if ix == 0 { HIGH + FIRST } else { HIGH },
    }
}

type Element = [u64; 4];

unsafe extern "C" fn item(out: *mut Element, workspace: usize, list: usize, ix: usize, info: *const u8, window: usize, cx: *const usize) -> *mut Element {
    let original: unsafe extern "C" fn(*mut Element, usize, usize, usize, *const u8, usize, *const usize) -> *mut Element = transmute(at(ITEM));
    match row(ix, info) {
        (Shown::Phoenixs, _) => original(out, workspace, list, ix, info, window, cx),
        (Shown::Title, top) => original(out, workspace, list, top - 1, info, window, cx),
        (Shown::Head(head), _) => {
            let drawn = crate::cost::ui(crate::cost::Group::Rows, || catch_unwind(AssertUnwindSafe(|| draw(&head, ix == 0, cx))));
            // Never Phoenix's own function for it: it would look for a DM with that id
            out.write(drawn.unwrap_or_else(|_| {
                let arena = Arena::get();
                arena.any(&mut arena.div())
            }));
            out
        }
    }
}

/// `Vec<(key, row)>`
#[repr(C)]
struct Stops {
    cap: usize,
    ptr: *mut [u64; 2],
    len: usize,
}

unsafe extern "C" fn focus(out: *mut Stops, rows: *const *const usize) -> *mut Stops {
    let original: unsafe extern "C" fn(*mut Stops, *const *const usize) -> *mut Stops = transmute(at(FOCUS));
    let top = rows.add(3).read().read();
    let result = original(out, rows);
    let stops = &mut *out;
    if stops.len != 0 && !stops.ptr.is_null() {
        let all = std::slice::from_raw_parts_mut(stops.ptr, stops.len);
        stops.len = sidebar::with(|o| only_dms(o, all, top)).unwrap_or(stops.len);
    }
    result
}

/// Leaves what isn't a header, at the front; how many those are
fn only_dms(o: &Order, stops: &mut [[u64; 2]], top: usize) -> usize {
    let mut kept = 0;
    for n in 0..stops.len() {
        if matches!(o.at(stops[n][1] as usize, top), Shown::Phoenixs) {
            stops.swap(kept, n);
            kept += 1;
        }
    }
    kept
}

/// Phoenix takes every row for one of 44 px
const ROW_HIGH: f64 = 44.0;
const TITLE_HIGH: f64 = 49.0;

/// How much lower than Phoenix thinks the DM at `index` is, without the zoom
fn lower(o: &Order, index: usize) -> f64 {
    if o.first.is_none() {
        return 0.0;
    }
    let header = ROW_HIGH - f64::from(HIGH);
    header + o.rows.iter().take(index).map(|id| match *id {
        TITLE => ROW_HIGH - TITLE_HIGH,
        id if id & MADE_UP != 0 => header,
        _ => 0.0,
    }).sum::<f64>()
}

unsafe extern "C" fn scroll(now: f64, view: f64, found: u64, index: usize, top: usize) -> f64 {
    let original: unsafe extern "C" fn(f64, f64, u64, usize, usize) -> f64 = transmute(at(SCROLL));
    let by = if found == 1 { sidebar::with(|o| lower(o, index)).unwrap_or(0.0) } else { 0.0 };
    if by == 0.0 {
        return original(now, view, found, index, top);
    }
    let by = by * f64::from(zoom());
    let to = original(now + by, view, found, index, top);
    if to == now + by { now } else { (to - by).max(0.0) }
}

/// The items of the menu opened on a DM. On a header they're the plugin's: nothing Phoenix has for a DM is
/// asked about its id.
unsafe extern "C" fn items(out: *mut [usize; 3], id: u64, cx: usize) -> *mut [usize; 3] {
    let original: unsafe extern "C" fn(*mut [usize; 3], u64, usize) -> *mut [usize; 3] = transmute(at(DM_MENU));
    if id & MADE_UP == 0 {
        return original(out, id, cx);
    }
    let made = catch_unwind(|| {
        let head = sidebar::with(|o| o.heads.get(&id).cloned())??;
        crate::menus::menu(&head.owner.plugin, crate::plugins::services::dms::header_menu(&head.owner, &head.section, &head.menu))
    });
    out.write(made.ok().flatten().unwrap_or([0, 8, 0]));
    out
}

// ---- the header ----------------------------------------------------------------------------------

const NAME_STYLE: u16 = mounts::BODY_SM_MEDIUM;
const COUNT_STYLE: u16 = mounts::BODY_XS_MEDIUM;
const HOVER: &str = "evi-dm-header";
const OPACITY: usize = 0x100;
/// The arrow turns in this many steps, each a picture of its own
const STEPS: usize = 6;

impl Head {
    fn long(&self) -> bool {
        self.name.chars().count() > LONG
    }
}

/// GPUI's `ElementId::NamedInteger`
#[repr(C)]
struct ElementId {
    kind: u8,
    number: u64,
    /// A `SharedString` that points at a static one
    text: u8,
    name: *const u8,
    len: usize,
}
const _: () = assert!(std::mem::offset_of!(ElementId, number) == 8 && std::mem::offset_of!(ElementId, text) == 0x10 && std::mem::offset_of!(ElementId, name) == 0x18 && std::mem::size_of::<ElementId>() == 0x28);

/// 8 4 4 8 around a button 20 px high with 8 px at its sides
unsafe fn draw(head: &Head, first: bool, cx: *const usize) -> Element {
    let (arena, z) = (Arena::get(), zoom());
    let now = Instant::now();
    if head.turns(now) {
        crate::redraw::everything();
    }
    let step = (head.turned(now) / FOLDED * STEPS as f32).round() as usize;

    let mut button = arena.flex();
    let s = arena.style_mut(&mut button);
    whole_width(s);
    px(s, 0x1f0, 20.0 * z);
    *s.add(0x275) = 0; // Position::Relative
    *s.add(0x27d) = 5; // CursorStyle::PointingHand
    if head.long() {
        if let Some(colour) = crate::native_rows::name_tag(head.id) {
            fill(s, colour);
        }
    }
    let (resting, lit) = (token_argb(&["channels-default", "text-muted"]), token_argb(&["interactive-text-hover", "interactive-hover"]));
    // Two of the same, one over the other: the mouse on the button swaps which of them shows
    for (argb, shows, over) in [(resting, 1.0, 0.0), (lit, 0.0, 1.0)] {
        let mut content = content(&arena, head, z, argb, step);
        let s = arena.style_mut(&mut content);
        if shows == 0.0 {
            *s.add(0x275) = 1; // Position::Absolute
            px(s, 0x1c8, 0.0);
            px(s, 0x1e0, 0.0);
            opacity(s, shows);
        }
        let mut content = group_hover(&mut content, HOVER.as_bytes(), 0);
        let boxed = header::interactivity(&mut content).add(0x420).cast::<*mut u8>().read();
        if !boxed.is_null() {
            opacity(boxed, over);
        }
        arena.child((&mut button as *mut Div).cast(), &mut content);
    }
    if sidebar::with(|o| o.first.as_ref().is_some_and(|f| f.id == head.id)) == Some(true) {
        load_arrows(&arena, &mut button, z, [resting, lit]);
    }

    let (owner, section) = (head.owner.clone(), head.section.clone());
    header::attach_mouse_up(&mut button, Box::new(move |_| owner.toggle(&section)));
    let mut button = with_menu(button, head, cx.add(1));

    let mut outer = arena.div();
    let s = arena.style_mut(&mut outer);
    whole_width(s);
    let top = if first { 8.0 + FIRST } else { 8.0 };
    px(s, 0x1f0, (top + 24.0) * z);
    for (side, value) in [(0x198, top), (0x1a0, 4.0), (0x1a8, 4.0), (0x1b0, 8.0)] {
        px(s, side, value * z);
    }
    arena.child((&mut outer as *mut Div).cast(), &mut button);
    arena.any(&mut outer)
}

unsafe fn opacity(style: *mut u8, value: f32) {
    style.add(OPACITY).cast::<[u32; 2]>().write([1, value.to_bits()]);
}

/// Name, count and arrow in one colour
unsafe fn content(arena: &Arena, head: &Head, z: f32, argb: u32, step: usize) -> Div {
    let mut row = flex(arena, 6.0 * z, [0.0, 8.0 * z, 0.0, 8.0 * z]);
    let s = arena.style_mut(&mut row);
    whole_width(s);
    px(s, 0x1f0, 20.0 * z);
    let parent = (&mut row as *mut Div).cast();
    arena.child(parent, &mut text(arena, &head.name, NAME_STYLE, argb));
    if let Some(count) = head.count {
        let mut count = text(arena, &count.to_string(), COUNT_STYLE, faded(argb));
        header::flex_none(arena.style_mut(&mut count));
        arena.child(parent, &mut count);
    }
    if let Some(url) = arrow(step, argb, z) {
        arena.image_box(parent, &url, 12.0 * z, 0.0);
    }
    row
}

/// Three quarters of it
fn faded(argb: u32) -> u32 {
    let [a, r, g, b] = argb.to_be_bytes();
    u32::from_be_bytes([(u16::from(a) * 3 / 4) as u8, r, g, b])
}

const ARROW: &str = "M5.3 9.3a1 1 0 0 1 1.4 0L12 14.58l5.3-5.3a1 1 0 1 1 1.4 1.42l-6 6a1 1 0 0 1-1.4 0l-6-6a1 1 0 0 1 0-1.42Z";

fn arrow_svg(step: usize) -> String {
    let turned = FOLDED * step.min(STEPS) as f32 / STEPS as f32;
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g transform="rotate({turned} 12 12)"><path d="{ARROW}"/></g></svg>"#)
}

fn arrow(step: usize, argb: u32, z: f32) -> Option<Arc<str>> {
    type Pictures = Vec<((usize, u32, u32), Option<Arc<str>>)>;
    thread_local! {
        static ARROWS: RefCell<Pictures> = const { RefCell::new(Vec::new()) };
    }
    let key = (step, argb, (12.0 * z * crate::frame::scale()).to_bits());
    ARROWS.with_borrow_mut(|all| {
        if let Some((_, url)) = all.iter().find(|(k, _)| *k == key) {
            return url.clone();
        }
        // Another theme or zoom
        if all.len() >= 8 * (STEPS + 1) {
            all.clear();
        }
        let url = crate::native_rows::svg_url(&arrow_svg(step), argb, 12.0 * z);
        all.push((key, url.clone()));
        url
    })
}

/// GPUI reads a picture after it's first asked for and shows nothing until then, which an arrow that turns
/// has no time for: all of them are asked for, unseen, when the first header shows
unsafe fn load_arrows(arena: &Arena, button: &mut Div, z: f32, colours: [u32; 2]) {
    thread_local! {
        static LOADED: Cell<Option<([u32; 2], u32, Instant)>> = const { Cell::new(None) };
    }
    let size = (z * crate::frame::scale()).to_bits();
    let since = match LOADED.get() {
        Some((c, s, since)) if c == colours && s == size => since,
        _ => {
            let now = Instant::now();
            LOADED.set(Some((colours, size, now)));
            now
        }
    };
    if since.elapsed() > Duration::from_secs(5) {
        return;
    }
    let mut hidden = arena.cell(12.0 * z, 12.0 * z);
    let s = arena.style_mut(&mut hidden);
    *s.add(0x275) = 1; // Position::Absolute
    px(s, 0x1c8, 0.0);
    px(s, 0x1e0, 0.0);
    opacity(s, 0.0);
    for argb in colours {
        for url in (0..=STEPS).filter_map(|step| arrow(step, argb, z)) {
            arena.image_box((&mut hidden as *mut Div).cast(), &url, 12.0 * z, 0.0);
        }
    }
    arena.child((button as *mut Div).cast(), &mut hidden);
}

/// An id, a group for `group_hover`, and what a DM's row does for its right-click menu: Phoenix opens it,
/// also by the keyboard, and asks `items` for what's in it. Without a menu to show nothing opens.
unsafe fn with_menu(mut button: Div, head: &Head, workspace: *const usize) -> Div {
    let set_id: unsafe extern "C" fn(*mut Div, *mut Div, *const ElementId) -> *mut Div = transmute(at(SET_ID));
    let group: unsafe extern "C" fn(*mut Div, *mut Div, *const u8, usize) -> *mut Div = transmute(at(GROUP));
    let id = ElementId { kind: 5, number: head.id, text: 0x18, name: HOVER.as_ptr(), len: HOVER.len() };
    let (mut named, mut grouped) = (MaybeUninit::<Div>::uninit(), MaybeUninit::<Div>::uninit());
    set_id(named.as_mut_ptr(), &mut button, &id);
    group(grouped.as_mut_ptr(), named.as_mut_ptr(), HOVER.as_ptr(), HOVER.len());
    let mut button = grouped.assume_init();
    if head.menu.is_empty() || !crate::menus::can_make() {
        return button;
    }
    // Phoenix knows a DM's own by "dm-menu-"
    let Some(mut name) = PhxString::clone_to_phoenix(&format!("evi-dms-{:x}", head.id)) else { return button };
    let clone: unsafe extern "C" fn(*mut Element, *const usize) -> *mut Element = transmute(at(WEAK_CLONE));
    let opener: unsafe extern "C" fn(*mut [u64; 16], *mut Element, *mut PhxString, u64, u64, *const [u64; 3]) -> *mut [u64; 16] = transmute(at(OPENER));
    let menu_on: unsafe extern "C" fn(*mut Div, *mut Div, *mut [u64; 16]) -> *mut Div = transmute(at(MENU_ON));
    let (mut one, mut two) = ([0; 4], [0; 4]);
    clone(&mut one, workspace);
    clone(&mut two, workspace);
    // As for a group's row (0): no person, the id in the DM's place
    let mut opens = [0u64; 16];
    opener(&mut opens, &mut one, &mut name, 0, 0, &[0, 0, head.id]);
    opens[12..].copy_from_slice(&two);
    let mut out = MaybeUninit::<Div>::uninit();
    menu_on(out.as_mut_ptr(), &mut button, &mut opens);
    out.assume_init()
}

#[cfg(test)]
mod tests {
    use super::{super::sidebar::tests::headed, *};
    use std::rc::Rc;
    use evi_plugin::extensions::ui::{DmHeader, DmList};

    fn list(folded: bool) -> DmList {
        let section = |id: &str, channels: Vec<u64>| DmSection { id: id.into(), name: id.into(), channels, collapsed: folded, header: Some(DmHeader::default()), ..Default::default() };
        DmList { sections: vec![section("one", vec![1, 2]), section("two", vec![3])], ..Default::default() }
    }

    #[test]
    fn arrow_keys_only_stop_at_dms() {
        let o = headed(&[1, 2, 3, 4], &list(false), &[]);
        // Rows above the DMs: friends, and the first header where the title was
        let mut stops: Vec<[u64; 2]> = (0..9).map(|ix| [100 + ix, ix]).collect();
        let kept = only_dms(&o, &mut stops, 2);
        assert_eq!(stops[..kept].iter().map(|s| s[1]).collect::<Vec<_>>(), [0, 2, 3, 5, 7, 8]);
        let mut same = stops.clone();
        assert_eq!(only_dms(&Order::default(), &mut same, 2), same.len());
    }

    #[test]
    fn a_header_is_lower_than_a_row_and_the_title_higher() {
        let o = headed(&[1, 2, 3, 4], &list(false), &[]);
        // one's DMs, two, its DM, the title, the rest
        assert_eq!([0, 1, 3, 5].map(|n| lower(&o, n)), [12.0, 12.0, 24.0, 19.0]);
        assert_eq!(lower(&Order::default(), 5), 0.0);
    }

    #[test]
    fn a_fold_turns_the_arrow_and_only_that() {
        let still = crate::ui::boxes::reduced_motion();
        let open = headed(&[1, 2, 3, 4], &list(false), &[]);
        let folded = headed(&[1, 2, 3, 4], &list(true), &[]);
        made(&open, &folded);
        let first = folded.first.clone().unwrap();
        assert_eq!(first.name.as_ref(), "one");
        assert!(folded.heads.values().any(|h| Rc::ptr_eq(h, &first)), "both are the same header");
        assert_eq!(first.turning.get().is_some(), !still);
        if let Some((from, since)) = first.turning.get() {
            assert_eq!(from, 0.0);
            assert!(first.turns(since) && !first.turns(since + TURN));
            assert_eq!((first.turned(since), first.turned(since + TURN)), (0.0, FOLDED));
            let half = first.turned(since + TURN / 2);
            assert!((-75.0..-55.0).contains(&half), "{half}: fast first, then slower");
        }
        // Made again meanwhile, it goes on; one that didn't change stays as it was
        let same = headed(&[1, 2, 3, 4], &list(true), &[]);
        made(&folded, &same);
        assert_eq!(same.first.unwrap().turning, first.turning);
        let new = headed(&[1, 2, 3, 4], &list(true), &[]);
        made(&Order::default(), &new);
        assert!(new.heads.values().all(|h| h.turning.get().is_none()));
        assert_eq!(new.folded, [1, 2, 3]);
    }

    #[test]
    fn events_name_their_channel() {
        assert_eq!(channel_of(br#"{"t":"MESSAGE_ACK","s":4,"op":0,"d":{"version":1,"message_id":"9","channel_id":"42"}}"#), Some(42));
        assert_eq!(channel_of(br#"{"t":"MESSAGE_ACK","d":{}}"#), None);
    }

    #[test]
    fn every_arrow_has_a_picture() {
        for step in 0..=STEPS {
            assert!(crate::native_rows::svg_url(&arrow_svg(step), 0xffff_ffff, 12.0).is_some(), "{step}");
        }
        assert_ne!(arrow_svg(0), arrow_svg(STEPS));
        assert_eq!(faded(0xff10_2030), 0xbf10_2030);
    }
}
