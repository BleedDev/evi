//! Declarative UI. Edit the tree locally and publish one complete revision with `Handle::update`.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Image {
    Named(String),
    Svg(String),
    Url(String),
    Frames { svgs: Vec<String>, frame_ms: u32 },
}

impl From<crate::Icon> for Image {
    fn from(icon: crate::Icon) -> Self {
        Self::Named(icon.name().into())
    }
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
pub enum Decorate {
    Person {
        place: crate::Place,
        slot: crate::Slot,
    },
    MessageContent,
    MessageMarkup,
    MessageHeader,
    MessageText,
    MemberName,
    AuthorName,
    ChannelStart,
    ChannelEnd,
    ServerTooltip,
    MessageEdits,
    MessageRow,
    MessageToolbar,
    MessageMedia,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    Body,
    Muted,
    Heading,
    Label,
    Code,
    HighlightedCode,
    Markup,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Ghost,
    Pill,
    Icon,
    Danger,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Picker {
    Select,
    Segmented,
    Radio,
    Tabs,
}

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
        [self.min, self.max, self.step, v]
            .into_iter()
            .all(f64::is_finite)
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
pub enum Widget {
    /// Draw this user in a plugin panel, including marks supplied by other plugins.
    Person(Person),
    Stack {
        horizontal: bool,
        gap: u16,
        align: Align,
        wrap: bool,
    },
    Text {
        value: String,
        style: TextStyle,
        rgb: Option<u32>,
    },
    Button {
        label: String,
        icon: Option<Image>,
        style: ButtonStyle,
        active: bool,
        disabled: bool,
        active_rgb: Option<u32>,
    },
    Input {
        value: String,
        placeholder: String,
        search: bool,
        multiline: bool,
    },
    Scroll {
        max_height: Option<u32>,
        columns: u8,
    },
    Image {
        image: Image,
        width: u32,
        height: u32,
    },
    Icon(Image),
    Toggle {
        label: String,
        on: bool,
    },
    Divider,
    Picker {
        style: Picker,
        choices: Vec<(String, String)>,
        selected: Option<String>,
    },
    Progress {
        value: f32,
        label: String,
    },
    Slider {
        scale: Scale,
        value: f64,
        marks: Vec<(f64, Option<String>)>,
    },
    Range {
        scale: Scale,
        low: f64,
        high: f64,
    },
    Checkbox {
        label: String,
        checked: bool,
    },
    Badge {
        text: String,
        rgb: Option<u32>,
    },
    Panes {
        width: u32,
        height: u32,
    },
    ContextMenu,
    HoverRow,
    ServerIcon {
        guild: u64,
        size: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub tag: u32,
    pub widget: Widget,
    pub children: Vec<Node>,
}
impl Node {
    pub fn input(tag: u32, value: impl Into<String>, placeholder: impl Into<String>) -> Self {
        Self::new(
            tag,
            Widget::Input {
                value: value.into(),
                placeholder: placeholder.into(),
                search: false,
                multiline: false,
            },
        )
    }
    pub fn new(tag: u32, widget: Widget) -> Self {
        Self {
            tag,
            widget,
            children: vec![],
        }
    }
    /// A vertical group of controls, in display order.
    pub fn column(tag: u32, children: Vec<Self>) -> Self {
        Self {
            tag,
            widget: Widget::Stack {
                horizontal: false,
                gap: 20,
                align: Align::Stretch,
                wrap: false,
            },
            children,
        }
    }
    pub fn text(tag: u32, value: impl Into<String>) -> Self {
        Self::new(
            tag,
            Widget::Text {
                value: value.into(),
                style: TextStyle::Body,
                rgb: None,
            },
        )
    }
    pub fn button(tag: u32, label: impl Into<String>) -> Self {
        Self::new(
            tag,
            Widget::Button {
                label: label.into(),
                icon: None,
                style: ButtonStyle::Secondary,
                active: false,
                disabled: false,
                active_rgb: None,
            },
        )
    }
    pub fn find(&self, tag: u32) -> Option<&Self> {
        if self.tag == tag {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(tag))
    }
    pub fn find_mut(&mut self, tag: u32) -> Option<&mut Self> {
        if self.tag == tag {
            return Some(self);
        }
        self.children
            .iter_mut()
            .find_map(|child| child.find_mut(tag))
    }
    /// A missing anchor usually means a stale callback. Don't turn it into an append.
    pub fn insert(&mut self, child: Self, before: Option<u32>) -> bool {
        let index = match before {
            None => self.children.len(),
            Some(tag) => {
                let Some(i) = self.children.iter().position(|c| c.tag == tag) else {
                    return false;
                };
                i
            }
        };
        self.children.insert(index, child);
        if self.validate().is_err() {
            self.children.remove(index);
            return false;
        }
        true
    }
    pub fn remove(&mut self, tag: u32) -> Option<Self> {
        let i = self.children.iter().position(|n| n.tag == tag)?;
        Some(self.children.remove(i))
    }
    pub fn validate(&self) -> Result<(), String> {
        let mut pending = vec![(self, 0)];
        let mut tags = HashSet::new();
        while let Some((node, depth)) = pending.pop() {
            if depth >= 32 || !tags.insert(node.tag) || tags.len() > 4096 {
                return Err(format!("duplicate tag or oversized tree at {}", node.tag));
            }
            if !node.children.is_empty()
                && !matches!(
                    node.widget,
                    Widget::Stack { .. }
                        | Widget::Scroll { .. }
                        | Widget::Panes { .. }
                        | Widget::HoverRow
                        | Widget::ContextMenu
                )
            {
                return Err(format!("{} cannot contain children", node.tag));
            }
            let valid = match &node.widget {
                Widget::Person(p) => {
                    let label = |s: &str, max| {
                        !s.trim().is_empty() && s.len() <= max && !s.contains(char::is_control)
                    };
                    p.user != 0
                        && label(&p.name, 256)
                        && p.badge
                            .as_ref()
                            .is_none_or(|b| crate::Slot::AfterBadges.fits(p.place) && label(b, 32))
                        && p.timestamp
                            .as_ref()
                            .is_none_or(|t| p.place == crate::Place::ChatHeader && label(t, 64))
                }
                Widget::Progress { value, .. } => (0.0..=1.0).contains(value),
                Widget::Slider {
                    scale,
                    value,
                    marks,
                } => scale.contains(*value) && marks.iter().all(|(m, _)| scale.contains(*m)),
                Widget::Range { scale, low, high } => {
                    scale.contains(*low) && scale.contains(*high) && low <= high
                }
                Widget::Picker {
                    choices, selected, ..
                } => choices_valid(choices, selected.iter()),
                Widget::Scroll { columns, .. } => *columns > 0,
                Widget::Image {
                    image,
                    width,
                    height,
                } => image.valid() && *width > 0 && *height > 0,
                Widget::Icon(image)
                | Widget::Button {
                    icon: Some(image), ..
                } => image.valid(),
                Widget::Panes { width, height } => *width > 0 && *height > 0,
                Widget::ServerIcon { size, .. } => *size > 0,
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

pub(super) fn choices_valid<'a>(
    choices: &[(String, String)],
    selected: impl Iterator<Item = &'a String>,
) -> bool {
    let keys: HashSet<_> = choices.iter().map(|(key, _)| key).collect();
    let mut seen = HashSet::new();
    !keys.is_empty()
        && keys.len() == choices.len()
        && selected
            .into_iter()
            .all(|s| keys.contains(s) && seen.insert(s))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    Standard,
    Fit,
    Pixels(u32),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Floating {
    pub at: Option<(i32, i32)>,
    pub minimized: bool,
    pub drag_anywhere: bool,
    pub minimizable: bool,
    pub closable: bool,
    pub width: Size,
    pub max_height: Size,
    pub min_width: Option<u32>,
    pub max_width: Option<u32>,
    pub header: Option<u32>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mount {
    ComposerActions,
    AccountActions,
    /// A single `Widget::Icon` (named or SVG) in the channel or DM toolbar.
    /// The first icon per plugin receives `Event::Input` with `Input::Header`
    /// and the current conversation, if known. Passing opens the plugin panel.
    HeaderActions,
    ServerList,
    GifPicker,
    SettingsPage,
    Page(String),
    Dialog {
        title: String,
        subtitle: Option<String>,
        size: DialogSize,
        footer: Option<u32>,
    },
    Floating {
        title: String,
        options: Floating,
    },
    ProfileTab {
        title: String,
        priority: i32,
    },
    ProfileSection {
        title: String,
        priority: i32,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogSize {
    Small,
    Medium,
    Large,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Menu {
    Message,
    MessageButton,
    /// Phoenix’s channel actions (+) menu. The target is the open channel.
    Attach,
    User,
    Channel,
    Guild,
    Gif,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Before(String),
    After(String),
    With(String),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MenuEntry {
    pub menu: Menu,
    pub row: Choice,
    pub priority: i32,
    pub conditional: bool,
    pub children: Vec<Choice>,
    pub placement: Option<Placement>,
}
impl MenuEntry {
    /// Ask for rows on open and again on selection. Return `Reply::MenuTree`
    /// for `MenuEvent::Children`, or `Reply::Hidden` to omit this menu.
    pub fn dynamic(menu: Menu, label: impl Into<String>) -> Self {
        Self { conditional: true, ..Self::new(menu, label) }
    }

    pub fn new(menu: Menu, label: impl Into<String>) -> Self {
        Self {
            menu,
            row: Choice {
                label: label.into(),
                icon: None,
                danger: false,
            },
            priority: 0,
            conditional: false,
            children: Vec::new(),
            placement: None,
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
pub struct UserPanel {
    pub image: Option<Image>,
    pub title: String,
    pub subtitle: String,
    pub progress: Option<(f32, String, String)>,
    pub buttons: Vec<PanelButton>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelButton {
    pub tag: u32,
    pub label: String,
    pub icon: Option<Image>,
    pub active: bool,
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
pub enum DmEvent {
    Toggle(String),
    Menu(String),
    ToggleAll,
    MoveSection {
        id: String,
        target: String,
        after: bool,
    },
    MoveChannel {
        id: u64,
        section: Option<String>,
        target: Option<u64>,
        after: bool,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lens {
    pub zoom: f64,
    pub size: f64,
    pub speed: f64,
    pub inverted: bool,
    pub square: bool,
    pub nearest: bool,
}

/// Customize Phoenix's own image viewer. `first` is a percentage of the
/// fitted image and `wheel` scales the wheel delta. Phoenix still decides
/// whether zoom is allowed and clamps it to the image's effective maximum.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewerZoom {
    /// Click, toolbar and first keyboard step, 110–800 percent.
    pub first: u16,
    /// 10–500 percent of the normal wheel speed.
    pub wheel: u16,
    pub inverted: bool,
}
impl Default for ViewerZoom {
    fn default() -> Self { Self { first: 250, wheel: 100, inverted: false } }
}

impl Image {
    /// A shape check, not an SVG sanitizer. The renderer must still check URLs and parse SVG safely.
    pub fn valid(&self) -> bool {
        match self {
            Self::Frames { svgs, frame_ms } => {
                *frame_ms > 0
                    && (1..=60).contains(&svgs.len())
                    && svgs.iter().all(|s| !s.trim().is_empty())
            }
            Self::Svg(s) => !s.trim().is_empty(),
            Self::Named(s) => crate::Icon::valid(s),
            Self::Url(url) => url.starts_with("https://") || url.starts_with("data:image/"),
        }
    }
}

impl Rendered {
    /// Resolve before budgeting width. Pass the text to the resolver as a tooltip or fallback.
    pub fn add_to<T>(
        &self,
        row: &mut crate::InlineRow<T>,
        slot: crate::Slot,
        mut resolve: impl FnMut(&Glyph, &str) -> Option<T>,
    ) -> usize {
        let mut count = 0;
        for piece in &self.pieces {
            for glyph in &piece.icons {
                if glyph.image.valid() {
                    if let Some(icon) = resolve(glyph, &piece.text) {
                        count += usize::from(row.push_resolved(slot, icon));
                    }
                }
            }
        }
        count
    }
}

impl DmList {
    pub fn valid(&self) -> bool {
        let mut ids = HashSet::new();
        let mut channels = HashSet::new();
        self.sections.iter().all(|s| {
            !s.id.is_empty()
                && ids.insert(&s.id)
                && s.channels.iter().all(|&id| id != 0 && channels.insert(id))
        })
    }
    /// Reconcile a drag or toggle with the current layout. A stale target mustn't lose a DM.
    pub fn apply(&mut self, event: &DmEvent) -> bool {
        match event {
            DmEvent::ToggleAll if self.collapsible => self.collapsed = !self.collapsed,
            DmEvent::Toggle(id) => {
                let Some(section) = self.sections.iter_mut().find(|s| s.id == *id) else {
                    return false;
                };
                section.collapsed = !section.collapsed;
            }
            DmEvent::MoveSection { id, target, after } => {
                let Some(from) = self.sections.iter().position(|s| s.id == *id) else {
                    return false;
                };
                let Some(to) = self.sections.iter().position(|s| s.id == *target) else {
                    return false;
                };
                if from == to {
                    return false;
                }
                let moved = self.sections.remove(from);
                self.sections
                    .insert(to - usize::from(from < to) + usize::from(*after), moved);
            }
            DmEvent::MoveChannel {
                id,
                section,
                target,
                after,
            } => {
                if *id == 0 || Some(*id) == *target {
                    return false;
                }
                let dest = match section {
                    None if target.is_none() => None,
                    Some(name) => {
                        let Some(i) = self.sections.iter().position(|s| s.id == *name) else {
                            return false;
                        };
                        if target.is_some_and(|t| !self.sections[i].channels.contains(&t)) {
                            return false;
                        }
                        Some(i)
                    }
                    _ => return false,
                };
                for s in &mut self.sections {
                    s.channels.retain(|c| c != id);
                }
                if let Some(i) = dest {
                    let channels = &mut self.sections[i].channels;
                    let at = target
                        .and_then(|t| channels.iter().position(|c| *c == t))
                        .map_or(channels.len(), |pos| pos + usize::from(*after));
                    channels.insert(at, *id);
                }
            }
            _ => return false,
        }
        true
    }
}
