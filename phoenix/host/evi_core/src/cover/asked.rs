//! What plugins want covered, and what a frame has in it.

use std::collections::{HashMap, HashSet};

use evi_plugin::extensions::cover::Area;
use evi_plugin::extensions::Resource;

pub(crate) type Rect = [i32; 4];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A DM's row in the DM list
    Row,
    /// A DM's picture in the server bar
    Bubble,
    /// The bar over a chat
    Header,
    /// A DM's call, which takes the place of that bar
    Call,
    /// The picture viewer's picture, who sent it, and its thumbnails
    Viewer,
}

/// What a frame draws of a channel, in client pixels: what of it shows, and what clips it
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    pub channel: u64,
    pub kind: Kind,
    pub rect: Rect,
    pub clip: Rect,
}

/// What a frame of the main window has boxed, and what may be a tooltip
#[derive(Clone, Debug, Default)]
pub(crate) struct Listed {
    pub marks: Vec<Mark>,
    /// Small panels nothing clips: a tooltip is one
    pub floats: Vec<Rect>,
    pub mouse: Option<(i32, i32)>,
    pub scale: f32,
}

pub(super) type Areas = HashSet<Area>;

/// What plugins want covered
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Want {
    pub(super) always: Areas,
    /// By channel: while that chat is open
    pub(super) chats: HashMap<u64, Areas>,
    /// Chats whose row and bubble are covered, open or not
    pub(super) entries: HashSet<u64>,
}

impl Want {
    pub(super) fn add(&mut self, areas: &[Area], channels: &[std::num::NonZeroU64]) {
        if channels.is_empty() {
            self.always.extend(areas);
        }
        for c in channels {
            if areas.contains(&Area::Entry) {
                self.entries.insert(c.get());
            }
            let open: Areas = areas.iter().filter(|&&a| a != Area::Entry).copied().collect();
            if !open.is_empty() {
                self.chats.entry(c.get()).or_default().extend(open);
            }
        }
    }

    pub(super) fn join(mut self, other: &Want) -> Want {
        self.always.extend(&other.always);
        self.entries.extend(&other.entries);
        for (chat, areas) in &other.chats {
            self.chats.entry(*chat).or_default().extend(areas);
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.always.is_empty() && self.chats.is_empty() && self.entries.is_empty()
    }
}

/// A plugin's `StreamCover`s, and its `CaptureCover`s, which count without a stream too
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Asked {
    pub(super) stream: Want,
    pub(super) ever: Want,
}

impl Asked {
    pub fn of<'a>(resources: impl Iterator<Item = &'a Resource>) -> Asked {
        let mut asked = Asked::default();
        for r in resources {
            match r {
                Resource::StreamCover { areas, channels } => asked.stream.add(areas, channels),
                Resource::CaptureCover { areas, channels } => asked.ever.add(areas, channels),
                _ => {}
            }
        }
        asked
    }

    pub(super) fn join(self, other: &Asked) -> Asked {
        Asked { stream: self.stream.join(&other.stream), ever: self.ever.join(&other.ever) }
    }

    pub fn is_empty(&self) -> bool {
        self.stream.is_empty() && self.ever.is_empty()
    }

    /// The row in the plugin's settings that says so
    pub fn row(&self) -> Option<crate::plugins::UiItem> {
        (!self.is_empty()).then(|| crate::plugins::UiItem::Row { id: "evi.cover".into(), title: "Hides parts of Discord".into(), text: effect(!self.ever.is_empty()).into(), button: None, danger: false, enabled: true })
    }
}

/// What you notice of it. `ever`: without a stream too
pub(crate) fn effect(ever: bool) -> &'static str {
    if ever {
        "They're black in your screenshots, recordings and streams. You still see them."
    } else {
        "They're black in your streams, and in screenshots while you stream. You still see them."
    }
}

#[cfg(test)]
impl From<Want> for Asked {
    fn from(stream: Want) -> Asked {
        Asked { stream, ever: Want::default() }
    }
}
