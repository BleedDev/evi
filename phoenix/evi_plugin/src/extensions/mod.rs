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
//!         let command = Command {
//!             name: "time".into(), description: "Show the local time".into(),
//!             icon: None, shape: Shape::Raw,
//!         };
//!         let handle = evi.register(1, Resource::Command(command)).ok();
//!         Self { _command: handle, evi }
//!     }
//!     fn extension(&self, event: Event) -> Reply {
//!         match event {
//!             Event::Run { tag: 1, .. } => Reply::Command(Outcome::Reply(self.evi.now_label())),
//!             _ => Reply::Pass,
//!         }
//!     }
//! }
//! ```
use crate::{data::Filter, Boxed, Evi, Feature, Here, Host, Plugin, Sink, Str};
use commands::{Command, Invocation, Outcome};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{ffi::c_void, num::NonZeroU64};
use ui::*;

pub mod commands;
pub mod registry;
pub mod settings;
pub mod ui;

/// The host can support one part of the interface without taking on the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Views,
    Decorations,
    Menus,
    Composer,
    Profiles,
    Dms,
    Shortcuts,
    GlobalShortcuts,
    Commands,
    Messages,
    Gateway,
    Settings,
    Appearance,
    Sounds,
    Tweaks,
    System,
    Storage,
    Media,
    Voice,
    Http,
}
impl Capability {
    pub fn name(self) -> &'static str {
        match self {
            Self::Views => "ext.views",
            Self::Decorations => "ext.decorations",
            Self::Menus => "ext.menus",
            Self::Composer => "ext.composer",
            Self::Profiles => "ext.profiles",
            Self::Dms => "ext.dms",
            Self::Shortcuts => "ext.shortcuts",
            Self::GlobalShortcuts => "ext.global_shortcuts",
            Self::Commands => "ext.commands",
            Self::Messages => "ext.messages",
            Self::Gateway => "ext.gateway",
            Self::Settings => "ext.settings",
            Self::Appearance => "ext.appearance",
            Self::Sounds => "ext.sounds",
            Self::Tweaks => "ext.tweaks",
            Self::System => "ext.system",
            Self::Storage => "ext.storage",
            Self::Media => "ext.media",
            Self::Voice => "ext.voice",
            Self::Http => "ext.http",
        }
    }
}

/// Persistent registrations are scoped to one plugin instance, never to the DLL filename.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    View {
        at: Mount,
        root: Node,
    },
    Decorator {
        target: Decorate,
        priority: i32,
    },
    Menu(MenuEntry),
    UserPanel(Option<UserPanel>),
    DmList(DmList),
    FolderIcon {
        folder: u64,
        image: Image,
    },
    Completions(Vec<(String, String)>),
    Fold {
        singular: String,
        plural: String,
        messages: Vec<u64>,
    },
    Shortcut {
        keys: Shortcut,
        global: bool,
    },
    DoubleTap(Option<Modifier>),
    MessageClick,
    EditedClick,
    ImageLens(Lens),
    VoiceJoin,
    BeforeSend,
    EmojiPick,
    StickerPick,
    Command(Command),
    Subscribe {
        event: String,
        filter: Filter,
    },
    Look(Look),
    Sound {
        name: String,
        mode: SoundMode,
    },
    Hold(settings::Hold),
}

