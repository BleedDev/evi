//! Boxes of a plugin's that lie over something: the card beside what's pointed at (`Node::beside`), and one
//! the host puts beside an anchor of its own.
use super::plugin_windows::pressed_at;
use crate::paint::rich::{Span, Type};
use super::{Colour, Input, Rect, Ui};
use evi_plugin::extensions::ui::{Beside, Node, Side, Size};
use evi_plugin::extensions::Input as Said;
use std::sync::Arc;
use windows::Foundation::Numerics::Matrix3x2;

/// How long a card waits for the mouse to come back
const AWAY: f32 = 0.15;
/// Discord's tooltip: its arrow is 8 wide to each side and 6 high, and ends 5 from what it's for
const SPACING: f32 = 11.0;
const RADIUS: f32 = 8.0;
const ARROW: f32 = 8.0;
/// One half of the arrow: (from its middle, out of the card)
const ARROW_EDGE: [(f32, f32); 5] = [(8.0, -2.0), (5.9, 0.5), (2.34, 5.07), (1.25, 5.85), (0.0, 6.2)];
const EDGE: f32 = 8.0;
/// A tooltip's text wraps at the first. What the desktop's plugins open from an icon is no wider than the second
const WIDEST: (f32, f32) = (200.0, 300.0);

pub(super) struct Card {
    plugin: String,
    /// The tree its anchor is in, and that one's node
    owner: String,
    id: u32,
    /// Its own tree
    key: String,
    side: Side,
    root: Arc<Node>,
    anchor: Rect,
    at: Rect,
    age: f32,
    away: f32,
}

/// Where a card is: its place, whether it's on the side it asked for, and its arrow's middle
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placed {
    at: (f32, f32),
    asked: bool,
    arrow: f32,
}

fn place(window: Rect, anchor: Rect, (w, h): (f32, f32), side: Side) -> Placed {
    let across = |middle: f32, long: f32, from: f32, to: f32| (middle - long / 2.0).min(to - EDGE - long).max(from + EDGE).round();
    if side == Side::Right {
        let right = anchor.right() + SPACING;
        let asked = right + w <= window.right() - EDGE || anchor.x - SPACING - w < window.x + EDGE;
        let x = if asked { right.min(window.right() - EDGE - w) } else { anchor.x - SPACING - w };
        let middle = anchor.y + anchor.h / 2.0;
        let y = across(middle, h, window.y, window.bottom());
        return Placed { at: (x.round(), y), asked, arrow: middle.max(y + RADIUS + ARROW).min(y + h - RADIUS - ARROW) };
    }
    let above = anchor.y - SPACING - h;
    let asked = above >= window.y + EDGE;
    let middle = anchor.x + anchor.w / 2.0;
    let x = across(middle, w, window.x, window.right());
    let y = if asked { above } else { anchor.bottom() + SPACING };
    Placed { at: (x, y.round()), asked, arrow: middle.max(x + RADIUS + ARROW).min(x + w - RADIUS - ARROW) }
}

/// A box beside something that brings no background of its own has a tooltip's
fn like_tooltip(side: Side, node: &Node) -> bool {
    side == Side::Above || node.widget.style().is_none_or(|s| s.background.is_none())
}

/// A box the host shows by itself, beside something that isn't in a plugin's window
pub(crate) struct Float<'a> {
    pub plugin: &'a str,
    /// Tells this box's state from others: the same while it's open
    pub key: &'a str,
    pub node: &'a Arc<Node>,
    pub anchor: Rect,
    pub side: Side,
    pub max_w: f32,
    /// The mouse in window CSS px
    pub input: &'a Input,
    /// Seconds since it opened, for what appears and for clicks meant for what was there before
    pub age: f32,
}

pub(crate) struct Floated {
    /// It and the cards beside things in it, later ones over earlier ones
    pub areas: Vec<Rect>,
    /// (node, what to tell the plugin, whether it was a click meant for that)
    pub said: Vec<(u32, Said, bool)>,
    /// The mouse is on something to click
    pub hand: bool,
}

/// `Float::max_w` for a design over an icon: what its root says, or a tooltip's
pub(crate) fn room(node: &Node) -> f32 {
    let said = |size: Size| if let Size::Px(w) = size { Some(w) } else { None };
    node.widget.style().and_then(|s| said(s.width).or(said(s.max_width))).map_or(WIDEST.0, |w| w.clamp(WIDEST.0, WIDEST.1))
}

