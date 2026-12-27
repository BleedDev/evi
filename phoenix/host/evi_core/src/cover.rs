//! Keeps the areas plugins name (`Resource::StreamCover`) out of the user's own Go Live stream.
//!
//! Windows does the hiding: a window with the display affinity WDA_MONITOR is on the screen as ever
//! and black in every capture. Phoenix's own windows get it for "all of Discord". For single areas
//! Evi has windows of its own, see-through and click-through:
//! - one as large as the screen, whose region is what's black;
//! - curtains, placed ahead over the columns things move in. Raising one takes microseconds, while
//!   moving or reshaping a window takes a millisecond: too long for Phoenix's thread as it scrolls.
//!
//! Each frame of the main window says what's in it (boxes, native_ui/entries.rs), and what's covered
//! goes by the frames alone. A frame's new places are black before it's presented, and the old ones
//! stay until Windows has composed it.

mod shade;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use evi_plugin::extensions::cover::{Area, CoverState, Covered, Sharing};
use evi_plugin::extensions::Resource;

pub(crate) use shade::{phoenix_affinity, phoenix_reads_affinity};

/// How long what was on Evi's layer may stay on the screen: it goes with a frame of Phoenix's
const SETTLE: Duration = Duration::from_millis(300);
/// A start that no `STREAM_CREATE` follows, and a stream whose connection was lost, count this long
const UNCONFIRMED: Duration = Duration::from_secs(60);
/// Discord answers a heartbeat every 41 s or so: after this long without a word, it can't be reached
const SILENT: Duration = Duration::from_secs(180);
const LOOK_EVERY: Duration = Duration::from_millis(50);
/// How long a plugin's areas outlive it without a stream: one can start while it's being updated
const RELOAD: Duration = Duration::from_secs(30);
/// A short change of what's covered isn't told to plugins
const TELL_AFTER: Duration = Duration::from_secs(1);
/// How long a tooltip may fade after the mouse left
const LINGER: Duration = Duration::from_millis(500);
/// A presented frame has certainly replaced the one before after this many compositions and this
/// long: a swap chain may queue two, and at 240 Hz compositions are only 4 ms apart
const HOLD: usize = 4;
const HOLD_FOR: Duration = Duration::from_millis(70);
/// The height of a curtain over a column, and the server bar's width, in logical pixels
const STRIP: i32 = 16;
const RAIL: i32 = 72;
/// How long Phoenix's window has to stay put before the curtains follow it: hanging them all takes
/// longer than a step of a drag, and the region window follows by itself
const RESTED: Duration = Duration::from_millis(250);
/// How long a stream that changes from Discord's window to something else counts as one of that window
/// still: Phoenix says what it's asked to show, not when the old picture ends
const SWITCHES: Duration = Duration::from_secs(3);
/// How long all of Discord stays covered after it was minimised, restored, hidden or shown
const AWAY: Duration = Duration::from_millis(100);
/// Bubbles whose tooltip gets a curtain of its own
const TOOLTIPS: usize = 8;

pub(crate) type Rect = [i32; 4];
/// Where Phoenix's client area is on the screen, and its size
pub(crate) type Place = ((i32, i32), (i32, i32));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A DM's row in the DM list
    Row,
    /// A DM's picture in the server bar
    Bubble,
    /// The bar over a chat
    Header,
    /// A DM's call, which takes the place of that bar
    Call,
    /// The picture viewer's picture, who sent it, and its thumbnails
    Viewer,
}

/// What a frame draws of a channel, in client pixels: what of it shows, and what clips it
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    pub channel: u64,
    pub kind: Kind,
    pub rect: Rect,
    pub clip: Rect,
}

