//! Optional, host-owned extensions. The older `Plugin` callbacks still work as before.
//! Keep the handle: dropping it removes the command, panel or subscription.
//!
//! ```
//! use evi_plugin::{Evi, Plugin};
//! use evi_plugin::extensions::{commands::*, Event, Handle, Reply, Resource};
//!
//! struct Clock { _command: Option<Handle>, evi: Evi }
//! impl Plugin for Clock {
//!     fn new(evi: Evi) -> Self {
//!         let cmd = Command { name: "time".into(), description: "Show the local time".into(), icon: None, shape: Shape::Raw };
//!         Self { _command: evi.register(1, Resource::Command(cmd)).ok(), evi }
//!     }
//!     fn extension(&self, event: Event) -> Reply {
//!         match event {
//!             Event::Run { tag: 1, .. } => Reply::Command(Outcome::Reply(self.evi.now_label())),
//!             _ => Reply::Pass,
//!         }
//!     }
//! }
//! ```
use crate::{data::Filter, push_string, Boxed, Evi, Feature, Here, Host, Plugin, Sink, Str};
use commands::{Command, Invocation, Outcome};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{ffi::c_void, mem::Discriminant, num::NonZeroU64, sync::{Mutex, MutexGuard, TryLockError}};
use ui::*;

pub mod commands;
pub mod cover;
pub mod discord;
pub mod history;
pub mod intl;
pub mod menus;
pub mod on_screen;
pub mod settings;
pub mod stores;
mod style;
pub mod ui;

/// The host can support one part of the interface without taking on the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Capability {
    Views, Decorations, Menus, Composer, Dms, Shortcuts, GlobalShortcuts, Commands, Messages,
    Gateway, Settings, Appearance, Sounds, System, Storage, Media, Voice, Http,
    History, Stores, DiscordOps, StreamCover, OnScreen,
}

impl Capability {
    pub fn name(self) -> &'static str {
        match self {
            Self::Views => "ext.views",
            Self::Decorations => "ext.decorations",
            Self::Menus => "ext.menus",
            Self::Composer => "ext.composer",
            Self::Dms => "ext.dms",
            Self::Shortcuts => "ext.shortcuts",
            Self::GlobalShortcuts => "ext.global_shortcuts",
            Self::Commands => "ext.commands",
            Self::Messages => "ext.messages",
            Self::Gateway => "ext.gateway",
            Self::Settings => "ext.settings",
            Self::Appearance => "ext.appearance",
            Self::Sounds => "ext.sounds",
            Self::System => "ext.system",
            Self::Storage => "ext.storage",
            Self::Media => "ext.media",
            Self::Voice => "ext.voice",
            Self::Http => "ext.http",
            Self::History => "ext.history",
            Self::Stores => "ext.stores",
            Self::DiscordOps => "ext.discord_ops",
            Self::StreamCover => "ext.stream_cover",
            Self::OnScreen => "ext.on_screen",
        }
    }
}

/// Persistent registrations are scoped to one plugin instance, never to the DLL filename.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Resource {
    View { at: Mount, root: Node },
    Decorator { target: Decorate, priority: i32 },
    Menu(MenuEntry),
    /// Order the active account's existing Phoenix DM rows; apply `Event::Dms`, then update.
    DmList(DmList),
    /// Locally pinned guild channels in priority order (no messages or DMs).
    ChannelPins(Vec<crate::links::Destination>),
    Shortcut { keys: Shortcut, global: bool },
    DoubleTap(Option<Modifier>),
    MessageClick,
    /// Scale Phoenix's existing image-viewer interactions without reading images.
    ViewerZoom(ViewerZoom),
    /// First observed voice-state update in a new channel for the confirmed account, however it got
    /// there: joined, moved, or on another device. What you do yourself, leaving too, is
    /// `VOICE_CHANNEL_SELECT` in `Plugin::EVENTS`.
    VoiceJoin,
    Command(Command),
    Subscribe { event: String, filter: Filter },
    Look(Look),
    /// `plugin-alert` controls this plugin's chime; `message1` customizes the standard ping.
    Sound { name: String, mode: SoundMode },
    /// Subscribe to coalesced changes on an account-scoped native store domain.
    StoreSubscribe { store: stores::StoreDomain, filter: stores::StoreFilter },
    /// Override outbound gateway `IDENTIFY` `d.properties` fields (`browser`, `os`, `device`).
    IdentifyProperties {
        #[serde(default)]
        browser: Option<String>,
        #[serde(default)]
        os: Option<String>,
        #[serde(default)]
        device: Option<String>,
    },
    /// While registered, Discord isn't told you're typing: Phoenix skips its "is typing" request.
    /// Drop the handle to show it again. Probe first: only Evis that find that request take it.
    HideTyping,
    /// Keep these areas out of the user's own Go Live stream (see `cover`): always, or with `channels`
    /// only those chats' own.
    StreamCover {
        areas: Vec<cover::Area>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        channels: Vec<NonZeroU64>,
    },
    /// The same, for as long as it's registered and whatever records the screen: a stream, OBS, a clip,
    /// your own screenshots (see `cover`).
    CaptureCover {
        areas: Vec<cover::Area>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        channels: Vec<NonZeroU64>,
    },
    /// Hear where Discord shows these parts of these chats, or of any without `channels` (see
    /// `on_screen`).
    OnScreen {
        parts: Vec<on_screen::Part>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        channels: Vec<NonZeroU64>,
    },
}

