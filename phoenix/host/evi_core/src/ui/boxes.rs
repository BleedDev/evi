//! Plugins' own designs: a tree of `Widget::Styled` nodes, laid out by `layout.rs`, drawn and clicked here.
//! A tree is laid out again only when the plugin, the window's size or the scale changes; a frame draws
//! what's in sight.
use super::layout::{blinks, Cell, Layout, Leaves};
use super::{field, Rect, Ui};
use crate::paint::rich::{Paragraph, Round, Span, Type};
use crate::paint::{Colour, Tokens};
use evi_plugin::extensions::ui::{Border, Change, Glyph, Image, Key, Motion, Node, Paint, Picker, Run, Scroll, Shadow, Size, Style, TextAlign, TextStyle, Widget};
use evi_plugin::extensions::Input;
use resvg::tiny_skia::Pixmap;
use std::collections::{hash_map::DefaultHasher, HashMap};
use std::hash::{Hash, Hasher};
use std::num::NonZeroU64;
use std::sync::{Arc, LazyLock};
use windows::Foundation::Numerics::Matrix3x2;

/// Chromium's `ease-out`, `ease-in-out` and `ease-in`
pub(super) const EASE_OUT: [f32; 4] = [0.0, 0.0, 0.58, 1.0];
pub(super) const EASE_IN_OUT: [f32; 4] = [0.42, 0.0, 0.58, 1.0];
const EASE_IN: [f32; 4] = [0.42, 0.0, 1.0, 1.0];
/// A wheel notch
const NOTCH: f32 = 100.0;
/// A click on what just appeared or moved there isn't one that was meant for it
const STEADY: f64 = 0.5;
/// Nothing sticks out of its box further than this: shadows, badges
const OUT: f32 = 64.0;
const TIP_AFTER: f32 = 0.5;

/// A node's style. A plain text in a box is set like the text around it; any other widget without a
/// style is measured and drawn by `dialogs.rs`, with all that's in it.
pub(super) fn style_of(node: &Node) -> Option<&Style> {
    static PLAIN: LazyLock<Style> = LazyLock::new(Style::default);
    node.widget.style().or_else(|| matches!(node.widget, Widget::Text { .. }).then_some(&*PLAIN))
}

/// What `probe` says about a view whose root has a style
pub(crate) fn supported(node: &Node) -> bool {
    if style_of(node).is_none() {
        return crate::plugins::services::dialog_supported(node);
    }
    match node.widget.plain() {
        Widget::Stack { .. } => node.parts().all(supported),
        // Only a `Stack`'s children are laid out here: a card with a style would be drawn without its own
        Widget::Card { .. } => false,
        _ if node.parts().any(|card| !supported(card)) => false,
        Widget::Runs(_) | Widget::Bar(_) | Widget::Date { .. } => true,
        old => crate::plugins::services::dialog_supported(&Node::new(node.tag, old.clone())),
    }
}

/// The children this lays out itself
pub(super) fn inside(node: &Node) -> &[Node] {
    if node.widget.style().is_some() { &node.children } else { &[] }
}

/// `cubic-bezier(…)` at `t`
pub(super) fn bezier([x1, y1, x2, y2]: [f32; 4], t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let along = |a: f32, b: f32, s: f32| 3.0 * a * s * (1.0 - s) * (1.0 - s) + 3.0 * b * s * s * (1.0 - s) + s * s * s;
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..16 {
        let middle = (low + high) / 2.0;
        if along(x1, x2, middle) < t { low = middle } else { high = middle }
    }
    along(y1, y2, (low + high) / 2.0)
}

/// CSS blends colours by how much of each shows
/// What a plugin's colour is with these tokens
pub(crate) fn colour(paint: &Paint, token: &dyn Fn(&str) -> Option<Colour>) -> Colour {
    match paint {
        Paint::Argb(argb) => {
            let [a, r, g, b] = argb.to_be_bytes().map(|v| f32::from(v) / 255.0);
            Colour([r, g, b, a])
        }
        Paint::Token { name, or } => token(name).unwrap_or_else(|| colour(or, token)),
        Paint::Faded { colour: of, part } => colour(of, token).alpha(*part),
        Paint::Mix { colour: of, part, with } => blend(colour(with, token), colour(of, token), *part),
        Paint::LightDark { light, dark } => colour(if is_light(token) { light } else { dark }, token),
        _ => Colour::TRANSPARENT,
    }
}

/// Whether the theme is a light one
fn is_light(token: &dyn Fn(&str) -> Option<Colour>) -> bool {
    token("background-surface-high").is_some_and(|Colour([r, g, b, _])| r + g + b > 1.5)
}

fn blend(from: Colour, to: Colour, t: f32) -> Colour {
    let (a, b) = (from.0[3] * (1.0 - t), to.0[3] * t);
    let alpha = a + b;
    if alpha <= 0.0 {
        return Colour::TRANSPARENT;
    }
    let part = |i: usize| (from.0[i] * a + to.0[i] * b) / alpha;
    Colour([part(0), part(1), part(2), alpha])
}

/// A text's settings, from the boxes around it
#[derive(Clone, PartialEq)]
struct Font {
    kind: Type,
    along: f32,
    lines: u16,
}

impl Font {
    fn root() -> Self {
        Self { kind: Type { size: 16.0, weight: 400, line: 20.0, mono: false, italic: false, tabular: false, spacing: 0.0, balance: false, pretty: false }, along: 0.0, lines: 0 }
    }

    fn of(&self, widget: &Widget) -> Self {
        let mut font = Self { lines: 0, ..self.clone() };
        let preset = match widget.plain() {
            Widget::Text { style, .. } => match style {
                TextStyle::Muted => Some((14.0, 400, 18.0)),
                TextStyle::Heading => Some((18.0, 600, 22.0)),
                TextStyle::Label => Some((12.0, 600, 16.0)),
                TextStyle::Code | TextStyle::HighlightedCode => Some((13.0, 400, 18.0)),
                _ => None,
            },
            _ => None,
        };
        if let Some(preset) = preset {
            (font.kind.size, font.kind.weight, font.kind.line) = preset;
        }
        let Some(own) = widget.style().map(|s| &s.font) else { return font };
        let kind = &mut font.kind;
        kind.size = own.size.unwrap_or(kind.size);
        kind.weight = own.weight.unwrap_or(kind.weight);
        kind.line = own.line.map_or(kind.line, blinks);
        kind.spacing = own.spacing.unwrap_or(kind.spacing);
        kind.mono |= own.mono || matches!(widget.plain(), Widget::Text { style: TextStyle::Code | TextStyle::HighlightedCode, .. });
        kind.italic |= own.italic;
        kind.tabular |= own.tabular;
        kind.balance |= own.balance;
        kind.pretty |= own.pretty;
        font.along = match own.align {
            None => font.along,
            Some(TextAlign::Center) => 0.5,
            Some(TextAlign::End) => 1.0,
            Some(_) => 0.0,
        };
        font.lines = own.lines;
        font
    }

    fn all(root: &Node) -> Vec<Self> {
        fn add(node: &Node, around: &Font, out: &mut Vec<Font>) {
            let font = around.of(&node.widget);
            out.push(font.clone());
            inside(node).iter().for_each(|c| add(c, &font, out));
        }
        let mut out = Vec::new();
        add(root, &Self::root(), &mut out);
        out
    }
}

/// Every text laid out once, by what it says, how it's set and how wide it may be
#[derive(Default)]
struct Texts {
    kept: HashMap<u64, (Paragraph, u32)>,
    turn: u32,
}

impl Texts {
    fn get(&mut self, ui: &Ui, runs: &[Span], font: &Font, max_w: f32) -> Option<Paragraph> {
        let natural = self.at(ui, runs, font, f32::INFINITY)?;
        if natural.natural <= max_w + 0.02 { Some(natural) } else { self.at(ui, runs, font, max_w) }
    }

    fn at(&mut self, ui: &Ui, runs: &[Span], font: &Font, max_w: f32) -> Option<Paragraph> {
        let mut key = DefaultHasher::new();
        for run in runs {
            (run.text, run.weight, run.italic, run.mono, run.underline, run.size.map(f32::to_bits)).hash(&mut key);
        }
        let k = &font.kind;
        ([k.size, k.line, k.spacing, font.along, max_w, ui.p.scale()].map(f32::to_bits), k.weight, k.mono, k.italic, k.tabular, k.balance, k.pretty, font.lines).hash(&mut key);
        let turn = self.turn;
        if let Some((p, used)) = self.kept.get_mut(&key.finish()) {
            *used = turn;
            return Some(p.clone());
        }
        let p = ui.p.paragraph(runs, k, max_w, font.lines, font.along).ok()?;
        self.kept.insert(key.finish(), (p.clone(), turn));
        Some(p)
    }

    /// Between layouts: what neither this one nor the frames since the last used goes
    fn sweep(&mut self) {
        if self.kept.len() > 2048 {
            let last = self.turn;
            self.kept.retain(|_, (_, used)| *used >= last);
        }
        self.turn += 1;
    }
}

fn spans(widget: &Widget) -> Vec<Span<'_>> {
    let plain = |text| vec![Span { text, ..Span::default() }];
    match widget {
        Widget::Runs(runs) => runs.iter().map(|r: &Run| Span { text: &r.text, weight: r.weight, italic: r.italic, mono: r.mono, underline: r.underline, size: r.size }).collect(),
        Widget::Text { value, .. } => plain(value),
        Widget::Date { text, .. } => plain(text),
        Widget::Checkbox { label, .. } | Widget::Toggle { label, .. } => plain(label),
        _ => vec![],
    }
}

/// A check box, switch or its like, and how far its label is from it
fn control(widget: &Widget) -> Option<(f32, f32)> {
    match widget {
        Widget::Checkbox { .. } => Some((20.0, 20.0)),
        Widget::Toggle { .. } => Some((48.0, 24.0)),
        _ => None,
    }
}
const LABEL_GAP: f32 = 8.0;

struct Measure<'u> {
    ui: &'u Ui,
    texts: &'u mut Texts,
    fonts: &'u [Font],
}