/// What a frame of the main window has boxed, and what may be a tooltip
#[derive(Clone, Debug, Default)]
pub(crate) struct Listed {
    pub marks: Vec<Mark>,
    /// Small panels nothing clips: a tooltip is one
    pub floats: Vec<Rect>,
    pub mouse: Option<(i32, i32)>,
    pub scale: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Curtain {
    /// Screen pixels
    rect: Rect,
    window: isize,
    up: bool,
    /// What Windows was last told
    black: bool,
}

fn inside(a: Rect, b: Rect) -> bool {
    b[0] <= a[0] && b[1] <= a[1] && b[2] >= a[2] && b[3] >= a[3]
}

fn cut(a: Rect, b: Rect) -> Rect {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn filled(r: &Rect) -> bool {
    r[0] < r[2] && r[1] < r[3]
}

fn shifted(r: Rect, (x, y): (i32, i32)) -> Rect {
    [r[0] + x, r[1] + y, r[2] + x, r[3] + y]
}

/// Where Phoenix's last frame shows `r` once its window is at `new`: what reached the far edges
/// still does, and a maximised window may inset by a frame's width more
fn carried(r: Rect, old: Place, new: Place, margin: i32) -> Rect {
    let ((x, y), (w, h)) = old;
    let ((nx, ny), (nw, nh)) = new;
    let mut to = shifted(r, (nx - x, ny - y));
    if r[2] >= x + w {
        to[2] = to[2].max(nx + nw);
    }
    if r[3] >= y + h {
        to[3] = to[3].max(ny + nh);
    }
    if (w, h) != (nw, nh) {
        to = [to[0] - margin, to[1] - margin, to[2] + margin, to[3] + margin];
    }
    to
}

fn union(frames: &VecDeque<(u64, Vec<Rect>)>) -> Vec<Rect> {
    let mut all: Vec<Rect> = frames.iter().flat_map(|f| f.1.iter().copied()).collect();
    all.sort_unstable();
    all.dedup();
    all
}

type Areas = HashSet<Area>;

/// What plugins want covered
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Want {
    always: Areas,
    /// By channel: while that chat is open
    chats: HashMap<u64, Areas>,
    /// Chats whose row and bubble are covered, open or not
    entries: HashSet<u64>,
}

impl Want {
    fn add(&mut self, areas: &[Area], channels: &[std::num::NonZeroU64]) {
        if channels.is_empty() {
            self.always.extend(areas);
        }
        for c in channels {
            if areas.contains(&Area::Entry) {
                self.entries.insert(c.get());
            }
            let open: Areas = areas.iter().filter(|&&a| a != Area::Entry).copied().collect();
            if !open.is_empty() {
                self.chats.entry(c.get()).or_default().extend(open);
            }
        }
    }

    fn join(mut self, other: &Want) -> Want {
        self.always.extend(&other.always);
        self.entries.extend(&other.entries);
        for (chat, areas) in &other.chats {
            self.chats.entry(*chat).or_default().extend(areas);
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.always.is_empty() && self.chats.is_empty() && self.entries.is_empty()
    }
}

/// A plugin's `StreamCover`s, and its `CaptureCover`s, which count without a stream too
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Asked {
    stream: Want,
    ever: Want,
}

impl Asked {
    pub fn of<'a>(resources: impl Iterator<Item = &'a Resource>) -> Asked {
        let mut asked = Asked::default();
        for r in resources {
            match r {
                Resource::StreamCover { areas, channels } => asked.stream.add(areas, channels),
                Resource::CaptureCover { areas, channels } => asked.ever.add(areas, channels),
                _ => {}
            }
        }
        asked
    }

    fn join(self, other: &Asked) -> Asked {
        Asked { stream: self.stream.join(&other.stream), ever: self.ever.join(&other.ever) }
    }

    pub fn is_empty(&self) -> bool {
        self.stream.is_empty() && self.ever.is_empty()
    }

    /// The row in the plugin's settings that says so
    pub fn row(&self) -> Option<crate::plugins::UiItem> {
        (!self.is_empty()).then(|| crate::plugins::UiItem::Row { id: "evi.cover".into(), title: "Hides parts of Discord".into(), text: effect(!self.ever.is_empty()).into(), button: None, danger: false, enabled: true })
    }
}

/// What you notice of it. `ever`: without a stream too
pub(crate) fn effect(ever: bool) -> &'static str {
    if ever {
        "They're black in your screenshots, recordings and streams. You still see them."
    } else {
        "They're black in your streams, and in screenshots while you stream. You still see them."
    }
}

/// Goes up as plugins begin or stop to cover something
pub(crate) static GEN: AtomicU64 = AtomicU64::new(0);

/// The plugins that cover something, and whether they do without a stream too
pub(crate) fn hiding() -> Vec<(String, bool)> {
    with(|s| s.running.iter().map(|(id, a)| (id.clone(), !a.ever.is_empty())).collect())
}

#[cfg(test)]
impl From<Want> for Asked {
    fn from(stream: Want) -> Asked {
        Asked { stream, ever: Want::default() }
    }
}

/// What Evi's layer has on it. Phoenix's frames say nothing of that
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Drawn {
    #[default]
    Nothing,
    /// Cards, notices, pop-ups and menus of Evi's, in client pixels: covered by themselves
    Cards(Vec<Rect>),
    /// Something you opened, for as long as you have it open
    Window,
}

#[derive(Debug, PartialEq, Eq)]
enum Show {
    Nothing,
    Window,
    /// Single areas: the region window's and the curtains'
    Pieces,
}

/// What to cover, from what's known. Anything unknown is the whole window.
#[derive(Default)]
struct Cover {
    sharing: Sharing,
    asked: Asked,
    /// What of it counts now
    wanted: Want,
    /// Plugins changed, and what they want couldn't be asked yet
    unsure: bool,
    ours: Drawn,
    /// What was on Evi's layer before, and since when it isn't
    was: Vec<(Instant, Drawn)>,
    window: Option<Place>,
    /// The last frame of the main window
    listed: Option<Listed>,
    /// The last frame of the main window couldn't be read
    blind: bool,
    /// Boxes can't be found in this Phoenix, or no longer: what's where isn't known
    lost: bool,
    /// The cover's own windows are up and composed
    placed: bool,
    /// The named row or bubble the mouse is on or just left, and until when the latter counts
    pointed: Option<(Rect, bool, Option<Instant>)>,
    /// The panels that were there before the mouse came: none of them is its tooltip
    before: Vec<Rect>,
    /// The right edge of the server bar, the sides of the DM list and the left of the chat, as far
    /// as they were seen: where curtains go
    rail: i32,
    list: Option<(i32, i32)>,
    chat: Option<i32>,
    /// What each frame that may still be on the screen has to have black, screen pixels
    live: VecDeque<(u64, Vec<Rect>)>,
    seq: u64,
    /// The newest of them that's been handed to Windows
    shown: u64,
    /// A frame was listed and isn't presented yet
    pending: bool,
    /// What the region window is to be, and the curtains
    region: Vec<Rect>,
    /// Passes before curtains may come down, for a new region to be composed
    fresh: u8,
    curtains: Vec<Curtain>,
}

impl Cover {
    fn needed(&self) -> bool {
        !self.wanted.is_empty() || self.unsure && (self.sharing != Sharing::No || !self.asked.ever.is_empty())
    }

    /// A share of Discord's own window can't have single areas covered
    fn areas_can_do(&self) -> bool {
        self.needed() && !self.unsure && !self.wanted.always.contains(&Area::Window) && matches!(self.sharing, Sharing::No | Sharing::Screen | Sharing::OtherWindow)
    }

    fn show(&self) -> Show {
        let evis = self.ours == Drawn::Window || self.was.iter().any(|w| w.1 == Drawn::Window);
        match () {
            () if !self.needed() => Show::Nothing,
            () if !self.areas_can_do() || self.lost || self.blind || evis => Show::Window,
            () if self.listed.is_none() || self.window.is_none() || !self.placed => Show::Window,
            () => Show::Pieces,
        }
    }

    /// Why it's all of Discord, for the log
    fn why(&self) -> &'static str {
        match () {
            () if self.unsure => "a plugin was busy",
            () if self.wanted.always.contains(&Area::Window) => "a plugin wants it",
            () if !self.areas_can_do() => "what's shared can't have single areas",
            () if self.lost => "rows can't be found",
            () if self.blind => "a frame couldn't be read",
            () if self.listed.is_none() || self.window.is_none() => "no frame yet",
            () if !self.placed => "the cover's windows aren't up",
            () => "something of Evi's is open",
        }
    }

