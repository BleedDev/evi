//! Boxes that size, stack and look the way CSS says, for windows of a plugin's own design.
//!
//! `Widget::Styled` puts a `Style` around any widget. A `Stack` in it is a flexbox: `Node::row` and
//! `Node::column` start one, and the methods here fill in its style. What's in CSS px there is in
//! CSS px here; `box-sizing` is always `border-box`.
//!
//! ```
//! use evi_plugin::extensions::{ui::*, Resource};
//!
//! fn strong() -> Paint { Paint::token("text-strong", 0xfff2f3f5) }
//! fn hover() -> Paint { Paint::token("interactive-background-hover", 0x1f97979f) }
//!
//! let x = "M17.3 18.7a1 1 0 0 0 1.4-1.4L13.42 12l5.3-5.3a1 1 0 0 0-1.42-1.4L12 10.58l-5.3-5.3a1 1 0 0 0-1.4 1.42L10.58 12l-5.3 5.3a1 1 0 1 0 1.42 1.4L12 13.42l5.3 5.3Z";
//! let close = Node::icon(2, Image::paths([x])).size(32.0, 32.0).pad(7.0).radius(8.0)
//!     .press().hover(Change::fill(hover()).colour(strong())).tip("Close");
//! let row = Node::row(0).gap(12.0).align(Align::Center).height(64.0).pad((0.0, 16.0))
//!     .child(Node::check(10, "", true))
//!     .child(Node::column(0).grow().gap(2.0)
//!         .child(Node::text(0, "A long message").font(16.0, 400, 20.0).colour(strong()).lines(1))
//!         .child(Node::text(0, "Dec 25, 2026").font(12.0, 400, 18.0)));
//! let window = Node::column(1).size(640.0, 760.0).radius(16.0).shadow(Shadow::High)
//!     .background(Paint::token("background-surface-high", 0xff242429))
//!     .child(Node::row(0).justify(Justify::End).pad(20.0).child(close))
//!     .child(Node::column(3).grow().scroll().child(row));
//! let view = Resource::View { at: Mount::Dialog { id: "list".into() }, root: window };
//! assert!(view.validate().is_ok());
//! ```
//!
//! No name here may be one of the crate's or of `extensions`: a plugin that imports all three couldn't use it.
//! ```
//! use evi_plugin::{*, extensions::{*, ui::*}};
//! type Looks = (Paint, Size, Edges, Corners, Justify, TextAlign, Scroll, Pin, Border, Shadow, Motion, Key, Side, Beside, Font, Change, Style, Run, Day);
//! ```
use super::ui::{Align, Image, Node, Widget};
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Paint {
    /// `0xaarrggbb`
    Argb(u32),
    /// `var(--name, or)`: the theme's colour, or `or` where Phoenix has no token of that name
    Token { name: String, or: Box<Paint> },
    /// This part (0 to 1) of a colour's own opacity: `color-mix(in oklab, colour part, transparent)`
    Faded { colour: Box<Paint>, part: f32 },
    /// `color-mix(in srgb, colour part, with)`
    Mix { colour: Box<Paint>, part: f32, with: Box<Paint> },
    /// `light-dark(light, dark)`: another colour in a light theme
    LightDark { light: Box<Paint>, dark: Box<Paint> },
}

impl Paint {
    /// By its name in Discord's stylesheet (`"text-strong"`), or one of the crate's `Token`s
    pub fn token(name: impl Into<String>, or: impl Into<Paint>) -> Self { Self::Token { name: name.into(), or: Box::new(or.into()) } }
    pub fn light_dark(light: impl Into<Paint>, dark: impl Into<Paint>) -> Self { Self::LightDark { light: Box::new(light.into()), dark: Box::new(dark.into()) } }
    pub fn faded(self, part: f32) -> Self { Self::Faded { colour: Box::new(self), part } }
    pub fn mixed(self, part: f32, with: impl Into<Paint>) -> Self { Self::Mix { colour: Box::new(self), part, with: Box::new(with.into()) } }

    fn valid(&self, depth: u8) -> bool {
        let below = |c: &Paint| depth < 6 && c.valid(depth + 1);
        match self {
            Self::Argb(_) => true,
            Self::Token { name, or } => name.len() <= 64 && crate::Token::valid(name) && below(or),
            Self::Faded { colour, part } => (0.0..=1.0).contains(part) && below(colour),
            Self::Mix { colour, part, with } => (0.0..=1.0).contains(part) && below(colour) && below(with),
            Self::LightDark { light, dark } => below(light) && below(dark),
        }
    }
}

impl From<crate::Token> for String {
    fn from(token: crate::Token) -> Self { token.name().into() }
}

