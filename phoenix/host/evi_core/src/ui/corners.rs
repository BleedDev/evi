//! Plugins' cards in a corner of Phoenix (`Mount::Card`), over whatever is there but Evi's own questions.
//! Each goes when its time is up, which stands still while someone looks at it or at another program.
use super::boxes::{bezier, EASE_OUT};
use super::layout::blinks;
use super::plugin_windows::Label;
use super::{Dialog, Input, Rect, Ui};
use crate::plugins::services;
use evi_plugin::extensions::ui::{Corner, Node};
use evi_plugin::extensions::Input as Said;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use windows::Foundation::Numerics::Matrix3x2;

/// For all plugins together
const MOST: usize = 4;
/// From Phoenix's sides, and under its title and toolbars
const SIDE: f32 = 16.0;
const BOTTOM: f32 = 24.0;
const TOP: f32 = 88.0;
/// Around a card's name, which is outside it
const NAME_GAP: f32 = 3.0;
const NAME_H: f32 = 18.0;
const APPEAR: f32 = 0.2;
const LEAVE: f32 = 0.1;

#[derive(Clone)]
struct Card {
    plugin: String,
    id: String,
    /// Goes up when it's shown again and starts over
    round: u32,
    scope: u64,
    key: NonZeroU64,
    root: Arc<Node>,
    corner: Corner,
    /// Seconds it shows for, and what's left of them
    long: f32,
    left: f32,
    age: f32,
    /// How long it has been leaving
    leaving: Option<f32>,
    fresh: bool,
}

impl Card {
    fn name(&self) -> String {
        format!("{}/{}", self.plugin, self.id)
    }
}

#[derive(Default)]
struct Cards {
    shown: Vec<Card>,
    /// Without room yet, first come first
    waiting: Vec<Card>,
}

/// What lies over Phoenix and takes the mouse from it and from the windows, in CSS px: Evi's own notices over
/// everything, then popouts opened from a card, then the cards
#[derive(Clone)]
pub(crate) struct Taken {
    pub notices: Vec<Rect>,
    popouts: Vec<Rect>,
    cards: Vec<Rect>,
    /// Tooltips and hover cards opened from anything on Evi's layer
    pub(super) tips: Vec<Rect>,
}

impl Taken {
    pub(crate) const fn new() -> Self {
        Self { notices: Vec::new(), popouts: Vec::new(), cards: Vec::new(), tips: Vec::new() }
    }

    /// Where notices and cards are, in client pixels, those over each other as one, and what they open
    pub(crate) fn columns(&self, scale: f32) -> Vec<crate::cover::Rect> {
        const SHADOW: f32 = 8.0;
        // A toast leaves to the right
        const SLIDE: f32 = 16.0;
        let (from, to) = (|v: f32| ((v - SHADOW) * scale).floor() as i32, |v: f32| ((v + SHADOW) * scale).ceil() as i32);
        let px = |r: &Rect| [from(r.x), from(r.y), to(r.right()), to(r.bottom())];
        let mut columns: Vec<crate::cover::Rect> = Vec::new();
        for r in self.notices.iter().chain(&self.cards) {
            let r = px(&Rect::new(r.x, r.y, r.w + SLIDE, r.h));
            match columns.iter_mut().find(|c| c[0] < r[2] && r[0] < c[2]) {
                Some(c) => *c = [c[0].min(r[0]), c[1].min(r[1]), c[2].max(r[2]), c[3].max(r[3])],
                None => columns.push(r),
            }
        }
        columns.extend(self.popouts.iter().chain(&self.tips).map(px));
        columns
    }

    /// A popout hears the mouse as a window does, so it isn't taken there
    pub(crate) fn has(&self, x: f32, y: f32) -> bool {
        let on = |rects: &[Rect]| rects.iter().any(|r| r.contains(x, y));
        on(&self.notices) || on(&self.cards) && !on(&self.popouts)
    }
}