    fn scaled(&self, v: i32) -> i32 {
        let scale = self.listed.as_ref().map_or(0.0, |l| l.scale);
        (v as f32 * if scale > 0.0 { scale } else { 1.0 }).round() as i32
    }

    /// A bubble's picture with the count over its edge, and all of it while it's still growing in
    fn around(&self, m: &Mark) -> Rect {
        if m.kind != Kind::Bubble {
            return m.rect;
        }
        let more = (self.scaled(40) - (m.rect[3] - m.rect[1])).max(0) + self.scaled(6);
        let right = self.scaled(4);
        cut([0, m.rect[1] - more, m.rect[2] + right, m.rect[3] + more], [0, m.clip[1], m.clip[2] + right, m.clip[3]])
    }

    fn marks(&self) -> &[Mark] {
        self.listed.as_ref().map_or(&[], |l| &l.marks)
    }

    /// The named rows and bubbles of the last frame, and whether each is a bubble
    fn named(&self) -> impl Iterator<Item = (Rect, bool)> + '_ {
        let marks = self.marks().iter().filter(|m| matches!(m.kind, Kind::Row | Kind::Bubble) && self.wanted.entries.contains(&m.channel));
        marks.map(|m| (self.around(m), m.kind == Kind::Bubble)).filter(|(r, _)| filled(r))
    }

    /// Where a bubble's name shows as it's pointed at
    fn tooltip(&self, bubble: Rect) -> Rect {
        let (middle, half) = ((bubble[1] + bubble[3]) / 2, self.scaled(28));
        [bubble[2], middle - half, bubble[2] + self.scaled(240), middle + half]
    }

    fn server_bar(&self, height: i32) -> Rect {
        [0, 0, self.rail.max(self.scaled(RAIL)), height]
    }

    /// What the last frame and Evi's layer call for, in client pixels; None until both are known
    fn rects(&self) -> Option<Vec<Rect>> {
        let listed = self.listed.as_ref()?;
        let (_, (w, h)) = self.window?;
        let chats = |a: &Areas| a.iter().any(|a| matches!(a, Area::Chat | Area::SidePanel | Area::MessageBox));
        let every = chats(&self.wanted.always);
        let mut areas = self.wanted.always.clone();
        let (mut out, mut named) = (Vec::new(), false);
        for m in listed.marks.iter().filter(|m| matches!(m.kind, Kind::Header | Kind::Call)) {
            let own = self.wanted.chats.get(&m.channel);
            named |= own.is_some();
            areas.extend(own.into_iter().flatten());
            if every || own.is_some_and(chats) {
                // The whole column: messages, message box and the panel beside them are under and right of it
                out.push([m.rect[0], 0, w, h]);
            }
        }
        if areas.contains(&Area::ServerBar) {
            out.push(self.server_bar(h));
        }
        for m in &listed.marks {
            match m.kind {
                Kind::Row if areas.contains(&Area::DmList) => out.push([m.rect[0], 0, m.rect[2], h]),
                Kind::Viewer if named => out.push(m.rect),
                _ => {}
            }
        }
        out.extend(self.named().map(|n| n.0));
        if let Some((r, bubble, _)) = self.pointed {
            out.extend(bubble.then(|| self.tooltip(r)));
            let (near, far) = (self.scaled(8), self.scaled(48));
            out.extend(listed.floats.iter().filter(|f| !self.before.contains(f)).filter(|f| {
                if bubble {
                    (-near..far).contains(&(f[0] - r[2])) && f[1] < r[3] && f[3] > r[1]
                } else {
                    let by = self.scaled(40);
                    !inside(**f, r) && filled(&cut(**f, [r[0], r[1] - by, r[2], r[3] + by]))
                }
            }));
        }
        for drawn in std::iter::once(&self.ours).chain(self.was.iter().map(|w| &w.1)) {
            if let Drawn::Cards(cards) = drawn {
                out.extend(cards);
            }
        }
        for r in &mut out {
            *r = cut(*r, [0, 0, w, h]);
        }
        out.retain(filled);
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    /// Makes what the last frame and Evi's layer call for black, before it's on the screen
    fn draw(&mut self, now: Instant) {
        self.pointed = self.pointed.filter(|p| p.2.is_none_or(|t| now < t));
        self.was.retain(|w| now.duration_since(w.0) < SETTLE);
        let Some((origin, _)) = self.window.filter(|_| self.areas_can_do()) else { return };
        let Some(rects) = self.rects() else { return };
        let rects: Vec<Rect> = rects.into_iter().map(|r| shifted(r, origin)).collect();
        if self.live.back().is_none_or(|f| f.1 != rects) {
            self.push(rects);
        }
        self.keep_covered();
    }

    fn push(&mut self, mut rects: Vec<Rect>) {
        rects.sort_unstable();
        rects.dedup();
        self.seq += 1;
        self.live.push_back((self.seq, rects));
    }

    /// Everything that may be on the screen is inside the region or under a raised curtain
    fn keep_covered(&mut self) {
        for r in union(&self.live) {
            if !self.region.iter().any(|g| inside(r, *g)) && !self.raise(r) {
                self.region.push(r);
            }
        }
    }

    /// Raises curtains that together cover all of `r`; false when those there are don't
    fn raise(&mut self, r: Rect) -> bool {
        let size = |c: &&mut Curtain| i64::from(c.rect[2] - c.rect[0]) * i64::from(c.rect[3] - c.rect[1]);
        if let Some(c) = self.curtains.iter_mut().filter(|c| inside(r, c.rect)).min_by_key(size) {
            c.up = true;
            return true;
        }
        let spans = |c: &Curtain| c.rect[0] <= r[0] && c.rect[2] >= r[2] && c.rect[1] < r[3] && c.rect[3] > r[1];
        let mut strips: Vec<(i32, i32)> = self.curtains.iter().filter(|c| spans(c)).map(|c| (c.rect[1], c.rect[3])).collect();
        strips.sort_unstable();
        let reached = strips.iter().fold(r[1], |y, &(top, bottom)| if top <= y { y.max(bottom) } else { y });
        if reached < r[3] {
            return false;
        }
        self.curtains.iter_mut().filter(|c| spans(c)).for_each(|c| c.up = true);
        true
    }

    /// A change that needs no frame of Phoenix's to be on the screen
    fn redraw(&mut self, now: Instant) {
        self.draw(now);
        if !self.pending {
            self.shown = self.seq;
        }
    }

    /// A frame of the main window, about to be presented. True when all of it has to be covered first
    fn listed(&mut self, listed: Listed, window: Option<Place>, now: Instant) -> bool {
        let was = self.show();
        self.blind = false;
        if window.is_some() {
            self.resting(window);
        }
        let last = self.listed.replace(listed);
        if self.pointed.is_none() {
            self.before = last.map_or_else(Vec::new, |l| l.floats);
        }
        let under = self.listed.as_ref().and_then(|l| l.mouse).and_then(|(x, y)| self.named().find(|(r, _)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]));
        self.pointed = match under {
            Some((r, bubble)) => Some((r, bubble, None)),
            None => self.pointed.map(|(r, bubble, until)| (r, bubble, until.or_else(|| now.checked_add(LINGER)))),
        };
        let marks = self.marks();
        let list = marks.iter().filter(|m| m.kind == Kind::Row).map(|m| (m.rect[0], m.rect[2])).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
        let rail = marks.iter().filter(|m| m.kind == Kind::Bubble).map(|m| self.around(m)[2]).max();
        let chat = marks.iter().find(|m| matches!(m.kind, Kind::Header | Kind::Call)).map(|m| m.rect[0]);
        (self.list, self.rail, self.chat) = (list.or(self.list), rail.unwrap_or(self.rail), chat.or(self.chat));
        if !self.needed() {
            return false;
        }
        self.pending = true;
        self.draw(now);
        was != Show::Window && self.show() == Show::Window
    }

    /// What Phoenix drew last is on its way to the screen
    fn presented(&mut self) {
        (self.pending, self.shown) = (false, self.seq);
    }

    /// Phoenix's window is somewhere else or has another size, or is about to
    fn resting(&mut self, window: Option<Place>) {
        if self.window == window {
            return;
        }
        let old = std::mem::replace(&mut self.window, window);
        if let (Some(old), Some(new)) = (old, window) {
            let margin = self.scaled(16);
            let was = union(&self.live);
            let goes: Vec<Rect> = was.iter().map(|&r| carried(r, old, new, margin)).collect();
            // Both until the move is composed, then only where it went
            self.push([was, goes.clone()].concat());
            self.push(goes);
            self.keep_covered();
        }
        if !self.pending {
            self.shown = self.seq;
        }
    }

    /// Frames before `upto` are off the screen. What moves is left to the curtains, so the region
    /// window is only reshaped as things start and stop moving
    fn settle(&mut self, upto: u64) {
        while self.live.len() > 1 && self.live[0].0 < upto {
            self.live.pop_front();
        }
        let mut region = union(&self.live);
        let live = &self.live;
        let moving: Vec<Rect> = region.iter().filter(|r| !live.iter().all(|f| f.1.contains(r))).copied().collect();
        for r in moving {
            if self.raise(r) {
                region.retain(|g| *g != r);
            }
        }
        if region != self.region {
            (self.region, self.fresh) = (region, 2);
        } else if self.fresh > 0 {
            self.fresh -= 1;
        } else {
            let all = union(&self.live);
            for c in &mut self.curtains {
                c.up &= all.iter().any(|r| {
                    let part = cut(*r, c.rect);
                    filled(&part) && !region.iter().any(|g| inside(part, *g))
                });
            }
        }
    }

    /// More passes of `settle` are needed to get to exactly what's there now
    fn unsettled(&self) -> bool {
        self.needed() && (self.live.len() > 1 || self.fresh > 0 || self.curtains.iter().any(|c| c.up) || self.live.back().is_some_and(|f| f.1 != self.region))
    }

    /// Where curtains are to hang, screen pixels
    fn curtain_rects(&self) -> Vec<Rect> {
        let Some((origin, (w, h))) = self.window.filter(|_| self.areas_can_do()) else { return Vec::new() };
        let every = |a| self.wanted.always.contains(&a);
        let entries = !self.wanted.entries.is_empty();
        let mut columns = Vec::new();
        if entries || every(Area::ServerBar) {
            columns.push(self.server_bar(h));
        }
        if let Some((left, right)) = self.list.filter(|_| entries || every(Area::DmList)) {
            columns.push([left, 0, right, h]);
        }
        // Two columns have to fit in the windows there are
        let step = self.scaled(STRIP).max(h / 96 + 1);
        let mut out: Vec<Rect> = columns.iter().flat_map(|c| (0..h).step_by(step as usize).map(move |y| [c[0], y, c[2], (y + step).min(h)])).collect();
        if let Some(left) = self.chat.filter(|_| !self.wanted.chats.is_empty() || every(Area::Chat)) {
            out.push([left, 0, w, h]);
        }
        out.extend(self.named().filter(|n| n.1).take(TOOLTIPS).map(|n| self.tooltip(n.0)));
        for r in &mut out {
            *r = shifted(cut(*r, [0, 0, w, h]), origin);
        }
        out.retain(filled);
        out.sort_unstable();
        out.dedup();
        // Raised ones first: there may not be windows for all of them yet
        let mut up: Vec<Rect> = self.curtains.iter().filter(|c| c.up).map(|c| c.rect).collect();
        out.retain(|r| !up.contains(r));
        up.extend(out);
        up
    }

    /// The curtains hung, one for each rect. New ones are taken to be black until Windows is told
    fn hung(&mut self, windows: Vec<(Rect, isize)>) {
        let was = std::mem::take(&mut self.curtains);
        let kept = |(rect, window)| was.iter().find(|c| c.rect == rect && c.window == window).copied().unwrap_or(Curtain { rect, window, up: false, black: true });
        self.curtains = windows.into_iter().map(kept).collect();
    }

    /// The cover's own windows are gone or out of place. Where Phoenix's window is isn't followed
    /// without them, so it's read anew
    fn displaced(&mut self) {
        (self.placed, self.window) = (false, None);
        self.curtains.clear();
        self.region.clear();
    }

    /// Frames aren't read, or the last one was another window's
    fn unread(&mut self) {
        (self.listed, self.pointed, self.pending) = (None, None, false);
        self.before.clear();
    }

    fn share(&mut self, sharing: Sharing) {
        if self.sharing != sharing {
            self.sharing = sharing;
            self.count();
            (self.placed, self.pending, self.fresh) = (false, false, 0);
            self.live.clear();
            self.region.clear();
            self.redraw(Instant::now());
        }
    }

    fn count(&mut self) {
        self.wanted = if self.sharing == Sharing::No { self.asked.ever.clone() } else { self.asked.stream.clone().join(&self.asked.ever) };
    }

    fn want(&mut self, asked: impl Into<Asked>) {
        let asked = asked.into();
        if self.asked != asked {
            self.asked = asked;
            self.count();
            self.redraw(Instant::now());
        }
    }

    /// True when everything has to be covered before Evi's layer is presented
    fn draws(&mut self, ours: Drawn) -> bool {
        let now = Instant::now();
        let was = std::mem::replace(&mut self.ours, ours);
        if was != Drawn::Nothing {
            self.was.push((now, was));
        }
        self.redraw(now);
        self.ours != Drawn::Nothing
    }
}