impl Resource {
    /// A foreground-only Ctrl+Shift chord. Probe for supported key names.
    pub fn local_shortcut(key: impl Into<String>) -> Self {
        Self::Shortcut { keys: Shortcut { key: key.into(), ctrl: true, shift: true, alt: false }, global: false }
    }

    pub fn capability(&self) -> Capability {
        match self {
            Self::View { .. } => Capability::Views,
            Self::Decorator { .. } => Capability::Decorations,
            Self::Menu(_) => Capability::Menus,
            Self::DmList(_) | Self::ChannelPins(_) => Capability::Dms,
            Self::Shortcut { global: true, .. } => Capability::GlobalShortcuts,
            Self::Shortcut { .. } => Capability::Shortcuts,
            Self::DoubleTap(_) | Self::MessageClick => Capability::Messages,
            Self::ViewerZoom(_) => Capability::Media,
            Self::VoiceJoin => Capability::Voice,
            Self::Command(_) => Capability::Commands,
            Self::Subscribe { .. } | Self::IdentifyProperties { .. } | Self::HideTyping => Capability::Gateway,
            Self::Look(_) => Capability::Appearance,
            Self::Sound { .. } => Capability::Sounds,
            Self::StoreSubscribe { .. } => Capability::Stores,
            Self::StreamCover { .. } | Self::CaptureCover { .. } => Capability::StreamCover,
            Self::OnScreen { .. } => Capability::OnScreen,
        }
    }