impl Ui {
    /// Draws a plugin's box beside an anchor, with everything that works in its windows. Call it each frame
    /// while the box is open; `forget_float` when it isn't.
    pub(crate) fn float(&mut self, window: Rect, f: Float) -> Floated {
        let saved = (self.mouse, self.press_at, self.pressed, self.released, self.down, self.input.clone());
        (self.mouse, self.press_at, self.pressed, self.released, self.down) = (f.input.mouse, f.input.press_at, f.input.pressed, f.input.released, f.input.down);
        self.input = f.input.clone();
        let hand = std::mem::take(&mut self.hand);
        let mouse = self.mouse;
        let size = self.lay_boxes(f.key, f.node, (f.max_w, window.h - 2.0 * EDGE), f.age);
        let placed = place(window, f.anchor, size, f.side);
        let own = Rect::new(placed.at.0, placed.at.1, size.0, size.1);
        if like_tooltip(f.side, f.node) {
            self.tooltip_card(own, placed, f.side);
        }
        let over = self.on_card(mouse);
        self.mouse = mouse.filter(|_| !over);
        let (mut said, pressed) = self.draw_boxes(f.plugin, f.key, placed.at, true, f.age, Matrix3x2::identity(), window);
        if let Some(r) = pressed {
            pressed_at(f.plugin, r);
        }
        self.mouse = mouse;
        said.extend(self.draw_cards(window, true).into_iter().map(|(_, node, input, meant)| (node, input, meant)));
        if let Some((rect, text)) = self.box_tip.take() {
            self.draw_box_tip(window, rect, &text);
        }
        let areas = std::iter::once(own).chain(self.boxes.iter().flat_map(|b| b.cards.iter().map(|c| c.at))).collect();
        (self.mouse, self.press_at, self.pressed, self.released, self.down, self.input) = saved;
        let hand = std::mem::replace(&mut self.hand, hand);
        Floated { areas, said, hand }
    }

    pub(crate) fn forget_float(&mut self, key: &str) {
        self.boxes.iter_mut().for_each(|b| b.forget(key));
    }

    pub(super) fn on_card(&self, mouse: Option<(f32, f32)>) -> bool {
        mouse.is_some_and(|(x, y)| self.boxes.iter().any(|b| b.cards.iter().any(|c| c.at.contains(x, y))))
    }

    /// Draws the open cards over what they belong to: (its tree, node, what it's told, a click meant for it)
    pub(super) fn draw_cards(&mut self, window: Rect, live: bool) -> Vec<(String, u32, Said, bool)> {
        let mouse = self.mouse;
        let on = |r: &Rect| mouse.is_some_and(|(x, y)| r.contains(x, y));
        let mut out = Vec::new();
        let mut n = 0;
        loop {
            // One drawn now can open the next, so they're looked up afresh
            let Some(boxes) = self.boxes.as_mut().filter(|b| n < b.cards.len()) else { break };
            let kept = {
                let held = on(&boxes.cards[n].at) || boxes.cards[n + 1..].iter().any(|c| c.owner == boxes.cards[n].key && (on(&c.at) || c.away == 0.0));
                let card = &mut boxes.cards[n];
                card.age += self.dt;
                card.away = if held && live { 0.0 } else { card.away + self.dt };
                card.away <= AWAY
            };
            if !kept {
                let key = boxes.cards.remove(n).key;
                boxes.cards.retain(|c| c.owner != key);
                boxes.forget(&key);
                self.animating = true;
                continue;
            }
            let top = !boxes.cards[n + 1..].iter().any(|c| on(&c.at));
            let card = &boxes.cards[n];
            self.animating |= card.away > 0.0;
            let (plugin, key, root, anchor, side, age) = (card.plugin.clone(), card.key.clone(), card.root.clone(), card.anchor, card.side, card.age);
            let size = self.lay_boxes(&key, &root, (window.w - 2.0 * EDGE, window.h - 2.0 * EDGE), age);
            let placed = place(window, anchor, size, side);
            let at = Rect::new(placed.at.0, placed.at.1, size.0, size.1);
            if like_tooltip(side, &root) {
                self.tooltip_card(at, placed, side);
            }
            self.mouse = mouse.filter(|_| live && top && on(&at));
            let (said, pressed) = self.draw_boxes(&plugin, &key, placed.at, live && top, age, Matrix3x2::identity(), window);
            self.mouse = mouse;
            if let Some(r) = pressed {
                pressed_at(&plugin, r);
            }
            out.extend(said.into_iter().map(|(node, input, meant)| (key.clone(), node, input, meant)));
            if let Some(card) = self.boxes.as_mut().and_then(|b| b.cards.get_mut(n)) {
                card.at = at;
            }
            self.corners.taken.tips.push(at);
            n += 1;
        }
        out
    }

