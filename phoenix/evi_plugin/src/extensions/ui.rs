//! Declarative UI. Edit the tree locally and publish one complete revision with `Handle::update`.
pub use super::style::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Image {
    Named(String),
    Svg(String),
    /// A PNG, JPEG, WebP or GIF (first frame) for `Widget::Image` and `Widget::Icon` in settings pages and
    /// dialogs. Discord's own pictures (`cdn.discordapp.com`, `media.discordapp.net`) are open to every
    /// plugin, other sites when they are in `HOSTS`, and `Evi::file_url` for a file the plugin kept.
    /// Up to 8 MB; redirects aren't followed.
    Url(String),
    /// A moving SVG: up to 60 pictures, over and over, in Evi's windows and in Phoenix's own views (see `Cued`).
    /// Phoenix's views show each for at least 33 ms, and take up to 8,192 bytes for each. Everywhere else, such
    /// as beside a person's name, the first one shows.
    Frames { svgs: Vec<String>, frame_ms: u32 },
    /// The same pictures once: the first at rest, on to the last while it's pointed at or a dialog or popout of
    /// the plugin's is open, and back the same way, each for at least 8 ms. For icons in Phoenix's own views:
    /// `Mount::HeaderActions`, `ComposerActions`, `AboveComposer`, `MemberList`, `UserPanel` and `ServerList`.
    /// `Evi::probe` says whether this Evi has it, and `Frames` there.
    Cued { svgs: Vec<String>, frame_ms: u32 },
}

impl From<crate::Icon> for Image {
    fn from(icon: crate::Icon) -> Self { Self::Named(icon.name().into()) }
}

/// A square 48px PNG, ready for a row renderer. Measure in logical pixels, not PNG pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InlineIcon {
    pub slot: crate::Slot,
    pub tooltip: String,
    pub data_url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Glyph {
    pub image: Image,
    pub argb: Option<u32>,
    pub fallback: Option<String>,
}

