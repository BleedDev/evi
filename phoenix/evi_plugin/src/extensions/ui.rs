//! Declarative UI. Edit the tree locally and publish one complete revision with `Handle::update`.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Image {
    Named(String),
    Svg(String),
    Url(String),
    Frames { svgs: Vec<String>, frame_ms: u32 },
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
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rendered {
    pub pieces: Vec<Piece>,
    pub tint: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Decorate {
    Person { place: crate::Place, slot: crate::Slot },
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
    /// A panel with a background and padding of its own, its children under each other.
    Card { gap: u16 },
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
    pub fn validate(&self) -> Result<(), String> {
        let mut pending = vec![(self, 0usize)];
        let mut tags = HashSet::new();
        while let Some((node, depth)) = pending.pop() {
            if depth >= 32 || !tags.insert(node.tag) || tags.len() > 4096 {
                return Err(format!("duplicate tag or oversized tree at {}", node.tag));
            }
            if !node.children.is_empty() && !matches!(node.widget, Widget::Stack { .. } | Widget::Card { .. }) {
                return Err(format!("{} cannot contain children", node.tag));
            }
            let valid = match &node.widget {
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
                _ => true,
            };
            if !valid {
                return Err(format!("invalid widget {}", node.tag));
            }
            pending.extend(node.children.iter().map(|c| (c, depth + 1)));
        }
        Ok(())
    }
}

pub(super) fn choices_valid<'a>(choices: &[(String, String)], selected: impl Iterator<Item = &'a String>) -> bool {
    let keys: HashSet<_> = choices.iter().map(|(k, _)| k).collect();
    let mut seen = HashSet::new();
    !keys.is_empty() && keys.len() == choices.len() && selected.into_iter().all(|s| keys.contains(s) && seen.insert(s))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Mount {
    /// A single `Widget::Icon` (named or SVG) in the channel or DM toolbar.
    HeaderActions,
    SettingsPage,
    /// Interactive banner bar at the top of the open chat (e.g. unread/catch-up bar).
    ChatBanner,
    /// Icon action(s) beside the message composer controls.
    ComposerActions,
    /// Slot bar rendered above the message composer.
    AboveComposer,
    /// Button in the message hover action toolbar.
    MessageActions,
    /// Modal dialog view opened via `Evi::show(id)`.
    Dialog { id: String },
    /// Anchored popout view identified by `id`.
    Popout { id: String },
}

impl Mount {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Dialog { id } | Self::Popout { id }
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
    /// Ask for rows on open and again on selection (`Reply::MenuTree` or `Reply::Hidden`).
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DmSection {
    pub id: String,
    pub name: String,
    pub rgb: Option<u32>,
    pub channels: Vec<u64>,
    pub collapsed: bool,
    pub recent_first: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
}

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
            Self::Frames { svgs, frame_ms } => *frame_ms > 0 && (1..=60).contains(&svgs.len()) && svgs.iter().all(|s| !s.trim().is_empty()),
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
    const RASTER: [&str; 4] = ["data:image/png;base64,", "data:image/jpeg;base64,", "data:image/webp;base64,", "data:image/gif;base64,"];
    RASTER.iter().any(|p| url.strip_prefix(p).is_some_and(|b| !b.is_empty()))
}

impl Rendered {
    pub fn svg_piece(text: impl Into<String>, svg: impl Into<String>, argb: Option<u32>) -> Self {
        Self { pieces: vec![Piece { text: text.into(), argb: None, icons: vec![Glyph::svg(svg, argb)] }], tint: None }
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
