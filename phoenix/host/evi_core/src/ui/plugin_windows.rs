//! Windows whose whole surface is a plugin's: dialogs in the middle and popouts under what opened them,
//! one over the other, with Evi's own questions over all of them.
use super::boxes::{bezier, EASE_OUT};
use super::layout::blinks;
use super::{dialogs, panels, ts, Colour, Dialog, Rect, Ui};
use crate::plugins::{services, UiItem};
use evi_plugin::extensions::{ui::{Node, Widget}, Input};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::Foundation::Numerics::Matrix3x2;

/// What Phoenix's window keeps around a dialog, on both sides together, and around what opens under something
const DIALOG_MARGIN: (f32, f32) = (32.0, 64.0);
pub(super) const POPOUT_MARGIN: f32 = 8.0;
const POPOUT_GAP: f32 = 8.0;
/// From a window to its plugin's name under it, where `DIALOG_MARGIN` leaves room
const LABEL_GAP: f32 = 8.0;
const LABEL_H: f32 = 16.0;
/// Around one that has a plate of its own
const PILL: (f32, f32) = (8.0, 1.0);
/// How long after a press a popout still opens where that was, and how soon it opens because of it
const PRESS_KEPT: Duration = Duration::from_secs(10);
const JUST_PRESSED: Duration = Duration::from_secs(1);
/// Evi's desktop toolkit moves its dialogs with these (`--evi-spring-in`)
const SPRING: [f32; 17] = [0.0, 0.08, 0.252, 0.447, 0.625, 0.769, 0.875, 0.946, 0.99, 1.014, 1.024, 1.026, 1.023, 1.018, 1.013, 1.009, 1.0];

/// The box something was pressed in: client pixels for what Phoenix drew, CSS px in Evi's windows
#[derive(Clone, Copy, Debug, PartialEq)]
enum Anchor {
    Client([i32; 4]),
    /// An icon by someone's name or in a row, in client pixels
    Icon([f32; 4]),
    Css(Rect),
    /// In a corner card, which lies over the windows
    Card(Rect),
}

struct Window {
    plugin: String,
    id: String,
    popout: bool,
    scope: u64,
    key: NonZeroU64,
    root: Arc<Node>,
    anchor: Option<Anchor>,
    /// Its plugin's name goes under it
    named: bool,
    /// How long it has been open
    age: f32,
    fresh: bool,
    /// Its plugin showed it again while it was on top: only its field gets the focus back
    again: bool,
}

impl Window {
    fn name(&self) -> String {
        format!("{}/{}", self.plugin, self.id)
    }
}

/// The name of a window's plugin, and where it's written
#[derive(Clone)]
pub(super) struct Label {
    pub at: Rect,
    pub text: String,
    pub pill: bool,
    pub opacity: f32,
}

#[derive(Default)]
struct Open {
    windows: Vec<Window>,
    /// A plugin other than the topmost window's that Evi has a question about
    asking: Option<String>,
    /// What the click that has begun closes: windows it's beside, but none that open meanwhile
    leaving: Vec<NonZeroU64>,
    /// It began on the button one of them opened from, and does nothing else
    toggling: bool,
}

/// The plugin whose button was pressed last, and where that is. Phoenix's UI thread writes it, so nothing is
/// done while it's held.
static PRESSED: Mutex<Option<(String, Anchor, Instant)>> = Mutex::new(None);
static OPEN: Mutex<Open> = Mutex::new(Open { windows: Vec::new(), asking: None, leaving: Vec::new(), toggling: false });

fn open() -> MutexGuard<'static, Open> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}

fn note_press(plugin: &str, at: Anchor) {
    let press = Some((plugin.into(), at, Instant::now()));
    *PRESSED.lock().unwrap_or_else(|e| e.into_inner()) = press;
}