impl Glyph {
    pub fn svg(svg: impl Into<String>, argb: Option<u32>) -> Self {
        Self { image: Image::Svg(svg.into()), argb, fallback: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    pub text: String,
    pub argb: Option<u32>,
    pub icons: Vec<Glyph>,
    /// Draws the text in the row, muted and this many pixels high (10 to 16), instead of keeping it for the
    /// icons' tooltip. Discord's own small texts by a name are 12 in chat and 11 in the member list.
    /// `Feature::RowText`: an older Evi draws nothing, and Friends and the DM list have icons only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub px: Option<u8>,
    /// The tooltip of a text that's drawn (`px`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip: Option<String>,
}

impl Piece {
    /// A muted text in a row, `px` pixels high, with a tooltip unless `tip` is empty
    pub fn small_text(text: impl Into<String>, px: u8, tip: impl Into<String>) -> Self {
        let tip = Some(tip.into()).filter(|t| !t.is_empty());
        Self { text: text.into(), px: Some(px), tip, ..Self::default() }
    }
}

/// The most boxes a popup can have, the cards in it included: it's made for every row
pub const MAX_POPUP_NODES: usize = 256;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rendered {
    /// Rows draw their icons, with the piece's text as the tooltip, and the texts that have a size (`Piece::px`)
    pub pieces: Vec<Piece>,
    pub tint: Option<u32>,
    /// Clicks on its icons in rows come as `Event::IconClick` instead of reaching the row. Only
    /// icons with a text, which is their tooltip, can be clicked
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clickable: bool,
    /// Opens over its icons in place of their tooltip (`Feature::RowPopups`) and stays while the mouse is on
    /// either. It's up to 200px wide, or as wide as its root's `width` or `max_width`, up to 300. The card
    /// and its arrow are Evi's; what's in it is a tree as for a window of your own, with at most
    /// `MAX_POPUP_NODES`. What the user does there comes as `Event::PopupInput`. Nothing says whose popup
    /// it is, so one with a text or date field is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popup: Option<Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Decorate {
    Person { place: crate::Place, slot: crate::Slot },
    /// The name over a message in chat, asked for each message with `Event::RenderMessage` instead of once for
    /// each person. `Invalidate` takes the message's id. Its icons have plain tooltips: no clicks, no popups.
    /// `Feature::RowText`
    Message { slot: crate::Slot },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Align { Start, Center, End, Stretch }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TextStyle {
    Body, Muted, Heading, Label, Code, HighlightedCode, Markup,
    /// A card's title: one line, cut off with an ellipsis when it's too long
    Title,
    /// Small text under a title
    Caption,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ButtonStyle { Primary, Secondary, Ghost, Pill, Icon, Danger }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Picker { Select, Segmented, Radio, Tabs }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    pub icon: Option<Image>,
    pub danger: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scale {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

impl Scale {
    pub fn contains(&self, v: f64) -> bool {
        [self.min, self.max, self.step, v].into_iter().all(f64::is_finite)
            && self.min < self.max
            && self.step > 0.0
            && (self.min..=self.max).contains(&v)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub user: u64,
    pub place: crate::Place,
    pub name: String,
    pub badge: Option<String>,
    pub timestamp: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Widget {
    /// Draw this user in a plugin panel, including marks supplied by other plugins.
    Person(Person),
    Stack { horizontal: bool, gap: u16, align: Align, wrap: bool },
    Text { value: String, style: TextStyle, rgb: Option<u32> },
    Button { label: String, icon: Option<Image>, style: ButtonStyle, active: bool, disabled: bool, active_rgb: Option<u32> },
    Input { value: String, placeholder: String, search: bool, multiline: bool },
    Image { image: Image, width: u32, height: u32 },
    Icon(Image),
    Toggle { label: String, on: bool },
    Divider,
    Picker { style: Picker, choices: Vec<(String, String)>, selected: Option<String> },
    Progress { value: f32, label: String },
    Slider { scale: Scale, value: f64, marks: Vec<(f64, Option<String>)> },
    Range { scale: Scale, low: f64, high: f64 },
    Checkbox { label: String, checked: bool },
    Badge { text: String, rgb: Option<u32> },
    /// Any widget but another `Styled` or a `Card`, in a box of your own design (`style`). For dialogs and
    /// popouts. A box with children is a `Stack` with a style.
    /// Controls lose their row: a `Checkbox` is its box, a `Toggle` its switch, each with the label beside it.
    /// Of the colours for a text the style's comes first, then `Text`'s `rgb`, then its `TextStyle`'s; without
    /// any it has the one of the box around it.
    Styled { style: Box<Style>, widget: Box<Widget> },
    /// One paragraph of parts in different weights and colours. Only in a `Styled`, as are the next two.
    Runs(Vec<Run>),
    /// Filled to a value from 0 to 1, or running without an end. `Progress` always has a value, and plugins
    /// that match on it wouldn't compile if that became optional.
    Bar(Option<f32>),
    /// `text`, over a calendar that opens beside it with the days from `first` to `last`
    Date { text: String, day: Option<Day>, first: Option<Day>, last: Option<Day> },
    /// A panel with a background and padding of its own, its children under each other, `gap` px apart.
    /// It takes no style, so `Node::validate` refuses one in a `Styled`: for a design of your own give a
    /// `Stack` a style. It can be in a styled `Stack`, but Evi doesn't draw one with styled widgets in it.
    Card { gap: u16 },
}

const MAX_NODES: usize = 4096;
const MAX_DEPTH: usize = 32;
/// Bytes in one text of a styled widget
const MAX_TEXT: usize = 16 * 1024;

impl Widget {
    fn longest_text(&self) -> usize {
        match self {
            Self::Text { value, .. } => value.len(),
            Self::Runs(runs) => runs.iter().map(|r| r.text.len()).sum(),
            Self::Input { value, placeholder, .. } => value.len().max(placeholder.len()),
            Self::Button { label, .. } | Self::Checkbox { label, .. } | Self::Toggle { label, .. } | Self::Badge { text: label, .. } | Self::Date { text: label, .. } => label.len(),
            _ => 0,
        }
    }

    /// Without its style
    pub fn plain(&self) -> &Widget {
        match self {
            Self::Styled { widget, .. } => widget,
            other => other,
        }
    }
    pub fn style(&self) -> Option<&Style> {
        match self {
            Self::Styled { style, .. } => Some(style),
            _ => None,
        }
    }
    fn hears(&self) -> bool {
        // In a design of its own a box or switch with tag 0 is a picture of its state
        let shown = self.style().is_some() && matches!(self.plain(), Self::Checkbox { .. } | Self::Toggle { .. });
        self.style().is_some_and(|s| s.press || s.scroll != Scroll::No || s.tell_size)
            || !matches!(self.plain(), Self::Person(_) | Self::Stack { .. } | Self::Card { .. } | Self::Text { .. } | Self::Runs(_) | Self::Image { .. }
                | Self::Icon(_) | Self::Divider | Self::Progress { .. } | Self::Bar(_) | Self::Badge { .. }) && !shown
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub tag: u32,
    pub widget: Widget,
    pub children: Vec<Node>,
}

impl Node {
    pub fn new(tag: u32, widget: Widget) -> Self {
        Self { tag, widget, children: vec![] }
    }
    pub fn text(tag: u32, value: impl Into<String>) -> Self {
        Self::new(tag, Widget::Text { value: value.into(), style: TextStyle::Body, rgb: None })
    }
    /// Every node has a tag of its own, but for those with tag 0, of which one at most may be a control.
    pub fn validate(&self) -> Result<(), String> {
        let mut pending = vec![(self, 0usize)];
        let mut tags = HashSet::new();
        let mut keys = HashSet::new();
        let mut focused = false;
        let mut options = false;
        let mut nodes = 0;
        while let Some((node, depth)) = pending.pop() {
            nodes += 1;
            let known = if node.tag == 0 && !node.widget.hears() { false } else { !tags.insert(node.tag) };
            if depth >= MAX_DEPTH || known || nodes > MAX_NODES {
                return Err(format!("duplicate tag or oversized tree at {}", node.tag));
            }
            if !node.children.is_empty() && !matches!(node.widget.plain(), Widget::Stack { .. } | Widget::Card { .. }) {
                return Err(format!("{} cannot contain children", node.tag));
            }
            if let Some((key, press)) = node.widget.style().and_then(|s| Some((s.key?, s.press))) {
                if !press || !keys.insert(key) {
                    return Err(format!("{}: a key presses one pressable node", node.tag));
                }
            }
            if node.widget.style().is_some_and(|s| s.focused) {
                if focused || !matches!(node.widget.plain(), Widget::Input { .. }) {
                    return Err(format!("{}: one text field starts with the focus", node.tag));
                }
                focused = true;
            }
            if node.widget.style().is_some_and(|s| s.options) && std::mem::replace(&mut options, true) {
                return Err(format!("{}: a second list of options", node.tag));
            }
            let stack = matches!(node.widget.plain(), Widget::Stack { .. });
            if !stack && node.widget.style().is_some_and(Style::arranges) {
                return Err(format!("{}: gap, align, justify, wrap, columns and scroll are for rows and columns", node.tag));
            }
            if node.widget.style().is_some() && node.widget.plain().longest_text() > MAX_TEXT {
                return Err(format!("{}: a text over {MAX_TEXT} bytes", node.tag));
            }
            let valid = node.widget.style().is_none_or(Style::valid) && match node.widget.plain() {
                Widget::Person(p) => {
                    let ok = |s: &str, max| !s.trim().is_empty() && s.len() <= max && !s.contains(char::is_control);
                    p.user != 0
                        && ok(&p.name, 256)
                        && p.badge.as_ref().is_none_or(|b| crate::Slot::AfterBadges.fits(p.place) && ok(b, 32))
                        && p.timestamp.as_ref().is_none_or(|t| p.place == crate::Place::ChatHeader && ok(t, 64))
                }
                Widget::Progress { value, .. } => (0.0..=1.0).contains(value),
                Widget::Slider { scale, value, marks } => scale.contains(*value) && marks.iter().all(|(m, _)| scale.contains(*m)),
                Widget::Range { scale, low, high } => scale.contains(*low) && scale.contains(*high) && low <= high,
                Widget::Picker { choices, selected, .. } => choices_valid(choices, selected.iter()),
                Widget::Image { image, width, height } => image.valid() && *width > 0 && *height > 0,
                Widget::Icon(image) | Widget::Button { icon: Some(image), .. } => image.valid(),
                Widget::Styled { .. } => false,
                Widget::Card { .. } => node.widget.style().is_none(),
                own @ (Widget::Runs(_) | Widget::Bar(_) | Widget::Date { .. }) => node.widget.style().is_some() && match own {
                    Widget::Runs(runs) => Run::all_valid(runs),
                    Widget::Bar(value) => value.is_none_or(|v| (0.0..=1.0).contains(&v)),
                    Widget::Date { day, first, last, .. } => {
                        [day, first, last].into_iter().flatten().all(Day::valid) && first.is_none_or(|f| last.is_none_or(|l| f <= l))
                    }
                    _ => false,
                },
                _ => true,
            };
            if !valid {
                return Err(format!("invalid widget {}", node.tag));
            }
            pending.extend(node.parts().map(|c| (c, depth + 1)));
        }
        Ok(())
    }
}

pub(super) fn choices_valid<'a>(choices: &[(String, String)], selected: impl Iterator<Item = &'a String>) -> bool {
    let keys: HashSet<_> = choices.iter().map(|(k, _)| k).collect();
    let mut seen = HashSet::new();
    !keys.is_empty() && keys.len() == choices.len() && selected.into_iter().all(|s| keys.contains(s) && seen.insert(s))
}

/// Where a view goes, registered as `Resource::View`. `Node::validate` checks a tree by itself; ask
/// `Evi::probe` whether its place takes it. `examples/icons.rs` has a view in each of Phoenix's own places.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Mount {
    /// One icon in the channel or DM toolbar: named, SVG or moving. The first view of each plugin shows, for up
    /// to eight plugins. A press is `Input::Header`; an unanswered one opens the plugin's settings.
    ///
    /// As it is, it looks as Discord's own icons there: their colours at rest, under the mouse and while a
    /// dialog or popout of the plugin's is open, with the plugin's name as its tooltip. For a look of its own it
    /// takes `tip`, `colour`, `background`, `hover` (its background and colour), one `radius`, `selected`,
    /// `disabled` and `badge`; an SVG's own colours stay. Anything else it sets is left out, so that stays as
    /// Discord's: `Evi::probe` answers with what (`Error::Invalid`), and once it's registered Evi's log says it
    /// too. An older Evi has only the plain icon and refuses any other.
    HeaderActions,
    /// In the plugin's settings dialog, under its settings. A `Widget::Styled` root is a design of your own, as
    /// wide as the dialog's inside and as high as it is; it's cut off where its place ends, scrolls with the
    /// dialog, and its popouts open over the dialog. `Evi::probe` says whether this Evi has it. Any other
    /// root is a list of Evi's own controls.
    SettingsPage,
    /// Interactive banner bar at the top of the open chat (e.g. unread/catch-up bar).
    ChatBanner,
    /// As `HeaderActions`, beside the controls in the message box, with those controls' look.
    ComposerActions,
    /// A row of buttons above the message box, laid out by Phoenix: one `Widget::Button` or
    /// `Widget::Icon`, or a horizontal `Widget::Stack` of up to four. Labels are one line of up to
    /// 40 characters, icons named, SVG or moving. Only the row takes a style, its `gap`. Without a gap, and
    /// with every button `ButtonStyle::Secondary`, the row is one rounded bar with lines between the buttons.
    /// `active` makes a button stand out. Eight buttons show at once for all plugins together. An empty
    /// `Stack` hides it. A press is `Input::Press`.
    AboveComposer,
    /// Button in the message hover action toolbar.
    MessageActions,
    /// Modal dialog view opened via `Evi::show(id)`. With a `Widget::Styled` root the whole window is
    /// yours: no title bar, no footer, the root's size (at most Phoenix's less 32px across and 64px
    /// down), and dialogs opened from it lie over it. `Input::Closed` on the root says the user closed it.
    /// Evi writes your plugin's name under it, outside it and over anything you draw.
    Dialog { id: String },
    /// A `Widget::Styled` box under what was last pressed of the plugin's (its toolbar icon, something in
    /// one of its windows), opened via `Evi::show(id)`. A click outside, Escape or a dialog closes it.
    /// Evi writes your plugin's name under it when it has a text field or didn't open from a press.
    Popout { id: String },
    /// A small `Widget::Styled` box in a corner of Phoenix, for something that just happened, opened via
    /// `Evi::show(id)` (again, to start it over). Evi closes it after `ms`, 1,000 to 60,000, and says
    /// `Input::Closed`; the time stands still while the mouse is on it and while Phoenix isn't in front.
    /// It never takes the focus or a key, so text fields and dates are refused. Four show at once for all
    /// plugins together: yours make way for each other, never for another plugin's, and wait their turn.
    /// Evi writes your plugin's name outside it. `Evi::probe` says whether this Evi has them.
    Card { id: String, corner: Corner, ms: u32 },
    /// A line at the top of the member list: one `Widget::Text`, `Icon` or `Button`, or a horizontal
    /// `Stack` of up to eight. A button sends `Input::Press`. An empty stack hides the line.
    /// `TextStyle::Title` is its largest text. The `Stack` takes a `gap` of up to 32 and `justify` (`Start` or
    /// `Center`), every piece a `tip`, text and icons a `colour`, and an icon a square `size` of 8 to 24.
    /// Texts and tips have up to 120 characters, button labels 32. Four lines show at once for all plugins
    /// together. `Evi::probe` says whether this Evi has them.
    MemberList,
    /// The same kind of line above your name in the bottom left, under Voice Connected when that's there.
    UserPanel,
    /// A round button in the server list, between the line under Home and the first server: one
    /// `Node::icon` (named, SVG or moving) with `press`. Its `background` and `colour` are its looks, those of
    /// its `hover` what they become under the mouse, and its `tip` (up to 100 characters) shows on its right.
    /// The size (40px), the place and the corners, which get tighter under the mouse like a server's, are
    /// Evi's. An empty `Stack` hides it, and the list closes up. A press is `Input::Press`. `Evi::probe` says
    /// whether this Evi has it.
    ServerList,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Corner { TopLeft, TopRight, BottomLeft, #[default] BottomRight }

impl Mount {
    /// What this mount doesn't take of a tree that's fine by itself
    pub(super) fn takes(&self, root: &Node) -> Result<(), String> {
        let any = |has: fn(&Node) -> bool| {
            let mut pending = vec![root];
            while let Some(node) = pending.pop() {
                if has(node) {
                    return true;
                }
                pending.extend(node.parts());
            }
            false
        };
        if !matches!(self, Self::Dialog { .. }) && any(|n| n.widget.style().is_some_and(|s| s.key.is_some())) {
            return Err("only a dialog's nodes can have a key".into());
        }
        if !matches!(self, Self::Dialog { .. }) && any(|n| n.widget.style().is_some_and(|s| s.focused)) {
            return Err("only a dialog's field can start with the focus".into());
        }
        if !matches!(self, Self::Dialog { .. }) && any(|n| n.widget.style().is_some_and(|s| s.options)) {
            return Err("only a dialog can have options".into());
        }
        if matches!(self, Self::Card { .. }) && any(|n| matches!(n.widget.plain(), Widget::Input { .. } | Widget::Date { .. })) {
            return Err("a card takes no text fields or dates".into());
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Card { ms, .. } if !(1000..=60_000).contains(ms) => Err("a card shows for 1,000 to 60,000 ms".into()),
            Self::Dialog { id } | Self::Popout { id } | Self::Card { id, .. }
                if id.is_empty() || id.len() > 64 || id.chars().any(char::is_control) =>
            {
                Err("mount id must be 1 to 64 bytes without control characters".into())
            }
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Menu {
    Message,
    /// Phoenix’s channel actions (+) menu. The target is the open channel.
    Attach,
    User,
    Channel,
    Guild,
    Gif,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MenuEntry {
    pub menu: Menu,
    pub row: Choice,
    pub priority: i32,
    pub conditional: bool,
    pub children: Vec<Choice>,
}

impl MenuEntry {
    /// Ask for rows on open and again on selection (`Reply::MenuTree`, `Reply::MenuRows` or `Reply::Hidden`).
    pub fn dynamic(menu: Menu, label: impl Into<String>) -> Self {
        Self { conditional: true, ..Self::new(menu, label) }
    }
    pub fn new(menu: Menu, label: impl Into<String>) -> Self {
        Self {
            menu,
            row: Choice { label: label.into(), icon: None, danger: false },
            priority: 0,
            conditional: false,
            children: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shortcut {
    pub key: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Shortcut {
    pub fn valid(&self) -> bool {
        (self.ctrl || self.alt) && !self.key.trim().is_empty()
    }
}

/// DMs together above Direct Messages, under a header of their own: a click on it is `DmEvent::Toggle`.
/// A collapsed section still shows the DM that's open and those with unread messages. Of `channels`, those
/// that aren't in the list are left out; a section without any there shows its header if it has a `DmHeader`.
/// Without room for headers (an older Evi, or a Phoenix Evi doesn't know) the DMs are only put in order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DmSection {
    pub id: String,
    pub name: String,
    /// Not used any more
    pub rgb: Option<u32>,
    pub channels: Vec<u64>,
    pub collapsed: bool,
    pub recent_first: bool,
    /// What else its header has. With one, Evi adds nothing of its own to a DM's menu: that's up to you
    /// (`Menu::User` and `Menu::Channel`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<DmHeader>,
}

/// The header of a `DmSection`, besides its name
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DmHeader {
    /// How many of its DMs are in the list, after the name
    pub count: bool,
    /// Its right-click menu, Phoenix's own: `Row::Command`, `Row::Disabled` and `Row::Separator`. What's
    /// chosen comes as `DmEvent::Chosen`.
    pub menu: Vec<super::menus::Row>,
}

/// Up to `MAX_DM_SECTIONS` sections with `MAX_DM_CHANNELS` channels together
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DmList {
    pub sections: Vec<DmSection>,
    pub collapsible: bool,
    pub collapsed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DmEvent {
    Toggle(String),
    Menu(String),
    ToggleAll,
    MoveSection { id: String, target: String, after: bool },
    MoveChannel { id: u64, section: Option<String>, target: Option<u64>, after: bool },
    /// The `Row::Command` with this key in the menu of this section's header
    Chosen { section: String, key: String },
}

pub const MAX_DM_SECTIONS: usize = 64;
pub const MAX_DM_CHANNELS: usize = 2048;

/// Customize Phoenix's own image viewer (`first`: 110–800%, `wheel`: 10–500%).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewerZoom {
    pub first: u16,
    pub wheel: u16,
    pub inverted: bool,
}

impl Default for ViewerZoom {
    fn default() -> Self { Self { first: 250, wheel: 100, inverted: false } }
}

impl Image {
    /// Shape check only; renderers must still verify URLs and sanitize SVG safely.
    pub fn valid(&self) -> bool {
        match self {
            Self::Frames { svgs, frame_ms } | Self::Cued { svgs, frame_ms } => {
                *frame_ms > 0 && (1..=60).contains(&svgs.len()) && svgs.iter().all(|s| !s.trim().is_empty())
            }
            Self::Svg(s) => !s.trim().is_empty(),
            Self::Named(s) => crate::Icon::valid(s),
            Self::Url(url) => valid_image_url(url),
        }
    }
}

fn valid_image_url(url: &str) -> bool {
    if url.contains(|c: char| c.is_control() || c.is_whitespace()) {
        return false;
    }
    if let Some(rest) = url.strip_prefix("https://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        return !host.is_empty() && !host.starts_with('.') && !host.ends_with('.');
    }
    if let Some(rest) = url.strip_prefix("http://127.0.0.1:") {
        let mut parts = rest.split('/');
        let port = parts.next().is_some_and(|p| p.parse::<u16>().is_ok());
        return port && parts.next() == Some("evi") && parts.clone().count() == 2 && parts.all(|p| !p.is_empty());
    }
    const RASTER: [&str; 4] = ["data:image/png;base64,", "data:image/jpeg;base64,", "data:image/webp;base64,", "data:image/gif;base64,"];
    RASTER.iter().any(|p| url.strip_prefix(p).is_some_and(|b| !b.is_empty()))
}

impl Rendered {
    pub fn validate(&self) -> Result<(), String> {
        let Some(popup) = &self.popup else { return Ok(()) };
        popup.validate()?;
        let (mut nodes, mut left) = (0, vec![popup]);
        while let Some(node) = left.pop() {
            nodes += 1;
            if matches!(node.widget.plain(), Widget::Input { .. } | Widget::Date { .. }) {
                return Err(format!("a popup can't have the field {}", node.tag));
            }
            left.extend(node.parts());
        }
        if nodes > MAX_POPUP_NODES { Err(format!("a popup of {nodes} boxes, over {MAX_POPUP_NODES}")) } else { Ok(()) }
    }

    pub fn svg_piece(text: impl Into<String>, svg: impl Into<String>, argb: Option<u32>) -> Self {
        Self { pieces: vec![Piece { text: text.into(), argb: None, icons: vec![Glyph::svg(svg, argb)], ..Piece::default() }], ..Self::default() }
    }

    /// Resolve before budgeting width. Pass the text to the resolver as a tooltip or fallback.
    pub fn add_to<T>(&self, row: &mut crate::InlineRow<T>, slot: crate::Slot, mut resolve: impl FnMut(&Glyph, &str) -> Option<T>) -> usize {
        let mut count = 0;
        for piece in &self.pieces {
            for glyph in piece.icons.iter().filter(|g| g.image.valid()) {
                if let Some(icon) = resolve(glyph, &piece.text) {
                    count += usize::from(row.push_resolved(slot, icon));
                }
            }
        }
        count
    }
}

impl DmList {
    pub fn valid(&self) -> bool {
        let (mut ids, mut channels) = (HashSet::new(), HashSet::new());
        self.sections.iter().all(|s| !s.id.is_empty() && ids.insert(&s.id) && s.channels.iter().all(|&id| id != 0 && channels.insert(id)))
    }

    /// Reconcile a drag or toggle with the current layout. A stale target mustn't lose a DM.
    pub fn apply(&mut self, event: &DmEvent) -> bool {
        match event {
            DmEvent::ToggleAll if self.collapsible => self.collapsed = !self.collapsed,
            DmEvent::Toggle(id) => {
                let Some(s) = self.sections.iter_mut().find(|s| s.id == *id) else { return false };
                s.collapsed = !s.collapsed;
            }
            DmEvent::MoveSection { id, target, after } => {
                let Some(from) = self.sections.iter().position(|s| s.id == *id) else { return false };
                let Some(to) = self.sections.iter().position(|s| s.id == *target) else { return false };
                if from == to { return false; }
                let moved = self.sections.remove(from);
                self.sections.insert(to - usize::from(from < to) + usize::from(*after), moved);
            }
            DmEvent::MoveChannel { id, section, target, after } => {
                if *id == 0 || Some(*id) == *target { return false; }
                let dest = match section {
                    None if target.is_none() => None,
                    Some(name) => {
                        let Some(i) = self.sections.iter().position(|s| s.id == *name) else { return false };
                        if target.is_some_and(|t| !self.sections[i].channels.contains(&t)) { return false; }
                        Some(i)
                    }
                    _ => return false,
                };
                for s in &mut self.sections {
                    s.channels.retain(|c| c != id);
                }
                if let Some(i) = dest {
                    let ch = &mut self.sections[i].channels;
                    let at = target.and_then(|t| ch.iter().position(|c| *c == t)).map_or(ch.len(), |p| p + usize::from(*after));
                    ch.insert(at, *id);
                }
            }
            _ => return false,
        }
        true
    }
}