/// The cards of this frame
pub(crate) struct Corners {
    input: Input,
    front: bool,
    drawn: bool,
    /// The mouse is on something to click in one
    pub hand: bool,
    pub taken: Taken,
}

impl Corners {
    pub(super) const fn new() -> Self {
        Self { input: Input::new(), front: false, drawn: true, hand: false, taken: Taken::new() }
    }

    /// Before the windows are drawn: what the mouse does on what's `taken`
    pub(crate) fn begin(&mut self, input: &Input, front: bool) {
        (self.input, self.front, self.drawn, self.hand) = (input.clone(), front, false, false);
        self.taken.popouts.clear();
        self.taken.cards.clear();
        self.taken.tips.clear();
    }
}

static CARDS: Mutex<Cards> = Mutex::new(Cards { shown: Vec::new(), waiting: Vec::new() });

fn cards() -> MutexGuard<'static, Cards> {
    CARDS.lock().unwrap_or_else(|e| e.into_inner())
}

impl Cards {
    /// Adds a card where there's room for it: another of the same plugin goes for it, never someone else's
    fn add(&mut self, card: Card) -> Option<Card> {
        self.waiting.retain(|c| c.plugin != card.plugin || c.id != card.id);
        if let Some(same) = self.shown.iter_mut().find(|c| c.plugin == card.plugin && c.id == card.id) {
            *same = Card { round: same.round + 1, age: same.age.max(0.001), fresh: false, ..card };
            return None;
        }
        let here = self.shown.iter().filter(|c| c.leaving.is_none()).count();
        let gone = if here < MOST { None } else {
            match self.shown.iter().position(|c| c.plugin == card.plugin && c.leaving.is_none()) {
                Some(oldest) => Some(self.shown.remove(oldest)),
                None => {
                    self.waiting.push(card);
                    return None;
                }
            }
        };
        self.shown.push(card);
        gone
    }

    /// How far these got while they were drawn, but for those their plugin took back or started over meanwhile
    fn settle(&mut self, drawn: &[Card], still: bool) {
        for c in &mut self.shown {
            if let Some(d) = drawn.iter().find(|d| d.plugin == c.plugin && d.key == c.key && d.round == c.round) {
                (c.left, c.age, c.leaving, c.fresh) = (d.left, d.age, d.leaving, false);
            }
        }
        self.shown.retain(|c| c.leaving.is_none_or(|t| t < LEAVE && !still));
        self.fill_up();
    }

    fn fill_up(&mut self) {
        while !self.waiting.is_empty() && self.shown.iter().filter(|c| c.leaving.is_none()).count() < MOST {
            let next = self.waiting.remove(0);
            self.shown.push(next);
        }
    }