impl Measure<'_> {
    fn old(&self, node: &Node, max_w: f32) -> (f32, f32) {
        const OR: f32 = 140.0;
        let w = self.ui.own_w(&node.widget).unwrap_or(if max_w.is_finite() { max_w } else { OR }).min(max_w);
        (w, self.ui.node_height(node, w))
    }
}

impl Leaves for Measure<'_> {
    fn measure(&mut self, i: usize, node: &Node, max_w: f32) -> (f32, f32) {
        let widget = node.widget.plain();
        let fill = |or: f32| if max_w.is_finite() { max_w } else { or };
        if style_of(node).is_none() {
            return self.old(node, max_w);
        }
        let font = &self.fonts[i];
        let mut text = |max_w: f32| self.texts.get(self.ui, &spans(widget), font, max_w).map_or((0.0, font.kind.line), |p| (p.w, p.h));
        match widget {
            Widget::Text { .. } | Widget::Runs(_) | Widget::Date { .. } => text(max_w),
            Widget::Checkbox { label, .. } | Widget::Toggle { label, .. } => {
                let (w, h) = control(widget).expect("a control");
                if label.is_empty() {
                    return (w, h);
                }
                let beside = text((max_w - w - LABEL_GAP).max(0.0));
                (w + LABEL_GAP + beside.0, h.max(beside.1))
            }
            Widget::Icon(_) => (24.0f32.min(max_w), 24.0f32.min(max_w)),
            Widget::Image { width, height, .. } => {
                let (w, h) = (*width as f32, *height as f32);
                let k = (max_w / w).min(1.0);
                (w * k, h * k)
            }
            Widget::Input { multiline, .. } => (fill(160.0), font.kind.line * if *multiline { 3.0 } else { 1.0 }),
            Widget::Bar(_) => (fill(100.0), 4.0),
            Widget::Picker { style: Picker::Select, .. } => (fill(160.0), font.kind.line),
            old => self.old(&Node::new(node.tag, old.clone()), max_w),
        }
    }

    fn min_width(&mut self, i: usize, node: &Node) -> f32 {
        let widget = node.widget.plain();
        let texts = matches!(widget, Widget::Text { .. } | Widget::Runs(_) | Widget::Date { .. });
        if texts {
            return self.texts.at(self.ui, &spans(widget), &self.fonts[i], f32::INFINITY).map_or(0.0, |p| self.ui.p.longest_word(&p));
        }
        if matches!(widget, Widget::Input { .. } | Widget::Bar(_) | Widget::Image { .. }) { 0.0 } else { self.measure(i, node, f32::INFINITY).0 }
    }
}

/// A tree where it was last laid out
pub(super) struct Laid {
    root: Arc<Node>,
    room: (f32, f32),
    scale: f32,
    cells: Vec<Cell>,
    fonts: Vec<Font>,
    pub size: (f32, f32),
    /// Where a node has been since when on `Ui::clock`, and when it first showed up on the window's
    since: HashMap<u32, (Rect, f64, f32)>,
    /// The box with the options
    options: Option<usize>,
}

/// A value on its way
struct Glide {
    from: f32,
    to: f32,
    now: f32,
    age: f32,
}

#[derive(Default)]
struct Motions {
    /// Pointed at, held down
    looks: HashMap<(u32, u8), Glide>,
    /// (now, where it's going)
    scrolls: HashMap<u32, (f32, f32)>,
}

#[derive(Default)]
struct View {
    laid: Option<Laid>,
    at: (f32, f32),
    motions: Motions,
    told: HashMap<u32, (f32, f32)>,
    picked: Picked,
}

/// Which option Up, Down or the mouse got to (`Node::options`)
#[derive(Default)]
struct Picked {
    /// None is the first
    on: Option<u32>,
    /// The one last scrolled to
    shown: Option<u32>,
    mouse: Option<(f32, f32)>,
}

/// Where Tab has got to, and when on `Ui::clock`
struct Ring {
    window: String,
    on: u32,
    since: f64,
}

/// Long enough there for a press to be meant for it
fn steady_since(now: f64, since: Option<f64>) -> bool {
    since.is_none_or(|t| now - t >= STEADY)
}

/// What outlives a frame
pub(crate) struct Boxes {
    tokens: Tokens,
    texts: Texts,
    views: HashMap<String, View>,
    /// Pressed and not let go of yet: (window, node)
    held: Option<(String, u32)>,
    ring: Option<Ring>,
    pub(super) edit: field::Edit,
    /// What the pointer rests on, and for how long
    resting: Option<(String, u32, f32)>,
    pub(super) drop: Option<super::drops::Drop>,
    /// The node whose calendar or list this press closed: letting go there doesn't open it again
    pub(super) shut: Option<u32>,
    /// The trees in the settings dialog, and how long they've been there
    pub(super) panels: HashMap<String, f32>,
    /// This press began on something over the settings dialog, which mustn't take the end of it for a click
    pub(super) captured: bool,
    /// What's pointed at scrolls by itself
    pub(super) scrolls_here: bool,
    pub(super) cards: Vec<super::cards::Card>,
    /// Whose window is on top
    pub(super) label: Option<super::plugin_windows::Label>,
    /// Pictures at a half, a quarter and so on of their size
    halves: Vec<(Arc<Pixmap>, u32, Arc<Pixmap>)>,
    /// Whose name was looked up last: that reads their server's list
    named: Option<(u64, Option<String>)>,
    pub(super) still: bool,
}

impl Boxes {
    pub(crate) fn new(tokens: Tokens) -> Box<Self> {
        Box::new(Self {
            tokens, texts: Texts::default(), views: HashMap::new(), held: None, ring: None, edit: Default::default(), resting: None, drop: None, shut: None, panels: HashMap::new(), captured: false, scrolls_here: false, cards: vec![], label: None, halves: vec![], named: None, still: reduced_motion(),
        })
    }

    pub(super) fn set_tokens(&mut self, tokens: &Tokens) {
        self.tokens = tokens.clone();
    }

    pub(super) fn forget(&mut self, window: &str) {
        self.views.remove(window);
        self.drop_cards(window);
        self.held.take_if(|(key, _)| key == window);
        self.ring.take_if(|r| r.window == window);
        self.drop.take_if(|d| d.owner == window);
        self.still = reduced_motion();
    }

    /// Another window lies over all of them
    pub(super) fn leave(&mut self) {
        (self.held, self.ring, self.drop) = (None, None, None);
    }

    fn tabbed(&self, key: &str, id: u32) -> bool {
        self.ring.as_ref().is_some_and(|r| r.window == key && r.on == id)
    }

    /// A date that has the focus or its calendar open
    fn picking(&self, key: &str, node: &Node, i: usize) -> bool {
        matches!(node.widget.plain(), Widget::Date { .. }) && (self.tabbed(key, id_of(node, i)) || self.drop.as_ref().is_some_and(|d| d.owner == key && d.tag == node.tag))
    }

    /// An option that's picked
    #[cfg(test)]
    pub(super) fn lit(&self, key: &str, tag: u32) -> bool {
        self.views.get(key).is_some_and(|v| v.picked.shown == Some(tag))
    }

    /// Tab has got to something
    pub(super) fn has_ring(&self) -> bool {
        self.ring.is_some()
    }

    /// The tag of what a click at this point would be for, where the tree was last drawn
    pub(super) fn pressable_at(&self, key: &str, at: (f32, f32)) -> Option<u32> {
        let view = self.views.get(key)?;
        let laid = view.laid.as_ref()?;
        let mut over = vec![];
        under(&laid.root, 0, view.at, at, laid, &view.motions, &mut over);
        chain(&laid.root, &over, &laid.cells).into_iter().find(|(n, _)| takes_clicks(n)).map(|(n, _)| n.tag)
    }

    pub(super) fn forget_view(&mut self, key: &str) {
        self.views.remove(key);
    }

    pub(super) fn paint(&self, paint: &Paint) -> Colour {
        colour(paint, &|name| self.tokens.maybe(name))
    }

    pub(crate) fn token(&self, name: &str, or: u32) -> Colour {
        self.paint(&Paint::token(name, or))
    }

    /// Chromium draws a picture from the smallest halving of it that's no smaller than it's shown
    fn halved(&mut self, px: &Arc<Pixmap>, k: f32) -> Arc<Pixmap> {
        let times = if k > 0.0 { (1.0 / k).log2().floor().clamp(0.0, 11.0) as u32 } else { 0 };
        if times == 0 {
            return px.clone();
        }
        if let Some((.., small)) = self.halves.iter().find(|(whole, t, _)| *t == times && Arc::ptr_eq(whole, px)) {
            return small.clone();
        }
        let small = (0..times).try_fold(px.clone(), |px, _| half(&px).map(Arc::new)).unwrap_or_else(|| px.clone());
        if self.halves.len() >= 64 {
            self.halves.remove(0);
        }
        self.halves.push((px.clone(), times, small.clone()));
        small
    }

    /// Discord's shadows are fainter and wider in light themes
    pub(super) fn light(&self) -> bool {
        is_light(&|name| self.tokens.maybe(name))
    }
}

fn half(px: &Pixmap) -> Option<Pixmap> {
    let (w, h) = (px.width() as usize, px.height() as usize);
    let mut out = Pixmap::new((w / 2).max(1) as u32, (h / 2).max(1) as u32)?;
    let (cols, from) = (out.width() as usize, px.data());
    for (n, to) in out.data_mut().iter_mut().enumerate() {
        let (x, y, c) = (n / 4 % cols * 2, n / 4 / cols * 2, n % 4);
        let at = |x: usize, y: usize| u16::from(from[(y.min(h - 1) * w + x.min(w - 1)) * 4 + c]);
        *to = ((at(x, y) + at(x + 1, y) + at(x, y + 1) + at(x + 1, y + 1) + 2) / 4) as u8;
    }
    Some(out)
}

pub(crate) fn reduced_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut moves = windows::Win32::Foundation::BOOL(1);
    let asked = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&mut moves as *mut windows::Win32::Foundation::BOOL).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    asked.is_ok() && !moves.as_bool()
}

/// The node's own tag, or for the many with tag 0 its place in the tree
fn id_of(node: &Node, i: usize) -> u32 {
    if node.tag != 0 { node.tag } else { 1 << 31 | i as u32 }
}