impl Resource {
    pub fn capability(&self) -> Capability {
        match self {
            Self::View {
                at: Mount::ProfileTab { .. } | Mount::ProfileSection { .. },
                ..
            } => Capability::Profiles,
            Self::View { .. } | Self::UserPanel(_) | Self::FolderIcon { .. } => Capability::Views,
            Self::Decorator { .. } => Capability::Decorations,
            Self::Menu(_) => Capability::Menus,
            Self::DmList(_) => Capability::Dms,
            Self::Shortcut { global: true, .. } => Capability::GlobalShortcuts,
            Self::Shortcut { .. } => Capability::Shortcuts,
            Self::Completions(_) | Self::BeforeSend | Self::EmojiPick | Self::StickerPick => {
                Capability::Composer
            }
            Self::DoubleTap(_) | Self::MessageClick | Self::EditedClick | Self::Fold { .. } => {
                Capability::Messages
            }
            Self::ImageLens(_) => Capability::Media,
            Self::VoiceJoin => Capability::Voice,
            Self::Command(_) => Capability::Commands,
            Self::Subscribe { .. } => Capability::Gateway,
            Self::Look(_) => Capability::Appearance,
            Self::Sound { .. } => Capability::Sounds,
            Self::Hold(_) => Capability::Tweaks,
        }
    }
    pub fn validate(&self) -> Result<(), Error> {
        match self {
            Self::View { root, .. } => root.validate().map_err(Error::Invalid),
            Self::Menu(menu)
                if std::iter::once(&menu.row)
                    .chain(&menu.children)
                    .any(|row| row.icon.as_ref().is_some_and(|icon| !icon.valid())) =>
            {
                Err(Error::Invalid("invalid menu icon".into()))
            }
            Self::FolderIcon { image, .. } if !image.valid() => {
                Err(Error::Invalid("invalid folder icon".into()))
            }
            Self::UserPanel(Some(p))
                if p.image
                    .iter()
                    .chain(p.buttons.iter().filter_map(|b| b.icon.as_ref()))
                    .any(|image| !image.valid()) =>
            {
                Err(Error::Invalid("invalid panel image".into()))
            }
            Self::DmList(list) if !list.valid() => Err(Error::Invalid(
                "duplicate or empty DM section or channel".into(),
            )),
            Self::Command(cmd) => cmd.validate().map_err(Error::Invalid),
            Self::Shortcut { keys, global }
                if keys.key.trim().is_empty() || (!global && !keys.valid()) =>
            {
                Err(Error::Invalid(
                    "shortcut needs Ctrl or Alt and a key".into(),
                ))
            }
            Self::Decorator {
                target: Decorate::Person { place, slot },
                ..
            } if !slot.fits(*place) => Err(Error::Invalid("slot missing from row".into())),
            Self::ImageLens(lens)
                if !(1.0..=50.0).contains(&lens.zoom)
                    || !(50.0..=1000.0).contains(&lens.size)
                    || !(0.1..=5.0).contains(&lens.speed) =>
            {
                Err(Error::Invalid(
                    "lens outside zoom, size or wheel limits".into(),
                ))
            }
            Self::UserPanel(Some(p))
                if p.progress
                    .as_ref()
                    .is_some_and(|(v, _, _)| !(0.0..=1.0).contains(v)) =>
            {
                Err(Error::Invalid(
                    "panel progress must be between 0 and 1".into(),
                ))
            }
            Self::Subscribe { event, .. } if event.is_empty() || event.contains(',') => {
                Err(Error::Invalid("expected a single event".into()))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    Theme(String),
    Css(String),
    Fonts { main: String, mono: String },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Face {
    Discord,
    System,
    Imported,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundMode {
    Mute,
    Imported,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modifier {
    Ctrl,
    Shift,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Voice {
    ToggleMute,
    ToggleDeafen,
    Leave,
}

/// One-shot requests. A queued action reports its result with `Event::Completed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Choose {
        title: String,
        message: String,
        choices: Vec<Choice>,
    },
    InsertComposer(String),
    Copy(String),
    OpenUrl(String),
    OpenImage(String),
    Notify {
        title: String,
        body: String,
        sticky: bool,
        picture: Option<(String, PictureShape)>,
    },
    RecordShortcut,
    RequestRestart(bool),
    SetSetting {
        key: String,
        value: Value,
    },
    ImportSound(String),
    OpenThemesFolder,
    ImportFont,
    SetFace(Face),
    Voice(Voice),
    OpenSharePicker,
    /// `hosts` narrows `Plugin::HOSTS`. It must never add a destination.
    Fetch {
        request: crate::Request,
        hosts: Vec<String>,
    },
}
impl Action {
    pub fn capability(&self) -> Capability {
        match self {
            Self::Choose { .. } => Capability::Views,
            Self::InsertComposer(_) => Capability::Composer,
            Self::Copy(_) | Self::Notify { .. } => Capability::System,
            Self::OpenImage(_) => Capability::Media,
            Self::OpenUrl(_) | Self::Fetch { .. } => Capability::Http,
            Self::RecordShortcut => Capability::GlobalShortcuts,
            Self::SetSetting { .. } | Self::RequestRestart(_) => Capability::Settings,
            Self::ImportSound(_) => Capability::Sounds,
            Self::OpenThemesFolder | Self::ImportFont | Self::SetFace(_) => Capability::Appearance,
            Self::Voice(_) | Self::OpenSharePicker => Capability::Voice,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureShape {
    Circle,
    Square,
}

/// Reads return a JSON value, with `null` for a missing item. Keep slow work off the UI thread.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Query {
    Version,
    LocalOffset(u64),
    KeysHeld,
    Texts(Vec<(String, String)>),
    StorageKeys,
    Setting(String),
    Themes,
    Fonts,
    SoundNames,
    OnlineFriends,
    DrawnMessage(u64),
    InlineMarks { user: u64, place: crate::Place },
    FavoriteGifs,
}
impl Query {
    pub fn capability(&self) -> Capability {
        match self {
            Self::Version | Self::LocalOffset(_) | Self::KeysHeld | Self::Texts(_) => {
                Capability::System
            }
            Self::StorageKeys => Capability::Storage,
            Self::Setting(_) => Capability::Settings,
            Self::Themes | Self::Fonts => Capability::Appearance,
            Self::SoundNames => Capability::Sounds,
            Self::OnlineFriends => Capability::Gateway,
            Self::DrawnMessage(_) => Capability::Messages,
            Self::InlineMarks { .. } => Capability::Decorations,
            Self::FavoriteGifs => Capability::Media,
        }
    }
}

/// Position of a conversation toolbar action. Coordinates are physical pixels
/// relative to the client area of `window` (the Phoenix HWND on Windows).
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
pub enum Input {
    Press,
    /// Return `Reply::Handled` to show your own UI, or `Reply::Pass` to open the plugin panel.
    Header(HeaderAnchor),
    Input(String),
    Submit(String),
    Toggled(bool),
    Dismissed,
    Opened(u64),
    Selected(String),
    Slider(f64),
    Range(f64, f64),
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
pub enum MenuEvent {
    Visible,
    Children,
    Pressed(Option<u32>),
}

/// Host to plugin. `tag` is the plugin's own registration or request tag. `node` is local to a view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    AccountChanged(u64),
    Shortcut {
        tag: u32,
    },
    Setting {
        key: String,
        value: Value,
    },
    Input {
        tag: u32,
        node: u32,
        input: Input,
        here: Option<Here>,
    },
    Render {
        tag: u32,
        id: u64,
    },
    Menu {
        tag: u32,
        event: MenuEvent,
        target: Menu,
        id: u64,
        message: Option<Value>,
    },
    Gif {
        tag: u32,
        gif: Gif,
    },
    DoubleTap {
        tag: u32,
        message: Value,
    },
    MessageClick {
        tag: u32,
        message: Value,
    },
    EditedClick {
        tag: u32,
        id: u64,
    },
    LensChanged {
        tag: u32,
        zoom: f64,
        size: f64,
    },
    VoiceJoin {
        tag: u32,
        channel: u64,
    },
    Dms {
        tag: u32,
        event: DmEvent,
    },
    Run {
        tag: u32,
        call: Invocation,
        here: Option<Here>,
    },
    Suggest {
        tag: u32,
        call: Invocation,
        parameter: String,
        typed: String,
        here: Option<Here>,
    },
    BeforeSend {
        tag: u32,
        text: String,
        here: Here,
    },
    EmojiPick {
        tag: u32,
        id: u64,
        here: Here,
    },
    StickerPick {
        tag: u32,
        id: u64,
        here: Here,
    },
    Gateway {
        tag: u32,
        payload: crate::data::Payload,
    },
    Completed {
        tag: u32,
        result: Result<Value, Error>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Pass,
    Handled,
    Hidden,
    Cancel,
    Replace(String),
    ReplyGesture,
    EditGesture,
    Render(Rendered),
    Children(Vec<Choice>),
    Command(Outcome),
    Suggestions(Vec<(String, String)>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    Unsupported,
    Refused,
    Taken,
    Missing,
    Invalid(String),
    Failed(String),
    Protocol,
}

/// The wire types are shared with the host. One request, one reply, no borrowed memory after return.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Call {
    Register { tag: u32, resource: Resource },
    Update { id: NonZeroU64, resource: Resource },
    Invalidate { id: NonZeroU64, item: Option<u64> },
    Release(NonZeroU64),
    Read(Query),
    Perform { tag: u32, action: Action },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Ok,
    Registered(NonZeroU64),
    Data(Value),
    Error(Error),
}

impl Call {
    /// A release only removes a resource owned by this plugin. It must still work after revocation.
    pub fn capability(&self) -> Option<Capability> {
        match self {
            Self::Release(_) => None,
            Self::Register { resource, .. } | Self::Update { resource, .. } => {
                Some(resource.capability())
            }
            Self::Invalidate { .. } => Some(Capability::Decorations),
            Self::Perform { action, .. } => Some(action.capability()),
            Self::Read(query) => Some(query.capability()),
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
        self.exchange().is_some()
            && unsafe { ((*self.host).has)((*self.host).ctx, Str::new(cap.name())) }
    }
    fn call(self, call: Call) -> Result<Answer, Error> {
        if call.capability().is_some_and(|c| !self.supports(c)) {
            return Err(Error::Unsupported);
        }
        let send = self.exchange().ok_or(Error::Unsupported)?;
        let json = serde_json::to_string(&call).map_err(|_| Error::Protocol)?;
        let lines = self.strings(std::mem::offset_of!(Host, extension), |sink, push| unsafe {
            send((*self.host).ctx, Str::new(&json), sink, push)
        });
        let [line] = lines.as_slice() else {
            return Err(Error::Protocol);
        };
        match serde_json::from_str(line).map_err(|_| Error::Protocol)? {
            Answer::Error(e) => Err(e),
            answer => Ok(answer),
        }
    }
    pub fn register(self, tag: u32, resource: Resource) -> Result<Handle, Error> {
        resource.validate()?;
        let cap = resource.capability();
        let kind = std::mem::discriminant(&resource);
        match self.call(Call::Register { tag, resource })? {
            Answer::Registered(id) => Ok(Handle {
                evi: self,
                cap,
                kind,
                id,
            }),
            _ => Err(Error::Protocol),
        }
    }
    /// For a renderer that already owns a row. Supply the actual user ID, not a message ID.
    /// This excludes the caller. It doesn't make the row available inside Discord.
    pub fn inline_row(
        self,
        user: u64,
        place: crate::Place,
    ) -> Result<crate::InlineRow<InlineIcon>, Error> {
        let icons: Vec<InlineIcon> = self.query(Query::InlineMarks { user, place })?;
        let mut row = crate::InlineRow::new(place);
        for icon in icons {
            row.push_resolved(icon.slot, icon);
        }
        Ok(row)
    }
    pub fn query<T: serde::de::DeserializeOwned>(self, query: Query) -> Result<T, Error> {
        match self.call(Call::Read(query))? {
            Answer::Data(value) => serde_json::from_value(value).map_err(|_| Error::Protocol),
            _ => Err(Error::Protocol),
        }
    }
    pub fn perform(self, tag: u32, action: Action) -> Result<(), Error> {
        match self.call(Call::Perform { tag, action })? {
            Answer::Ok => Ok(()),
            _ => Err(Error::Protocol),
        }
    }
}

#[must_use = "dropping this handle removes the registration"]
pub struct Handle {
    evi: Evi,
    cap: Capability,
    kind: std::mem::Discriminant<Resource>,
    id: NonZeroU64,
}
impl Handle {
    pub fn update(&self, resource: Resource) -> Result<(), Error> {
        if self.cap != resource.capability() || self.kind != std::mem::discriminant(&resource) {
            return Err(Error::Invalid("different resource kind".into()));
        }
        resource.validate()?;
        match self.evi.call(Call::Update {
            id: self.id,
            resource,
        })? {
            Answer::Ok => Ok(()),
            _ => Err(Error::Protocol),
        }
    }
    pub fn invalidate(&self, item: Option<u64>) -> Result<(), Error> {
        if self.cap != Capability::Decorations {
            return Err(Error::Invalid("not a decorator".into()));
        }
        match self.evi.call(Call::Invalidate { id: self.id, item })? {
            Answer::Ok => Ok(()),
            _ => Err(Error::Protocol),
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // A feature can go away while we still own its handle.
        let _ = self.evi.call(Call::Release(self.id));
    }
}

pub(super) unsafe extern "C" fn receive<P: Plugin>(
    state: *mut c_void,
    json: Str,
    sink: *mut c_void,
    push: Sink,
) {
    let b = &*(state as *const Boxed<P>);
    b.guard("extension", || {
        let Ok(event) = serde_json::from_str::<Event>(json.get()) else {
            return;
        };
        if let Ok(reply) = serde_json::to_string(&b.plugin.extension(event)) {
            push(sink, Str::new(&reply));
        }
    });
}

#[cfg(test)]
mod tests;
