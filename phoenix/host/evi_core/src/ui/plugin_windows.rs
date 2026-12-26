//! Windows whose whole surface is a plugin's: dialogs in the middle, one over the other, with Evi's own
//! questions over all of them.
use super::boxes::{bezier, EASE_OUT};
use super::layout::blinks;
use super::{dialogs, ts, Colour, Dialog, Rect, Ui};
use crate::plugins::{services, UiItem};
use evi_plugin::extensions::{ui::{Node, Widget}, Input};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, MutexGuard};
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
/// Evi's desktop toolkit moves its dialogs with these (`--evi-spring-in`)
const SPRING: [f32; 17] = [0.0, 0.08, 0.252, 0.447, 0.625, 0.769, 0.875, 0.946, 0.99, 1.014, 1.024, 1.026, 1.023, 1.018, 1.013, 1.009, 1.0];

struct Window {
    plugin: String,
    id: String,
    scope: u64,
    key: NonZeroU64,
    root: Arc<Node>,
    /// How long it has been open
    age: f32,
    fresh: bool,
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
    /// The window that the click that has begun closes: it's beside it
    leaving: Option<NonZeroU64>,
}

static OPEN: Mutex<Open> = Mutex::new(Open { windows: Vec::new(), asking: None, leaving: None });

fn open() -> MutexGuard<'static, Open> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn any() -> bool {
    !open().windows.is_empty()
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

