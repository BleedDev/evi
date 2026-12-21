//! Actions for Phoenix's own menus. The host supplies labels and values for
//! clipboard and navigation actions. They only run on an actual selection.
use crate::links::Destination;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Clip {
    Id(NonZeroU64),
    Timestamp {
        id: NonZeroU64,
        relative: bool,
    },
    Link(Destination),
    Profile(NonZeroU64),
    GuildWidget(NonZeroU64),
    /// A public Tenor share or direct GIF link. No signed or arbitrary URLs.
    Gif(String),
}

/// A unique command key identifies an operation, even if two labels match.
/// A tree can have 32 siblings per level and 192 rows total. Keep it shallow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Row {
    Command {
        key: String,
        label: String,
        detail: Option<String>,
        danger: bool,
        checked: Option<bool>,
    },
    Group {
        label: String,
        detail: Option<String>,
        children: Vec<Row>,
    },
    Copy(Clip),
    Jump(Destination),
    /// Phoenix supplies exact Ctrl+Shift+Fn choices. On selection receive
    /// Event::Completed and register the returned Shortcut within five seconds.
    WindowsShortcut {
        tag: u32,
    },
    /// Open the system chooser after a real menu click. Only the host sees
    /// the path and audio. The completion reports success or cancellation.
    ImportSound {
        tag: u32,
        name: String,
    },
    /// Host settings for all plugin alerts. The host supplies every label and action.
    AlertSettings,
    /// Show a declared switch or select option as Phoenix checkable rows.
    /// Changes use the regular settings validator and Event::Completed.
    Setting {
        tag: u32,
        key: String,
    },
}
impl Row {
    pub fn setting(tag: u32, key: impl Into<String>) -> Self {
        Self::Setting { tag, key: key.into() }
    }
    pub fn command(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self::Command {
            key: key.into(),
            label: label.into(),
            detail: None,
            danger: false,
            checked: None,
        }
    }
    pub fn group(label: impl Into<String>, children: Vec<Row>) -> Self {
        Self::Group {
            label: label.into(),
            detail: None,
            children,
        }
    }
    pub fn detail(mut self, s: impl Into<String>) -> Self {
        if let Self::Command { detail, .. } | Self::Group { detail, .. } = &mut self {
            *detail = Some(s.into())
        }
        self
    }
    pub fn danger(mut self) -> Self {
        if let Self::Command { danger, .. } = &mut self {
            *danger = true;
        }
        self
    }
    pub fn checked(mut self, value: bool) -> Self {
        if let Self::Command { checked, .. } = &mut self {
            *checked = Some(value);
        }
        self
    }
    pub fn timestamps(id: NonZeroU64) -> [Self; 2] {
        [false, true].map(|relative| Self::Copy(Clip::Timestamp { id, relative }))
    }
}