#[derive(Default)]
struct Stream {
    /// When it stops counting unless it's heard of again
    until: Option<Instant>,
    /// Since when nobody could tell Evi that it ended
    unheard: Option<Instant>,
}

/// The user's own streams, by key
#[derive(Default)]
struct Streams(HashMap<String, Stream>);

/// `guild:<guild>:<channel>:<user>` or `call:<channel>:<user>`
fn streamer(key: &str) -> Option<u64> {
    key.rsplit(':').next()?.parse().ok()
}

impl Streams {
    fn heard(&mut self, event: &str, d: &serde_json::Value, mine: impl Fn(u64) -> bool, now: Instant) {
        let id = |v: &serde_json::Value| v.as_str().and_then(|s| s.parse::<u64>().ok());
        let key = d["stream_key"].as_str().filter(|k| streamer(k).is_some_and(&mine));
        match (event, key) {
            ("STREAM_CREATE" | "STREAM_SERVER_UPDATE", Some(key)) => {
                self.0.insert(key.into(), Stream::default());
            }
            ("STREAM_DELETE", Some(key)) if d["unavailable"].as_bool() == Some(true) => {
                self.0.insert(key.into(), Stream { until: Some(now + UNCONFIRMED), unheard: None });
            }
            ("STREAM_DELETE", Some(key)) => {
                self.0.remove(key);
            }
            // Out of voice there: `channel_id` is null
            ("VOICE_STATE_UPDATE", _) if d["channel_id"].is_null() => {
                let (Some(user), guild) = (id(&d["user_id"]), d["guild_id"].as_str()) else { return };
                let there = guild.map_or("call:".to_string(), |g| format!("guild:{g}:"));
                self.0.retain(|k, _| streamer(k) != Some(user) || !k.starts_with(&there));
            }
            ("READY", _) => {
                let Some(user) = id(&d["user"]["id"]) else { return };
                self.0.iter_mut().filter(|(k, _)| streamer(k) == Some(user)).for_each(|(_, s)| s.until = Some(now + UNCONFIRMED));
            }
            _ => {}
        }
    }