fn takes_clicks(node: &Node) -> bool {
    node.widget.style().is_some_and(|s| s.press || s.person.is_some()) || matches!(node.widget.plain(), Widget::Input { .. } | Widget::Date { .. } | Widget::Picker { .. })
        || node.tag != 0 && matches!(node.widget.plain(), Widget::Checkbox { .. } | Widget::Toggle { .. })
}

/// Children with where they are in the tree; what's pinned lies over the others
fn in_order<'n>(node: &'n Node, i: usize, cells: &[Cell]) -> Vec<(&'n Node, usize)> {
    let mut next = i + 1;
    let all: Vec<_> = inside(node).iter().map(|c| {
        let at = next;
        next = cells.get(at).map_or(usize::MAX, |c| c.end);
        (c, at)
    }).collect();
    let pinned = |c: &Node| c.widget.style().is_some_and(|s| s.pin.is_some());
    let (over, mut out): (Vec<_>, Vec<_>) = all.into_iter().partition(|(c, _)| pinned(c));
    out.extend(over);
    out
}

fn moved(r: Rect, (dx, dy): (f32, f32)) -> Rect {
    Rect::new(r.x + dx, r.y + dy, r.w, r.h)
}

fn meets(a: Rect, b: Rect) -> bool {
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

fn both(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    Rect::new(x, y, (a.right().min(b.right()) - x).max(0.0), (a.bottom().min(b.bottom()) - y).max(0.0))
}

/// One window's frame: who it belongs to, and what came of it
pub(super) struct Pass<'a> {
    pub plugin: &'a str,
    pub key: &'a str,
    /// Where its root is
    pub at: (f32, f32),
    /// Nothing lies over it
    pub live: bool,
    /// How long it has been open
    pub age: f32,
    pub transform: Matrix3x2,
    laid: &'a Laid,
    /// From what's pointed at to the root
    over: Vec<usize>,
    target: Option<u32>,
    /// The option picked
    picked: Option<u32>,
    clip: Rect,
    /// (node, what to tell the plugin, whether that was a click meant for it)
    pub out: Vec<(u32, Input, bool)>,
    /// A press on a node, for popouts to open under: its box
    pub pressed: Option<Rect>,
}

#[derive(Clone, Copy)]
struct Ink {
    colour: Colour,
    underline: bool,
    /// In a disabled box
    off: bool,
    /// In a pressable box that's pointed at
    lit: bool,
    /// Right in a box with a border
    framed: bool,
}

impl Ui {
    /// The window's size, laid out afresh if anything about it changed
    pub(super) fn lay_boxes(&mut self, key: &str, root: &Arc<Node>, room: (f32, f32), age: f32) -> (f32, f32) {
        self.lay_out(key, root, room, false, age)
    }

    /// As wide as it's told and as high as it is: its height
    pub(super) fn lay_panel(&mut self, key: &str, root: &Arc<Node>, w: f32, age: f32) -> f32 {
        self.lay_out(key, root, (w, f32::INFINITY), true, age).1
    }

    fn lay_out(&mut self, key: &str, root: &Arc<Node>, room: (f32, f32), fills: bool, age: f32) -> (f32, f32) {
        let Some(mut boxes) = self.boxes.take() else { return (0.0, 0.0) };
        let scale = self.p.scale();
        let view = boxes.views.entry(key.to_string()).or_default();
        let known = view.laid.as_ref().filter(|l| Arc::ptr_eq(&l.root, root) && l.room == room && l.scale == scale);
        if known.is_none() {
            let fonts = Font::all(root);
            let mut layout = Layout::new(root);
            let size = layout.run(room, fills, &mut Measure { ui: self, texts: &mut boxes.texts, fonts: &fonts });
            boxes.texts.sweep();
            let cells = layout.cells;
            let before = view.laid.take().map(|l| l.since).unwrap_or_default();
            let mut since = HashMap::with_capacity(before.len());
            note_places(root, &mut 0, &cells, &before, (self.clock, age), &mut since);
            view.motions.looks.retain(|(id, _), _| since.contains_key(id));
            view.motions.scrolls.retain(|id, _| since.contains_key(id));
            let options = options_in(root, &mut 0);
            view.laid = Some(Laid { root: root.clone(), room, scale, cells, fonts, size, since, options });
        }
        let size = view.laid.as_ref().map_or((0.0, 0.0), |l| l.size);
        self.boxes = Some(boxes);
        size
    }

    /// Draws the window's tree with its root at `at`, and says what the user did in it
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_boxes(&mut self, plugin: &str, key: &str, at: (f32, f32), live: bool, age: f32, transform: Matrix3x2, window: Rect) -> (Vec<(u32, Input, bool)>, Option<Rect>) {
        let Some(mut boxes) = self.boxes.take() else { return (vec![], None) };
        let Some(mut view) = boxes.views.remove(key) else {
            self.boxes = Some(boxes);
            return (vec![], None);
        };
        let Some(laid) = view.laid.take() else {
            self.boxes = Some(boxes);
            return (vec![], None);
        };
        let root = laid.root.clone();
        let mut pass = Pass { plugin, key, at, live, age, transform, laid: &laid, over: vec![], target: None, picked: None, clip: window, out: vec![], pressed: None };
        self.point(&mut boxes, &mut view, &mut pass, &root);
        let ink = Ink { colour: boxes.token("text-default", 0xffdb_dee1), underline: false, off: false, lit: false, framed: false };
        self.p.set_transform(&pass.transform);
        self.draw_box(&mut boxes, &mut view, &mut pass, &root, 0, at, ink);
        let (out, pressed) = (pass.out, pass.pressed);
        view.at = at;
        view.laid = Some(laid);
        boxes.views.insert(key.to_string(), view);
        self.boxes = Some(boxes);
        (out, pressed)
    }

    /// Every box of the open windows for the preview, as the reference pages' tool prints theirs
    pub(crate) fn measured(&self) -> Vec<String> {
        fn add(node: &Node, i: usize, offset: (f32, f32), laid: &Laid, motions: &Motions, out: &mut Vec<String>) {
            let r = moved(laid.cells[i].rect, offset);
            let round = |v: f32| (v * 100.0).round() / 100.0;
            let what = format!("{:?}", node.widget.plain());
            let kind = what.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default();
            let text: String = spans(node.widget.plain()).iter().map(|s| s.text).collect();
            let font = &laid.fonts[i].kind;
            out.push(format!("#{} {kind} | {} {} {} {} | {} {}px/{}px | {text}", node.tag, round(r.x), round(r.y), round(r.w), round(r.h), font.weight, font.size, font.line));
            let at = motions.scrolls.get(&id_of(node, i)).map_or(0.0, |s| s.0);
            let offset = match node.widget.style().map_or(Scroll::No, |s| s.scroll) {
                Scroll::Down => (offset.0, offset.1 - at),
                Scroll::Across => (offset.0 - at, offset.1),
                _ => offset,
            };
            for (child, k) in in_order(node, i, &laid.cells) {
                add(child, k, offset, laid, motions, out);
            }
        }
        let mut out = Vec::new();
        for (key, view) in self.boxes.iter().flat_map(|b| &b.views) {
            if let Some(laid) = &view.laid {
                out.push(format!("== {key}"));
                add(&laid.root, 0, view.at, laid, &view.motions, &mut out);
            }
        }
        if let Some(label) = self.boxes.as_ref().and_then(|b| b.label.as_ref()).filter(|_| super::plugin_windows::any()) {
            let r = label.at;
            out.push(format!("== {} | {} {} {} {}", label.text, r.x, r.y, r.w, r.h));
        }
        out
    }

    /// What the mouse and the keys do, before anything is drawn
    fn point(&mut self, boxes: &mut Boxes, view: &mut View, pass: &mut Pass, root: &Node) {
        self.tell_sizes(view, pass, root);
        if !pass.live {
            return;
        }
        if let Some(mouse) = self.mouse {
            under(root, 0, pass.at, mouse, pass.laid, &view.motions, &mut pass.over);
        }
        let nodes = chain(root, &pass.over, &pass.laid.cells);
        let disabled = nodes.iter().any(|(n, _)| n.widget.style().is_some_and(|s| s.disabled));
        let target = nodes.iter().find(|(n, _)| takes_clicks(n)).filter(|_| !disabled).copied();
        pass.target = target.map(|(n, i)| id_of(n, i));
        self.hand |= target.is_some();
        boxes.scrolls_here = self.wheel(view, pass, &nodes);

        let tip = nodes.iter().find(|(n, _)| n.widget.style().is_some_and(|s| s.tip.is_some())).map(|(n, i)| id_of(n, *i));
        boxes.resting = match (boxes.resting.take(), tip) {
            (Some((key, id, t)), Some(now)) if key == pass.key && id == now && !self.down => Some((key, id, t + self.dt)),
            (_, Some(now)) => Some((pass.key.to_string(), now, 0.0)),
            _ => None,
        };
        if boxes.resting.as_ref().is_some_and(|r| r.2 < TIP_AFTER) {
            self.animating = true;
        }

        let person = nodes.iter().find_map(|(n, i)| Some((NonZeroU64::new(n.widget.style()?.person?)?, *i))).filter(|_| !disabled);
        if let Some((person, i)) = person {
            if boxes.named.as_ref().is_none_or(|(who, _)| *who != person.get()) {
                boxes.named = Some((person.get(), crate::stores::person_name(person.get())));
            }
            if let Some((_, Some(name))) = &boxes.named {
                self.box_tip = Some((moved(pass.laid.cells[i].rect, offset_of(root_path(&pass.laid.cells, i), pass, view)), name.clone()));
            }
            if self.input.right {
                let k = self.p.scale();
                let (x, y) = self.mouse.unwrap_or_default();
                crate::native_rows::person_menu::open(person, ((x * k) as i32, (y * k) as i32));
            }
        }

        if self.pressed {
            // A card or calendar over this one has its own say about the same press
            if pass.target.is_some() || boxes.held.as_ref().is_some_and(|(key, _)| key == pass.key) {
                boxes.held = pass.target.map(|id| (pass.key.to_string(), id));
            }
            boxes.ring = None;
            let field = target.filter(|(n, _)| matches!(n.widget.plain(), Widget::Input { .. }));
            if field.is_none() && self.focus.as_deref().is_some_and(|f| field::is_in(f, pass.key)) {
                self.focus = None;
            }
        }
        if self.released {
            let held = boxes.held.take_if(|(key, _)| key == pass.key);
            if let (Some((_, id)), Some((node, i))) = (held, target) {
                if pass.target == Some(id) {
                    self.clicked_any = true;
                    let steady = steady_since(self.clock, pass.laid.since.get(&id).map(|s| s.1));
                    self.click(boxes, pass, view, node, i, steady);
                }
            }
        }
        self.pick(boxes, view, pass);
        self.keys(boxes, view, pass, root);
    }