    fn mount(&self) -> Option<Discriminant<Mount>> {
        match self {
            Self::View { at, .. } => Some(std::mem::discriminant(at)),
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        let invalid = |msg: &str| Err(Error::Invalid(msg.into()));
        match self {
            Self::View { at, root } => {
                at.validate().map_err(Error::Invalid)?;
                root.validate().and_then(|_| at.takes(root)).map_err(Error::Invalid)
            }
            Self::Command(cmd) => cmd.validate().map_err(Error::Invalid),
            Self::Menu(m) if std::iter::once(&m.row).chain(&m.children).any(|r| r.icon.as_ref().is_some_and(|i| !i.valid())) => {
                invalid("invalid menu icon")
            }
            Self::DmList(list) if !list.valid() => invalid("duplicate or empty DM section or channel"),
            Self::ChannelPins(pins) => {
                let mut seen = std::collections::HashSet::new();
                let ok = pins.len() <= 64
                    && pins.iter().all(|p| p.guild.is_some() && p.message.is_none() && seen.insert(p.channel));
                if ok { Ok(()) } else { invalid("expected up to 64 distinct guild channels") }
            }
            Self::Shortcut { keys, .. } if !keys.valid() => invalid("shortcut needs Ctrl or Alt and a key"),
            Self::Decorator { target: Decorate::Person { place, slot }, .. } if !slot.fits(*place) => {
                invalid("slot missing from row")
            }
            Self::Decorator { target: Decorate::Message { slot }, .. } if !slot.fits(crate::Place::ChatHeader) => {
                invalid("slot missing from row")
            }
            Self::Look(Look::PhoenixFonts { main, mono })
                if [main, mono].iter().any(|s| s.len() > 23 || s.contains(char::is_control)) =>
            {
                invalid("font family names must be at most 23 UTF-8 bytes without control characters")
            }
            Self::StreamCover { areas, channels } | Self::CaptureCover { areas, channels } if !cover::valid(areas, channels) => {
                invalid("expected distinct chats, with areas of the open chat")
            }
            Self::OnScreen { parts, channels } if !on_screen::valid(parts, channels) => invalid("expected distinct parts, and up to 200 distinct chats"),
            Self::Sound { name, .. } if name.trim().is_empty() => invalid("sound name cannot be empty"),
            Self::Sound { mode: SoundMode::Notification { volume, .. }, .. } if *volume > 100 => {
                invalid("volume cannot exceed Phoenix's level")
            }
            Self::ViewerZoom(z) if !(110..=800).contains(&z.first) || !(10..=500).contains(&z.wheel) => {
                invalid("viewer zoom or wheel speed outside bounds")
            }
            Self::Subscribe { event, .. }
                if event.is_empty()
                    || event.len() > 96
                    || !event.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') =>
            {
                invalid("expected a single gateway event name")
            }
            Self::IdentifyProperties { browser, os, device } => {
                let fields = [browser.as_deref(), os.as_deref(), device.as_deref()];
                if fields.iter().all(Option::is_none) {
                    return invalid("identify properties require at least one field");
                }
                for value in fields.into_iter().flatten() {
                    if value.is_empty()
                        || value.len() > 64
                        || !value.bytes().all(|b| (0x20..=0x7e).contains(&b))
                    {
                        return invalid("identify property values must be 1 to 64 printable ASCII bytes");
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Look {
    Theme(String),
    Css(String),
    /// Host panel typography, retained for existing plugins.
    Fonts { main: String, mono: String },
    /// Phoenix text and code faces (installed family names, <= 23 UTF-8 bytes).
    PhoenixFonts { main: String, mono: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SoundMode {
    Mute,
    /// In-memory PCM imported by the current user for `plugin-alert`.
    Imported,
    /// Built-in Phoenix message tone at 0–100% of the client's chosen level.
    Notification { tone: MessageTone, volume: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MessageTone { Current, Message2, Message3, Mention2, Mention3, Success }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Modifier { Ctrl, Shift }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Voice { ToggleMute, ToggleDeafen, Leave }

/// One-shot requests. A queued action reports its result with `Event::Completed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Action {
    Choose { title: String, message: String, choices: Vec<Choice> },
    /// `Evi::insert_text`, with `Event::Completed` once the text is in the box or why it isn't.
    InsertComposer(String),
    /// Right after the user's click on something of the plugin's own it copies at once. Any other
    /// time Evi asks first.
    Copy(String),
    OpenUrl(String),
    OpenImage(String),
    Notify { title: String, body: String, sticky: bool },
    /// Ask the user for a Windows hotkey; register the returned `Shortcut` within 5 seconds.
    RecordShortcut,
    SetSetting { key: String, value: Value },
    /// Reviewed Windows sound chooser. Completion contains no filename or audio data.
    ImportSound(String),
    OpenThemesFolder,
    Voice(Voice),
    OpenSharePicker,
    /// `hosts` narrows `Plugin::HOSTS`. It must never add a destination.
    Fetch { request: crate::Request, hosts: Vec<String> },
    /// Open a chat or a message in Phoenix. Only right after the user's click on something of the
    /// plugin's own: a button in its dialog, settings or a menu, or its header or message box icon.
    Navigate(crate::links::Destination),
    /// Open a person's profile in Phoenix, under the same rule as `Navigate`.
    OpenProfile(NonZeroU64),
    /// Prompt the user with a native save dialog and write UTF-8 text to their chosen file.
    SaveFile { default_name: String, extension: String, content: String, reveal: bool },
    /// Execute a narrow, confirmation- and rate-limit-gated Discord operation.
    DiscordOp(discord::DiscordOp),
    /// Start an async, cancellable channel history or pin fetch (reports via `HistoryProgress`/`HistoryPage`/`HistoryDone`).
    HistoryFetch(history::HistoryRequest),
    /// Start an async, cancellable message search job.
    HistorySearch(history::SearchQuery),
    /// Cancel an in-flight history or search job previously started with `tag`.
    HistoryCancel { tag: u32 },
    /// `Evi::set_draft`, with `Event::Completed` once the box has it or why it doesn't.
    ReplaceComposer(String),
}

impl Action {
    pub fn capability(&self) -> Capability {
        match self {
            Self::Choose { .. } => Capability::Views,
            Self::InsertComposer(_) | Self::ReplaceComposer(_) => Capability::Composer,
            Self::Copy(_) | Self::Notify { .. } | Self::Navigate(_) | Self::OpenProfile(_)
            | Self::SaveFile { .. } => Capability::System,
            Self::OpenImage(_) => Capability::Media,
            Self::OpenUrl(_) | Self::Fetch { .. } => Capability::Http,
            Self::RecordShortcut => Capability::GlobalShortcuts,
            Self::SetSetting { .. } => Capability::Settings,
            Self::ImportSound(_) => Capability::Sounds,
            Self::OpenThemesFolder => Capability::Appearance,
            Self::Voice(_) | Self::OpenSharePicker => Capability::Voice,
            Self::DiscordOp(_) => Capability::DiscordOps,
            Self::HistoryFetch(_) | Self::HistorySearch(_) | Self::HistoryCancel { .. } => Capability::History,
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        match self {
            Self::SaveFile { default_name, extension, content, .. } => {
                let trimmed = default_name.trim();
                let bad_name = trimmed.is_empty()
                    || default_name.len() > 128
                    || trimmed == "."
                    || trimmed == ".."
                    || default_name.starts_with('.')
                    || default_name.ends_with('.')
                    || default_name.contains("..")
                    || default_name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'));
                let bad_ext = extension.is_empty()
                    || extension.len() > 16
                    || !extension.bytes().all(|b| b.is_ascii_alphanumeric());
                if bad_name || bad_ext {
                    return Err(Error::Invalid("invalid save file name or extension".into()));
                }
                if content.len() > 50 * 1024 * 1024 {
                    return Err(Error::Invalid("save file content exceeds 50 MiB limit".into()));
                }
                Ok(())
            }
            Self::DiscordOp(op) => op.validate().map_err(Error::Invalid),
            Self::HistoryFetch(req) => req.validate().map_err(Error::Invalid),
            Self::HistorySearch(q) => q.validate().map_err(Error::Invalid),
            _ => Ok(()),
        }
    }
}

/// Reads return a JSON value, with `null` for a missing item. Keep slow work off the UI thread.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Query {
    Version,
    LocalOffset(u64),
    /// Windows' region ("de-DE"), which Discord on the desktop writes dates and numbers by. Its
    /// language is another setting (`UserSettings::locale`).
    Region,
    /// Dates, numbers and lists in `language` ("de", or Windows' region without one), as `Intl` writes
    /// them on the desktop: a `Vec<String>` in the same order (see `intl`).
    Format { language: Option<String>, formats: Vec<intl::Format> },
    /// Snapshot of Ctrl, Alt and Shift while Phoenix has focus. No character keys.
    KeysHeld,
    StorageKeys,
    Setting(String),
    Themes,
    Fonts,
    SoundNames,
    OnlineFriends,
    DrawnMessage(u64),
    InlineMarks { user: u64, place: crate::Place },
    /// Recent public Tenor tiles shown with the native favorite star (`Vec<Gif>`).
    FavoriteGifs,
    /// Account-scoped single entity lookup from Phoenix's native stores.
    Entity(stores::EntityLookup),
    /// Account-scoped batch entity lookup (`Vec<Option<Value>>` in request order).
    Entities(stores::BatchEntityLookup),
    /// Account-scoped snapshot of a native store domain.
    StoreSnapshot(stores::StoreKind),
    /// Synchronous cache-only history lookup (`HistoryPage`, bounded).
    History(history::HistoryRequest),
    /// Synchronous cache-only / FTS5 local search (`HistoryPage`, bounded).
    HistorySearch(history::SearchQuery),
    /// Whether another installed plugin ID is currently enabled (`bool`).
    PluginEnabled(String),
    /// How far a time zone ("Europe/Berlin", or this PC's own without one) is ahead of UTC, from then until
    /// two years from now: an `intl::TimeZone`. `Error::Missing` for one Windows doesn't know.
    TimeZone { id: Option<String>, since_ms: i64 },
    /// For each of up to 256 texts a key: keys compared as strings (`str::cmp`) sort as the desktop's
    /// `Intl.Collator` does for names, with `sensitivity: "base"` and `numeric: true` ("a2" before "A10",
    /// "\u{e9}" with "e"). `language` as for `Format`, and the same for every text you sort together.
    SortKeys { language: Option<String>, texts: Vec<String> },
    /// What the user's stream shows and what's covered in it (`CoverState`).
    StreamCover,
}

impl Query {
    pub fn capability(&self) -> Capability {
        match self {
            Self::Version | Self::LocalOffset(_) | Self::Region | Self::Format { .. } | Self::KeysHeld | Self::PluginEnabled(_) | Self::TimeZone { .. } | Self::SortKeys { .. } => Capability::System,
            Self::StorageKeys => Capability::Storage,
            Self::Setting(_) => Capability::Settings,
            Self::Themes | Self::Fonts => Capability::Appearance,
            Self::SoundNames => Capability::Sounds,
            Self::OnlineFriends => Capability::Gateway,
            Self::DrawnMessage(_) => Capability::Messages,
            Self::InlineMarks { .. } => Capability::Decorations,
            Self::FavoriteGifs => Capability::Media,
            Self::Entity(_) | Self::Entities(_) | Self::StoreSnapshot(_) => Capability::Stores,
            Self::History(_) | Self::HistorySearch(_) => Capability::History,
            Self::StreamCover => Capability::StreamCover,
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        match self {
            Self::Format { language, formats } if !intl::valid(language.as_deref(), formats) => Err(Error::Invalid("a language, a date or a number Evi can't write".into())),
            Self::TimeZone { id: Some(id), .. } if !intl::zone_valid(id) => Err(Error::Invalid("not a time zone's name".into())),
            Self::SortKeys { language, texts } if !intl::sortable(language.as_deref(), texts) => Err(Error::Invalid("a language or a text Evi can't sort by".into())),
            Self::Entity(lookup) => lookup.validate().map_err(Error::Invalid),
            Self::Entities(batch) => batch.validate().map_err(Error::Invalid),
            Self::StoreSnapshot(kind) => kind.validate().map_err(Error::Invalid),
            Self::History(req) => {
                req.validate().map_err(Error::Invalid)?;
                if req.policy != history::FetchPolicy::CacheOnly {
                    return Err(Error::Invalid("synchronous Query::History requires FetchPolicy::CacheOnly".into()));
                }
                Ok(())
            }
            Self::HistorySearch(q) => {
                q.validate().map_err(Error::Invalid)?;
                if q.policy != history::FetchPolicy::CacheOnly {
                    return Err(Error::Invalid("synchronous Query::HistorySearch requires FetchPolicy::CacheOnly".into()));
                }
                Ok(())
            }
            Self::PluginEnabled(id)
                if id.is_empty() || id.len() > 64 || id.contains(['/', '\\', '.', ':']) || id.chars().any(char::is_control) =>
            {
                Err(Error::Invalid("invalid plugin id".into()))
            }
            _ => Ok(()),
        }
    }
}

/// Position of a conversation toolbar action (physical pixels relative to `window`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderAnchor {
    pub window: u64,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Input {
    Press,
    /// Return `Reply::Handled` to show your own UI, or `Reply::Pass` to open the plugin panel.
    Header(HeaderAnchor),
    Input(String),
    Submit(String),
    Toggled(bool),
    Selected(String),
    Slider(f64),
    Range(f64, f64),
    /// Picked in a `Widget::Date`'s calendar
    Day(Day),
    /// The room inside a box with `tell_size`, in px
    Size { width: f32, height: f32 },
    /// The user closed the window this root is of (not `Evi::hide`)
    Closed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gif {
    pub url: String,
    pub src: Option<String>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MenuEvent { Visible, Children, Pressed(Option<u32>) }

/// Host to plugin. `tag` is the plugin's own registration or request tag; `node` is local to a view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Event {
    /// A confirmed account is now visible. Zero clears account-specific state.
    AccountChanged(u64),
    Shortcut { tag: u32 },
    Setting { key: String, value: Value },
    Input { tag: u32, node: u32, input: Input, here: Option<Here> },
    Render { tag: u32, id: u64 },
    Menu {
        tag: u32,
        event: MenuEvent,
        target: Menu,
        id: u64,
        /// On a message action, only IDs from the clicked target (`id`, `channel_id`, `guild_id`).
        message: Option<Value>,
        /// The DM whose menu it is: for a person's or a group's, opened on it in the DM list
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dm: Option<u64>,
    },
    /// A named command returned by a dynamic Phoenix menu (key is never a row index).
    MenuCommand { tag: u32, target: Menu, id: u64, command: String, message: Option<Value> },
    /// A static `Menu::Gif` entry was chosen on a public picker result.
    Gif { tag: u32, gif: Gif },
    DoubleTap { tag: u32, message: Value },
    MessageClick { tag: u32, message: Value },
    /// A click on the icon a `Rendered::clickable` decorator gave `user`. It counts as a press, as
    /// for `Action::Navigate` and `Evi::voice`. A double click comes as two events, the first with
    /// `double` false: wait with a timer if a single click does something else. `piece` counts in
    /// `Rendered::pieces` from 0.
    IconClick { tag: u32, user: u64, piece: u32, double: bool },
    /// In `user`'s `Rendered::popup`. A click there counts as a press about them alone.
    PopupInput { tag: u32, user: u64, node: u32, input: Input },
    VoiceJoin { tag: u32, channel: u64 },
    Dms { tag: u32, event: DmEvent },
    /// Move to the front of the local list, or remove this pin.
    ChannelPin { tag: u32, channel: crate::links::Destination, pinned: bool },
    Run { tag: u32, call: Invocation, here: Option<Here> },
    Suggest { tag: u32, call: Invocation, parameter: String, typed: String, here: Option<Here> },
    Gateway { tag: u32, payload: crate::data::Payload },
    Completed { tag: u32, result: Result<Value, Error> },
    /// Coalesced notification for a `Resource::StoreSubscribe` registration.
    StoreChanged { tag: u32, store: stores::StoreDomain, ids: Vec<u64>, reset: bool },
    /// Throttled progress update for an in-flight `Action::HistoryFetch` or `Action::HistorySearch`.
    HistoryProgress { tag: u32, progress: history::HistoryProgress },
    /// Incremental page streamed during an async history or search job.
    HistoryPage { tag: u32, page: history::HistoryPage },
    /// Terminal completion event for an async history or search job.
    HistoryDone { tag: u32, result: Result<history::HistoryResult, Error> },
    /// As `Render`, for a `Decorate::Message` decorator: `user` wrote `message`. Asked while the row is
    /// drawn, once until it's invalidated.
    RenderMessage { tag: u32, message: u64, user: u64 },
    /// For `Resource::StreamCover` and `CaptureCover`: a stream of the user's began, ended or shows
    /// something else now, or what's covered changed.
    StreamCover { tag: u32, state: cover::CoverState },
    /// For `Resource::OnScreen`: all of it that's on the screen, by part and from top to bottom.
    OnScreen { tag: u32, shown: Vec<on_screen::Shown> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Reply {
    Pass,
    Handled,
    Hidden,
    Cancel,
    Render(Rendered),
    Children(Vec<Choice>),
    /// Nested, lazily drawn Phoenix rows, in response to `MenuEvent::Children`.
    MenuTree(Vec<menus::Row>),
    /// Ask Phoenix to open the current channel's + menu (foreground local shortcut only).
    OpenChannelActions,
    Command(Outcome),
    Suggestions(Vec<(String, String)>),
    /// As `MenuTree`, with the rows in the menu itself, up to 8, instead of a submenu with the entry's label
    MenuRows(Vec<menus::Row>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Error { Unsupported, Refused, Taken, Missing, Invalid(String), Failed(String), Protocol }

/// Wire types shared with the host. One request, one reply, no borrowed memory after return.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Call {
    /// Query one concrete registration without installing it.
    Probe(Resource),
    /// Check operation support without reading data or queuing work.
    ProbeAction(Action),
    ProbeQuery(Query),
    Register { tag: u32, resource: Resource },
    Update { id: NonZeroU64, resource: Resource },
    Invalidate { id: NonZeroU64, item: Option<u64> },
    Release(NonZeroU64),
    Read(Query),
    Perform { tag: u32, action: Action },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Answer { Ok, Registered(NonZeroU64), Data(Value), Error(Error) }

impl Call {
    /// A release only removes a resource owned by this plugin; it must work after revocation.
    pub fn capability(&self) -> Option<Capability> {
        match self {
            Self::Release(_) => None,
            Self::Probe(r) | Self::Register { resource: r, .. } | Self::Update { resource: r, .. } => Some(r.capability()),
            Self::Invalidate { .. } => Some(Capability::Decorations),
            Self::ProbeAction(a) | Self::Perform { action: a, .. } => Some(a.capability()),
            Self::ProbeQuery(q) | Self::Read(q) => Some(q.capability()),
        }
    }
}

pub type Exchange = unsafe extern "C" fn(*mut c_void, Str, *mut c_void, Sink);

impl Evi {
    fn exchange(self) -> Option<Exchange> {
        if !self.host_has(std::mem::offset_of!(Host, extension)) || !self.has(Feature::Extensions) {
            return None;
        }
        unsafe { (*self.host).extension }
    }

    pub fn supports(self, cap: Capability) -> bool {
        self.exchange().is_some() && unsafe { ((*self.host).has)((*self.host).ctx, Str::new(cap.name())) }
    }

    fn call(self, call: Call) -> Result<Answer, Error> {
        let send = self.exchange().ok_or(Error::Unsupported)?;
        if call.capability().is_some_and(|c| !unsafe { ((*self.host).has)((*self.host).ctx, Str::new(c.name())) }) {
            return Err(Error::Unsupported);
        }
        let json = serde_json::to_string(&call).map_err(|_| Error::Protocol)?;
        let mut lines: Vec<String> = Vec::new();
        unsafe { send((*self.host).ctx, Str::new(&json), std::ptr::from_mut(&mut lines).cast(), push_string) };
        let [line] = lines.as_slice() else { return Err(Error::Protocol) };
        match serde_json::from_str(line).map_err(|_| Error::Protocol)? {
            Answer::Error(e) => Err(e),
            answer => Ok(answer),
        }
    }

    fn expect_ok(self, call: Call) -> Result<(), Error> {
        match self.call(call)? {
            Answer::Ok => Ok(()),
            _ => Err(Error::Protocol),
        }
    }

    /// Check whether a concrete registration is accepted without installing it. An older Evi answers
    /// `Error::Protocol` for a resource, a field or a size it doesn't know, and `Error::Unsupported` for
    /// what it knows but can't do here: take either as no. `Error::Invalid` says what's wrong with it. For an
    /// icon in `Mount::HeaderActions` or `Mount::ComposerActions` that's what Evi would leave out of its look.
    pub fn probe(self, resource: &Resource) -> Result<(), Error> {
        resource.validate()?;
        self.expect_ok(Call::Probe(resource.clone()))
    }

    /// Check operation support without opening UI, making requests, or writing settings.
    pub fn probe_action(self, action: &Action) -> Result<(), Error> {
        action.validate()?;
        self.expect_ok(Call::ProbeAction(action.clone()))
    }

    /// Check whether this query exists without reading its result.
    pub fn probe_query(self, query: &Query) -> Result<(), Error> {
        query.validate()?;
        self.expect_ok(Call::ProbeQuery(query.clone()))
    }

    pub fn register(self, tag: u32, resource: Resource) -> Result<Handle, Error> {
        resource.validate()?;
        let (cap, kind, mount) = (resource.capability(), std::mem::discriminant(&resource), resource.mount());
        match self.call(Call::Register { tag, resource })? {
            Answer::Registered(id) => Ok(Handle { evi: self, cap, kind, mount, id }),
            _ => Err(Error::Protocol),
        }
    }

    /// Register each resource, keeping only the handles the host accepted.
    pub fn register_all(self, items: impl IntoIterator<Item = (u32, Resource)>) -> Vec<Handle> {
        items.into_iter().filter_map(|(tag, r)| self.register(tag, r).ok()).collect()
    }

    /// Resolve inline marks for a user row (excludes the caller).
    pub fn inline_row(self, user: u64, place: crate::Place) -> Result<crate::InlineRow<InlineIcon>, Error> {
        let icons: Vec<InlineIcon> = self.query(Query::InlineMarks { user, place })?;
        let mut row = crate::InlineRow::new(place);
        for icon in icons {
            row.push_resolved(icon.slot, icon);
        }
        Ok(row)
    }

    pub fn query<T: serde::de::DeserializeOwned>(self, query: Query) -> Result<T, Error> {
        query.validate()?;
        match self.call(Call::Read(query))? {
            Answer::Data(value) => serde_json::from_value(value).map_err(|_| Error::Protocol),
            _ => Err(Error::Protocol),
        }
    }

    pub fn perform(self, tag: u32, action: Action) -> Result<(), Error> {
        action.validate()?;
        self.expect_ok(Call::Perform { tag, action })
    }

    /// Look up one typed entity from the confirmed account's native stores.
    pub fn entity<T: serde::de::DeserializeOwned>(self, lookup: stores::EntityLookup) -> Result<Option<T>, Error> {
        self.query(Query::Entity(lookup))
    }

    /// Dates, numbers and lists in a language (see `intl`), Windows' region without one
    pub fn format(self, language: Option<&str>, formats: Vec<intl::Format>) -> Result<Vec<String>, Error> {
        self.query(Query::Format { language: language.map(str::to_owned), formats })
    }

    /// A time zone's offsets since then, this PC's own without an `id`. Not while something is drawn.
    pub fn time_zone(self, id: Option<&str>, since_ms: i64) -> Result<intl::TimeZone, Error> {
        self.query(Query::TimeZone { id: id.map(str::to_owned), since_ms })
    }

    /// See `Query::SortKeys`
    pub fn sort_keys(self, language: Option<&str>, texts: Vec<String>) -> Result<Vec<String>, Error> {
        self.query(Query::SortKeys { language: language.map(str::to_owned), texts })
    }

    /// Read a typed snapshot from the confirmed account's native stores.
    pub fn store_snapshot<T: serde::de::DeserializeOwned>(self, kind: stores::StoreKind) -> Result<T, Error> {
        self.query(Query::StoreSnapshot(kind))
    }

    /// Synchronous cache-only history lookup. Forces `FetchPolicy::CacheOnly`.
    pub fn history_cached(self, request: history::HistoryRequest) -> Result<history::HistoryPage, Error> {
        self.query(Query::History(request.policy(history::FetchPolicy::CacheOnly)))
    }

    /// Start an async, cancellable history fetch job.
    pub fn history_fetch(self, tag: u32, request: history::HistoryRequest) -> Result<(), Error> {
        self.perform(tag, Action::HistoryFetch(request))
    }

    /// Start an async, cancellable message search job.
    pub fn history_search(self, tag: u32, query: history::SearchQuery) -> Result<(), Error> {
        self.perform(tag, Action::HistorySearch(query))
    }

    /// Cancel an in-flight history or search job started under `tag`.
    pub fn history_cancel(self, tag: u32) -> Result<(), Error> {
        self.perform(tag, Action::HistoryCancel { tag })
    }

    /// Request a typed, policy-gated Discord operation.
    pub fn discord_op(self, tag: u32, op: discord::DiscordOp) -> Result<(), Error> {
        self.perform(tag, Action::DiscordOp(op))
    }

    /// Open a chat or a message, right after the user's click on something of the plugin's own.
    pub fn navigate(self, tag: u32, destination: crate::links::Destination) -> Result<(), Error> {
        self.perform(tag, Action::Navigate(destination))
    }

    /// Open a person's profile, right after the user's click on something of the plugin's own.
    pub fn open_profile(self, tag: u32, user: NonZeroU64) -> Result<(), Error> {
        self.perform(tag, Action::OpenProfile(user))
    }

    /// Prompt the user to save UTF-8 text to a file via a host-owned dialog.
    pub fn save_file(
        self,
        tag: u32,
        default_name: impl Into<String>,
        extension: impl Into<String>,
        content: impl Into<String>,
        reveal: bool,
    ) -> Result<(), Error> {
        self.perform(
            tag,
            Action::SaveFile {
                default_name: default_name.into(),
                extension: extension.into(),
                content: content.into(),
                reveal,
            },
        )
    }

    /// Check whether another installed plugin ID is currently enabled.
    pub fn plugin_enabled(self, id: impl Into<String>) -> Result<bool, Error> {
        self.query(Query::PluginEnabled(id.into()))
    }
}

#[must_use = "dropping this handle removes the registration"]
pub struct Handle {
    evi: Evi,
    cap: Capability,
    kind: Discriminant<Resource>,
    mount: Option<Discriminant<Mount>>,
    id: NonZeroU64,
}

impl Handle {
    pub fn update(&self, resource: Resource) -> Result<(), Error> {
        if self.cap != resource.capability()
            || self.kind != std::mem::discriminant(&resource)
            || self.mount != resource.mount()
        {
            return Err(Error::Invalid("different resource kind".into()));
        }
        resource.validate()?;
        self.evi.expect_ok(Call::Update { id: self.id, resource })
    }

    pub fn invalidate(&self, item: Option<u64>) -> Result<(), Error> {
        if self.cap != Capability::Decorations {
            return Err(Error::Invalid("not a decorator".into()));
        }
        self.evi.expect_ok(Call::Invalidate { id: self.id, item })
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.evi.call(Call::Release(self.id));
    }
}

/// Per-account plugin state with poison recovery, non-blocking UI reads, and
/// serialized persistence with pre/post `account_id()` verification.
pub struct AccountStore<T> {
    state: Mutex<Option<(NonZeroU64, T)>>,
    write: Mutex<()>,
}

impl<T> Default for AccountStore<T> {
    fn default() -> Self { Self::new() }
}

impl<T> AccountStore<T> {
    pub const fn new() -> Self { Self { state: Mutex::new(None), write: Mutex::new(()) } }

    fn lock(&self) -> MutexGuard<'_, Option<(NonZeroU64, T)>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Handle `Event::AccountChanged(id)`: clears on `0`, or reloads via `load(evi, account)`.
    pub fn account_changed(&self, evi: Evi, id: u64, load: impl FnOnce(Evi, NonZeroU64) -> T) -> Option<NonZeroU64> {
        let next = NonZeroU64::new(id).map(|account| (account, load(evi, account)));
        let account = next.as_ref().map(|(a, _)| *a);
        *self.lock() = next;
        account
    }

    pub fn clear(&self) { *self.lock() = None; }

    /// Non-blocking access for UI/menu/layout callbacks (`try_lock`).
    pub fn try_with<R>(&self, f: impl FnOnce(NonZeroU64, &T) -> R) -> Option<R> {
        let guard = match self.state.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        guard.as_ref().map(|(a, v)| f(*a, v))
    }

    /// Blocking read/mutate for non-UI paths (clicks, timers, completions).
    pub fn with_mut<R>(&self, f: impl FnOnce(NonZeroU64, &mut T) -> R) -> Option<R> {
        self.lock().as_mut().map(|(a, v)| f(*a, v))
    }

    /// Prepare under lock, persist outside lock with pre/post `account_id()` checks, then commit.
    pub fn save_with<R>(
        &self,
        evi: Evi,
        prepare: impl FnOnce(NonZeroU64, &T) -> Option<R>,
        persist: impl FnOnce(NonZeroU64, &R) -> bool,
        commit: impl FnOnce(&mut T, R),
    ) -> bool {
        let _write = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let Some(before) = evi.account_id() else { return false };
        let Some(candidate) = self.lock().as_ref().filter(|(a, _)| *a == before).and_then(|(_, v)| prepare(before, v))
        else {
            return false;
        };
        if evi.account_id() != Some(before) || !persist(before, &candidate) || evi.account_id() != Some(before) {
            return false;
        }
        let mut guard = self.lock();
        let Some((_, value)) = guard.as_mut().filter(|(a, _)| *a == before) else { return false };
        commit(value, candidate);
        true
    }
}

pub(super) unsafe extern "C" fn receive<P: Plugin>(state: *mut c_void, json: Str, sink: *mut c_void, push: Sink) {
    let b = &*(state as *const Boxed<P>);
    b.guard("extension", || {
        let Ok(event) = serde_json::from_str::<Event>(json.get()) else { return };
        if let Ok(reply) = serde_json::to_string(&b.plugin.extension(event)) {
            push(sink, Str::new(&reply));
        }
    });
}

#[cfg(test)]
mod tests;