    /// `heard_of`: whether Discord can still say that this user's stream ended
    fn on(&mut self, heard_of: impl Fn(u64) -> bool, now: Instant) -> bool {
        self.0.retain(|key, s| {
            s.unheard = if streamer(key).is_some_and(&heard_of) { None } else { s.unheard.or(Some(now)) };
            s.until.is_none_or(|t| now < t) && s.unheard.is_none_or(|t| now.duration_since(t) < UNCONFIRMED)
        });
        !self.0.is_empty()
    }
}

type Wants = HashMap<String, Asked>;

#[derive(Default)]
struct State {
    cover: Cover,
    /// By plugin: of those running, and of those stopped by anyone but you
    running: Wants,
    kept: HashMap<String, (Asked, Instant)>,
    streams: Streams,
    /// What the last start asked to show, and until when that holds for a stream that begins
    asked: Option<(Sharing, Instant)>,
    /// It counts as a stream until one is confirmed, or ends
    starting: bool,
    source: Sharing,
    /// What the stream showed before, as long as it may still
    before: Option<(Sharing, Instant)>,
    /// What Windows took, not what was asked of it
    covered: Covered,
    /// Why it's all of Discord, when it is
    why: &'static str,
    /// Goes up whenever the whole window has to be covered, so an older decision isn't carried out
    alarm: u64,
    /// The region the region window has
    sent: Option<Vec<Rect>>,
    /// Which one was sent last (`next_region`)
    nth: u64,
    /// Windows refused one of the cover's windows, so they're made anew
    remake: bool,
    /// When Phoenix's window was last minimised, restored, hidden or shown
    away: Option<Instant>,
}

impl State {
    /// Raises those that are to be up. True when Windows wouldn't raise one
    fn raise_curtains(&mut self) -> bool {
        let mut refused = false;
        for c in self.cover.curtains.iter_mut().filter(|c| c.up && !c.black) {
            if shade::raise(c.window, true) {
                c.black = true;
            } else {
                // Then it's the whole window
                (c.up, refused) = (false, true);
            }
        }
        if refused {
            (self.cover.placed, self.remake) = (false, true);
        }
        refused
    }

    /// Takes one curtain down that's no longer wanted up. One a time, so Phoenix's thread, which
    /// waits for the lock in every frame, doesn't wait for them all
    fn lower_curtain(&mut self) -> bool {
        let Some(c) = self.cover.curtains.iter_mut().find(|c| !c.up && c.black) else { return false };
        let took = shade::raise(c.window, false);
        c.black = !took;
        took
    }

    fn cover_all(&mut self, why: &'static str) {
        if self.covered != Covered::Window {
            self.why = why;
        }
        // It comes off again only once what takes its place is composed
        self.cover.placed = false;
        self.covered = if shade::cover_windows(true) { Covered::Window } else { Covered::Nothing };
    }