    /// `Node::options`: which one is picked, and what the keys and the mouse do about it
    fn pick(&mut self, boxes: &mut Boxes, view: &mut View, pass: &mut Pass) {
        let Some(list) = pass.laid.options else { return };
        let cells = &pass.laid.cells;
        let root = &pass.laid.root;
        let path: Vec<usize> = root_path(cells, list).into_iter().chain([list]).rev().collect();
        let Some(&(node, _)) = chain(root, &path, cells).first() else { return };
        let mut all = Vec::new();
        stops_in(node, list, cells, &mut all);
        let id = |n: usize| all.get(n).map(|(node, i)| id_of(node, *i));
        let from = view.picked.on.and_then(|on| (0..all.len()).find(|n| id(*n) == Some(on))).unwrap_or(0);
        let mut at = from;

        let moved_to = self.mouse.filter(|m| view.picked.mouse.replace(*m).is_some_and(|was| was != *m));
        if moved_to.is_some() {
            at = pass.over.iter().find_map(|over| all.iter().position(|(_, i)| i == over)).unwrap_or(at);
        }
        let typing = self.focus.as_deref().is_some_and(|f| field::is_in(f, pass.key)) && self.menu.is_none() && boxes.drop.is_none();
        if typing && !all.is_empty() {
            self.input.keys.retain(|key| {
                at = match *key {
                    field::UP => (at + all.len() - 1) % all.len(),
                    field::DOWN => (at + 1) % all.len(),
                    _ => return true,
                };
                false
            });
            if at != from { view.picked.on = id(at); }
            if self.input.chars.contains(&'\r') && !self.input.held {
                self.input.chars.retain(|c| *c != '\r');
                if let Some(&(node, i)) = all.get(at) {
                    let steady = steady_since(self.clock, pass.laid.since.get(&id_of(node, i)).map(|s| s.1));
                    self.click(boxes, pass, view, node, i, steady);
                }
            }
        } else if at != from {
            view.picked.on = id(at);
        }
        pass.picked = id(at);
        if pass.picked == view.picked.shown {
            return;
        }
        view.picked.shown = pass.picked;
        // As `scrollIntoView({ block: "nearest" })` does, at once
        let (cell, Some(&(_, i))) = (&cells[list], all.get(at)) else { return };
        if node.widget.style().is_some_and(|s| s.scroll == Scroll::Down) {
            let most = (cell.content.1 - cell.rect.h).max(0.0);
            let scroll = view.motions.scrolls.entry(id_of(node, list)).or_default();
            let (top, bottom) = (cells[i].rect.y - cell.rect.y, cells[i].rect.bottom() - cell.rect.y);
            let to = scroll.1.max(bottom - cell.rect.h).min(top).clamp(0.0, most);
            if to != scroll.1 { *scroll = (to, to); }
        }
    }

    fn click(&mut self, boxes: &mut Boxes, pass: &mut Pass, view: &View, node: &Node, i: usize, meant: bool) {
        let shown = moved(pass.laid.cells[i].rect, offset_of(root_path(&pass.laid.cells, i), pass, view));
        if let Some(person) = node.widget.style().and_then(|s| NonZeroU64::new(s.person?)) {
            return crate::handoff::open_yourself(crate::handoff::Place::Person(person));
        }
        let input = match node.widget.plain() {
            Widget::Checkbox { checked: on, .. } | Widget::Toggle { on, .. } => Input::Toggled(!on),
            Widget::Date { day, first, last, .. } => {
                if boxes.shut.take() == Some(node.tag) {
                    return;
                }
                boxes.drop = Some(super::drops::Drop::calendar(pass.key, node.tag, shown, *day, *first, *last));
                return;
            }
            Widget::Picker { style: Picker::Select, choices, selected } => {
                if boxes.shut.take() != Some(node.tag) {
                    let selected = choices.iter().position(|(key, _)| Some(key) == selected.as_ref());
                    boxes.drop = Some(super::drops::Drop::choices(pass.key, node.tag, shown, choices.clone(), selected));
                }
                return;
            }
            Widget::Picker { .. } => return,
            Widget::Input { .. } => return,
            _ => Input::Press,
        };
        pass.pressed = Some(shown);
        pass.out.push((node.tag, input, meant));
    }

    /// Whether there's something to scroll there
    fn wheel(&mut self, view: &mut View, pass: &Pass, nodes: &[(&Node, usize)]) -> bool {
        if self.menu.is_some() {
            return false;
        }
        for &(node, i) in nodes {
            let scroll = node.widget.style().map_or(Scroll::No, |s| s.scroll);
            let cell = &pass.laid.cells[i];
            let most = match scroll {
                Scroll::Down => cell.content.1 - cell.rect.h,
                Scroll::Across => cell.content.0 - cell.rect.w,
                _ => continue,
            };
            if most <= 0.5 {
                continue;
            }
            if self.input.wheel != 0.0 {
                let at = view.motions.scrolls.entry(id_of(node, i)).or_default();
                at.1 = (at.1 - self.input.wheel / 120.0 * NOTCH).clamp(0.0, most);
            }
            return true;
        }
        false
    }

    fn tell_sizes(&self, view: &mut View, pass: &mut Pass, root: &Node) {
        fn wants(node: &Node, i: usize, cells: &[Cell], out: &mut Vec<(u32, (f32, f32))>) {
            if node.widget.style().is_some_and(|s| s.tell_size) {
                let (c, e) = (&cells[i], &cells[i].inset);
                out.push((node.tag, ((c.rect.w - e.left - e.right).max(0.0), (c.rect.h - e.top - e.bottom).max(0.0))));
            }
            for (child, k) in in_order(node, i, cells) {
                wants(child, k, cells, out);
            }
        }
        let mut sizes = Vec::new();
        wants(root, 0, &pass.laid.cells, &mut sizes);
        for (tag, size) in sizes {
            if view.told.insert(tag, size) != Some(size) {
                pass.out.push((tag, Input::Size { width: size.0, height: size.1 }, false));
            }
        }
    }

    /// Tab goes from one control to the next, Enter and Space press it
    fn keys(&mut self, boxes: &mut Boxes, view: &mut View, pass: &mut Pass, root: &Node) {
        const TAB: u32 = 9;
        let elsewhere = self.focus.as_deref().is_some_and(|f| !f.starts_with(field::PREFIX));
        if self.menu.is_some() || boxes.drop.is_some() || elsewhere {
            return;
        }
        if self.focus.is_none() {
            self.pressed_by_key(boxes, view, pass, root);
        }
        let ring = boxes.ring.as_ref().filter(|r| r.window == pass.key).map(|r| r.on);
        if self.input.keys.contains(&TAB) {
            let mut stops = Vec::new();
            stops_in(root, 0, &pass.laid.cells, &mut stops);
            if stops.is_empty() {
                return;
            }
            let at = ring.and_then(|id| stops.iter().position(|(n, i)| id_of(n, *i) == id));
            let next = match (at, field::held(field::SHIFT)) {
                (Some(at), true) => (at + stops.len() - 1) % stops.len(),
                (None, true) => stops.len() - 1,
                (Some(at), false) => (at + 1) % stops.len(),
                (None, false) => 0,
            };
            let (node, i) = stops[next];
            boxes.ring = Some(Ring { window: pass.key.to_string(), on: id_of(node, i), since: self.clock });
            let is_field = matches!(node.widget.plain(), Widget::Input { .. });
            self.focus = is_field.then(|| field::id(pass.key, node.tag));
            if let Widget::Input { value, .. } = node.widget.plain() {
                boxes.edit = field::Edit::all_of(value);
                self.text.insert(field::id(pass.key, node.tag), value.clone());
            }
            return;
        }
        if ring.is_none() || self.focus.is_some() || self.input.held || !self.input.chars.iter().any(|c| matches!(c, '\r' | ' ')) {
            return;
        }
        let mut stops = Vec::new();
        stops_in(root, 0, &pass.laid.cells, &mut stops);
        if let Some(&(node, i)) = stops.iter().find(|(n, i)| Some(id_of(n, *i)) == ring) {
            // A Tab and Enter meant for the chat a window just opened over come sooner after each other
            let reached = boxes.ring.as_ref().map(|r| r.since);
            let moved = pass.laid.since.get(&id_of(node, i)).map(|s| s.1);
            self.click(boxes, pass, view, node, i, steady_since(self.clock, reached) && steady_since(self.clock, moved));
        }
    }

    /// The keys a window's nodes ask for, and then those that scroll
    fn pressed_by_key(&mut self, boxes: &mut Boxes, view: &mut View, pass: &mut Pass, root: &Node) {
        const PAGE_UP: u32 = 0x21;
        const PAGE_DOWN: u32 = 0x22;
        for key in self.input.keys.clone() {
            let named = match key {
                field::LEFT => Key::Left,
                field::RIGHT => Key::Right,
                field::UP => Key::Up,
                field::DOWN => Key::Down,
                field::HOME => Key::Home,
                field::END => Key::End,
                PAGE_UP => Key::PageUp,
                PAGE_DOWN => Key::PageDown,
                _ => continue,
            };
            if let Some((node, i)) = find(root, 0, &pass.laid.cells, &|n| n.widget.style().is_some_and(|s| s.key == Some(named))) {
                self.click(boxes, pass, view, node, i, false);
                continue;
            }
            let Some((node, i)) = find(root, 0, &pass.laid.cells, &|n| n.widget.style().is_some_and(|s| s.scroll == Scroll::Down)) else { continue };
            let cell = &pass.laid.cells[i];
            let most = (cell.content.1 - cell.rect.h).max(0.0);
            let at = view.motions.scrolls.entry(id_of(node, i)).or_default();
            // Chromium's steps
            at.1 = match named {
                Key::Up => at.1 - 40.0,
                Key::Down => at.1 + 40.0,
                Key::PageUp => at.1 - cell.rect.h * 0.875,
                Key::PageDown => at.1 + cell.rect.h * 0.875,
                Key::Home => 0.0,
                Key::End => most,
                _ => at.1,
            }.clamp(0.0, most);
        }
    }

