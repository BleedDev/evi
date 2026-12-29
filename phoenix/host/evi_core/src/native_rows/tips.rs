//! Which row icon the mouse is over, and clicks on it. A row can't be asked where it was drawn, so each icon's box has
//! a background naming it. frame.rs finds those in every finished frame and makes them invisible.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::plugins::people::Click;
use evi_plugin::Place;

const HUE: f32 = 0.123_456_7;
const LIGHTNESS: f32 = 0.000_012_3;
/// As a row draws it: enough for GPUI to paint, like tint.rs's codes
const ALPHA: f32 = 19.0 / 255.0;
/// As the frame shows it: less than one step of an 8-bit colour
pub(crate) const UNSEEN: f32 = 1.0 / 1024.0;
const TAGS: usize = 1 << 16;
/// How many of those pieces get. A plugin may register its line anew all the time, and people's icons mustn't
/// run out for it
const PIECES: usize = 1 << 12;
/// A click sooner than this after the icon came or moved was meant for what was there before
const STEADY: Duration = Duration::from_millis(500);
/// How long the popup waits for the mouse to come over from its icon
const LINGER: Duration = Duration::from_millis(150);
/// A click on the popup sooner than this after it came was meant for what's under it
const SETTLED: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Icon {
    pub user: u64,
    pub place: Place,
    /// Its position among the row's icons
    pub nth: usize,
    pub click: Option<Click>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tagged {
    Icon(Icon),
    /// Has a tooltip (`services::lines`)
    Piece(Piece),
    /// The area to point at for an icon that moves, whose pictures are `Strip` (`native_ui::motion`)
    Moving(Piece),
    Strip(Piece),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Piece {
    pub scope: u64,
    pub key: NonZeroU64,
    /// Its position in the row: a plugin's own tags may repeat
    pub nth: u32,
}

/// Client pixels: left, top, right, bottom
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spot {
    pub tag: u32,
    pub bounds: [f32; 4],
}

#[derive(Default)]
struct Tags {
    by_icon: HashMap<(u64, &'static str, usize, Option<Click>), u32>,
    by_piece: HashMap<Piece, u32>,
    by_moving: HashMap<Piece, [u32; 2]>,
    all: Vec<Tagged>,
    /// How many pieces were given, and those of pieces that are gone
    pieces: usize,
    spare: Vec<u32>,
}

impl Tags {
    fn add(&mut self, tagged: Tagged) -> u32 {
        if self.all.len() + 1 >= TAGS {
            return 0;
        }
        self.all.push(tagged);
        ANY.store(true, Ordering::Relaxed);
        self.all.len() as u32
    }

    fn add_piece(&mut self, tagged: Tagged) -> u32 {
        if let Some(tag) = self.spare.pop() {
            self.all[tag as usize - 1] = tagged;
            return tag;
        }
        if self.pieces == PIECES {
            return 0;
        }
        let tag = self.add(tagged);
        self.pieces += usize::from(tag != 0);
        tag
    }

    fn has_room(&self, pieces: usize) -> bool {
        self.spare.len() + PIECES - self.pieces >= pieces
    }

    /// The tags that were for pieces which are gone: other pieces get them
    fn take_back(&mut self, there: impl Fn(&Piece) -> bool) -> Vec<u32> {
        let mut gone = Vec::new();
        self.by_piece.retain(|piece, tag| {
            let stays = there(piece);
            if !stays {
                gone.push(*tag);
            }
            stays
        });
        self.by_moving.retain(|piece, both| {
            let stays = there(piece);
            if !stays {
                gone.extend(*both);
            }
            stays
        });
        self.spare.extend(&gone);
        gone
    }
}

#[derive(Default)]
struct Hover {
    /// Nothing draws popups or tells plugins of clicks any more: no icon is one to point at
    stopped: bool,
    /// Since when each is where it is
    spots: Vec<(Spot, Instant)>,
    mouse: Option<(i32, i32)>,
    /// The icon whose popup shows
    over: Option<Spot>,
    /// Its icon's tag and where it is: the popup, and the cards beside things in it
    popup: Option<(u32, Vec<[f32; 4]>)>,
    popup_since: Option<Instant>,
    /// The mouse is on something to click in it
    hand: bool,
    /// The left button went down on the popup and is still held
    popup_held: bool,
    /// What the popup hasn't been told of yet
    clicks: Clicks,
    left: Option<Instant>,
    down: Option<u32>,
    last_click: Option<(u32, Instant)>,
    /// Icons clicked, twice or once, that their plugins haven't been told of yet
    clicked: Vec<(Spot, bool)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Clicks {
    pressed: bool,
    released: bool,
    right: bool,
    at: (i32, i32),
}

/// Whether anything was ever given a tag: until then a frame has none to look for
static ANY: AtomicBool = AtomicBool::new(false);
static ICONS: LazyLock<Mutex<Tags>> = LazyLock::new(Default::default);
static HOVER: LazyLock<Mutex<Hover>> = LazyLock::new(Default::default);

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn any() -> bool {
    ANY.load(Ordering::Relaxed)
}

/// With tags for that many pieces, if there can be. Those of pieces that are gone are only taken back once none
/// are left, so most were off the screen long ago
fn with_room(pieces: usize) -> MutexGuard<'static, Tags> {
    let tags = locked(&ICONS);
    if tags.has_room(pieces) {
        return tags;
    }
    drop(tags);
    // Asks plugins' own locks, so with none of these held
    if let Some(there) = crate::plugins::services::registered() {
        let gone = locked(&ICONS).take_back(|p| there.contains(&(p.scope, p.key)));
        crate::native_ui::motion::forget(&gone);
    }
    locked(&ICONS)
}

/// 0 when there's no number left for it
pub(super) fn tag(icon: Icon) -> u32 {
    let mut tags = locked(&ICONS);
    let key = (icon.user, icon.place.name(), icon.nth, icon.click);
    if let Some(&tag) = tags.by_icon.get(&key) {
        return tag;
    }
    let tag = tags.add(Tagged::Icon(icon));
    if tag != 0 {
        tags.by_icon.insert(key, tag);
    }
    tag
}

pub(crate) fn piece_tag(piece: Piece) -> u32 {
    let known = locked(&ICONS).by_piece.get(&piece).copied();
    if let Some(tag) = known {
        return tag;
    }
    let mut tags = with_room(1);
    let tag = tags.add_piece(Tagged::Piece(piece));
    if tag != 0 {
        tags.by_piece.insert(piece, tag);
    }
    tag
}

/// `Tagged::Moving` and `Tagged::Strip`
pub(crate) fn moving_tags(piece: Piece) -> [u32; 2] {
    let known = locked(&ICONS).by_moving.get(&piece).copied();
    if let Some(both) = known {
        return both;
    }
    let mut tags = with_room(2);
    let both = [Tagged::Moving(piece), Tagged::Strip(piece)].map(|tagged| tags.add_piece(tagged));
    if both.contains(&0) {
        tags.spare.extend(both.into_iter().filter(|tag| *tag != 0));
        return [0; 2];
    }
    tags.by_moving.insert(piece, both);
    both
}

pub(crate) fn tagged(tag: u32) -> Option<Tagged> {
    locked(&ICONS).all.get(tag.checked_sub(1)? as usize).copied()
}

pub(crate) fn icon(tag: u32) -> Option<Icon> {
    match tagged(tag)? {
        Tagged::Icon(icon) => Some(icon),
        Tagged::Piece(_) | Tagged::Moving(_) | Tagged::Strip(_) => None,
    }
}

pub(crate) fn background(tag: u32) -> [f32; 4] {
    [HUE, tag as f32 / TAGS as f32, LIGHTNESS, ALPHA]
}

/// An element's opacity only changes the alpha
pub(crate) fn tag_of([h, s, l, a]: [f32; 4]) -> Option<u32> {
    (h.to_bits() == HUE.to_bits() && l.to_bits() == LIGHTNESS.to_bits() && a > 0.0 && a <= ALPHA).then_some((s * TAGS as f32) as u32)
}

pub(crate) fn within([left, top, right, bottom]: [f32; 4], (x, y): (i32, i32)) -> bool {
    let (x, y) = (x as f32, y as f32);
    x >= left && y >= top && x < right && y < bottom
}

impl Hover {
    /// A press that was taken is still taken to its end: Phoenix never heard it begin
    fn stop(&mut self) {
        *self = Hover { stopped: true, down: self.down, popup_held: self.popup_held, ..Hover::default() };
    }

    fn drawn(&mut self, spots: Vec<Spot>, now: Instant) {
        if self.stopped {
            return;
        }
        let since = |s: &Spot| self.spots.iter().find(|(old, _)| old == s).map_or(now, |(_, t)| *t);
        self.spots = spots.into_iter().map(|s| (s, since(&s))).collect();
    }

    fn at(&self, at: (i32, i32)) -> Option<(Spot, Instant)> {
        self.spots.iter().find(|(s, _)| within(s.bounds, at)).copied()
    }

    fn on_popup(&self) -> bool {
        self.mouse.zip(self.popup.as_ref()).is_some_and(|(at, (tag, area))| area.iter().any(|b| within(*b, at)) && self.over.is_some_and(|s| s.tag == *tag))
    }

    /// Whether the renderer has something to do now or after `LINGER`
    fn update(&mut self, now: Instant) -> bool {
        let still = self.over.and_then(|o| self.spots.iter().map(|(s, _)| *s).find(|s| s.tag == o.tag));
        let had_left = self.left;
        let over = match self.mouse {
            None => None,
            Some(_) if still.is_some() && self.on_popup() => {
                self.left = None;
                still
            }
            Some(at) => match self.at(at) {
                Some((spot, _)) => {
                    self.left = None;
                    Some(spot)
                }
                None => still.filter(|_| now.duration_since(*self.left.get_or_insert(now)) < LINGER),
            },
        };
        if over.is_none() {
            (self.left, self.popup, self.popup_since, self.hand) = (None, None, None, false);
            self.clicks = Clicks::default();
        }
        std::mem::replace(&mut self.over, over) != over || self.left != had_left
    }

    fn popup_is(&mut self, tag: u32, area: Vec<[f32; 4]>, hand: bool, now: Instant) {
        if self.popup.as_ref().is_none_or(|(before, _)| *before != tag) {
            self.popup_since = Some(now);
        }
        (self.popup, self.hand) = (Some((tag, area)), hand);
    }

    fn press_popup(&mut self, now: Instant) {
        self.popup_held = true;
        if let Some(at) = self.mouse.filter(|_| self.popup_since.is_some_and(|t| now.duration_since(t) >= SETTLED)) {
            self.clicks = Clicks { pressed: true, at, ..Clicks::default() };
        }
    }

    fn heard(&mut self, tag: u32, scale: f32, now: Instant) -> Heard {
        // Going straight from one icon to the next, what's there is still the last one's
        let since = self.popup_since.filter(|_| self.popup.as_ref().is_some_and(|(shown, _)| *shown == tag));
        let clicks = Some(std::mem::take(&mut self.clicks)).filter(|_| since.is_some()).unwrap_or_default();
        let css = |(x, y): (i32, i32)| (x as f32 / scale, y as f32 / scale);
        let input = crate::ui::Input {
            mouse: self.mouse.map(css),
            down: self.popup_held && since.is_some(),
            pressed: clicks.pressed,
            released: clicks.released,
            right: clicks.right,
            press_at: css(clicks.at),
            ..crate::ui::Input::new()
        };
        Heard { input, age: since.map_or(0.0, |t| now.duration_since(t).as_secs_f32()) }
    }

    /// Whether the button went down on the popup
    fn release_popup(&mut self) -> bool {
        let held = std::mem::take(&mut self.popup_held);
        self.clicks.released |= held;
        held
    }

    fn press(&mut self, at: (i32, i32), now: Instant, clickable: impl Fn(u32) -> bool) -> bool {
        self.down = self.at(at).filter(|(s, since)| now.duration_since(*since) >= STEADY && clickable(s.tag)).map(|(s, _)| s.tag);
        self.down.is_some()
    }

    /// The icon clicked, where it is and whether it's a double click
    fn release(&mut self, tag: u32, at: (i32, i32), now: Instant, double_within: Duration) -> Option<(Spot, bool)> {
        let (spot, _) = self.at(at).filter(|(s, _)| s.tag == tag)?;
        let double = self.last_click.take().is_some_and(|(last, t)| last == tag && now.duration_since(t) <= double_within);
        if !double {
            self.last_click = Some((tag, now));
        }
        Some((spot, double))
    }
}

pub(crate) fn drawn(spots: Vec<Spot>) {
    let (mut moving, mut rest) = (vec![], vec![]);
    for spot in spots {
        match tagged(spot.tag) {
            Some(Tagged::Moving(_)) => moving.push(spot),
            Some(Tagged::Strip(_)) => {}
            _ => rest.push(spot),
        }
    }
    crate::native_ui::motion::drawn(moving);
    let spots = rest;
    static SAID: AtomicBool = AtomicBool::new(false);
    if !spots.is_empty() && !SAID.swap(true, Ordering::Relaxed) {
        crate::log("row icons: plugins' icons in Phoenix's rows can be pointed at");
    }
    let mut hover = locked(&HOVER);
    let now = Instant::now();
    hover.drawn(spots, now);
    if hover.update(now) {
        drop(hover);
        crate::render::wake();
    }
}

/// Evi's render thread is gone for good: the mouse over the rows is Phoenix's
pub(crate) fn stop() {
    locked(&HOVER).stop();
}

/// A drag that began elsewhere stays Phoenix's
pub(crate) fn moved(at: (i32, i32), held: bool) {
    let dragging = {
        let mut hover = locked(&HOVER);
        if !held {
            hover.popup_held = false;
        }
        held && hover.down.is_none() && !hover.popup_held
    };
    mouse((!dragging).then_some(at));
}

/// `None` when it left the window, or turned the wheel or pressed a button there
pub(crate) fn mouse(at: Option<(i32, i32)>) {
    let mut hover = locked(&HOVER);
    if hover.spots.is_empty() && hover.over.is_none() {
        hover.mouse = at;
        return;
    }
    let moved = std::mem::replace(&mut hover.mouse, at) != at;
    if hover.update(Instant::now()) || moved && hover.on_popup() {
        drop(hover);
        crate::render::wake();
    }
}

/// For the renderer: what to show a popup for, and when to look again
pub(crate) fn showing() -> Option<Spot> {
    let mut hover = locked(&HOVER);
    hover.update(Instant::now());
    hover.over
}

pub(crate) fn wait() -> Option<Duration> {
    let hover = locked(&HOVER);
    hover.left.map(|t| LINGER.saturating_sub(t.elapsed()) + Duration::from_millis(1))
}

pub(crate) fn popup_shown(tag: u32, area: Vec<[f32; 4]>, hand: bool) {
    locked(&HOVER).popup_is(tag, area, hand, Instant::now());
}

/// What the popup is to hear of in a frame
pub(crate) struct Heard {
    pub input: crate::ui::Input,
    /// Seconds since it opened: 0 in its first frame
    pub age: f32,
}

/// For the popup of the icon `tag`, in client pixels over `scale`
pub(crate) fn popup_input(tag: u32, scale: f32) -> Heard {
    locked(&HOVER).heard(tag, scale, Instant::now())
}

pub(crate) fn on_target() -> bool {
    locked(&HOVER).hand
}

pub(crate) fn popup_press() {
    locked(&HOVER).press_popup(Instant::now());
    crate::render::wake();
}

/// As `release`: true for the end of every press that began on the popup
pub(crate) fn popup_release() -> bool {
    let held = locked(&HOVER).release_popup();
    if held {
        crate::render::wake();
    }
    held
}

pub(crate) fn popup_right_click() {
    locked(&HOVER).clicks.right = true;
    crate::render::wake();
}

/// What's under the popup mustn't hear of the mouse there
pub(crate) fn on_popup() -> bool {
    locked(&HOVER).on_popup()
}

fn clickable(tag: u32) -> bool {
    icon(tag).is_some_and(|i| i.click.is_some())
}

pub(crate) fn over_clickable() -> bool {
    let hover = locked(&HOVER);
    let on = hover.mouse.filter(|_| !hover.on_popup()).and_then(|at| hover.at(at));
    drop(hover);
    on.is_some_and(|(s, _)| clickable(s.tag))
}

/// Whether it's for an icon, so the row under it mustn't hear of it
pub(crate) fn press(at: (i32, i32)) -> bool {
    locked(&HOVER).press(at, Instant::now(), clickable)
}

/// As `press`: true for the end of every press that was for an icon
pub(crate) fn release(at: (i32, i32)) -> bool {
    let double_within = Duration::from_millis(unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() }.into());
    let mut hover = locked(&HOVER);
    let Some(tag) = hover.down.take() else { return false };
    if let Some(clicked) = hover.release(tag, at, Instant::now(), double_within) {
        hover.clicked.push(clicked);
        drop(hover);
        crate::render::wake();
    }
    true
}

/// Passes clicks on icons to their plugins. Not on Phoenix's thread: a plugin may take its time
pub(crate) fn tell_clicks() {
    let clicked = std::mem::take(&mut locked(&HOVER).clicked);
    for (spot, double) in clicked {
        if let Some((click, user)) = icon(spot.tag).and_then(|i| Some((i.click?, i.user))) {
            crate::plugins::people::clicked(click, user, double, spot.bounds);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_is_known_by_its_background() {
        let icon_a = Icon { user: 42, place: Place::DmList, nth: 0, click: None };
        let icon_b = Icon { place: Place::ChatHeader, ..icon_a };
        let (a, b) = (tag(icon_a), tag(icon_b));
        assert_ne!(a, b);
        assert_eq!(tag(icon_a), a);
        for (t, i) in [(a, icon_a), (b, icon_b)] {
            let mut colour = background(t);
            assert_eq!(tag_of(colour).and_then(icon), Some(i));
            colour[3] *= 0.4;
            assert_eq!(tag_of(colour).and_then(icon), Some(i), "in a row that's fading");
            colour[3] = UNSEEN;
            assert_eq!(tag_of(colour).and_then(icon), Some(i), "in a row GPUI draws again from its cache");
        }
        for t in [1, 2, 4095, 65_535] {
            assert_eq!(tag_of(background(t)), Some(t));
        }
        assert_eq!(tag_of([0.0, 0.5, 0.0, 1.0]), None);
        assert_eq!(icon(0), None);
    }

    #[test]
    fn pieces_that_are_gone_give_their_tags_back() {
        let mut tags = Tags::default();
        let piece = |key: u64| Piece { scope: 1, key: NonZeroU64::new(key).unwrap(), nth: 0 };
        for key in 1..=PIECES as u64 - 2 {
            let tag = tags.add_piece(Tagged::Piece(piece(key)));
            tags.by_piece.insert(piece(key), tag);
        }
        assert!(tags.has_room(2) && !tags.has_room(3));
        let moving = piece(9000);
        let both = [Tagged::Moving(moving), Tagged::Strip(moving)].map(|t| tags.add_piece(t));
        tags.by_moving.insert(moving, both);
        assert!(!tags.has_room(1) && tags.add_piece(Tagged::Piece(piece(9001))) == 0);
        let icon = Icon { user: 42, place: Place::DmList, nth: 0, click: None };
        assert_eq!(tags.add(Tagged::Icon(icon)) as usize, PIECES + 1, "people's icons still get theirs");
        let mut gone = tags.take_back(|p| p.key.get() > 1 && *p != moving);
        gone.sort();
        assert_eq!(gone, [1, both[0], both[1]]);
        assert!(tags.has_room(3) && tags.by_moving.is_empty() && tags.by_piece.len() == PIECES - 3);
        let again = tags.add_piece(Tagged::Piece(piece(9001)));
        assert!(gone.contains(&again) && tags.all[again as usize - 1] == Tagged::Piece(piece(9001)));
        assert!(tags.take_back(|_| true).is_empty() && tags.has_room(2) && !tags.has_room(3));
    }

    #[test]
    fn follows_rows_that_move_under_a_still_mouse() {
        let mut h = Hover::default();
        let spot = |tag, y: f32| Spot { tag, bounds: [100.0, y, 116.0, y + 16.0] };
        let now = Instant::now();
        h.drawn(vec![spot(1, 50.0), spot(2, 90.0)], now);
        h.mouse = Some((108, 55));
        assert!(h.update(now) && h.over.unwrap().tag == 1);
        assert!(!h.update(now));
        h.drawn(vec![spot(1, 10.0), spot(2, 50.0)], now);
        assert!(h.update(now) && h.over.unwrap().tag == 2);
        h.mouse = None;
        assert!(h.update(now) && h.over.is_none());
    }

    #[test]
    fn the_popup_waits_for_the_mouse_and_stays_under_it() {
        let mut h = Hover::default();
        let spot = |tag, y: f32| Spot { tag, bounds: [100.0, y, 116.0, y + 16.0] };
        let start = Instant::now();
        let mut go = |h: &mut Hover, at, ms| {
            h.mouse = at;
            let woke = h.update(start + Duration::from_millis(ms));
            (woke, h.over.map(|s| s.tag))
        };
        // Icon 2 is under icon 1's popup
        let list = || vec![spot(1, 50.0), Spot { tag: 2, bounds: [140.0, 70.0, 156.0, 86.0] }];
        h.drawn(list(), start);
        assert_eq!(go(&mut h, Some((108, 55)), 0), (true, Some(1)));
        h.popup = Some((1, vec![[127.0, 20.0, 260.0, 90.0]]));
        assert_eq!(go(&mut h, Some((120, 55)), 10), (true, Some(1)), "on its way over: the renderer has to look again");
        assert_eq!(go(&mut h, Some((130, 55)), 100), (true, Some(1)));
        assert!(h.on_popup() && h.left.is_none());
        assert_eq!(go(&mut h, Some((145, 75)), 5000), (false, Some(1)), "not the icon under it");
        assert_eq!(go(&mut h, Some((300, 55)), 6000), (true, Some(1)));
        assert_eq!(go(&mut h, Some((300, 55)), 6300), (true, None));
        assert!(!h.on_popup() && h.popup.is_none());
        assert_eq!(go(&mut h, Some((145, 75)), 6400), (true, Some(2)));
        assert_eq!(go(&mut h, Some((108, 55)), 6500), (true, Some(1)));
        h.popup = Some((1, vec![[127.0, 20.0, 260.0, 90.0]]));
        go(&mut h, Some((130, 55)), 6600);
        h.drawn(vec![], start);
        assert_eq!(go(&mut h, Some((130, 55)), 6700), (true, None), "its row is gone");
    }

    #[test]
    fn a_popup_hears_of_clicks_once_it_has_been_there() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let area = || vec![[127.0, 20.0, 260.0, 90.0]];
        let mut h = Hover { mouse: Some((130, 55)), ..Hover::default() };
        h.popup_is(1, area(), false, start);
        h.press_popup(at(100));
        assert!(h.release_popup() && !h.clicks.pressed, "it came under the mouse just now");
        h.clicks = Clicks::default();
        h.popup_is(1, area(), true, at(290));
        h.press_popup(at(310));
        assert_eq!(h.clicks, Clicks { pressed: true, at: (130, 55), ..Clicks::default() });
        assert!(h.release_popup() && h.clicks.pressed && h.clicks.released, "both within one frame");
        assert!(!h.release_popup(), "pressed elsewhere");
        let next = Hover { popup: h.popup.clone(), popup_since: h.popup_since, clicks: h.clicks, ..Hover::default() }.heard(2, 2.0, at(315));
        assert!(!next.input.pressed && next.age == 0.0, "the next icon's popup isn't told");
        let told = h.heard(1, 2.0, at(315));
        assert!(told.input.pressed && told.input.released && told.input.press_at == (65.0, 27.5) && told.age > 0.3);
        h.clicks.right = true;
        assert!(h.heard(1, 2.0, at(316)).input.right && !h.heard(1, 2.0, at(317)).input.right, "a right-click once");
        h.popup_is(2, area(), false, at(320));
        h.clicks = Clicks::default();
        h.press_popup(at(400));
        assert!(!h.clicks.pressed, "another icon's");
        h.mouse = None;
        h.update(at(500));
        assert!(h.popup_since.is_none() && !h.hand);
    }

    #[test]
    fn only_clicks_meant_for_an_icon_are_taken() {
        let mut h = Hover::default();
        let spot = |tag, y: f32| Spot { tag, bounds: [100.0, y, 116.0, y + 16.0] };
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let within = Duration::from_millis(500);
        let (first, second) = ((108, 55), (108, 95));
        let clickable = |tag| tag != 3;
        h.drawn(vec![spot(1, 50.0), spot(2, 90.0), spot(3, 130.0)], at(0));
        assert!(!h.press(first, at(100), clickable), "it came under the mouse just now");
        h.drawn(vec![spot(1, 50.0), spot(2, 90.0), spot(3, 130.0)], at(400));
        assert!(!h.press((108, 135), at(900), clickable) && !h.press((300, 55), at(900), clickable));
        assert!(h.press(first, at(900), clickable));
        assert_eq!(h.release(1, first, at(950), within).map(|(s, double)| (s.tag, double)), Some((1, false)));
        assert_eq!(h.release(1, first, at(1100), within).map(|(s, double)| (s.tag, double)), Some((1, true)));
        assert_eq!(h.release(1, first, at(1200), within).map(|(s, double)| (s.tag, double)), Some((1, false)), "the third click starts over");
        assert_eq!(h.release(2, second, at(1300), within).map(|(s, double)| (s.tag, double)), Some((2, false)), "another icon");
        assert_eq!(h.release(2, second, at(1900), within).map(|(s, double)| (s.tag, double)), Some((2, false)), "too slow");
        assert_eq!(h.release(2, first, at(2000), within), None, "let go elsewhere");
        h.drawn(vec![spot(1, 10.0), spot(2, 50.0)], at(2000));
        assert!(!h.press(first, at(2100), clickable), "the list moved");
    }

    #[test]
    fn no_icon_takes_the_mouse_once_nothing_draws() {
        let spot = Spot { tag: 1, bounds: [100.0, 50.0, 116.0, 66.0] };
        let start = Instant::now();
        let later = start + STEADY;
        let mut h = Hover { mouse: Some((108, 55)), ..Hover::default() };
        h.drawn(vec![spot], start);
        h.update(start);
        h.popup_is(1, vec![[100.0, 50.0, 200.0, 90.0]], true, start);
        assert!(h.press((108, 55), later, |_| true) && h.on_popup());
        h.stop();
        assert!(h.down == Some(1) && h.over.is_none() && !h.on_popup() && !h.hand, "only the press at hand is still Evi's");
        // Phoenix's frames go on
        h.drawn(vec![spot], start);
        assert!(!h.press((108, 55), later, |_| true) && h.down.is_none());
        h.mouse = Some((108, 55));
        assert!(!h.update(later) && h.over.is_none());
    }
}