impl From<u32> for Paint {
    fn from(argb: u32) -> Self { Self::Argb(argb) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Size {
    /// As large as what's in it
    #[default]
    Auto,
    Px(f32),
    /// Of the inside of the box it's in: 0.7 is `70%`
    Part(f32),
}

impl From<f32> for Size {
    fn from(px: f32) -> Self { Self::Px(px) }
}

/// Four sides, written as CSS writes them: `8.0`, `(vertical, horizontal)`, `(top, horizontal, bottom)`
/// or `(top, right, bottom, left)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Edges { pub top: f32, pub right: f32, pub bottom: f32, pub left: f32 }

impl From<f32> for Edges {
    fn from(all: f32) -> Self { Self { top: all, right: all, bottom: all, left: all } }
}
impl From<(f32, f32)> for Edges {
    fn from((v, h): (f32, f32)) -> Self { Self { top: v, right: h, bottom: v, left: h } }
}
impl From<(f32, f32, f32)> for Edges {
    fn from((top, h, bottom): (f32, f32, f32)) -> Self { Self { top, right: h, bottom, left: h } }
}
impl From<(f32, f32, f32, f32)> for Edges {
    fn from((top, right, bottom, left): (f32, f32, f32, f32)) -> Self { Self { top, right, bottom, left } }
}

/// `border-radius`: `8.0`, or `(top left, top right, bottom right, bottom left)` as CSS has them. More than
/// half the height makes a side round.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Corners { pub top_left: f32, pub top_right: f32, pub bottom_right: f32, pub bottom_left: f32 }

impl From<f32> for Corners {
    fn from(all: f32) -> Self { Self { top_left: all, top_right: all, bottom_right: all, bottom_left: all } }
}
impl From<(f32, f32, f32, f32)> for Corners {
    fn from((top_left, top_right, bottom_right, bottom_left): (f32, f32, f32, f32)) -> Self { Self { top_left, top_right, bottom_right, bottom_left } }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Justify { #[default] Start, Center, End, Between }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TextAlign { #[default] Start, Center, End }

/// How a box scrolls what doesn't fit. Its position stays while its tag does, whatever you update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Scroll { #[default] No, Down, Across }

/// `position: absolute`: laid over its parent, out of the row or column. Two opposite sides stretch it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pin { pub top: Option<f32>, pub right: Option<f32>, pub bottom: Option<f32>, pub left: Option<f32> }

/// `(top, right, bottom, left)`, None for `auto`
impl From<(Option<f32>, Option<f32>, Option<f32>, Option<f32>)> for Pin {
    fn from((top, right, bottom, left): (Option<f32>, Option<f32>, Option<f32>, Option<f32>)) -> Self { Self { top, right, bottom, left } }
}

impl Pin {
    pub fn all(inset: f32) -> Self { Self { top: Some(inset), right: Some(inset), bottom: Some(inset), left: Some(inset) } }
    pub fn top_right(top: f32, right: f32) -> Self { Self { top: Some(top), right: Some(right), ..Self::default() } }
    pub fn bottom_right(bottom: f32, right: f32) -> Self { Self { bottom: Some(bottom), right: Some(right), ..Self::default() } }
    /// Along the bottom edge, as wide as the box
    pub fn bottom(bottom: f32) -> Self { Self { bottom: Some(bottom), left: Some(0.0), right: Some(0.0), top: None } }
}

/// A border takes room inside the box, as in CSS.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Border {
    pub colour: Paint,
    pub width: Edges,
    #[serde(default, skip_serializing_if = "is_default")]
    pub dashed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Shadow {
    /// `--shadow-low`
    Low,
    /// `--shadow-high`, under windows and popouts
    High,
    /// `0 0 0 width colour`: a ring around the box, taking no room
    Ring { width: f32, colour: Paint },
}

/// The first one starts when a tag first shows up, the others run while the node is there. Nothing
/// moves when Windows is set to show no animations.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Motion {
    /// Fades in over 200 ms from 4px below its place, `after_ms` later: give each row a little more
    Rise { after_ms: u16 },
    /// Grows and fades in over 150 ms, as a tick does
    Pop,
    /// Fades between full and `low` (0 to 1) and back, `ms` each way: a skeleton
    Pulse { low: f32, ms: u16 },
    /// Once around in `ms`: a spinner
    Spin { ms: u16 },
    /// In a `Mount::Card`: its width goes from full to nothing with the time the card has left, and stands
    /// still when that does
    RunOut,
}

/// A key that presses a node (`Node::key`). There are no letters: a plugin can't listen to typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Key { Left, Right, Up, Down, Home, End, PageUp, PageDown }

/// Where a box of `Node::beside` opens
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Side {
    /// Centred over it with a tooltip's arrow, under it without room there
    Above,
    /// To its right, or its left. Without a background of its own it has the tooltip's look too
    Right,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Beside { pub side: Side, pub node: Node }

fn is_default<T: Default + PartialEq>(value: &T) -> bool { *value == T::default() }

/// An older Evi refuses a property it doesn't know (`Evi::probe`), and on the wire only what's set is sent.
macro_rules! sparse {
    ($(#[$meta:meta])* $name:ident { $($(#[$field_meta:meta])* $field:ident: $kind:ty,)* }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        #[non_exhaustive]
        pub struct $name { $($(#[$field_meta])* #[serde(skip_serializing_if = "is_default")] pub $field: $kind,)* }
    };
}

sparse! {
    /// What of the text a box sets for itself and, but for `lines`, for all that's in it. The rest comes
    /// from the box around it; a window starts at 16px, weight 400, 20px lines, `text-default`.
    Font {
        size: Option<f32>,
        weight: Option<u16>,
        /// Line height in px
        line: Option<f32>,
        /// Also what an icon without a colour of its own is drawn in
        colour: Option<Paint>,
        align: Option<TextAlign>,
        italic: bool,
        mono: bool,
        /// Digits of one width (`font-variant-numeric: tabular-nums`)
        tabular: bool,
        underline: bool,
        /// Lines of about one length: `text-wrap: balance`, for up to six lines
        balance: bool,
        /// No single short word left on the last line: `text-wrap: pretty`
        pretty: bool,
        /// `letter-spacing` in px
        spacing: Option<f32>,
        /// At most this many lines, the last ending in an ellipsis; 0 is as many as it takes
        lines: u16,
    }
}

sparse! {
    /// How a box looks while it's pointed at or held down: only what changes, at once unless the box has
    /// `ease`.
    Change {
        background: Option<Paint>,
        border: Option<Paint>,
        colour: Option<Paint>,
        underline: bool,
        opacity: Option<f32>,
        scale: Option<f32>,
    }
}

impl Change {
    pub fn new() -> Self { Self::default() }
    pub fn fill(background: impl Into<Paint>) -> Self { Self::new().background(background) }
    /// Of the text and icons in it
    pub fn text(colour: impl Into<Paint>) -> Self { Self::new().colour(colour) }
    /// `scale: .97`, for buttons held down
    pub fn scaled(scale: f32) -> Self { Self::new().scale(scale) }
    pub fn background(mut self, background: impl Into<Paint>) -> Self { self.background = Some(background.into()); self }
    pub fn scale(mut self, scale: f32) -> Self { self.scale = Some(scale); self }
    pub fn colour(mut self, colour: impl Into<Paint>) -> Self { self.colour = Some(colour.into()); self }
    pub fn border(mut self, colour: impl Into<Paint>) -> Self { self.border = Some(colour.into()); self }
    pub fn underline(mut self) -> Self { self.underline = true; self }
    pub fn opacity(mut self, opacity: f32) -> Self { self.opacity = Some(opacity); self }
}

sparse! {
    /// CSS for one node. Set it with the methods on `Node`.
    Style {
        width: Size,
        height: Size,
        min_width: Size,
        min_height: Size,
        max_width: Size,
        max_height: Size,
        /// `flex-grow`. Without a width (a height, in a column) of its own it starts from nothing, so
        /// growing boxes come out equal
        grow: f32,
        /// `flex: none`: doesn't give way when there's too little room
        rigid: bool,
        margin: Edges,
        padding: Edges,
        align_self: Option<Align>,
        pin: Option<Pin>,
        /// Between children, along the row or column. This and the next six are for rows and columns only;
        /// they stand in for what `Widget::Stack` says itself.
        gap: Option<f32>,
        align: Option<Align>,
        justify: Justify,
        /// Onto the next line when there's no more room
        wrap: bool,
        /// Between the lines of a `wrap`; the gap otherwise
        line_gap: Option<f32>,
        /// As many equal columns as fit at this width: `repeat(auto-fill, minmax(…px, 1fr))`. A child
        /// whose `min_width` is more takes several.
        columns: Option<f32>,
        scroll: Scroll,
        /// `overflow: hidden`, to the rounded corners
        clip: bool,
        background: Option<Paint>,
        border: Option<Border>,
        radius: Corners,
        shadow: Option<Shadow>,
        opacity: Option<f32>,
        /// `object-fit: cover`: a picture fills its box instead of fitting in it
        cover: bool,
        font: Font,
        /// A click anywhere in it is `Input::Press`, but for clicks on something else pressable in it
        press: bool,
        hover: Option<Change>,
        down: Option<Change>,
        tip: Option<String>,
        /// Presses it from anywhere in the window
        key: Option<Key>,
        /// The text field that has the focus when its dialog opens
        focused: bool,
        /// Shows while this is pointed at
        beside: Option<Box<Beside>>,
        /// Whose this is, by their id
        person: Option<u64>,
        /// Half as opaque, and takes no clicks or typing
        disabled: bool,
        /// How many ms its looks take to change: `transition: 150ms ease-out`
        ease: u16,
        /// Another time for the way back, `ease-in`; the same one otherwise
        ease_back: Option<u16>,
        motion: Option<Motion>,
        /// `Input::Size` says how much room is inside it when the window opens and each time that changes
        tell_size: bool,
        /// What the text field above it finds: see `Node::options`
        options: bool,
        /// How many characters a text field takes, as JavaScript counts them (`maxlength`); 0 is no limit
        limit: u16,
        /// The ring around it while it has the focus, otherwise in Discord's `border-focus`
        ring: Option<Paint>,
        /// What it opens is open: see `Node::selected`
        selected: bool,
        badge: Option<Badge>,
    }
}

/// On the corner of an icon in the toolbar or the message box, in Discord's red
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Badge {
    Dot,
    /// Nothing for 0, "99+" from 100 on
    Count(u32),
}

const MAX_PX: f32 = 8192.0;
const MAX_TIP: usize = 512;

impl Edges {
    fn valid(&self, lowest: f32) -> bool { [self.top, self.right, self.bottom, self.left].iter().all(|v| (lowest..=MAX_PX).contains(v)) }
}

impl Change {
    fn valid(&self) -> bool {
        [&self.background, &self.border, &self.colour].into_iter().flatten().all(|c| c.valid(0))
            && self.opacity.is_none_or(|o| (0.0..=1.0).contains(&o))
            && self.scale.is_none_or(|s| (0.5..=1.5).contains(&s))
    }
}

impl Style {
    /// Sets something only a row or column has
    pub(super) fn arranges(&self) -> bool {
        self.gap.is_some() || self.align.is_some() || self.justify != Justify::Start || self.wrap || self.line_gap.is_some() || self.columns.is_some() || self.scroll != Scroll::No || self.options
    }

    pub(super) fn valid(&self) -> bool {
        let size = |s: &Size| match s {
            Size::Auto => true,
            Size::Px(v) => (0.0..=MAX_PX).contains(v),
            Size::Part(v) => (0.0..=1.0).contains(v),
        };
        let px = |v: Option<f32>| v.is_none_or(|v| (0.0..=MAX_PX).contains(&v));
        let font = &self.font;
        [&self.width, &self.height, &self.min_width, &self.min_height, &self.max_width, &self.max_height].into_iter().all(size)
            && (0.0..=1000.0).contains(&self.grow)
            && self.margin.valid(-MAX_PX)
            && self.padding.valid(0.0)
            && self.pin.is_none_or(|p| [p.top, p.right, p.bottom, p.left].into_iter().flatten().all(|v| v.abs() <= MAX_PX))
            && px(self.gap)
            && px(self.line_gap)
            && self.columns.is_none_or(|v| (1.0..=MAX_PX).contains(&v))
            && self.background.as_ref().is_none_or(|c| c.valid(0))
            && self.border.as_ref().is_none_or(|b| b.colour.valid(0) && b.width.valid(0.0))
            && [self.radius.top_left, self.radius.top_right, self.radius.bottom_right, self.radius.bottom_left].iter().all(|r| (0.0..=MAX_PX).contains(r))
            && self.opacity.is_none_or(|o| (0.0..=1.0).contains(&o))
            && match &self.shadow {
                Some(Shadow::Ring { width, colour }) => (0.0..=32.0).contains(width) && colour.valid(0),
                _ => true,
            }
            && font.size.is_none_or(|s| (6.0..=96.0).contains(&s))
            && font.weight.is_none_or(|w| (100..=900).contains(&w))
            && font.line.is_none_or(|l| (1.0..=256.0).contains(&l))
            && font.colour.as_ref().is_none_or(|c| c.valid(0))
            && font.spacing.is_none_or(|s| s.abs() <= 16.0)
            && self.ring.as_ref().is_none_or(|c| c.valid(0))
            && [&self.hover, &self.down].into_iter().flatten().all(Change::valid)
            && self.tip.as_ref().is_none_or(|t| t.len() <= MAX_TIP && !t.trim().is_empty())
            && self.person != Some(0)
            && match self.motion {
                Some(Motion::Pulse { low, ms }) => (0.0..=1.0).contains(&low) && ms >= 200,
                Some(Motion::Spin { ms }) => ms >= 200,
                _ => true,
            }
    }
}

/// A stretch of a paragraph (`Node::runs`) with what's different about it
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[non_exhaustive]
pub struct Run {
    pub text: String,
    #[serde(skip_serializing_if = "is_default")]
    pub weight: Option<u16>,
    #[serde(skip_serializing_if = "is_default")]
    pub colour: Option<Paint>,
    #[serde(skip_serializing_if = "is_default")]
    pub italic: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub mono: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub underline: bool,
    /// The line height stays the paragraph's
    #[serde(skip_serializing_if = "is_default")]
    pub size: Option<f32>,
}

impl Run {
    pub fn new(text: impl Into<String>) -> Self { Self { text: text.into(), ..Self::default() } }
    pub fn weight(mut self, weight: u16) -> Self { self.weight = Some(weight); self }
    pub fn colour(mut self, colour: impl Into<Paint>) -> Self { self.colour = Some(colour.into()); self }
    pub fn italic(mut self) -> Self { self.italic = true; self }
    pub fn mono(mut self) -> Self { self.mono = true; self }
    pub fn underline(mut self) -> Self { self.underline = true; self }
    pub fn size(mut self, size: f32) -> Self { self.size = Some(size); self }

    pub(super) fn all_valid(runs: &[Self]) -> bool {
        (1..=64).contains(&runs.len())
            && runs.iter().all(|r| {
                r.weight.is_none_or(|w| (100..=900).contains(&w)) && r.size.is_none_or(|s| (6.0..=96.0).contains(&s)) && r.colour.as_ref().is_none_or(|c| c.valid(0))
            })
    }
}

/// A day of the calendar. `Display` is `2026-12-25`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Day { pub year: i32, pub month: u8, pub day: u8 }

impl Day {
    /// None when there's no such day, or for a year outside 1970 to 9999
    pub fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        ((1970..=9999).contains(&year) && (1..=12).contains(&month) && day >= 1 && day <= Self::days_in(year, month)).then_some(Self { year, month, day })
    }
    pub fn days_in(year: i32, month: u8) -> u8 {
        match month {
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }
    pub(super) fn valid(&self) -> bool { Self::new(self.year, self.month, self.day).is_some() }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day) }
}

impl Image {
    /// An icon from the `d` of its paths, drawn for a 24 by 24 box and filled in the text's colour
    pub fn paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Self {
        let paths: String = paths.into_iter().map(|d| format!(r#"<path d="{d}"/>"#)).collect();
        Self::Svg(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd">{paths}</svg>"#))
    }
}

/// These make a plain widget a `Widget::Styled` when they first set something.
impl Node {
    /// What this one holds: its children, and the card it shows beside it
    pub fn parts(&self) -> impl Iterator<Item = &Node> {
        self.children.iter().chain(self.widget.style().and_then(|s| s.beside.as_deref()).map(|b| &b.node))
    }

    fn stack(tag: u32, horizontal: bool) -> Self {
        Self::new(tag, Widget::Stack { horizontal, gap: 0, align: Align::Stretch, wrap: false }).with(|_| ())
    }
    /// Left to right. Tag 0 is for nodes that never hear anything, any number of them.
    pub fn row(tag: u32) -> Self { Self::stack(tag, true) }
    /// Top to bottom
    pub fn column(tag: u32) -> Self { Self::stack(tag, false) }
    /// A paragraph with parts in another weight or colour
    pub fn runs(tag: u32, runs: impl IntoIterator<Item = Run>) -> Self { Self::new(tag, Widget::Runs(runs.into_iter().collect())).with(|_| ()) }
    /// In the colour of the text around it, 24px unless it gets a size
    pub fn icon(tag: u32, image: Image) -> Self { Self::new(tag, Widget::Icon(image)).with(|_| ()) }
    /// Its own size in px, which its box may limit; it keeps its shape
    pub fn picture(tag: u32, image: Image, width: u32, height: u32) -> Self { Self::new(tag, Widget::Image { image, width, height }).with(|_| ()) }
    /// A 20px box, with the label 8px beside it if there is one. A click is `Input::Toggled`. With tag 0 it
    /// only shows its state and leaves clicks to the box it's in, which lights it up when pointed at.
    pub fn check(tag: u32, label: impl Into<String>, checked: bool) -> Self { Self::new(tag, Widget::Checkbox { label: label.into(), checked }).with(|_| ()) }
    /// A 48 by 24 switch, without a label. Tag 0 does as for `check`.
    pub fn switch(tag: u32, on: bool) -> Self { Self::new(tag, Widget::Toggle { label: String::new(), on }).with(|_| ()) }
    /// A text field as Discord draws them, 40px high. What's typed comes as `Input::Input`, Enter as `Input::Submit`.
    pub fn field(tag: u32, value: impl Into<String>, placeholder: impl Into<String>) -> Self {
        Self::bare_field(tag, value, placeholder).field_look()
    }
    fn field_look(self) -> Self {
        let grey = |argb| Paint::Argb(argb);
        self.height(40.0).pad((0.0, 12.0)).radius(8.0).font(16.0, 400, 20.0)
            .colour(Paint::token("text-strong", 0xfff2f3f5))
            .background(Paint::token("input-background-default", grey(0x1f000000)))
            .border(Paint::token("border-normal", grey(0x3397979f)))
    }
    /// A field with a small x to empty it while it's in use
    pub fn search(tag: u32, value: impl Into<String>, placeholder: impl Into<String>) -> Self {
        Self::new(tag, Widget::Input { value: value.into(), placeholder: placeholder.into(), search: true, multiline: false }).field_look()
    }
    /// Only the text and the caret, for a box of your own around it. The focus ring goes around that box.
    /// In a light theme its text is 500, as Discord has every field there, unless its weight comes from the
    /// box around it.
    pub fn bare_field(tag: u32, value: impl Into<String>, placeholder: impl Into<String>) -> Self {
        Self::new(tag, Widget::Input { value: value.into(), placeholder: placeholder.into(), search: false, multiline: false }).with(|_| ())
    }
    /// A dropdown, 40px high; its width is the box's. A choice is `Input::Selected`.
    pub fn select(tag: u32, choices: impl IntoIterator<Item = (String, String)>, selected: impl Into<String>) -> Self {
        let choices = choices.into_iter().collect();
        Self::new(tag, Widget::Picker { style: super::ui::Picker::Select, choices, selected: Some(selected.into()) }).field_look()
    }
    /// One of Evi's own buttons, 34px high
    pub fn button(tag: u32, label: impl Into<String>, style: super::ui::ButtonStyle) -> Self {
        Self::new(tag, Widget::Button { label: label.into(), icon: None, style, active: false, disabled: false, active_rgb: None })
    }
    /// A bar filled to `value` (0 to 1), or one that runs without an end for `None`. Its height, radius
    /// and background are the box's, the fill is the text's colour.
    pub fn bar(tag: u32, value: Option<f32>) -> Self { Self::new(tag, Widget::Bar(value)).with(|_| ()) }
    /// `text` in a box that opens a calendar under it. The day picked comes as `Input::Day`.
    pub fn date(tag: u32, text: impl Into<String>, day: Option<Day>, first: Option<Day>, last: Option<Day>) -> Self {
        Self::new(tag, Widget::Date { text: text.into(), day, first, last }).with(|_| ())
    }

    /// Changes the style directly
    pub fn with(mut self, change: impl FnOnce(&mut Style)) -> Self {
        if !matches!(self.widget, Widget::Styled { .. }) {
            let widget = Box::new(std::mem::replace(&mut self.widget, Widget::Divider));
            self.widget = Widget::Styled { style: Box::default(), widget };
        }
        if let Widget::Styled { style, .. } = &mut self.widget {
            change(style);
        }
        self
    }

    pub fn child(mut self, child: Node) -> Self { self.children.push(child); self }
    pub fn children(mut self, children: impl IntoIterator<Item = Node>) -> Self { self.children.extend(children); self }

    /// These are for rows and columns: on anything else `validate` refuses them
    pub fn gap(self, gap: f32) -> Self { self.with(|s| s.gap = Some(gap)) }
    pub fn align(self, align: Align) -> Self { self.with(|s| s.align = Some(align)) }
    /// Onto the next line when there's no more room, `line_gap` below
    pub fn wrap(self, line_gap: f32) -> Self { self.with(|s| (s.wrap, s.line_gap) = (true, Some(line_gap))) }
    pub fn justify(self, justify: Justify) -> Self { self.with(|s| s.justify = justify) }
    /// Both ways: `place-items: center`
    pub fn center(self) -> Self { self.align(Align::Center).justify(Justify::Center) }
    pub fn columns(self, at_least: f32) -> Self { self.with(|s| s.columns = Some(at_least)) }

    pub fn width(self, width: impl Into<Size>) -> Self { self.with(|s| s.width = width.into()) }
    pub fn height(self, height: impl Into<Size>) -> Self { self.with(|s| s.height = height.into()) }
    pub fn size(self, width: f32, height: f32) -> Self { self.width(width).height(height).rigid() }
    pub fn min_width(self, width: impl Into<Size>) -> Self { self.with(|s| s.min_width = width.into()) }
    pub fn max_width(self, width: impl Into<Size>) -> Self { self.with(|s| s.max_width = width.into()) }
    pub fn min_height(self, height: impl Into<Size>) -> Self { self.with(|s| s.min_height = height.into()) }
    pub fn max_height(self, height: impl Into<Size>) -> Self { self.with(|s| s.max_height = height.into()) }
    /// `flex: 1; min-width: 0; min-height: 0`: takes what's left, however large what's in it is
    pub fn grow(self) -> Self {
        self.with(|s| {
            s.grow = 1.0;
            s.rigid = false;
            for least in [&mut s.min_width, &mut s.min_height] {
                if *least == Size::Auto { *least = Size::Px(0.0); }
            }
        })
    }
    pub fn rigid(self) -> Self { self.with(|s| s.rigid = true) }
    pub fn margin(self, margin: impl Into<Edges>) -> Self { self.with(|s| s.margin = margin.into()) }
    pub fn pad(self, padding: impl Into<Edges>) -> Self { self.with(|s| s.padding = padding.into()) }
    pub fn align_self(self, align: Align) -> Self { self.with(|s| s.align_self = Some(align)) }
    pub fn pin(self, pin: impl Into<Pin>) -> Self { self.with(|s| s.pin = Some(pin.into())) }
    pub fn scroll(self) -> Self { self.with(|s| s.scroll = Scroll::Down) }
    pub fn scroll_across(self) -> Self { self.with(|s| s.scroll = Scroll::Across) }
    pub fn clip(self) -> Self { self.with(|s| s.clip = true) }

    pub fn background(self, colour: impl Into<Paint>) -> Self { self.with(|s| s.background = Some(colour.into())) }
    /// 1px all around
    pub fn border(self, colour: impl Into<Paint>) -> Self { self.border_sides(1.0, colour) }
    /// One side alone: `border_sides((1.0, 0.0, 0.0, 0.0), divider)` is `border-top`
    pub fn border_sides(self, width: impl Into<Edges>, colour: impl Into<Paint>) -> Self {
        self.with(|s| s.border = Some(Border { colour: colour.into(), width: width.into(), dashed: s.border.as_ref().is_some_and(|b| b.dashed) }))
    }
    /// The border, set before or after this
    pub fn dashed(self) -> Self { self.with(|s| s.border.get_or_insert_with(|| Border { colour: 0.into(), width: 0.0.into(), dashed: true }).dashed = true) }
    pub fn radius(self, radius: impl Into<Corners>) -> Self { self.with(|s| s.radius = radius.into()) }
    pub fn shadow(self, shadow: Shadow) -> Self { self.with(|s| s.shadow = Some(shadow)) }
    pub fn opacity(self, opacity: f32) -> Self { self.with(|s| s.opacity = Some(opacity)) }
    pub fn cover(self) -> Self { self.with(|s| s.cover = true) }

    /// Size, weight and line height, for all text in it
    pub fn font(self, size: f32, weight: u16, line: f32) -> Self {
        self.with(|s| (s.font.size, s.font.weight, s.font.line) = (Some(size), Some(weight), Some(line)))
    }
    pub fn colour(self, colour: impl Into<Paint>) -> Self { self.with(|s| s.font.colour = Some(colour.into())) }
    pub fn text_align(self, align: TextAlign) -> Self { self.with(|s| s.font.align = Some(align)) }
    pub fn italic(self) -> Self { self.with(|s| s.font.italic = true) }
    pub fn mono(self) -> Self { self.with(|s| s.font.mono = true) }
    pub fn tabular(self) -> Self { self.with(|s| s.font.tabular = true) }
    pub fn letter_spacing(self, px: f32) -> Self { self.with(|s| s.font.spacing = Some(px)) }
    pub fn balance(self) -> Self { self.with(|s| s.font.balance = true) }
    pub fn pretty(self) -> Self { self.with(|s| s.font.pretty = true) }
    pub fn lines(self, lines: u16) -> Self { self.with(|s| s.font.lines = lines) }

    pub fn press(self) -> Self { self.with(|s| s.press = true) }
    pub fn hover(self, look: Change) -> Self { self.with(|s| s.hover = Some(look)) }
    pub fn down(self, look: Change) -> Self { self.with(|s| s.down = Some(look)) }
    pub fn tip(self, text: impl Into<String>) -> Self { self.with(|s| s.tip = Some(text.into())) }
    /// This key presses it while its window is on top and no text field, dropdown or calendar has the keys.
    /// It comes as `Input::Press`, but it isn't the user's click (`Action::Navigate` needs one). Only for
    /// pressable nodes in a `Mount::Dialog`, one node for a key: a popout leaves the keys to Discord.
    pub fn key(self, key: Key) -> Self { self.with(|s| s.key = Some(key)) }
    /// This text field has the focus when its dialog opens. Only in a `Mount::Dialog`, one for a view, and only
    /// if the user's press opened it: a window that comes up by itself doesn't take what they're typing. What's
    /// in it is selected, so typing replaces it. An update doesn't move the focus; `Evi::show` again gives it back,
    /// with the caret where it was.
    pub fn focused(self) -> Self { self.with(|s| s.focused = true) }
    /// No more characters than this fit in this text field: `maxlength`
    pub fn limit(self, characters: u16) -> Self { self.with(|s| s.limit = characters) }
    /// `outline-color`: of the ring around it while it has the focus, a field's while you type
    pub fn ring(self, colour: impl Into<Paint>) -> Self { self.with(|s| s.ring = Some(colour.into())) }
    /// A card of your own that opens while this is pointed at, and stays while the mouse is on either. It
    /// closes 150 ms after. What's in it is a part of this view: its tags are too.
    pub fn beside(self, side: Side, card: Node) -> Self { self.with(|s| s.beside = Some(Box::new(Beside { side, node: card }))) }
    /// This stands for a person, by their id: pointing at it shows the name Evi knows them by, a click opens
    /// their profile and a right click Evi's menu for them. The plugin hears of none of it.
    pub fn person(self, id: u64) -> Self { self.with(|s| s.person = Some(id)) }
    pub fn disabled(self, disabled: bool) -> Self { self.with(|s| s.disabled = disabled) }
    /// Looks as Discord's own do while what they open is open. An icon in `Mount::HeaderActions` or
    /// `Mount::ComposerActions` only, which also does by itself while a dialog or popout of the plugin's is open.
    pub fn selected(self, selected: bool) -> Self { self.with(|s| s.selected = selected) }
    /// For the same icons as `selected`
    pub fn badge(self, badge: impl Into<Option<Badge>>) -> Self { let badge = badge.into(); self.with(|s| s.badge = badge) }
    pub fn ease(self, ms: u16) -> Self { self.with(|s| s.ease = ms) }
    /// Discord's own buttons take `.ease(150).ease_back(50)`
    pub fn ease_back(self, ms: u16) -> Self { self.with(|s| s.ease_back = Some(ms)) }
    pub fn motion(self, motion: Motion) -> Self { self.with(|s| s.motion = Some(motion)) }
    pub fn tell_size(self) -> Self { self.with(|s| s.tell_size = true) }
    /// The results of a search field, picked from without leaving it. One of the pressable nodes in this box is
    /// always the picked one and has its `hover` look, and is scrolled to: the first after each change to what's
    /// typed, then what Up, Down or the mouse go to. Enter presses it. Only in a `Mount::Dialog`, one for a view.
    pub fn options(self) -> Self { self.with(|s| s.options = true) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::ui::{Corner, Mount};
    use crate::extensions::{Input, Resource};

    fn view(root: Node) -> Resource { Resource::View { at: Mount::Dialog { id: "list".into() }, root } }

    #[test]
    fn only_what_is_set_goes_on_the_wire_and_nothing_unknown_is_accepted() {
        let grey = || Paint::token("text-muted", Paint::token("interactive-muted", 0xff949ba4));
        let chip = Node::row(7).gap(6.0).align(Align::Center).pad((0.0, 12.0)).press().hover(Change::fill(grey().faded(0.12)))
            .child(Node::text(0, "All").font(14.0, 500, 18.0))
            .child(Node::text(0, "42").colour(grey()).tabular());
        let json = serde_json::to_string(&chip.widget).unwrap();
        assert_eq!(
            json,
            r#"{"styled":{"style":{"padding":{"top":0.0,"right":12.0,"bottom":0.0,"left":12.0},"gap":6.0,"align":"center","press":true,"hover":{"background":{"faded":{"colour":{"token":{"name":"text-muted","or":{"token":{"name":"interactive-muted","or":{"argb":4287929252}}}}},"part":0.12}}}},"widget":{"stack":{"horizontal":true,"gap":0,"align":"stretch","wrap":false}}}}"#
        );
        assert_eq!(serde_json::from_str::<Widget>(&json).unwrap(), chip.widget);
        assert!(serde_json::from_str::<Widget>(&json.replace("\"press\"", "\"later\"")).is_err());
        view(chip).validate().unwrap();
    }

    #[test]
    fn what_cannot_be_drawn_is_refused() {
        let ok = |root: Node| view(root).validate().is_ok();
        let column = || Node::column(1);
        assert!(ok(column().child(Node::row(0)).child(Node::row(0)).child(Node::icon(0, Image::paths(["M0 0h1v1Z"])))));
        assert!(ok(column().child(Node::row(0).press())) && !ok(column().child(Node::row(0).press()).child(Node::row(0).press())), "two controls with tag 0");
        assert!(!ok(column().child(Node::row(2)).child(Node::row(2))));
        assert!(!ok(Node::text(1, "a").child(Node::text(0, "b"))));
        assert!(!ok(column().width(f32::NAN)) && !ok(column().width(-1.0)) && !ok(column().max_width(Size::Part(1.5))));
        assert!(!ok(column().pad(-1.0)) && ok(column().margin((-4.0, -4.0, 0.0, 0.0))));
        assert!(!ok(column().background(Paint::token("Text Muted", 0u32))) && !ok(column().background(Paint::Argb(0).faded(2.0))));
        let card = |inside: Node| column().child(Node::row(0).beside(Side::Right, Node::column(2).child(inside)));
        assert!(ok(card(Node::row(3).press().person(42))) && !ok(card(Node::row(1))) && !ok(card(Node::row(0).person(0))), "a card's tags are the view's");
        assert!(!ok(Node::runs(1, [])) && ok(Node::runs(1, [Run::new("Delete "), Run::new("Robin").weight(700)])));
        assert!(!ok(Node::new(1, Widget::Bar(None))), "only in a box");
        for arranged in [Node::text(1, "a").gap(4.0), Node::text(1, "a").align(Align::Center), Node::icon(1, Image::paths(["M0 0"])).center(), Node::text(1, "a").wrap(0.0), Node::field(1, "", "").scroll()] {
            assert!(!ok(arranged));
        }
        let long = "a".repeat(16 * 1024);
        assert!(ok(Node::text(1, &long).pad(0.0)) && !ok(Node::text(1, format!("{long}a")).pad(0.0)) && ok(Node::text(1, format!("{long}a"))), "a text without a style stays as free as it was");
        assert!(!ok(Node::bar(1, Some(1.1))) && ok(Node::bar(1, None)));
        let nested = Widget::Styled { style: Box::default(), widget: Box::new(column().widget) };
        assert!(!ok(Node::new(1, nested)));
        let deep = (0..40).fold(Paint::Argb(0), |c, _| c.faded(0.5));
        assert!(!ok(column().background(deep)));
        assert!(ok(column().children((0..4095).map(|_| Node::row(0)))) && !ok(column().children((0..4096).map(|_| Node::row(0)))));
    }

    #[test]
    fn styles_wrap_old_widgets_and_keep_their_stack() {
        let old = Node::new(3, Widget::Stack { horizontal: true, gap: 8, align: Align::Center, wrap: false });
        let new = old.clone().pad(4.0).gap(6.0);
        assert_eq!(new.widget.style().unwrap().padding, Edges::from(4.0));
        assert!(new.widget.style().unwrap().gap == Some(6.0) && matches!(new.widget.plain(), Widget::Stack { horizontal: true, gap: 8, align: Align::Center, .. }));
        assert!(old.widget.style().is_none() && old.widget.plain() == &old.widget);
        let grown = Node::column(0).min_width(80.0).size(20.0, 20.0).grow();
        let style = grown.widget.style().unwrap();
        assert!(style.grow == 1.0 && !style.rigid && style.min_width == Size::Px(80.0) && style.min_height == Size::Px(0.0));
        let line = |n: Node| n.widget.style().unwrap().border.clone().unwrap();
        assert!(line(Node::row(0).dashed().border(1)) == line(Node::row(0).border(1).dashed()) && !line(Node::row(0).border(1)).dashed);
        assert_eq!(Paint::token(crate::Token::TEXT_STRONG, 1), Paint::token("text-strong", 1));
    }

    #[test]
    fn keys_and_cards_keep_to_their_places() {
        let at = |mount: Mount, root: Node| Resource::View { at: mount, root }.validate().is_ok();
        let dialog = || Mount::Dialog { id: "a".into() };
        let next = |tag| Node::row(tag).press().key(Key::Right);
        assert!(at(dialog(), Node::column(1).child(next(2)).child(Node::row(3).press().key(Key::Left))));
        assert!(!at(dialog(), Node::column(1).child(next(2)).child(next(3))), "two for one key");
        assert!(!at(dialog(), Node::column(1).child(Node::row(2).key(Key::Right))), "nothing to press");
        assert!(!at(Mount::Popout { id: "a".into() }, Node::column(1).child(next(2))));
        let card = |ms| Mount::Card { id: "a".into(), corner: Corner::default(), ms };
        let bar = || Node::column(1).child(Node::row(0).height(3.0).motion(Motion::RunOut));
        assert!(at(card(5000), bar()) && !at(card(999), bar()) && !at(card(60_001), bar()));
        assert!(!at(card(5000), Node::column(1).child(Node::field(2, "", ""))) && !at(card(5000), Node::column(1).child(Node::date(2, "", None, None, None))));
        assert!(!at(card(5000), Node::column(1).child(next(2))));
        let field = |tag| Node::field(tag, "", "").focused();
        assert!(at(dialog(), Node::column(1).child(field(2)).child(Node::field(3, "", ""))) && !at(dialog(), Node::column(1).child(field(2)).child(field(3))));
        assert!(!at(dialog(), Node::column(1).child(Node::text(2, "a").focused())) && !at(Mount::SettingsPage, Node::column(1).child(field(2))));
        assert!(at(Mount::SettingsPage, Node::column(1).child(Node::field(2, "", ""))) && !at(Mount::SettingsPage, Node::column(1).child(next(2))));
        let row = |tag| Node::row(tag).press().child(Node::check(0, "", true)).child(Node::switch(0, false));
        assert!(at(dialog(), Node::column(1).child(row(2)).child(row(3))), "those with tag 0 only show their state");
    }

    #[test]
    fn a_dialog_has_one_list_of_options() {
        let at = |mount: Mount, root: Node| Resource::View { at: mount, root }.validate().is_ok();
        let dialog = || Mount::Dialog { id: "a".into() };
        let list = |tag| Node::column(tag).scroll().options().child(Node::row(tag + 1).press());
        assert!(at(dialog(), Node::column(1).child(Node::field(2, "", "").focused()).child(list(3))));
        assert!(!at(dialog(), Node::column(1).child(list(3)).child(list(5))) && !at(Mount::SettingsPage, Node::column(1).child(list(3))));
        assert!(!at(dialog(), Node::column(1).child(Node::text(3, "a").options())));
    }

    #[test]
    fn days_are_days() {
        assert_eq!(Day::new(2028, 2, 29).unwrap().to_string(), "2028-02-29");
        for (y, m, d) in [(2026, 2, 29), (2100, 2, 29), (2026, 13, 1), (2026, 0, 1), (2026, 4, 31), (2026, 4, 0), (1900, 1, 1)] {
            assert_eq!(Day::new(y, m, d), None);
        }
        let (early, late) = (Day::new(2026, 2, 28), Day::new(2026, 12, 1));
        assert!(early < late);
        assert!(view(Node::date(1, "From", None, early, late)).validate().is_ok() && view(Node::date(1, "From", None, late, early)).validate().is_err());
        assert_eq!(serde_json::to_string(&Input::Day(early.unwrap())).unwrap(), r#"{"day":{"year":2026,"month":2,"day":28}}"#);
    }
}