    /// A look's part of the way there: 0 to 1
    fn glide(&mut self, view: &mut View, id: u32, which: u8, on: bool, ms: u16, back: Option<u16>) -> f32 {
        let to = f32::from(u8::from(on));
        let (ms, curve) = match back.filter(|_| !on) {
            Some(back) => (back, EASE_IN),
            None => (ms, EASE_OUT),
        };
        if ms == 0 {
            view.motions.looks.remove(&(id, which));
            return to;
        }
        let long = f32::from(ms) / 1000.0;
        let g = view.motions.looks.entry((id, which)).or_insert(Glide { from: to, to, now: to, age: long });
        if g.to != to {
            *g = Glide { from: g.now, to, now: g.now, age: 0.0 };
        }
        g.age += self.dt;
        g.now = g.from + (g.to - g.from) * bezier(curve, g.age / long);
        self.animating |= g.age < long;
        g.now
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_box(&mut self, boxes: &mut Boxes, view: &mut View, pass: &mut Pass, node: &Node, i: usize, mut offset: (f32, f32), mut ink: Ink) {
        let laid = pass.laid;
        let cell = &laid.cells[i];
        let mut r = moved(cell.rect, offset);
        if !meets(r.inset(-OUT, -OUT), pass.clip) {
            return;
        }
        let Some(style) = style_of(node) else { return self.draw_old(pass, node, i, r, ink) };
        // In Chromium what has a transform starts on a whole pixel, with all that's in it
        if matches!(style.motion, Some(Motion::Rise { .. } | Motion::Pop | Motion::Spin { .. })) {
            let at = self.snap(r);
            offset = (offset.0 + at.x - r.x, offset.1 + at.y - r.y);
            (r.x, r.y) = (at.x, at.y);
        }
        let id = id_of(node, i);
        let hovered = pass.over.contains(&i) && !style.disabled;
        let held = hovered && self.down && boxes.held.as_ref().is_some_and(|(key, held)| key == pass.key && *held == id);
        let hovered = if laid.options.is_some_and(|list| list < i && i < laid.cells[list].end) && takes_clicks(node) { pass.picked == Some(id) } else { hovered };
        let hover = if style.hover.is_some() { self.glide(view, id, 0, hovered || boxes.picking(pass.key, node, i), style.ease, style.ease_back) } else { 0.0 };
        let down = if style.down.is_some() { self.glide(view, id, 1, held, style.ease, style.ease_back) } else { 0.0 };
        let looks: [(&Option<Change>, f32); 2] = [(&style.hover, hover), (&style.down, down)];
        let looks: Vec<(&Change, f32)> = looks.into_iter().filter_map(|(look, t)| Some((look.as_ref()?, t))).filter(|(_, t)| *t > 0.0).collect();
        let changed = |from: Colour, pick: fn(&Change) -> &Option<Paint>, boxes: &Boxes| looks.iter().fold(from, |c, (look, t)| pick(look).as_ref().map_or(c, |to| blend(c, boxes.paint(to), *t)));
        let number = |from: f32, pick: fn(&Change) -> Option<f32>| looks.iter().fold(from, |v, (look, t)| pick(look).map_or(v, |to| v + (to - v) * t));

        let (mut opacity, mut own) = (number(style.opacity.unwrap_or(1.0), |l| l.opacity), Matrix3x2::identity());
        if style.disabled {
            opacity *= 0.5;
        }
        let around = |s: f32| Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: (r.x + r.w / 2.0) * (1.0 - s), M32: (r.y + r.h / 2.0) * (1.0 - s) };
        let scale = number(1.0, |l| l.scale);
        if scale != 1.0 {
            own = around(scale);
        }
        if let Some(motion) = style.motion.filter(|_| !boxes.still) {
            let born = laid.since.get(&id).map_or(0.0, |s| s.2);
            let t = pass.age - born;
            let mut running = true;
            match motion {
                Motion::Rise { after_ms } => {
                    let t = (t - f32::from(after_ms) / 1000.0) / 0.2;
                    let done = bezier(EASE_OUT, t);
                    opacity *= done;
                    own = own * Matrix3x2::translation(0.0, 4.0 * (1.0 - done));
                    running = t < 1.0;
                }
                Motion::Pop => {
                    let done = bezier(EASE_OUT, t / 0.15);
                    opacity *= done;
                    own = own * around(0.25 + 0.75 * done);
                    running = t < 0.15;
                }
                Motion::Pulse { low, ms } => {
                    let way = t / (f32::from(ms) / 1000.0);
                    let there = if way as u32 % 2 == 0 { way.fract() } else { 1.0 - way.fract() };
                    opacity *= 1.0 - (1.0 - low) * bezier(EASE_IN_OUT, there);
                }
                Motion::RunOut => {
                    r.w *= self.running_out;
                    running = false;
                }
                Motion::Spin { ms } => own = own * Matrix3x2::rotation(360.0 * (t / (f32::from(ms) / 1000.0)).fract(), r.x + r.w / 2.0, r.y + r.h / 2.0),
                _ => running = false,
            }
            self.animating |= running;
        }
        if opacity <= 0.001 {
            return;
        }
        let before = pass.transform;
        let transformed = own != Matrix3x2::identity();
        if transformed {
            pass.transform = own * before;
            self.p.set_transform(&pass.transform);
        }
        if opacity < 1.0 {
            self.p.layer(r.inset(-OUT, -OUT), None, opacity);
        }

        let snapped = if style.motion == Some(Motion::RunOut) { Rect { w: r.w, ..self.snap(r) } } else { self.snap(r) };
        let radius = round(style);
        match &style.shadow {
            Some(Shadow::Low) => self.p.shadow(snapped, radius, 1.0, 4.0, Colour([0.0, 0.0, 0.0, if boxes.light() { 0.08 } else { 0.14 }])),
            Some(Shadow::High) if boxes.light() => self.p.shadow(snapped, radius, 12.0, 36.0, Colour([0.0, 0.0, 0.0, 0.12])),
            Some(Shadow::High) => self.p.shadow(snapped, radius, 12.0, 24.0, Colour([0.0, 0.0, 0.0, 0.24])),
            Some(Shadow::Ring { width, colour }) => self.p.border(snapped.inset(-width, -width), radius.map(|v| if v > 0.0 { v + width } else { 0.0 }), [*width; 4], boxes.paint(colour), false),
            _ => {}
        }
        let fill = changed(style.background.as_ref().map_or(Colour::TRANSPARENT, |c| boxes.paint(c)), |l| &l.background, boxes);
        if fill.0[3] > 0.0 {
            self.p.fill_round(snapped, radius, fill);
        }
        let mut widths = [0.0; 4];
        if let Some(Border { colour, width, dashed }) = &style.border {
            widths = [width.top, width.right, width.bottom, width.left].map(|w| self.border_px(w));
            let mut colour = changed(boxes.paint(colour), |l| &l.border, boxes);
            if bare_field_in(node).is_some_and(|tag| self.focus.as_deref() == Some(&field::id(pass.key, tag))) {
                colour = boxes.token("border-focus", 0xff00_a8fc);
            }
            if colour.0[3] > 0.0 {
                self.p.border(snapped, radius, widths, colour, *dashed);
            }
        }

        let framed = std::mem::replace(&mut ink.framed, style.border.is_some());
        let ink = Ink {
            colour: changed(style.font.colour.as_ref().map(|c| boxes.paint(c)).or_else(|| own_colour(node.widget.plain(), boxes)).unwrap_or(ink.colour), |l| &l.colour, boxes),
            off: ink.off || style.disabled,
            lit: if style.press { hovered } else { ink.lit },
            framed: ink.framed,
            underline: ink.underline || style.font.underline || looks.iter().any(|(l, _)| l.underline),
        };
        let inner = Rect::new(snapped.x + widths[3], snapped.y + widths[0], (snapped.w - widths[1] - widths[3]).max(0.0), (snapped.h - widths[0] - widths[2]).max(0.0));
        let cuts = style.clip || style.scroll != Scroll::No;
        let clip = pass.clip;
        if cuts {
            pass.clip = both(clip, inner);
            let corner = radius.map(|v| (v - widths.iter().copied().fold(0.0, f32::max)).max(0.0));
            if corner != [0.0; 4] || transformed || pass.transform != Matrix3x2::identity() { self.p.layer(inner, Some((inner, corner)), 1.0) } else { self.p.clip(inner) }
        }
        if style.scroll != Scroll::No {
            let at = self.scrolled(view, style.scroll, id, cell);
            offset = if style.scroll == Scroll::Down { (offset.0, offset.1 - at) } else { (offset.0 - at, offset.1) };
        }
        let content = Rect::new(r.x + cell.inset.left, r.y + cell.inset.top, (r.w - cell.inset.left - cell.inset.right).max(0.0), (r.h - cell.inset.top - cell.inset.bottom).max(0.0));
        if matches!(node.widget.plain(), Widget::Stack { .. }) {
            for (child, k) in in_order(node, i, &laid.cells) {
                self.draw_box(boxes, view, pass, child, k, offset, ink);
            }
        } else {
            self.draw_leaf(boxes, view, pass, node, i, content, ink);
        }
        if cuts {
            let corner = radius.map(|v| (v - widths.iter().copied().fold(0.0, f32::max)).max(0.0));
            if corner != [0.0; 4] || transformed || pass.transform != Matrix3x2::identity() { self.p.unlayer() } else { self.p.unclip() }
            pass.clip = clip;
        }
        if let Some(beside) = style.beside.as_deref().filter(|_| hovered) {
            boxes.show_card(pass.plugin, pass.key, id, beside, r);
        }
        if let Some((around, corner, out)) = self.ringed(boxes, pass, node, i, content, framed) {
            let colour = style.ring.as_ref().map_or_else(|| boxes.token("border-focus", 0xff00_a8fc), |c| boxes.paint(c));
            self.draw_ring(pass, around.map_or(snapped, |r| self.snap(r)), corner.unwrap_or(radius), out, colour);
        }
        if opacity < 1.0 {
            self.p.unlayer();
        }
        if transformed {
            pass.transform = before;
            self.p.set_transform(&before);
        }
        self.tip(boxes, pass, style, id, r);
    }