    /// A stopped plugin's areas stay until the stream ends or it's back with areas of its own
    fn want(&mut self, now: Instant) {
        let (running, sharing) = (&self.running, self.cover.sharing != Sharing::No);
        self.kept.retain(|id, (_, since)| !running.contains_key(id) && (sharing || now.duration_since(*since) < RELOAD));
        self.cover.want(running.values().chain(self.kept.values().map(|k| &k.0)).fold(Asked::default(), Asked::join));
    }

    /// None when a plugin was busy
    fn gathered(&mut self, running: Option<Wants>, now: Instant) {
        self.cover.unsure = running.is_none();
        self.running = running.unwrap_or_else(|| std::mem::take(&mut self.running));
        self.want(now);
    }

    fn start(&mut self, source: Sharing, heard_of: impl Fn(u64) -> bool, now: Instant) {
        if matches!(self.cover.sharing, Sharing::DiscordWindow | Sharing::Unknown) {
            self.before = Some((self.cover.sharing, now + SWITCHES));
        }
        (self.asked, self.starting, self.source) = (Some((source, now + UNCONFIRMED)), true, source);
        self.count_streams(heard_of, now);
    }

    fn event(&mut self, event: &str, d: &serde_json::Value, heard_of: impl Fn(u64) -> bool, now: Instant) {
        let mine = d["stream_key"].as_str().and_then(streamer).is_some_and(&heard_of);
        self.streams.heard(event, d, &heard_of, now);
        if mine && (event == "STREAM_CREATE" || event == "STREAM_DELETE" && d["unavailable"].as_bool() != Some(true)) {
            self.starting = false;
        }
        if let (true, "STREAM_CREATE", Some((source, _))) = (mine, event, self.asked) {
            self.source = source;
        }
        self.count_streams(heard_of, now);
    }

    fn count_streams(&mut self, heard_of: impl Fn(u64) -> bool, now: Instant) {
        self.asked = self.asked.filter(|(_, until)| now < *until);
        self.starting &= self.asked.is_some();
        let on = self.streams.on(heard_of, now) || self.starting;
        self.before = self.before.filter(|(_, until)| on && now < *until);
        if !on {
            self.source = Sharing::No;
        }
        let sharing = match self.source {
            _ if !on => Sharing::No,
            _ if self.before.is_some() => self.before.map_or(Sharing::Unknown, |b| b.0),
            Sharing::No => Sharing::Unknown,
            known => known,
        };
        self.cover.share(sharing);
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Read on Phoenix's thread for every frame and message, so without the lock
static WATCHING: AtomicBool = AtomicBool::new(false);
/// A plugin wants something covered, or was too busy to say. Without it Phoenix's frames aren't read for this
static ASKED: AtomicBool = AtomicBool::new(false);
/// The last frame of the main window was read
static READ: AtomicBool = AtomicBool::new(false);
static WAKE: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, Option<State>> {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(State::default);
    g
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(state().as_mut().expect("made in state()"))
}

/// Single areas are covered, or about to be: where Phoenix's window is matters
pub(crate) fn watching() -> bool {
    WATCHING.load(Ordering::Acquire)
}

pub(crate) fn asked() -> bool {
    ASKED.load(Ordering::Acquire)
}

/// Whether where things are in a frame matters to any plugin
pub(crate) fn reads_frames() -> bool {
    asked() || crate::on_screen::wanted()
}

/// The last frame was read, so there's no need for another
pub(crate) fn has_read() -> bool {
    READ.load(Ordering::Acquire)
}

/// A frame nobody wanted read. What an older one had is no longer known
pub(crate) fn unread() {
    if READ.load(Ordering::Relaxed) {
        new_window();
        // Asked for while this frame was drawn
        if reads_frames() {
            crate::redraw::everything();
        }
    }
}

/// Phoenix's main window is another one than the last frame's
pub(crate) fn new_window() {
    READ.store(false, Ordering::Release);
    settle_up(|s| {
        s.cover.unread();
        true
    });
}

/// Counts the regions, in the order they were decided on
fn next_region() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::SeqCst) + 1
}

/// After a change that may need more black: it's there, or all of Discord is, when this returns
fn settle_up(change: impl FnOnce(&mut State) -> bool) {
    let region = {
        let mut g = state();
        let s = g.as_mut().expect("made in state()");
        let alarmed = change(s);
        WATCHING.store(s.cover.areas_can_do(), Ordering::Release);
        ASKED.store(!s.cover.asked.is_empty() || s.cover.unsure, Ordering::Release);
        let why = s.cover.why();
        let refused = s.raise_curtains();
        if (refused || alarmed) && s.cover.show() == Show::Window {
            s.alarm += 1;
            s.cover_all(if refused { "Windows refused a curtain" } else { why });
            WAKE.notify_all();
        }
        (s.cover.areas_can_do() && s.sent.as_ref() != Some(&s.cover.region)).then(|| {
            s.nth = next_region();
            (s.cover.region.clone(), s.nth)
        })
    };
    // Outside the lock: another thread may have decided on a newer one meanwhile, and that one stays
    let Some((region, nth)) = region else { return };
    let took = shade::region(&region, nth);
    with(|s| {
        if s.nth == nth {
            s.sent = took.then_some(region);
        }
        if !took && s.cover.placed {
            s.cover.placed = false;
            s.alarm += 1;
            s.cover_all("the region wasn't taken in time");
        }
    });
}

static HEARD: Mutex<Option<Instant>> = Mutex::new(None);

/// Anything at all came from Discord's gateway, heartbeat answers included
pub(crate) fn heard() {
    *HEARD.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

fn heard_of(user: u64) -> bool {
    HEARD.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed() < SILENT) && crate::stores::signed_in(user)
}

/// Go Live was asked to start or to show something else (share_source.rs), before anything is sent
pub(crate) fn starting(source: Sharing) {
    crate::log(&format!("cover: a stream starts, showing {source:?}"));
    settle_up(|s| {
        s.start(source, heard_of, Instant::now());
        true
    });
}