/// Takes over a view with a styled root: over the plugin's other windows, instead of anyone else's
pub(super) fn adopt(plugin: &str, id: &str, scope: u64, key: NonZeroU64, root: Node) {
    let mut open = open();
    let gone: Vec<Window> = open.windows.extract_if(.., |w| w.plugin != plugin || w.id == id).collect();
    open.leaving = None;
    open.windows.push(Window { plugin: plugin.into(), id: id.into(), scope, key, root: Arc::new(root), age: 0.0, fresh: true });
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

/// As if every plugin had sent its trees again (for the preview's timing)
pub(crate) fn send_again() {
    open().windows.iter_mut().for_each(|w| w.root = Arc::new((*w.root).clone()));
}

fn tell_closed(w: &Window) {
    services::window_input(&w.plugin, w.scope, w.key, w.root.tag, Input::Closed, false);
}

/// `Evi::hide`: the plugin knows, so nothing is said
pub(super) fn hide(plugin: &str, id: &str) -> bool {
    let mut open = open();
    let Some(at) = open.windows.iter().position(|w| w.plugin == plugin && w.id == id) else { return false };
    open.windows.remove(at);
    true
}

pub(super) fn update(plugin: &str, scope: u64, key: NonZeroU64, root: &Node) -> bool {
    let mut open = open();
    let Some(w) = open.windows.iter_mut().find(|w| w.plugin == plugin && w.key == key) else { return false };
    w.scope = scope;
    w.root = Arc::new(root.clone());
    true
}

pub(super) fn release(plugin: &str, key: NonZeroU64) -> bool {
    let mut open = open();
    let before = open.windows.len();
    open.windows.retain(|w| w.plugin != plugin || w.key != key);
    open.windows.len() != before
}

/// All of a plugin's (`Some`) or everyone's, without a word to them: they stop or change accounts
pub(super) fn clear(plugin: Option<&str>) -> bool {
    let mut open = open();
    let before = open.windows.len();
    open.windows.retain(|w| plugin.is_some_and(|p| w.plugin != p));
    open.windows.len() != before
}

/// The user closed them all, as leaving the page they're over does
pub(super) fn close_all() -> bool {
    let all = std::mem::take(&mut open().windows);
    all.iter().rev().for_each(tell_closed);
    !all.is_empty()
}

#[cfg(test)]
pub(crate) fn open_for_tests(plugin: &str, id: &str, key: NonZeroU64, root: Node) {
    adopt(plugin, id, 1, key, root);
}

/// The plugin Evi has a question about, and which question
fn question() -> Option<(String, u64)> {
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

fn spring(t: f32) -> f32 {
    let at = t.clamp(0.0, 1.0) * (SPRING.len() - 1) as f32;
    let (n, part) = (at as usize, at.fract());
    SPRING[n] + SPRING.get(n + 1).map_or(0.0, |next| (next - SPRING[n]) * part)
}

/// Under its anchor, starting where that does; over it without room below
pub(super) fn beside(window: Rect, anchor: Rect, (w, h): (f32, f32)) -> (f32, f32, bool) {
    let (below, above) = (anchor.bottom() + POPOUT_GAP, anchor.y - POPOUT_GAP - h);
    let over = below + h > window.bottom() - POPOUT_MARGIN && above >= window.y + POPOUT_MARGIN;
    let y = if over { above } else { below.min(window.bottom() - POPOUT_MARGIN - h).max(window.y + POPOUT_MARGIN) };
    (anchor.x.min(window.right() - w - POPOUT_MARGIN).max(window.x + POPOUT_MARGIN), y, over)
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
            open.windows.iter_mut().for_each(|w| w.fresh = false);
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
        let question = question();
        let (still, light) = self.boxes.as_ref().map_or((false, false), |b| (b.still, b.light()));
        let mouse = self.mouse;
        let at: Vec<Rect> = shown.iter().map(|w| self.place_window(window, w)).collect();
        self.leave_drop();
        let shut = self.boxes.as_ref().is_some_and(|b| b.shut.is_some());
        let dropped = self.boxes.as_ref().and_then(|b| b.drop.as_ref()).is_some();
        let carded = self.on_card(mouse) || self.on_drop(mouse);
        let last = shown.len() - 1;
        if self.pressed {
            let aside = dropped || shut || carded || question.is_some() || self.menu.is_some();
            open().leaving = (!aside && !at[last].contains(self.press_at.0, self.press_at.1)).then_some(shown[last].key);
        }
        let heard = mouse.filter(|_| question.is_none() && !carded);
        let mut told = vec![];
        let mut named = None;
        for (n, w) in shown.iter().enumerate() {
            let live = n == last && question.is_none();
            self.mouse = heard.filter(|_| n == last);
            let keys = (n < last).then(|| (std::mem::take(&mut self.input.keys), std::mem::take(&mut self.input.chars)));
            let name = w.name();
            let age = if still { 10.0 } else { w.age };
            let scrim = self.boxes.as_ref().map_or(Colour([0.0, 0.0, 0.0, 0.7]), |b| b.token("background-scrim", 0xb800_0000));
            self.p.set_transform(&Matrix3x2::identity());
            self.p.fill(window, 0.0, scrim.alpha(bezier(EASE_OUT, age / 0.2)));
            let card = at[n];
            let t = spring((age - 0.064) / 0.23);
            let s = 0.9 + 0.1 * t;
            let (cx, cy) = (window.x + window.w / 2.0, window.y + window.h / 2.0);
            let (opacity, transform) = (t.clamp(0.0, 1.0), Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx * (1.0 - s), M32: cy * (1.0 - s) });
            let settled = age >= 0.3;
            self.animating |= !settled;
            if !settled {
                self.p.layer(window, None, opacity);
            }
            let transform = if settled { Matrix3x2::identity() } else { transform };
            let out = self.draw_boxes(&w.plugin, &name, (card.x, card.y), live, w.age, transform, window);
            if let Some((keys, chars)) = keys {
                (self.input.keys, self.input.chars) = (keys, chars);
            }
            if !settled {
                self.p.unlayer();
            }
            self.p.set_transform(&Matrix3x2::identity());
            told.extend(out.into_iter().map(|(node, input, meant)| (w.plugin.clone(), w.scope, w.key, node, input, meant)));
            // A light theme's muted grey can't be read on the scrim
            named = Some((w.plugin.clone(), card, light, opacity));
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
        if let Some((plugin, token)) = question {
            self.menu = None;
            self.mouse = mouse;
            self.ask(window, &plugin, token);
        }
        if self.released {
            let leaving = open().leaving.take();
            leaving.filter(|_| mouse.is_none_or(|(x, y)| !at[last].contains(x, y))).into_iter().for_each(|key| self.close_window(key));
        }
        for (plugin, scope, key, node, input, meant) in told {
            services::window_input(&plugin, scope, key, node, input, meant);
        }
        if self.released {
            self.boxes.iter_mut().for_each(|b| b.shut = None);
        }
        if !any() {
            (self.dialog, self.dialog_open) = (None, false);
        }
        true
    }

    fn whole(&self, v: f32) -> f32 {
        let k = self.p.scale();
        (v * k).round() / k
    }

    /// `Node::focused`. A window that comes up by itself doesn't take what's being typed elsewhere.
    fn start_typing(&mut self, w: &Window) {
        if !crate::plugins::ctx_of(&w.plugin).is_some_and(|c| c.just_asked()) {
            return;
        }
        let Some((tag, value)) = focused_in(&w.root) else { return };
        let id = super::field::id(&w.name(), tag);
        self.text.insert(id.clone(), value.into());
        self.boxes.iter_mut().for_each(|b| b.edit = super::field::Edit::all_of(value));
        (self.focus, self.caret_t) = (Some(id), 0.0);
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

    fn place_window(&mut self, window: Rect, w: &Window) -> Rect {
        let room = ((window.w - DIALOG_MARGIN.0).max(1.0), (window.h - DIALOG_MARGIN.1).max(1.0));
        let (width, height) = self.lay_boxes(&w.name(), &w.root, room, w.age);
        Rect::new(blinks(window.x + (window.w - width) / 2.0), blinks(window.y + (window.h - height) / 2.0), width, height)
    }

    /// Escape closes what's on top: Evi's question, a menu, a calendar, or a window
    pub(super) fn escape_window(&mut self) -> bool {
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

    fn name_for(&self, window: Rect, plugin: &str, card: Rect, pill: bool, opacity: f32) -> Label {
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
    fn draw_label(&mut self, label: &Label) {
        if label.pill {
            self.p.fill(label.at.inset(-8.0, -1.0), 9.0, self.c.tooltip.alpha(label.opacity));
        }
        self.p.text_lines(&label.text, label.at.x, label.at.y, label.at.w + 1.0, &ts(12.0, 400, self.c.muted.alpha(label.opacity), label.at.h), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_opens_under_something_stays_in_the_window() {
        let window = Rect::new(0.0, 0.0, 1000.0, 600.0);
        let under = |x: f32, y: f32, size| beside(window, Rect::new(x, y, 32.0, 32.0), size);
        assert_eq!(under(600.0, 8.0, (320.0, 200.0)), (600.0, 48.0, false), "starts where that does");
        assert_eq!(under(900.0, 8.0, (320.0, 200.0)).0, 672.0, "but stays in the window");
        assert_eq!(under(100.0, 500.0, (320.0, 200.0)), (100.0, 292.0, true));
        assert_eq!(under(100.0, 100.0, (320.0, 560.0)).1, 32.0, "no room on either side");
    }

    #[test]
    fn windows_lie_over_each_other_and_close_from_the_top() {
        let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear(None);
        let key = |n| NonZeroU64::new(n).unwrap();
        let names = || open().windows.iter().map(Window::name).collect::<Vec<_>>();
        let add = |plugin: &str, id: &str, n| adopt(plugin, id, 1, key(n), Node::column(1));
        add("a", "list", 2);
        add("a", "viewer", 3);
        assert_eq!(names(), ["a/list", "a/viewer"]);
        assert!(update("a", 1, key(2), &Node::column(9)) && open().windows[0].root.tag == 9 && !update("b", 1, key(2), &Node::column(9)));
        assert!(hide("a", "viewer") && !hide("a", "viewer"));
        assert_eq!(names(), ["a/list"]);
        add("b", "other", 5);
        assert_eq!(names(), ["b/other"], "one plugin at a time");
        assert!(ask_over("a") && release("b", key(5)) && !any() && !ask_over("a"));
        clear(None);
    }
}