    /// Boxes start and end on whole pixels, as Chromium's do
    pub(super) fn snap(&self, r: Rect) -> Rect {
        let k = self.p.scale();
        let at = |v: f32| (v * k).round() / k;
        let (x, y) = (at(r.x), at(r.y));
        Rect::new(x, y, at(r.right()) - x, at(r.bottom()) - y)
    }

    /// Chromium rounds a border down to whole pixels, but never to nothing
    fn border_px(&self, w: f32) -> f32 {
        let k = self.p.scale();
        if w <= 0.0 { 0.0 } else { (w * k).floor().max(1.0) / k }
    }

    fn scrolled(&mut self, view: &mut View, scroll: Scroll, id: u32, cell: &Cell) -> f32 {
        let most = if scroll == Scroll::Down { cell.content.1 - cell.rect.h } else { cell.content.0 - cell.rect.w }.max(0.0);
        let Some(&(now, to)) = view.motions.scrolls.get(&id) else { return 0.0 };
        let to = to.clamp(0.0, most);
        let now = self.approach(now, to, 0.12).clamp(0.0, most);
        view.motions.scrolls.insert(id, (now, to));
        let k = self.p.scale();
        (now * k).round() / k
    }

    /// Whether what has the focus shows it here: (around what, its corners, how far out), None for the box itself
    fn ringed(&self, boxes: &Boxes, pass: &Pass, node: &Node, i: usize, content: Rect, framed: bool) -> Option<(Option<Rect>, Option<Round>, f32)> {
        // A field's ring lies on its border, a button's 2px away from it
        const FIELD: f32 = 1.0;
        const BUTTON: f32 = 4.0;
        // One side alone divides it from its neighbour
        let bare = |n: &Node| n.widget.style().and_then(|s| s.border.as_ref()).is_none_or(|b| [b.width.top, b.width.right, b.width.bottom, b.width.left].contains(&0.0));
        let tabbed = |id: u32| boxes.tabbed(pass.key, id);
        let picking = |n: &Node, i: usize| boxes.picking(pass.key, n, i);
        match node.widget.plain() {
            Widget::Input { .. } if self.focus.as_deref() == Some(&field::id(pass.key, node.tag)) => (!bare(node)).then_some((None, None, FIELD)),
            Widget::Date { .. } if picking(node, i) && !(bare(node) && framed) => Some((None, None, if bare(node) { BUTTON } else { FIELD })),
            Widget::Date { .. } => None,
            widget @ (Widget::Checkbox { .. } | Widget::Toggle { .. }) if tabbed(id_of(node, i)) => {
                let (w, h) = control(widget)?;
                let corner = if matches!(widget, Widget::Checkbox { .. }) { 6.0 } else { h / 2.0 };
                Some((Some(Rect::new(content.x, content.y + (content.h - h) / 2.0, w, h)), Some([corner; 4]), BUTTON))
            }
            // The visible field around a date without a border of its own
            Widget::Stack { .. } if !bare(node) && in_order(node, i, &pass.laid.cells).into_iter().any(|(n, k)| bare(n) && picking(n, k)) => Some((None, None, FIELD)),
            _ => tabbed(id_of(node, i)).then_some((None, None, BUTTON)),
        }
    }

    fn draw_ring(&self, pass: &Pass, r: Rect, radius: Round, out: f32, colour: Colour) {
        let whole = r.inset(-out, -out);
        // Inside where it would be cut off
        let out = if out > 1.0 && both(whole, pass.clip) != whole { 0.0 } else { out };
        self.p.border(r.inset(-out, -out), radius.map(|v| v.min(r.h / 2.0) + out), [2.0; 4], colour, false);
    }

    fn tip(&mut self, boxes: &Boxes, pass: &Pass, style: &Style, id: u32, r: Rect) {
        let shown = boxes.resting.as_ref().is_some_and(|(key, at, t)| key == pass.key && *at == id && *t >= TIP_AFTER);
        if let Some(text) = style.tip.as_ref().filter(|_| shown && self.menu.is_none()) {
            self.box_tip = Some((r, text.clone()));
        }
    }