    /// Discord's tooltip, over the middle of what it's for
    pub(super) fn draw_box_tip(&mut self, window: Rect, target: Rect, text: &str) {
        const PAD: (f32, f32) = (12.0, 8.0);
        let kind = Type { size: 14.0, weight: 500, line: 18.0, mono: false, italic: false, tabular: false, spacing: 0.0, balance: false, pretty: false };
        let Ok(p) = self.p.paragraph(&[Span { text, ..Span::default() }], &kind, WIDEST.0 - 2.0 * PAD.0, 0, 0.5) else { return };
        let placed = place(window, target, (p.w + 2.0 * PAD.0, p.h + 2.0 * PAD.1), Side::Above);
        let card = self.snap(Rect::new(placed.at.0, placed.at.1, p.w + 2.0 * PAD.0, p.h + 2.0 * PAD.1));
        self.corners.taken.tips.push(card);
        self.tooltip_card(card, placed, Side::Above);
        self.p.draw_paragraph(&p, card.x + PAD.0, card.y + PAD.1, self.c.default, &[], false);
    }

    fn tooltip_card(&self, r: Rect, placed: Placed, side: Side) {
        self.p.shadow(r, [RADIUS; 4], 12.0, 24.0, Colour([0.0, 0.0, 0.0, 0.24]));
        self.p.fill(r, RADIUS, self.c.tooltip);
        self.p.stroke(r, RADIUS, 1.0, self.c.popout_border);
        // It starts inside, so the card's border opens where the arrow is
        let at = |(along, out): (f32, f32)| match (side, placed.asked) {
            (Side::Right, true) => (r.x - out, placed.arrow + along),
            (Side::Right, false) => (r.right() + out, placed.arrow + along),
            (_, true) => (placed.arrow + along, r.bottom() + out),
            (_, false) => (placed.arrow + along, r.y - out),
        };
        let left = ARROW_EDGE.iter().map(|&(along, out)| at((-along, out)));
        let right = ARROW_EDGE.iter().rev().skip(1).map(|&(along, out)| at((along, out)));
        let edge: Vec<_> = left.chain(right).collect();
        let shape: String = edge.iter().enumerate().map(|(i, (x, y))| format!("{}{x} {y}", if i == 0 { "M" } else { "L" })).collect();
        self.p.path(&format!("{shape}Z"), false, 0.0, 0.0, 24.0, self.c.tooltip);
        for pair in edge[1..edge.len() - 1].windows(2) {
            self.p.line(pair[0].0, pair[0].1, pair[1].0, pair[1].1, 1.0, self.c.popout_border);
        }
    }
}

impl super::boxes::Boxes {
    /// The mouse is on what a card belongs to
    pub(super) fn show_card(&mut self, plugin: &str, owner: &str, id: u32, beside: &Beside, anchor: Rect) {
        if let Some(card) = self.cards.iter_mut().find(|c| c.owner == owner && c.id == id) {
            if *card.root != beside.node {
                card.root = Arc::new(beside.node.clone());
            }
            (card.anchor, card.away) = (anchor, 0.0);
            return;
        }
        // One card for each tree: the next one's opening closes the last
        let gone: Vec<String> = self.cards.iter().filter(|c| c.owner == owner).map(|c| c.key.clone()).collect();
        self.cards.retain(|c| c.owner != owner && !gone.contains(&c.owner));
        let key = format!("{owner}>{id}");
        self.forget(&key);
        self.cards.push(Card { plugin: plugin.into(), owner: owner.into(), id, key, side: beside.side, root: Arc::new(beside.node.clone()), anchor, at: Rect::default(), age: 0.0, away: 0.0 });
    }

    /// The cards of a tree that's gone
    pub(super) fn drop_cards(&mut self, owner: &str) {
        let inside = format!("{owner}>");
        self.cards.retain(|c| c.owner != owner && !c.owner.starts_with(&inside));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_design_over_an_icon_is_as_wide_as_it_says() {
        let card = || Node::column(1).pad((8.0, 12.0));
        assert_eq!([card(), Node::text(1, "a"), card().max_width(150.0)].map(|n| room(&n)), [200.0; 3]);
        assert_eq!([card().max_width(260.0), card().width(240.0), card().max_width(900.0)].map(|n| room(&n)), [260.0, 240.0, 300.0]);
    }

    #[test]
    fn cards_stay_in_the_window_on_the_side_with_room() {
        let window = Rect::new(0.0, 0.0, 1000.0, 600.0);
        let at = |x: f32, y: f32, side| place(window, Rect::new(x, y, 16.0, 16.0), (272.0, 200.0), side);
        assert_eq!(at(500.0, 400.0, Side::Above), Placed { at: (372.0, 189.0), asked: true, arrow: 508.0 });
        assert_eq!(at(500.0, 100.0, Side::Above), Placed { at: (372.0, 127.0), asked: false, arrow: 508.0 });
        assert_eq!(at(10.0, 400.0, Side::Above), Placed { at: (8.0, 189.0), asked: true, arrow: 24.0 });
        assert_eq!(at(500.0, 400.0, Side::Right).at, (527.0, 308.0));
        let left = at(900.0, 590.0, Side::Right);
        assert!(left.at == (617.0, 392.0) && !left.asked, "{left:?}");
    }
}