/// A gateway event, before Phoenix reads it. Without it Phoenix has no server to stream to
pub(crate) fn gateway(event: &str, bytes: &[u8]) {
    if !matches!(event, "STREAM_CREATE" | "STREAM_SERVER_UPDATE" | "STREAM_DELETE" | "READY" | "LOGOUT" | "VOICE_STATE_UPDATE") {
        return;
    }
    if matches!(event, "READY" | "LOGOUT" | "VOICE_STATE_UPDATE") && with(|s| s.streams.0.is_empty()) {
        return;
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) else { return };
    settle_up(|s| {
        let before = s.cover.sharing;
        s.event(event, &v["d"], heard_of, Instant::now());
        if s.cover.sharing != before {
            crate::log(&format!("cover: {event}: your stream shows {:?}", s.cover.sharing));
        }
        s.cover.sharing != before
    });
}

/// On Phoenix's thread, for each frame of its main window, before it's presented
pub(crate) fn listed(listed: Listed) {
    static STUCK: std::sync::Once = std::sync::Once::new();
    let window = watching().then(shade::main_area).flatten();
    settle_up(|s| {
        if s.cover.live.len() > 200 {
            STUCK.call_once(|| crate::log("cover: Phoenix's frames aren't seen going out, so nothing is uncovered again"));
        }
        s.cover.listed(listed, window, Instant::now())
    });
    READ.store(true, Ordering::Release);
    crate::on_screen::drawn();
}

/// What the main window's last frame has boxed, and its scale. Nothing when it couldn't be read
pub(crate) fn last_drawn() -> (Vec<Mark>, f32) {
    with(|s| s.cover.listed.as_ref().filter(|_| !s.cover.blind && !s.cover.lost).map_or_else(Default::default, |l| (l.marks.clone(), l.scale)))
}

/// A frame of the main window couldn't be read
pub(crate) fn blind() {
    settle_up(|s| {
        s.cover.blind = true;
        true
    });
    READ.store(true, Ordering::Release);
    crate::on_screen::drawn();
}

/// On Phoenix's thread as a frame of its own has gone out (comp.rs)
pub(crate) fn presented() {
    with(|s| {
        s.cover.presented();
        if s.cover.unsettled() {
            WAKE.notify_all();
        }
    });
}

/// Boxes can't be found from here on: all of Discord is covered before this returns
pub(crate) fn lose() {
    settle_up(|s| {
        s.cover.lost = true;
        true
    });
}

/// The mouse, in the client pixels of the main window
pub(crate) fn mouse() -> Option<(i32, i32)> {
    shade::mouse()
}

/// Plugins' areas may have changed. Until they can be asked, all of Discord counts as wanted
pub(crate) fn refresh() {
    gather(true);
}

fn gather(changed: bool) {
    static START: std::sync::Once = std::sync::Once::new();
    // Tests share the process, and its plugins
    if cfg!(test) {
        return;
    }
    let running = crate::plugins::services::cover_areas();
    // The reader asks again when a plugin was busy
    if running.as_ref().is_none_or(|r| !r.is_empty()) {
        START.call_once(start);
    }
    if running.is_none() && !changed {
        return;
    }
    settle_up(|s| {
        let before = (s.cover.asked.clone(), s.cover.unsure);
        if running.as_ref().is_some_and(|r| *r != s.running) {
            GEN.fetch_add(1, Ordering::SeqCst);
            crate::render::wake();
        }
        s.gathered(running, Instant::now());
        before != (s.cover.asked.clone(), s.cover.unsure)
    });
    // Nobody wanted the last frame read
    if changed && asked() && !has_read() {
        crate::redraw::everything();
    }
}

/// This plugin is about to be stopped, and not by you: updated, reloaded or pulled
pub(crate) fn keep(plugin: &str) {
    let areas = crate::plugins::services::cover_areas_of(plugin);
    if !areas.is_empty() {
        with(|s| s.kept.insert(plugin.into(), (areas, Instant::now())));
    }
}

#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

/// As a plugin that covers the open chat, only on streams or everywhere
#[cfg(test)]
pub(crate) fn want_a_chat(everywhere: bool) {
    let (areas, channels) = (vec![Area::Chat], vec![]);
    let r = if everywhere { Resource::CaptureCover { areas, channels } } else { Resource::StreamCover { areas, channels } };
    settle_up(|s| {
        s.cover.want(Asked::of([&r].into_iter()));
        false
    });
}

#[cfg(test)]
pub(crate) fn keeps(plugin: &str) -> bool {
    with(|s| s.kept.contains_key(plugin))
}

/// You switched this plugin off or removed it, whether it ran or not
pub(crate) fn let_go(plugin: &str) {
    if with(|s| s.kept.remove(plugin)).is_some() {
        refresh();
    }
}

/// Before Phoenix's main window moves or changes size to `to`; None when it shows or hides, or
/// where it goes can't be told
fn moving(to: Option<Place>) {
    settle_up(|s| match to {
        Some(place) => {
            s.cover.resting(Some(place));
            false
        }
        None => {
            (s.cover.placed, s.away) = (false, Some(Instant::now()));
            true
        }
    });
}

/// Before Evi's layer is presented: what of Evi's or a plugin's is on it
pub(crate) fn drawing(ours: Drawn) {
    if with(|s| s.cover.ours != ours) {
        settle_up(|s| s.cover.draws(ours));
    }
}

pub(crate) fn current() -> CoverState {
    with(|s| CoverState { sharing: s.cover.sharing, covered: s.covered })
}

/// What's kept from one look to the next
#[derive(Default)]
struct Watch {
    shades: Option<shade::Shades>,
    hook: Option<shade::MoveHook>,
    /// The newest frame handed to Windows at each of the last few compositions, and when
    history: VecDeque<(Instant, u64)>,
    main: Option<isize>,
    /// Where Phoenix's window was at the last look, and when that last changed
    area: Option<Place>,
    moved: Option<Instant>,
}