fn last_press() -> Option<(String, Anchor, Instant)> {
    PRESSED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn any() -> bool {
    !open().windows.is_empty()
}

/// Where a plugin's button among Phoenix's own was pressed, in client pixels
pub(crate) fn pressed(plugin: &str, at: [i32; 4]) {
    note_press(plugin, Anchor::Client(at));
}

/// Where a plugin's icon by a name or in a row was clicked, in client pixels
pub(crate) fn pressed_icon(plugin: &str, at: [f32; 4]) {
    note_press(plugin, Anchor::Icon(at));
}

/// With those about to open, so a plugin that swaps one window for another counts all along
pub(crate) fn plugins_with_windows() -> Vec<String> {
    let dialog = dialogs::shown_by();
    open().windows.iter().map(|w| w.plugin.clone()).chain(dialog).collect()
}

/// A question of Evi's about this plugin goes over the windows that are open
pub(crate) fn ask_over(plugin: &str) -> bool {
    let mut open = open();
    let over = !open.windows.is_empty();
    if over {
        open.asking = Some(plugin.into());
    }
    over
}

/// Takes over a view with a styled root: over the plugin's other windows, instead of anyone else's.
/// A dialog closes the popouts it was opened from.
pub(super) fn adopt(plugin: &str, id: &str, popout: bool, scope: u64, key: NonZeroU64, root: Node) {
    let mut open = open();
    if let Some(w) = open.windows.last_mut().filter(|w| !popout && !w.popout && w.plugin == plugin && w.id == id && w.key == key) {
        (w.root, w.scope, w.again) = (Arc::new(root), scope, true);
        return;
    }
    let gone: Vec<Window> = open.windows.extract_if(.., |w| w.plugin != plugin || w.id == id || !popout && w.popout).collect();
    let press = last_press().filter(|(who, _, when)| popout && who == plugin && when.elapsed() < PRESS_KEPT);
    let named = !popout || has_field(&root) || press.as_ref().is_none_or(|(_, _, when)| when.elapsed() >= JUST_PRESSED);
    let anchor = press.map(|(_, at, _)| at);
    open.leaving.retain(|k| *k != key);
    open.windows.push(Window { plugin: plugin.into(), id: id.into(), popout, scope, key, root: Arc::new(root), anchor, named, age: 0.0, fresh: true, again: false });
    drop(open);
    gone.iter().filter(|w| w.id != id || w.plugin != plugin).for_each(tell_closed);
}

/// (tag, text) of the field that starts with the focus
fn focused_in(node: &Node) -> Option<(u32, &str)> {
    match node.widget.plain() {
        Widget::Input { value, .. } if node.widget.style().is_some_and(|s| s.focused && !s.disabled) => Some((node.tag, value)),
        _ => node.children.iter().find_map(focused_in),
    }
}

/// Its popouts are all that's open
pub(super) fn popouts_of(plugin: &str) -> bool {
    let open = open();
    !open.windows.is_empty() && open.windows.iter().all(|w| w.popout && w.plugin == plugin)
}

/// A press on something of the plugin's in its settings: its popout opens there
pub(crate) fn pressed_at(plugin: &str, r: Rect) {
    note_press(plugin, Anchor::Css(r));
}

pub(crate) fn pressed_in_card(plugin: &str, r: Rect) {
    note_press(plugin, Anchor::Card(r));
}

fn has_field(node: &Node) -> bool {
    matches!(node.widget.plain(), Widget::Input { .. }) || node.parts().any(has_field)
}

/// As if every plugin had sent its trees again (for the preview's timing)
pub(crate) fn send_again() {
    open().windows.iter_mut().for_each(|w| w.root = Arc::new((*w.root).clone()));
}

fn tell_closed(w: &Window) {
    services::window_input(&w.plugin, w.scope, w.key, w.root.tag, Input::Closed, false);
}

/// `Evi::hide`: the plugin knows, so nothing is said. Popouts opened from it go too.
pub(super) fn hide(plugin: &str, id: &str) -> bool {
    let mut open = open();
    let Some(at) = open.windows.iter().position(|w| w.plugin == plugin && w.id == id) else { return super::corners::hide(plugin, id) };
    open.windows.remove(at);
    while open.windows.get(at).is_some_and(|w| w.popout) {
        open.windows.remove(at);
    }
    true
}

pub(super) fn update(plugin: &str, scope: u64, key: NonZeroU64, root: &Node) -> bool {
    let typed = has_field(root);
    let mut open = open();
    let Some(w) = open.windows.iter_mut().find(|w| w.plugin == plugin && w.key == key) else { return super::corners::update(plugin, scope, key, root) };
    w.scope = scope;
    w.named |= typed;
    w.root = Arc::new(root.clone());
    true
}

pub(super) fn release(plugin: &str, key: NonZeroU64) -> bool {
    let mut open = open();
    let before = open.windows.len();
    open.windows.retain(|w| w.plugin != plugin || w.key != key);
    open.windows.len() != before || super::corners::release(plugin, key)
}

/// All of a plugin's (`Some`) or everyone's, without a word to them: they stop or change accounts
pub(super) fn clear(plugin: Option<&str>) -> bool {
    let mut open = open();
    let before = open.windows.len();
    open.windows.retain(|w| plugin.is_some_and(|p| w.plugin != p));
    if plugin.is_none() {
        *PRESSED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    super::corners::clear(plugin) || open.windows.len() != before
}

/// Which windows a press closes, and whether it does nothing else: the popouts over what it's on, or else a
/// dialog it's beside. `at` is where each is; one that only just came can't be meant.
fn left_by(windows: &[Window], at: &[Rect], press: (f32, f32)) -> (Vec<NonZeroU64>, bool) {
    let beside = |n: &usize| !at[*n].contains(press.0, press.1);
    let popouts: Vec<usize> = (0..windows.len()).rev().take_while(|&n| windows[n].popout).take_while(beside).collect();
    if popouts.is_empty() {
        let last = windows.len() - 1;
        return (Some(last).filter(|n| !windows[*n].popout && beside(n)).map(|n| windows[n].key).into_iter().collect(), false);
    }
    let gone: Vec<&Window> = popouts.into_iter().map(|n| &windows[n]).filter(|w| !w.fresh).collect();
    let toggles = gone.iter().any(|w| matches!(w.anchor, Some(Anchor::Css(r) | Anchor::Card(r)) if r.contains(press.0, press.1)));
    (gone.iter().map(|w| w.key).collect(), toggles)
}

/// The user closed them all, as leaving the page they're over does
pub(super) fn close_all() -> bool {
    let all = std::mem::take(&mut open().windows);
    all.iter().rev().for_each(tell_closed);
    !all.is_empty()
}

#[cfg(test)]
pub(crate) fn open_for_tests(plugin: &str, id: &str, popout: bool, key: NonZeroU64, root: Node) {
    adopt(plugin, id, popout, 1, key, root);
}

/// The windows' ids, and whether something was pressed since this was last asked
#[cfg(test)]
pub(crate) fn state_for_tests() -> (Vec<String>, bool) {
    let pressed = PRESSED.lock().unwrap().take().is_some();
    (open().windows.iter().map(|w| w.id.clone()).collect(), pressed)
}

/// The plugin Evi has a question about, and which question
pub(super) fn question() -> Option<(String, u64)> {
    let (asking, top) = {
        let open = open();
        (open.asking.clone(), open.windows.last().map(|w| w.plugin.clone()))
    };
    let mut unsure = false;
    let found = asking.into_iter().chain(top).find_map(|plugin| {
        let token = services::review::pending(&plugin);
        unsure |= token.is_none();
        Some((token??, plugin)).map(|(token, plugin)| (plugin, token))
    });
    if found.is_none() && !unsure {
        open().asking = None;
    }
    found
}

/// Popouts leave the keys to Discord, where typing goes to the message box, unless one can type in one
pub(super) fn leaves_keys() -> bool {
    let open = open();
    !open.windows.is_empty() && open.windows.iter().all(|w| w.popout && !has_field(&w.root))
}

fn spring(t: f32) -> f32 {
    let at = t.clamp(0.0, 1.0) * (SPRING.len() - 1) as f32;
    let (n, part) = (at as usize, at.fract());
    SPRING[n] + SPRING.get(n + 1).map_or(0.0, |next| (next - SPRING[n]) * part)
}

/// The click going on only closes a popout: nothing else hears it
pub(super) fn toggling() -> bool {
    open().toggling
}

/// A press on a corner card, which lies over the windows
pub(super) fn press_on_card(press: (f32, f32)) {
    let mut open = open();
    let nowhere = vec![Rect::default(); open.windows.len()];
    (open.leaving, open.toggling) = if open.windows.last().is_some_and(|w| w.popout) { left_by(&open.windows, &nowhere, press) } else { (vec![], false) };
}

/// Under its anchor, starting where that does or ending there (`at_end`); over it without room below
pub(super) fn beside(window: Rect, anchor: Rect, (w, h): (f32, f32), at_end: bool) -> (f32, f32, bool) {
    let x = if at_end { anchor.right() - w } else { anchor.x };
    let (below, above) = (anchor.bottom() + POPOUT_GAP, anchor.y - POPOUT_GAP - h);
    let over = below + h > window.bottom() - POPOUT_MARGIN && above >= window.y + POPOUT_MARGIN;
    let y = if over { above } else { below.min(window.bottom() - POPOUT_MARGIN - h).max(window.y + POPOUT_MARGIN) };
    (x.min(window.right() - w - POPOUT_MARGIN).max(window.x + POPOUT_MARGIN), y, over)
}

impl Ui {
    /// Draws the plugins' own windows if any is open; false leaves the frame to dialogs as Evi draws them
    pub(super) fn own_windows(&mut self, window: Rect) -> bool {
        let known = dialogs::hand_over();
        self.animating |= !known;
        let shown = {
            let mut open = open();
            if open.windows.is_empty() {
                return !known;
            }
            open.windows.iter_mut().for_each(|w| w.age += self.dt);
            let shown = open.windows.iter().map(|w| Window { plugin: w.plugin.clone(), id: w.id.clone(), root: w.root.clone(), ..*w }).collect::<Vec<_>>();
            open.windows.iter_mut().for_each(|w| (w.fresh, w.again) = (false, false));
            shown
        };
        for w in shown.iter().filter(|w| w.fresh) {
            self.boxes.iter_mut().for_each(|b| {
                b.forget(&w.name());
                b.leave();
            });
            self.focus = None;
            self.menu = None;
            self.start_typing(w);
        }
        shown.iter().filter(|w| w.again && !w.fresh).for_each(|w| self.start_typing(w));
        let question = question();
        if shown.iter().any(|w| !w.popout) {
            self.under = None;
        }
        let (still, light) = self.boxes.as_ref().map_or((false, false), |b| (b.still, b.light()));
        let mouse = self.mouse;
        let places: Vec<(Rect, bool)> = shown.iter().map(|w| self.place_window(window, w)).collect();
        let at: Vec<Rect> = places.iter().map(|p| p.0).collect();
        self.leave_drop();
        let shut = self.boxes.as_ref().is_some_and(|b| b.shut.is_some());
        let dropped = self.boxes.as_ref().and_then(|b| b.drop.as_ref()).is_some();
        let carded = self.on_card(mouse) || self.on_drop(mouse);
        let last = shown.len() - 1;
        if self.pressed {
            let aside = dropped || shut || carded || question.is_some() || self.menu.is_some();
            let (leaving, toggling) = if aside { (vec![], false) } else { left_by(&shown, &at, self.press_at) };
            let mut open = open();
            (open.leaving, open.toggling) = (leaving, toggling);
        }
        // A popout leaves the mouse to the plugin's own window under it, as on the desktop
        let base = shown.iter().rposition(|w| !w.popout).unwrap_or(0);
        let on = mouse.and_then(|(x, y)| (base..=last).rev().find(|&n| at[n].contains(x, y))).unwrap_or(last);
        let heard = mouse.filter(|_| question.is_none() && !carded && !toggling());
        let beside_all = |(x, y): &(f32, f32)| !at.iter().any(|r| r.contains(*x, *y));
        let mut told = if question.is_none() { self.settings_beneath(window, heard.filter(beside_all)) } else { vec![] };
        let mut named = None;
        let from_card = shown.iter().position(|w| matches!(w.anchor, Some(Anchor::Card(_))));
        for (n, w) in shown.iter().enumerate() {
            if from_card == Some(n) {
                self.cards_under(window, &at[n..]);
            }
            let live = n >= base && question.is_none();
            self.mouse = heard.filter(|_| n == on);
            let keys = (n < last).then(|| (std::mem::take(&mut self.input.keys), std::mem::take(&mut self.input.chars)));
            let name = w.name();
            let age = if still { 10.0 } else { w.age };
            if !w.popout {
                let scrim = self.boxes.as_ref().map_or(Colour([0.0, 0.0, 0.0, 0.7]), |b| b.token("background-scrim", 0xb800_0000));
                self.p.set_transform(&Matrix3x2::identity());
                self.p.fill(window, 0.0, scrim.alpha(bezier(EASE_OUT, age / 0.2)));
            }
            let (card, over) = places[n];
            let (opacity, transform) = if w.popout {
                let t = age / 0.2;
                let away = 10.0 * (1.0 - bezier(EASE_OUT, t)) * if over { -1.0 } else { 1.0 };
                (bezier(EASE_OUT, t * 2.0), Matrix3x2::translation(0.0, away))
            } else {
                let t = spring((age - 0.064) / 0.23);
                let s = 0.9 + 0.1 * t;
                let (cx, cy) = (window.x + window.w / 2.0, window.y + window.h / 2.0);
                (t.clamp(0.0, 1.0), Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx * (1.0 - s), M32: cy * (1.0 - s) })
            };
            let settled = age >= 0.3;
            self.animating |= !settled;
            if !settled {
                self.p.layer(window, None, opacity);
            }
            let transform = if settled { Matrix3x2::identity() } else { transform };
            let (out, pressed) = self.draw_boxes(&w.plugin, &name, (card.x, card.y), live, w.age, transform, window);
            if let Some((keys, chars)) = keys {
                (self.input.keys, self.input.chars) = (keys, chars);
            }
            if !settled {
                self.p.unlayer();
            }
            self.p.set_transform(&Matrix3x2::identity());
            if let Some(r) = pressed {
                pressed_at(&w.plugin, r);
            }
            told.extend(out.into_iter().map(|(node, input, meant)| (w.plugin.clone(), w.scope, w.key, node, input, meant)));
            if w.named {
                // A light theme's muted grey can't be read on the scrim
                named = Some((w.plugin.clone(), card, w.popout || light, opacity));
            }
        }
        self.mouse = mouse.filter(|_| question.is_none());
        let top = &shown[last];
        for (_, node, input, meant) in self.draw_cards(window, question.is_none() && !dropped) {
            told.push((top.plugin.clone(), top.scope, top.key, node, input, meant));
        }
        if question.is_none() {
            told.extend(self.draw_drop(window).map(|(node, input)| (top.plugin.clone(), top.scope, top.key, node, input, false)));
        }
        if let Some((rect, text)) = self.box_tip.take() {
            self.draw_box_tip(window, rect, &text);
        }
        let label = named.filter(|_| question.is_none()).map(|(plugin, card, pill, opacity)| self.name_for(window, &plugin, card, pill, opacity));
        self.boxes.iter_mut().for_each(|b| b.label.clone_from(&label));
        let asked = question.is_some();
        if let Some((plugin, token)) = question {
            self.menu = None;
            self.mouse = mouse;
            self.ask(window, &plugin, token);
        }
        // On letting go: Phoenix would hear that of a press this took, and open the popout again
        if self.released {
            self.end_click(|key| shown.iter().zip(&at).any(|(w, r)| w.key == key && mouse.is_some_and(|(x, y)| r.contains(x, y))));
        }
        for (plugin, scope, key, node, input, meant) in told {
            services::window_input(&plugin, scope, key, node, input, meant);
        }
        if let Some(boxes) = &mut self.boxes {
            // What's under them doesn't hear the end of a press that began here. Evi's question does
            boxes.captured = self.down && !asked;
            if self.released {
                boxes.shut = None;
            }
        }
        if !any() {
            self.windows_gone();
        }
        true
    }

    fn whole(&self, v: f32) -> f32 {
        let k = self.p.scale();
        (v * k).round() / k
    }

    /// `Node::focused`. A window that comes up by itself doesn't take what's being typed elsewhere.
    fn start_typing(&mut self, w: &Window) {
        if w.popout || !crate::plugins::ctx_of(&w.plugin).is_some_and(|c| c.just_asked()) {
            return;
        }
        let Some((tag, value)) = focused_in(&w.root) else { return };
        let id = super::field::id(&w.name(), tag);
        if w.fresh {
            self.text.insert(id.clone(), value.into());
            self.boxes.iter_mut().for_each(|b| b.edit = super::field::Edit::all_of(value));
        }
        (self.focus, self.caret_t) = (Some(id), 0.0);
    }

    /// Tab has got to something, which Enter and Space press
    pub(crate) fn has_ring(&self) -> bool {
        self.boxes.as_ref().is_some_and(|b| b.has_ring())
    }

    /// The topmost window goes, as on a click outside it
    fn close_window(&mut self, key: NonZeroU64) {
        let Some(w) = open().windows.extract_if(.., |w| w.key == key).next() else { return };
        tell_closed(&w);
        let name = w.name();
        self.boxes.iter_mut().for_each(|b| b.forget(&name));
        self.focus.take_if(|f| super::field::is_in(f, &name));
        self.menu.take_if(|m| m.id.contains(&format!(":{name}:")));
        crate::render::wake();
    }

    /// Closes what the click leaves but for those it ended on
    pub(super) fn end_click(&mut self, ended_on: impl Fn(NonZeroU64) -> bool) {
        let leaving = {
            let mut open = open();
            open.toggling = false;
            std::mem::take(&mut open.leaving)
        };
        leaving.into_iter().filter(|key| !ended_on(*key)).for_each(|key| self.close_window(key));
    }

    fn css(&self, client: [f32; 4]) -> Rect {
        let [l, t, r, b] = client.map(|v| v / self.p.scale());
        Rect::new(l, t, r - l, b - t)
    }

    /// Where a window is, and whether that's over its anchor
    fn place_window(&mut self, window: Rect, w: &Window) -> (Rect, bool) {
        let room = if w.popout { (window.w - 2.0 * POPOUT_MARGIN, window.h - 2.0 * POPOUT_MARGIN) } else { (window.w - DIALOG_MARGIN.0, window.h - DIALOG_MARGIN.1) };
        let size = self.lay_boxes(&w.name(), &w.root, (room.0.max(1.0), room.1.max(1.0)), w.age);
        let (x, y, over) = match w.anchor.filter(|_| w.popout) {
            Some(Anchor::Css(r) | Anchor::Card(r)) => beside(window, r, size, false),
            // As Discord's toolbar popouts
            Some(Anchor::Client(px)) => beside(window, self.css(px.map(|v| v as f32)), size, true),
            Some(Anchor::Icon(px)) => beside(window, self.css(px), size, false),
            None => (window.x + (window.w - size.0) / 2.0, window.y + (window.h - size.1) / 2.0, false),
        };
        (Rect::new(blinks(x), blinks(y), size.0, size.1), over)
    }

    /// Escape closes what's on top: Evi's question, a menu, a calendar, or a window
    pub(super) fn escape_window(&mut self) -> bool {
        if matches!(self.dialog, Some(Dialog::Settings(_))) {
            let typing = self.focus.take_if(|f| f.starts_with(super::field::PREFIX)).is_some();
            return self.boxes.as_mut().is_some_and(|b| b.drop.take().is_some()) || typing;
        }
        if !any() || self.dialog != Some(Dialog::Plugin) {
            return false;
        }
        if let Some((plugin, token)) = question() {
            services::review::answer(&plugin, token, None);
        } else if self.menu.take().is_none() && self.boxes.as_mut().is_none_or(|b| b.drop.take().is_none()) {
            let top = open().windows.last().map(|w| w.key);
            top.into_iter().for_each(|key| self.close_window(key));
        }
        true
    }

    /// Evi's question in its own card, over everything a plugin drew
    fn ask(&mut self, window: Rect, plugin: &str, token: u64) {
        self.p.fill(window, 0.0, Colour([0.0, 0.0, 0.0, 0.7]));
        let named = self.data.plugins.iter().any(|p| p.id == plugin);
        if !named || !crate::plugins::ui(plugin).iter().any(|i| matches!(i, UiItem::Review(_))) {
            return;
        }
        self.dialog = Some(Dialog::Settings(plugin.into()));
        self.settings_dialog(window, plugin, 1.0);
        if !self.dialog_open {
            services::review::answer(plugin, token, None);
        }
        self.dialog = Some(Dialog::Plugin);
        self.dialog_open = true;
    }

    pub(super) fn name_for(&self, window: Rect, plugin: &str, card: Rect, pill: bool, opacity: f32) -> Label {
        let name = self.data.plugins.iter().find(|p| p.id == plugin).map(|p| p.name.as_str()).filter(|n| services::review::plain(n) && !n.contains('\n')).unwrap_or(plugin);
        let text = format!("Plugin: {name}");
        let (pad, lift) = if pill { PILL } else { (0.0, 0.0) };
        let most = if pill { card.w.max(120.0) } else { window.w - 32.0 } - 2.0 * pad;
        let w = self.p.measure(&text, &ts(12.0, 400, self.c.muted, LABEL_H)).ceil().min(most);
        let x = self.whole((card.x + (card.w - w) / 2.0).min(window.right() - 8.0 - pad - w).max(window.x + 8.0 + pad));
        let y = self.whole((card.bottom() + LABEL_GAP + lift).min(window.bottom() - LABEL_H - lift));
        Label { at: Rect::new(x, y, w, LABEL_H), text, pill, opacity }
    }

    /// Whose window it is, over anything the plugin drew: after its menus too
    pub(super) fn draw_window_name(&mut self) {
        let Some(label) = self.boxes.as_ref().and_then(|b| b.label.clone()).filter(|_| any() && self.dialog == Some(Dialog::Plugin)) else { return };
        self.draw_label(&label);
    }

    /// A name's own plate, for where there's no scrim behind it
    pub(super) fn draw_label(&mut self, label: &Label) {
        if label.pill {
            self.p.fill(label.at.inset(-8.0, -1.0), 9.0, self.c.tooltip.alpha(label.opacity));
        }
        self.p.text_lines(&label.text, label.at.x, label.at.y, label.at.w + 1.0, &ts(12.0, 400, self.c.muted.alpha(label.opacity), label.at.h), 1);
    }

    /// The plugin's popouts lie over its settings: draws the dialog under them. `heard` is the mouse where none
    /// of them is.
    pub(super) fn settings_beneath(&mut self, window: Rect, heard: Option<(f32, f32)>) -> Vec<panels::Told> {
        let Some(id) = self.under.clone() else { return vec![] };
        self.p.fill(window, 0.0, Colour([0.0, 0.0, 0.0, 0.7]));
        let mouse = self.mouse.take();
        (self.beneath, self.dialog) = (Some(panels::Beneath { mouse: heard, told: vec![] }), Some(Dialog::Settings(id.clone())));
        self.settings_dialog(window, &id, 1.0);
        (self.dialog, self.dialog_open) = (Some(Dialog::Plugin), true);
        self.mouse = mouse;
        self.beneath.take().map_or(vec![], |b| b.told)
    }

    /// The last of a plugin's windows is gone. The settings they were opened from are back, if any.
    pub(crate) fn windows_gone(&mut self) -> bool {
        self.dialog = self.under.take().map(Dialog::Settings);
        self.dialog_open = self.dialog.is_some();
        self.dialog_open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popouts_stay_by_their_button_and_in_the_window() {
        let window = Rect::new(0.0, 0.0, 1000.0, 600.0);
        let icon = |x: f32, y: f32| Rect::new(x, y, 32.0, 32.0);
        assert_eq!(beside(window, icon(900.0, 8.0), (320.0, 200.0), true), (612.0, 48.0, false), "ends where the button does");
        let beside = |window, anchor, size| beside(window, anchor, size, false);
        assert_eq!(beside(window, icon(600.0, 8.0), (320.0, 200.0)), (600.0, 48.0, false), "starts where the button does");
        assert_eq!(beside(window, icon(900.0, 8.0), (320.0, 200.0)).0, 672.0, "but stays in the window");
        assert_eq!(beside(window, icon(100.0, 500.0), (320.0, 200.0)), (100.0, 292.0, true));
        assert_eq!(beside(window, icon(100.0, 100.0), (320.0, 560.0)).1, 32.0, "no room on either side");
    }

    #[test]
    fn windows_lie_over_each_other_and_close_from_the_top() {
        let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear(None);
        let key = |n| NonZeroU64::new(n).unwrap();
        let names = || open().windows.iter().map(Window::name).collect::<Vec<_>>();
        let add = |plugin: &str, id: &str, popout, n| adopt(plugin, id, popout, 1, key(n), Node::column(1));
        pressed("a", [900, 8, 932, 40]);
        add("a", "bin", true, 1);
        assert!(open().windows[0].anchor == Some(Anchor::Client([900, 8, 932, 40])));
        add("a", "list", false, 2);
        assert_eq!(names(), ["a/list"], "a dialog closes the popout it was opened from");
        add("a", "viewer", false, 3);
        add("a", "menu", true, 4);
        assert_eq!(names(), ["a/list", "a/viewer", "a/menu"]);
        assert!(update("a", 1, key(2), &Node::column(9)) && open().windows[0].root.tag == 9 && !update("b", 1, key(2), &Node::column(9)));
        assert!(hide("a", "viewer") && !hide("a", "viewer"));
        assert_eq!(names(), ["a/list"], "with the popouts over it");
        add("b", "other", false, 5);
        assert_eq!(names(), ["b/other"], "one plugin at a time");
        open().windows[0].age = 3.0;
        add("b", "other", false, 5);
        assert!(open().windows[0].age == 3.0 && open().windows[0].again, "shown again it stays as it is");
        add("b", "typed", true, 6);
        let popout = |root: Node, just: bool| {
            *PRESSED.lock().unwrap() = Some(("b".into(), Anchor::Css(Rect::default()), Instant::now() - if just { Duration::ZERO } else { JUST_PRESSED }));
            adopt("b", "typed", true, 1, key(6), root);
            open().windows.last().is_some_and(|w| w.named)
        };
        assert!(!popout(Node::column(1), true) && popout(Node::column(1), false), "one that opens by itself says whose it is");
        assert!(popout(Node::column(1).child(Node::bare_field(2, "", "")), true) && open().windows[0].named, "so does one you can type in");
        assert!(hide("b", "other") && !leaves_keys(), "nothing is open");
        add("b", "typed", true, 6);
        assert!(any() && leaves_keys(), "typing goes to Discord under a popout");
        popout(Node::column(1).child(Node::bare_field(2, "", "")), true);
        assert!(!leaves_keys(), "but not when one can type in it");
        add("b", "other", false, 5);
        assert!(!leaves_keys());
        add("b", "typed", true, 6);
        assert!(hide("b", "typed"));
        assert!(ask_over("a") && release("b", key(5)) && !any() && !ask_over("a"));
        clear(None);
    }
}