    /// A widget from before there were styles, as dialogs have always drawn it
    fn draw_old(&mut self, pass: &mut Pass, node: &Node, i: usize, r: Rect, ink: Ink) {
        let mouse = self.mouse;
        if !pass.over.contains(&i) || ink.off {
            self.mouse = None;
        }
        let saved = std::mem::replace(&mut self.view, pass.clip);
        let identity = pass.transform == Matrix3x2::identity();
        if let Some((tag, input, meant)) = self.draw_node(pass.plugin, pass.key, node, r).filter(|_| identity) {
            pass.pressed = Some(r);
            pass.out.push((tag, input, meant));
        }
        self.view = saved;
        self.mouse = mouse;
        self.p.set_transform(&pass.transform);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_leaf(&mut self, boxes: &mut Boxes, view: &mut View, pass: &mut Pass, node: &Node, i: usize, r: Rect, ink: Ink) {
        let font = &pass.laid.fonts[i];
        let widget = node.widget.plain();
        match widget {
            Widget::Text { .. } | Widget::Runs(_) | Widget::Date { .. } => self.draw_words(boxes, widget, font, r, ink),
            Widget::Checkbox { checked: on, .. } | Widget::Toggle { on, .. } => {
                let (w, h) = control(widget).expect("a control");
                let at = Rect::new(r.x, r.y + (r.h - h) / 2.0, w, h);
                if matches!(widget, Widget::Checkbox { .. }) { self.draw_check(boxes, view, pass, node, i, at, *on, ink.lit) } else {
                    let t = self.glide(view, id_of(node, i), 3, *on, if boxes.still { 0 } else { 150 }, None);
                    self.draw_switch(boxes, self.snap(at), t);
                }
                let beside = Rect::new(r.x + w + LABEL_GAP, r.y, (r.w - w - LABEL_GAP).max(0.0), r.h);
                if beside.w > 0.0 {
                    if let Some(p) = boxes.texts.get(self, &spans(widget), font, beside.w) {
                        self.p.draw_paragraph(&p, beside.x, beside.y + (beside.h - p.h) / 2.0, ink.colour, &[], ink.underline);
                    }
                }
            }
            Widget::Icon(image) => match image {
                Image::Url(url) => self.draw_cover(boxes, pass, url, r, node),
                Image::Svg(_) | Image::Named(_) | Image::Frames { .. } => self.draw_svg(image, r, ink, &pass.transform),
                _ => {}
            },
            Widget::Image { image, .. } => match image {
                Image::Url(url) => self.draw_cover(boxes, pass, url, r, node),
                _ => self.draw_svg(image, r, ink, &pass.transform),
            },
            Widget::Picker { style: Picker::Select, choices, selected } => self.draw_select(boxes, view, pass, node, i, (choices, selected.as_ref()), r, ink),
            Widget::Bar(value) => self.draw_bar(boxes, pass, *value, node, i, r, ink),
            Widget::Input { value, placeholder, multiline, search } => {
                let sent = self.draw_field(boxes, pass, node, i, (value, placeholder, *multiline, *search), r, ink);
                if matches!(sent, Some(Input::Input(_))) { view.picked.on = None; }
                pass.out.extend(sent.map(|input| (node.tag, input, false)));
            }
            old => {
                let plain = Node::new(node.tag, old.clone());
                self.draw_old(pass, &plain, i, r, ink);
            }
        }
    }

    fn draw_words(&mut self, boxes: &mut Boxes, widget: &Widget, font: &Font, r: Rect, ink: Ink) {
        let Some(p) = boxes.texts.get(self, &spans(widget), font, r.w) else { return };
        let parts: Vec<Option<Colour>> = match widget {
            Widget::Runs(runs) => runs.iter().map(|run| run.colour.as_ref().map(|c| boxes.paint(c))).collect(),
            _ => vec![],
        };
        self.p.draw_paragraph(&p, r.x + (r.w - p.set).max(0.0) * font.along, r.y, ink.colour, &parts, ink.underline);
    }

    fn draw_svg(&mut self, image: &Image, r: Rect, ink: Ink, at: &Matrix3x2) {
        let r = self.snap(r);
        let shape = match image {
            Image::Svg(svg) => self.p.shape(svg),
            Image::Named(name) => crate::plugins::people::named_svg(name).and_then(|svg| self.p.shape(&svg)),
            Image::Frames { .. } => match self.image_clock.frame(image, std::time::Instant::now()) {
                Some(Image::Svg(svg)) => self.p.shape(&svg),
                _ => None,
            },
            _ => None,
        };
        if let Some(shape) = shape {
            self.p.draw_shape(&shape, r, ink.colour, at);
        } else if let Image::Svg(svg) = image {
            // Shapes have flat colours only; one with a gradient is drawn as a picture
            if let Some(mark) = crate::plugins::people::Mark::glyph(&Glyph::svg(svg.as_str(), None), "") {
                let _ = self.draw_photo_in(&mark.pixels, r, [0.0; 4], false);
            }
        }
    }

    fn draw_cover(&mut self, boxes: &mut Boxes, pass: &Pass, url: &str, r: Rect, node: &Node) {
        let style = node.widget.style();
        let cover = style.is_some_and(|s| s.cover);
        if let Some(px) = super::pictures::get(pass.plugin, url) {
            let (w, h) = (px.width() as f32, px.height() as f32);
            let k = if cover { (r.w / w).max(r.h / h) } else { (r.w / w).min(r.h / h) };
            let px = boxes.halved(&px, k * self.p.scale());
            let _ = self.draw_photo_in(&px, r, style.map_or([0.0; 4], round), cover);
        }
    }

    /// `object-fit: cover` or `contain`, with rounded corners
    fn draw_photo_in(&self, px: &Arc<Pixmap>, r: Rect, radius: Round, cover: bool) -> windows::core::Result<()> {
        use windows::Win32::Graphics::Direct2D::*;
        let r = self.snap(r);
        let (w, h) = (px.width() as f32, px.height() as f32);
        let k = if cover { (r.w / w).max(r.h / h) } else { (r.w / w).min(r.h / h) };
        let whole = Rect::new(r.x + (r.w - w * k) / 2.0, r.y + (r.h - h * k) / 2.0, w * k, h * k);
        let shown = self.snap(if cover { r } else { whole });
        let bitmap = self.mark_bitmaps.get(self, px)?;
        let props = D2D1_BITMAP_BRUSH_PROPERTIES1 { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR };
        unsafe {
            let brush = self.p.ctx.CreateBitmapBrush(&bitmap, Some(&props), None)?;
            brush.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: whole.x, M32: whole.y });
            self.p.fill_with(shown, radius, &brush.into())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_check(&mut self, boxes: &Boxes, view: &mut View, pass: &Pass, node: &Node, i: usize, r: Rect, on: bool, lit: bool) {
        const EASE: u16 = 150;
        let id = id_of(node, i);
        let hovered = !on && if node.tag == 0 { lit } else { pass.over.contains(&i) };
        let hover = self.glide(view, id, 2, hovered, EASE, None);
        let t = self.glide(view, id, 3, on, if boxes.still { 0 } else { EASE }, None);
        let accent = boxes.token("brand-500", 0xff58_65f2);
        let edge = blend(boxes.token("checkbox-border-default", 0x3397_979f), boxes.token("interactive-text-hover", 0xffdb_dee1), hover);
        let r = self.snap(r);
        self.p.fill(r, 6.0, blend(boxes.token("checkbox-background-default", 0x1f00_0000), accent, t));
        self.p.border(r, [6.0; 4], [self.border_px(1.0); 4], blend(edge, accent, t), false);
        if t > 0.0 {
            const TICK: &str = "M18.7 7.3a1 1 0 0 1 0 1.4l-8 8a1 1 0 0 1-1.4 0l-4-4a1 1 0 1 1 1.4-1.4l3.3 3.29 7.3-7.3a1 1 0 0 1 1.4 0Z";
            let size = 16.0 * (0.25 + 0.75 * t);
            let at = Rect::new(r.x + (r.w - size) / 2.0, r.y + (r.h - size) / 2.0, size, size);
            if let Image::Svg(svg) = Image::paths([TICK]) {
                if let Some(shape) = self.p.shape(&svg) {
                    self.p.draw_shape(&shape, at, Colour([1.0, 1.0, 1.0, t]), &pass.transform);
                }
            }
        }
    }

    /// Evi's dropdown, but for its box, which is the style's
    #[allow(clippy::too_many_arguments)]
    fn draw_select(&mut self, boxes: &mut Boxes, view: &mut View, pass: &Pass, node: &Node, i: usize, (choices, selected): (&[(String, String)], Option<&String>), r: Rect, ink: Ink) {
        const CHEVRON: f32 = 18.0;
        let font = Font { lines: 1, along: 0.0, ..pass.laid.fonts[i].clone() };
        let label = choices.iter().find(|(key, _)| Some(key) == selected).map_or("", |(_, label)| label.as_str());
        if let Some(p) = boxes.texts.get(self, &spans_of(label), &font, (r.w - CHEVRON - 8.0).max(0.0)) {
            self.p.draw_paragraph(&p, r.x, r.y + (r.h - p.h) / 2.0, ink.colour, &[], false);
        }
        let open = boxes.drop.as_ref().is_some_and(|d| d.tag == node.tag);
        let turn = self.glide(view, id_of(node, i), 3, open, if boxes.still { 0 } else { 150 }, None);
        let at = Rect::new(r.right() - CHEVRON, r.y + (r.h - CHEVRON) / 2.0, CHEVRON, CHEVRON);
        let turned = Matrix3x2::rotation(180.0 * turn, at.x + CHEVRON / 2.0, at.y + CHEVRON / 2.0) * pass.transform;
        let muted = Ink { colour: boxes.token("text-muted", 0xff94_9ba4), ..ink };
        self.draw_svg(&Image::Named("chevronDown".into()), at, muted, &turned);
        self.p.set_transform(&pass.transform);
    }

    /// `t` goes from off to on
    pub(super) fn draw_switch(&self, boxes: &Boxes, r: Rect, t: f32) {
        let of = |off: &str, or: u32, on: &str, or_on: u32| blend(boxes.token(off, or), boxes.token(on, or_on), t);
        self.p.fill(r, 12.0, of("switch-background-default", 0x1f00_0000, "switch-background-selected-default", 0xff58_65f2));
        self.p.border(r, [12.0; 4], [self.border_px(1.0); 4], of("switch-border-default", 0x3397_979f, "switch-border-selected-default", 0x1f97_979f), false);
        self.p.circle(r.x + 12.0 + 24.0 * t, r.y + 12.0, 8.0, of("switch-thumb-background-default", 0xffff_ffff, "switch-thumb-background-selected-default", 0xffff_ffff));
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bar(&mut self, boxes: &Boxes, pass: &Pass, value: Option<f32>, node: &Node, i: usize, r: Rect, ink: Ink) {
        let radius = node.widget.style().map_or([0.0; 4], round);
        self.p.layer(r, Some((r, radius)), 1.0);
        let filled = match value {
            Some(part) => Rect::new(r.x, r.y, r.w * part, r.h),
            None => {
                const LONG: f32 = 0.4;
                const TURN: f32 = 1.2;
                let w = r.w * LONG;
                let born = pass.laid.since.get(&id_of(node, i)).map_or(0.0, |s| s.2);
                let x = if boxes.still { 0.0 } else { -1.0 + 3.5 * bezier(EASE_IN_OUT, ((pass.age - born) / TURN).fract()) };
                self.animating |= !boxes.still;
                Rect::new(r.x + w * x, r.y, w, r.h)
            }
        };
        self.p.fill_round(filled, radius, ink.colour);
        self.p.unlayer();
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_field(&mut self, boxes: &mut Boxes, pass: &Pass, node: &Node, i: usize, (value, placeholder, multiline, search): (&str, &str, bool, bool), whole: Rect, ink: Ink) -> Option<Input> {
        let id = field::id(pass.key, node.tag);
        let font = pass.laid.fonts[i].clone();
        let mut font = Font { lines: if multiline { 0 } else { 1 }, along: 0.0, ..font };
        // Discord's light theme sets every input and hint to 500, over a weight of the field's own. A field that
        // takes its weight from the box around it keeps that one
        let light = boxes.light();
        if light && node.widget.style().is_some_and(|s| s.font.weight.is_some()) {
            font.kind.weight = 500;
        }
        if !multiline {
            let set = node.widget.style().is_some_and(|s| s.height != Size::Auto);
            font.kind.line = field_line(&font.kind, self.p.tall(&font.kind), set.then_some(pass.laid.cells[i].rect.h));
        }
        let r = if search { Rect { w: (whole.w - CLEAR.0).max(0.0), ..whole } } else { whole };
        let room = if multiline { r.w } else { f32::INFINITY };
        let started = pass.live && self.pressed && pass.target == Some(id_of(node, i));
        if started && self.focus.as_deref() != Some(&id) {
            self.focus = Some(id.clone());
            self.text.insert(id.clone(), value.to_string());
            boxes.edit = Default::default();
        }
        let editing = self.focus.as_deref() == Some(id.as_str());
        let mut text = if editing { self.text.get(&id).cloned().unwrap_or_else(|| value.to_string()) } else { value.to_string() };
        let mut sent = None;
        if editing && boxes.edit.emptied(value) {
            text.clear();
            self.text.insert(id.clone(), String::new());
        }
        if editing && !ink.off {
            self.hand &= pass.target != Some(id_of(node, i));
            let before = text.clone();
            let clear = clear_at(whole);
            let on = |(x, y)| search && clear.inset(-3.0, -3.0).contains(x, y);
            if self.released && self.mouse.is_some_and(on) && on(self.press_at) {
                text.clear();
            } else if pass.live {
                let shown = boxes.texts.at(self, &spans_of(&text), &font, room);
                boxes.edit.limit = node.widget.style().map_or(0, |s| s.limit);
                sent = self.edit_field(&mut boxes.edit, &mut text, shown.as_ref(), r, multiline, started);
            }
            boxes.edit.note(matches!(sent, Some(Input::Submit(_))), text != before, value);
            if text != before {
                self.text.insert(id, text.clone());
                self.caret_t = 0.0;
                sent = sent.or(Some(Input::Input(text.clone())));
            }
        }
        let p = boxes.texts.at(self, &spans_of(&text), &font, room)?;
        let style = node.widget.style().filter(|_| multiline);
        let scrolled = if editing { boxes.edit.show_caret(&p, &text, r, style.map(|s| (s.padding.top, s.padding.bottom))) } else { (0.0, 0.0) };
        // The lines of a taller field go up to its border, as what scrolls in Chromium does
        let (shown, corner) = style.map_or((r.inset(-1.0, 0.0), [0.0; 4]), |s| {
            let border = s.border.as_ref().map_or(0.0, |b| self.border_px(b.width.top));
            let e = &s.padding;
            (self.snap(Rect::new(r.x - e.left, r.y - e.top, r.w + e.left + e.right, r.h + e.top + e.bottom)), round(s).map(|v| (v - border).max(0.0)))
        });
        self.p.layer(shown, Some((shown, corner)), 1.0);
        let at = (r.x - scrolled.0, r.y + if multiline { -scrolled.1 } else { (r.h - font.kind.line) / 2.0 });
        if text.is_empty() {
            let muted = boxes.token("text-muted", 0xff94_9ba4);
            let mut font = font.clone();
            if light {
                font.kind.weight = 500;
            }
            if let Some(hint) = boxes.texts.at(self, &spans_of(placeholder), &font, room) {
                self.p.draw_paragraph(&hint, at.0, at.1, muted, &[], false);
            }
        }
        if editing {
            for part in boxes.edit.selected(&p, &text) {
                self.p.fill(moved(part, at), 0.0, Colour([0.2, 0.565, 1.0, 0.5]));
            }
        }
        self.p.draw_paragraph(&p, at.0, at.1, ink.colour, &[], false);
        if editing && pass.live && (self.caret_t % 1.0) < 0.5 {
            let caret = self.snap(moved(boxes.edit.caret_at(&p, &text), at));
            self.p.fill(Rect::new(caret.x, caret.y, 1.0, caret.h), 0.0, ink.colour);
        }
        self.p.unlayer();
        if search && !text.is_empty() && (editing || pass.target == Some(id_of(node, i))) {
            self.draw_clear(clear_at(whole), pass);
        }
        sent
    }

    /// Chromium's own x at the end of a search field
    fn draw_clear(&mut self, r: Rect, pass: &Pass) {
        const X: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M1 1 9 9M9 1 1 9" stroke="black" stroke-width="3.1"/></svg>"#;
        let Some(shape) = self.p.shape(X) else { return };
        let (top, bottom) = (Colour::hex("#4075bd"), Colour::hex("#24416d"));
        for n in 0..10 {
            self.p.clip(Rect::new(r.x, r.y + n as f32, r.w, 1.0));
            self.p.draw_shape(&shape, r, blend(top, bottom, n as f32 / 9.0), &pass.transform);
            self.p.unclip();
        }
    }
}

/// Chromium drops a field's line height for its letters' own where the field is taller than that (`height`, if it
/// has one of its own), and one that's no larger than the letters' size
fn field_line(t: &Type, tall: f32, height: Option<f32>) -> f32 {
    if t.line > t.size && height.is_none_or(|h| h <= t.line) { t.line } else { tall }
}

/// How much of a search field its x takes, and how large that is
const CLEAR: (f32, f32) = (18.0, 10.0);

fn clear_at(field: Rect) -> Rect {
    Rect::new(field.right() - 13.5, field.y + field.h / 2.0 - 4.5, CLEAR.1, CLEAR.1)
}

fn spans_of(text: &str) -> [Span<'_>; 1] {
    [Span { text, ..Span::default() }]
}

/// The colour an older text widget brings along
fn own_colour(widget: &Widget, boxes: &Boxes) -> Option<Colour> {
    match widget {
        Widget::Text { rgb: Some(rgb), .. } => Some(boxes.paint(&Paint::Argb(0xff00_0000 | rgb))),
        Widget::Text { style: TextStyle::Muted | TextStyle::Label, .. } => Some(boxes.token("text-subtle", 0xffb5_bac1)),
        _ => None,
    }
}

fn round(style: &Style) -> Round {
    let c = &style.radius;
    [c.top_left, c.top_right, c.bottom_right, c.bottom_left]
}

/// The one field without a border of its own right inside this box, whose focus the box shows
fn bare_field_in(node: &Node) -> Option<u32> {
    node.children.iter().find(|c| matches!(c.widget.plain(), Widget::Input { .. }) && c.widget.style().is_some_and(|s| s.border.is_none())).map(|c| c.tag)
}

/// The cell of the box with the options
fn options_in(node: &Node, i: &mut usize) -> Option<usize> {
    let here = *i;
    *i += 1;
    if node.widget.style().is_some_and(|s| s.options) {
        return Some(here);
    }
    inside(node).iter().find_map(|child| options_in(child, i))
}

fn note_places(node: &Node, i: &mut usize, cells: &[Cell], before: &HashMap<u32, (Rect, f64, f32)>, (now, age): (f64, f32), out: &mut HashMap<u32, (Rect, f64, f32)>) {
    let r = cells[*i].rect;
    let id = id_of(node, *i);
    let place = before.get(&id).map_or((r, now, age), |&(was, since, born)| if was == r { (r, since, born) } else { (r, now, born) });
    out.insert(id, place);
    *i += 1;
    for child in inside(node) {
        note_places(child, i, cells, before, (now, age), out);
    }
}

/// What's at a point, from the innermost box to the root
fn under(node: &Node, i: usize, offset: (f32, f32), (x, y): (f32, f32), laid: &Laid, motions: &Motions, out: &mut Vec<usize>) -> bool {
    let cell = &laid.cells[i];
    let r = moved(cell.rect, offset);
    let style = node.widget.style();
    if style.is_some_and(|s| s.opacity == Some(0.0)) {
        return false;
    }
    let scroll = style.map_or(Scroll::No, |s| s.scroll);
    if r.contains(x, y) || !style.is_some_and(|s| s.clip || s.scroll != Scroll::No) {
        let at = motions.scrolls.get(&id_of(node, i)).map_or(0.0, |s| s.0);
        let inside = match scroll {
            Scroll::Down => (offset.0, offset.1 - at),
            Scroll::Across => (offset.0 - at, offset.1),
            _ => offset,
        };
        for (child, k) in in_order(node, i, &laid.cells).into_iter().rev() {
            if under(child, k, inside, (x, y), laid, motions, out) {
                out.push(i);
                return true;
            }
        }
    }
    if r.contains(x, y) {
        out.push(i);
        return true;
    }
    false
}

/// The nodes of cells that lie in each other, innermost first
fn chain<'n>(root: &'n Node, over: &[usize], cells: &[Cell]) -> Vec<(&'n Node, usize)> {
    let mut out = Vec::with_capacity(over.len());
    let mut node = root;
    for (n, &i) in over.iter().rev().enumerate() {
        if n > 0 {
            let parent = over[over.len() - n];
            let Some((child, _)) = in_order(node, parent, cells).into_iter().find(|(_, k)| *k == i) else { break };
            node = child;
        }
        out.push((node, i));
    }
    out.reverse();
    out
}

/// The boxes around a cell, from the root on
fn root_path(cells: &[Cell], mut i: usize) -> Vec<usize> {
    let mut out = Vec::new();
    while i != 0 {
        i = cells[i].parent;
        out.push(i);
    }
    out.reverse();
    out
}

/// How far a cell is from where it was laid out: the window's place less what's scrolled around it
fn offset_of(path: Vec<usize>, pass: &Pass, view: &View) -> (f32, f32) {
    let mut at = pass.at;
    let mut node: &Node = &pass.laid.root;
    for (n, &i) in path.iter().enumerate() {
        if n > 0 {
            let Some((child, _)) = in_order(node, path[n - 1], &pass.laid.cells).into_iter().find(|(_, k)| *k == i) else { return at };
            node = child;
        }
        let by = view.motions.scrolls.get(&id_of(node, i)).map_or(0.0, |s| s.0);
        match node.widget.style().map_or(Scroll::No, |s| s.scroll) {
            Scroll::Down => at.1 -= by,
            Scroll::Across => at.0 -= by,
            _ => {}
        }
    }
    at
}

/// The first that has something and isn't in a disabled box
fn find<'n>(node: &'n Node, i: usize, cells: &[Cell], has: &impl Fn(&Node) -> bool) -> Option<(&'n Node, usize)> {
    if node.widget.style().is_some_and(|s| s.disabled) {
        return None;
    }
    if has(node) {
        return Some((node, i));
    }
    in_order(node, i, cells).into_iter().find_map(|(child, k)| find(child, k, cells, has))
}

/// What Tab stops at
fn stops_in<'n>(node: &'n Node, i: usize, cells: &[Cell], out: &mut Vec<(&'n Node, usize)>) {
    if node.widget.style().is_some_and(|s| s.disabled || s.opacity == Some(0.0)) {
        return;
    }
    if takes_clicks(node) && node.tag != 0 {
        out.push((node, i));
    }
    for (child, k) in in_order(node, i, cells) {
        stops_in(child, k, cells, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_with_a_style_is_refused_and_one_without_is_not() {
        let card = || Node::new(0, Widget::Card { gap: 8 });
        let styled = || Node::new(0, Widget::Styled { style: Box::default(), widget: Box::new(Widget::Card { gap: 8 }) });
        let text = || Node::text(0, "Song");
        for refused in [styled(), styled().child(text())] {
            assert!(!supported(&refused), "as the root");
            assert!(!supported(&Node::column(1).child(refused.clone())), "in a box");
            assert!(!supported(&card().child(refused.clone())), "in a card");
            assert!(!supported(&Node::column(1).child(card().child(refused))), "in a card in a box");
        }

        assert!(supported(&card().child(text())));
        assert!(supported(&Node::column(1).child(card())));
        assert!(supported(&Node::column(1).child(card().child(text()).child(card().child(text())))));
        // `dialogs.rs` draws what's in a card, and has no `Bar`
        let bar = Node::new(0, Widget::Bar(None));
        assert!(!supported(&Node::column(1).child(card().child(text()).child(bar))));
    }

    /// 16px letters are 21 high. Where they start in Chromium 159, by the field's height and line height
    #[test]
    fn a_fields_letters_stand_where_chromium_has_them() {
        let top = |line: f32, height: f32| {
            let line = field_line(&Type { line, ..Font::root().kind }, 21.0, Some(height));
            ((height - line) / 2.0 + crate::paint::rich::over_letters(line, 21.0) + 0.5).floor() as i32
        };
        assert_eq!([14, 15, 16, 17, 18, 19, 20, 21, 22].map(|h| top(20.0, h as f32)), [-4, -3, -3, -2, -2, -1, -1, 0, 1], "a line height kept where the field is no taller");
        assert_eq!([14, 15, 19, 20, 21, 22].map(|h| top(16.0, h as f32)), [-3, -3, -1, 0, 0, 1], "one as small as the letters never is");
        assert_eq!([24, 25, 26].map(|h| top(24.0, h as f32)), [1, 2, 3], "nor a larger one in a taller field");
        let line = |line: f32| field_line(&Type { line, ..Font::root().kind }, 21.0, None);
        assert_eq!([16.0, 20.0, 24.0].map(line), [21.0, 20.0, 24.0], "one without a height is as high as its line");
    }
}