    fn retain(&mut self, keep: impl Fn(&Card) -> bool) -> bool {
        let before = self.shown.len() + self.waiting.len();
        self.shown.retain(&keep);
        self.waiting.retain(&keep);
        self.fill_up();
        self.shown.len() + self.waiting.len() != before
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show(plugin: &str, id: &str, scope: u64, key: NonZeroU64, root: Node, corner: Corner, ms: u32) {
    let long = ms as f32 / 1000.0;
    let gone = cards().add(Card { plugin: plugin.into(), id: id.into(), round: 0, scope, key, root: Arc::new(root), corner, long, left: long, age: 0.0, leaving: None, fresh: true });
    gone.iter().for_each(tell_closed);
    crate::render::wake();
}

#[cfg(test)]
pub(crate) fn show_for_tests(plugin: &str, id: &str, key: NonZeroU64, root: Node) {
    show(plugin, id, 1, key, root, Corner::BottomRight, 60_000);
}

fn tell_closed(c: &Card) {
    services::window_input(&c.plugin, c.scope, c.key, c.root.tag, Said::Closed, false);
}

pub(super) fn hide(plugin: &str, id: &str) -> bool {
    cards().retain(|c| c.plugin != plugin || c.id != id)
}

pub(super) fn update(plugin: &str, scope: u64, key: NonZeroU64, root: &Node) -> bool {
    let mut cards = cards();
    let Cards { shown, waiting } = &mut *cards;
    let Some(c) = shown.iter_mut().chain(waiting).find(|c| c.plugin == plugin && c.key == key) else { return false };
    (c.scope, c.root) = (scope, Arc::new(root.clone()));
    true
}

pub(super) fn release(plugin: &str, key: NonZeroU64) -> bool {
    cards().retain(|c| c.plugin != plugin || c.key != key)
}

pub(super) fn clear(plugin: Option<&str>) -> bool {
    cards().retain(|c| plugin.is_some_and(|p| c.plugin != p))
}

/// Where the next card of each corner goes: from the corner on, past what's there already
fn place(window: Rect, corner: Corner, (w, h): (f32, f32), taken: &[Rect]) -> Rect {
    let left = matches!(corner, Corner::TopLeft | Corner::BottomLeft);
    let top = matches!(corner, Corner::TopLeft | Corner::TopRight);
    let x = if left { window.x + SIDE } else { window.right() - SIDE - w };
    let in_the_way = taken.iter().filter(|r| r.x < x + w && x < r.right() && (r.y + r.h / 2.0 < window.y + window.h / 2.0) == top);
    let gap = 2.0 * NAME_GAP + NAME_H;
    let y = if top { in_the_way.map(|r| r.bottom() + gap).fold(window.y + TOP, f32::max) } else { in_the_way.map(|r| r.y - gap).fold(window.bottom() - BOTTOM, f32::min) - h };
    Rect::new(blinks(x), blinks(y), w, h)
}

impl Ui {
    /// A question of Evi's is up, in a dialog or over a plugin's window
    fn asking(&self) -> bool {
        self.dialog.as_ref().is_some_and(|d| *d != Dialog::Plugin) || super::plugin_windows::question().is_some()
    }

    pub(crate) fn cards_visible(&self) -> bool {
        !cards().shown.is_empty()
    }

    /// When they next need a frame without any input. Behind another program their time stands still
    pub(crate) fn cards_wait(&self) -> Option<Duration> {
        let moves = |c: &Card| c.age < APPEAR || c.leaving.is_some() || self.corners.front && c.left > 0.0;
        cards().shown.iter().any(moves).then_some(Duration::from_millis(16))
    }

    /// The popouts from here on came from a card: the cards go under them, over the windows so far
    pub(super) fn cards_under(&mut self, window: Rect, popouts: &[Rect]) {
        let tip = self.box_tip.take();
        self.corner_cards(window);
        self.box_tip = tip;
        self.corners.taken.popouts = popouts.to_vec();
    }

    /// Draws them over everything drawn so far, once a frame
    pub(crate) fn corner_cards(&mut self, window: Rect) {
        if std::mem::replace(&mut self.corners.drawn, true) || !self.cards_visible() || self.asking() {
            return;
        }
        let (input, front, taken) = (self.corners.input.clone(), self.corners.front, self.corners.taken.notices.clone());
        let still = self.boxes.as_ref().is_some_and(|b| b.still);
        let mut shown = cards().shown.clone();
        let saved = (self.mouse, self.press_at, self.pressed, self.released, self.down, std::mem::take(&mut self.input), self.focus.take());
        (self.mouse, self.press_at, self.pressed, self.released, self.down) = (input.mouse.filter(|_| !super::plugin_windows::toggling()), input.press_at, input.pressed, input.released, input.down);
        let hand = std::mem::take(&mut self.hand);
        let passed = (self.clock - std::mem::replace(&mut self.cards_seen, self.clock)).min(0.25) as f32;
        let (mut rects, mut told, mut closed) = (taken.to_vec(), Vec::new(), Vec::new());
        // Each corner's cards from its corner on, the newest there
        for c in shown.iter_mut().rev() {
            let name = format!("card:{}", c.name());
            if std::mem::take(&mut c.fresh) {
                self.boxes.iter_mut().for_each(|b| b.forget_view(&name));
            }
            c.age += self.dt;
            let size = self.lay_boxes(&name, &c.root, (window.w - 2.0 * SIDE, window.h - TOP - BOTTOM), c.age);
            let at = place(window, c.corner, size, &rects);
            let over = input.mouse.is_some_and(|(x, y)| at.contains(x, y));
            if front && !over && c.leaving.is_none() {
                c.left -= passed;
            }
            if c.left <= 0.0 && c.leaving.is_none() {
                c.leaving = Some(0.0);
                closed.push((c.plugin.clone(), c.scope, c.key, c.root.tag));
            }
            let (t, opacity) = match &mut c.leaving {
                Some(gone) => {
                    *gone += self.dt;
                    (1.0, if still { 0.0 } else { 1.0 - (*gone / LEAVE).min(1.0) })
                }
                None if still => (1.0, 1.0),
                None => ((c.age / APPEAR).min(1.0), bezier(EASE_OUT, c.age / APPEAR * 2.0)),
            };
            if opacity < 1.0 {
                self.p.layer(window, None, opacity);
            }
            let top = matches!(c.corner, Corner::TopLeft | Corner::TopRight);
            let away = 10.0 * (1.0 - bezier(EASE_OUT, t)) * if top { -1.0 } else { 1.0 };
            self.running_out = (c.left / c.long).clamp(0.0, 1.0);
            let live = c.leaving.is_none();
            let (out, pressed) = self.draw_boxes(&c.plugin, &name, (at.x, at.y), live, c.age, Matrix3x2::translation(0.0, away), window);
            self.running_out = 1.0;
            self.p.set_transform(&Matrix3x2::identity());
            if opacity < 1.0 {
                self.p.unlayer();
            }
            if let Some(r) = pressed {
                super::plugin_windows::pressed_in_card(&c.plugin, r);
            }
            told.extend(out.into_iter().map(|(node, said, meant)| (c.plugin.clone(), c.scope, c.key, node, said, meant)));
            let label = Label { pill: true, opacity, ..self.name_for(window, &c.plugin, at, true, opacity) };
            let y = if top { at.y - NAME_GAP - NAME_H + 1.0 } else { at.bottom() + NAME_GAP + 1.0 };
            self.draw_label(&Label { at: Rect::new(label.at.x, y, label.at.w, label.at.h), ..label });
            if live {
                rects.push(at);
            }
        }
        if let Some((rect, text)) = self.box_tip.take() {
            self.draw_box_tip(window, rect, &text);
        }
        (self.mouse, self.press_at, self.pressed, self.released, self.down, self.input, self.focus) = saved;
        cards().settle(&shown, still);
        let on_card = |r: &Rect| input.mouse.is_some_and(|(x, y)| r.contains(x, y));
        if input.pressed && rects[taken.len()..].iter().any(on_card) {
            super::plugin_windows::press_on_card(input.press_at);
        }
        if input.released {
            self.end_click(|_| false);
        }
        for (plugin, scope, key, tag) in closed {
            services::window_input(&plugin, scope, key, tag, Said::Closed, false);
        }
        for (plugin, scope, key, node, said, meant) in told {
            services::window_input(&plugin, scope, key, node, said, meant);
        }
        self.corners.taken.cards = rects.split_off(taken.len());
        self.corners.hand = std::mem::replace(&mut self.hand, hand);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(plugin: &str, id: &str) -> Card {
        Card { plugin: plugin.into(), id: id.into(), round: 0, scope: 1, key: NonZeroU64::new(id.parse().unwrap()).unwrap(), root: Arc::new(Node::column(1)), corner: Corner::BottomRight, long: 5.0, left: 5.0, age: 0.0, leaving: None, fresh: true }
    }

    #[test]
    fn a_plugin_only_pushes_out_its_own() {
        let mut c = Cards::default();
        for id in ["1", "2", "3"] {
            assert!(c.add(card("a", id)).is_none());
        }
        assert!(c.add(card("b", "1")).is_none());
        assert_eq!(c.add(card("a", "4")).map(|c| c.name()), Some("a/1".into()));
        assert!(c.add(card("c", "1")).is_none() && c.waiting.len() == 1, "there's none of its own to go");
        assert!(c.add(card("a", "2")).is_none() && c.shown.len() == 4, "the same one starts over in its place");
        assert!(c.retain(|c| c.plugin != "b"));
        let names: Vec<_> = c.shown.iter().map(Card::name).collect();
        assert_eq!((names, c.waiting.len()), (["a/2", "a/3", "a/4", "c/1"].map(String::from).to_vec(), 0));
    }

    #[test]
    fn what_a_plugin_does_while_its_cards_are_drawn_counts() {
        let mut c = Cards::default();
        for id in ["1", "2", "3"] {
            c.add(card("a", id));
        }
        let mut drawn = c.shown.clone();
        drawn.iter_mut().for_each(|d| (d.left, d.age) = (1.0, 4.0));
        c.retain(|c| c.id != "1");
        c.add(card("a", "2"));
        c.add(card("a", "4"));
        c.settle(&drawn, false);
        let now: Vec<_> = c.shown.iter().map(|c| (c.id.as_str(), c.left)).collect();
        assert_eq!(now, [("2", 5.0), ("3", 1.0), ("4", 5.0)], "the first was taken back, the second started over");
    }

    #[test]
    fn the_mouse_goes_to_what_is_on_top() {
        let taken = Taken { notices: vec![Rect::new(0.0, 0.0, 10.0, 100.0)], popouts: vec![Rect::new(0.0, 40.0, 50.0, 20.0)], cards: vec![Rect::new(0.0, 50.0, 100.0, 50.0)], tips: Vec::new() };
        assert!(taken.has(5.0, 55.0), "Evi's own notice is over a popout");
        assert!(!taken.has(30.0, 55.0), "a popout is over the card it came from");
        assert!(taken.has(30.0, 70.0) && !taken.has(30.0, 20.0));
        assert_eq!(taken.columns(1.5), [[-12, -12, 186, 162], [-12, 48, 87, 102]], "one cover for what lies in a column, and one for what a card opened");
        let corners = Taken { cards: vec![Rect::new(0.0, 0.0, 100.0, 50.0), Rect::new(200.0, 0.0, 100.0, 50.0)], ..Taken::new() };
        assert_eq!(corners.columns(1.0).len(), 2);
    }

    #[test]
    fn a_stream_covers_a_notice_and_what_it_opens_and_no_more() {
        let taken = Taken { notices: vec![Rect::new(600.0, 500.0, 300.0, 60.0)], popouts: vec![Rect::new(100.0, 100.0, 50.0, 50.0)], cards: Vec::new(), tips: vec![Rect::new(620.0, 460.0, 80.0, 30.0)] };
        assert_eq!(taken.columns(1.0), [[592, 492, 924, 568], [92, 92, 158, 158], [612, 452, 708, 498]]);
    }

    #[test]
    fn cards_stack_from_their_corner_past_what_is_there() {
        let window = Rect::new(0.0, 0.0, 1280.0, 900.0);
        let at = |corner, taken: &[Rect]| place(window, corner, (400.0, 98.0), taken);
        let first = at(Corner::BottomRight, &[]);
        assert_eq!(first, Rect::new(864.0, 778.0, 400.0, 98.0));
        assert_eq!(at(Corner::BottomRight, &[first]).bottom(), 778.0 - 24.0);
        assert_eq!(at(Corner::BottomLeft, &[first]), Rect::new(16.0, 778.0, 400.0, 98.0));
        let top = at(Corner::TopRight, &[first]);
        assert_eq!((top.y, at(Corner::TopRight, &[top]).y), (88.0, 88.0 + 98.0 + 24.0));
    }
}