impl Watch {
    /// Puts the cover's windows up and brings them to what's there now. Taking the cover off
    /// Phoenix's window is only ever done here. False when there's nothing to cover
    fn look(&mut self, main: Option<isize>) -> bool {
        let needed = with(|s| {
            let needed = s.cover.needed();
            // Under the lock too: a stream may be starting right now
            if !needed {
                shade::cover_windows(false);
                s.covered = Covered::Nothing;
                s.cover.displaced();
            }
            needed
        });
        if !needed {
            (self.hook, self.shades) = (None, None);
            return false;
        }
        // None may only mean that the window's lock was busy
        let main = main.or(self.main.filter(|&m| shade::exists(m)));
        self.main = main;
        if let Some(main) = main {
            self.hook = self.hook.take().filter(|h| h.main == main).or_else(|| shade::MoveHook::new(main));
        }
        let Some(main) = main.filter(|&m| shade::shown(m)) else {
            with(|s| {
                s.cover.displaced();
                s.cover_all("its window is hidden or minimised");
            });
            // Windows leaves them on the screen when it hides or destroys the one they belong to
            self.shades = None;
            return true;
        };
        if shade::iconic(main) {
            with(|s| {
                (s.cover.placed, s.away) = (false, Some(Instant::now()));
                s.cover_all("its window is hidden or minimised");
            });
            return true;
        }
        let refused = with(|s| std::mem::take(&mut s.remake));
        if refused || !self.shades.as_ref().is_some_and(|s| s.owner == main && s.fits() && watching()) {
            with(|s| {
                // Before the old windows go
                s.cover_all(if refused { "Windows refused one of the cover's windows" } else { "the cover's windows are made" });
                s.cover.displaced();
                s.sent = None;
            });
            if self.shades.is_some() {
                shade::composed();
            }
            self.shades = None;
            self.shades = watching().then(|| shade::Shades::new(main)).flatten();
            self.history.clear();
        }
        // The move hook tells of a move before it happens: one reading alone may be from before it
        let area = shade::client_area(main);
        let window = area.filter(|_| area == self.area);
        if area != self.area {
            self.moved = Some(Instant::now());
        }
        self.area = area;
        let upto = off_screen(&mut self.history, Instant::now());
        let ready = self.hook.is_some() && self.shades.as_ref().is_some_and(shade::Shades::up);
        settle_up(|s| {
            s.cover.lost = !cfg!(test) && !crate::native_ui::entries::able();
            if window.is_some() {
                s.cover.resting(window);
            }
            s.cover.redraw(Instant::now());
            if let Some(upto) = upto {
                s.cover.settle(upto);
            }
            self.history.push_back((Instant::now(), s.cover.shown));
            if !ready {
                s.cover.placed = false;
            }
            false
        });
        let (alarm, waits) = with(|s| {
            let placed = std::mem::replace(&mut s.cover.placed, true);
            let pieces = s.cover.show() == Show::Pieces;
            s.cover.placed = placed;
            (s.alarm, !placed && pieces && ready && s.away.is_none_or(|t| t.elapsed() >= AWAY) && s.sent.as_ref() == Some(&s.cover.region))
        });
        if waits && shade::composed() {
            with(|s| s.cover.placed = s.alarm == alarm);
        }
        // Before the lock: it asks about every window there is, and Phoenix's thread may be waiting
        let others = with(|s| s.cover.show() == Show::Pieces).then(|| shade::cover_popped_out(main));
        with(|s| {
            // An alarm meanwhile isn't undone
            if let Some(others) = others.filter(|_| s.cover.show() == Show::Pieces && s.alarm == alarm) {
                s.covered = if others { Covered::Areas } else { Covered::Nothing };
                shade::uncover(main);
            } else if s.cover.needed() {
                let why = s.cover.why();
                s.cover_all(why);
            }
        });
        while with(State::lower_curtain) {}
        // Last: what's covered doesn't wait for curtains, they only make moving cheap
        let rested = self.moved.is_none_or(|t| t.elapsed() >= RESTED);
        if let Some(shades) = self.shades.as_mut().filter(|_| rested) {
            // Those about to move are no curtains meanwhile
            let rects = with(|s| {
                let rects = s.cover.curtain_rects();
                s.cover.curtains.retain(|c| rects.contains(&c.rect));
                rects
            });
            if let Some(windows) = shades.hang(&rects) {
                settle_up(|s| {
                    s.cover.hung(windows);
                    false
                });
                while with(State::lower_curtain) {}
            }
        }
        true
    }
}

/// The newest frame that was handed to Windows long enough ago for the ones before it to be gone
fn off_screen(history: &mut VecDeque<(Instant, u64)>, now: Instant) -> Option<u64> {
    let mut upto = None;
    while history.len() >= HOLD && history.front().is_some_and(|h| now.duration_since(h.0) >= HOLD_FOR) {
        upto = history.pop_front().map(|h| h.1);
    }
    upto
}

/// Whether plugins are told now. That nothing is covered can't wait
fn due(told: CoverState, now: CoverState, since: Duration) -> bool {
    let bare = now.sharing != Sharing::No && now.covered == Covered::Nothing;
    now != told && (now.sharing != told.sharing || bare || since >= TELL_AFTER)
}

fn start() {
    let _ = std::thread::Builder::new().name("evi cover".into()).spawn(|| {
        let mut watch = Watch::default();
        let mut told = CoverState::default();
        let (mut now, mut changed) = (told, Instant::now());
        let mut asked = None::<Instant>;
        loop {
            if asked.is_none_or(|t| t.elapsed() >= LOOK_EVERY) {
                asked = Some(Instant::now());
                gather(false);
                settle_up(|s| {
                    let before = s.cover.sharing;
                    s.count_streams(heard_of, Instant::now());
                    s.cover.sharing != before
                });
            }
            let needed = watch.look(crate::pages::main_hwnd());
            let state_now = current();
            if state_now != now {
                (now, changed) = (state_now, Instant::now());
            }
            if due(told, now, changed.elapsed()) {
                told = now;
                let why = if told.covered == Covered::Window { format!(": {}", with(|s| s.why)) } else { String::new() };
                crate::log(&format!("cover: sharing {:?}, covered {:?}{why}", told.sharing, told.covered));
                crate::plugins::services::cover_changed(told);
            }
            // While something moves, every composition counts
            if needed && with(|s| s.cover.unsettled()) {
                shade::composition();
                continue;
            }
            let wait = if needed || now != told || with(|s| s.cover.unsure) { LOOK_EVERY } else { Duration::from_secs(1) };
            let g = state();
            if g.as_ref().is_some_and(|s| s.cover.needed() == needed && !s.cover.unsettled()) {
                drop(WAKE.wait_timeout(g, wait));
            }
        }
    });
}

#[cfg(test)]
mod tests;
