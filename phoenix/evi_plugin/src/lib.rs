//! Evi for Phoenix plugins, in Rust.
//!
//! A plugin is a DLL (`crate-type = ["cdylib"]`) that Evi loads into Phoenix while it runs, and
//! unloads the moment it's switched off. Evi owns every hook in Phoenix; a plugin only answers what
//! Evi asks:
//! - `gateway`: a gateway event it asked for (`EVENTS`), as the JSON payload Phoenix is about to read.
//!   It may change the bytes in place (same length), e.g. zero an id so Phoenix skips a delete.
//! - `settings`: its options, whenever they change (the JSON of `plugins.<id>.settings`).
//! - `watched` + `draw_chat`: chat messages it wants found on screen, then a chance to draw over them.
//! - `tinted`: chat messages Phoenix itself tints (a deleted message's row: status-danger at 8%, with a
//!   2px red bar down its left), drawn with the message so it never trails it while scrolling.
//! - `labels` + `notes`: a short label where Phoenix puts "(edited)", or lines under a message's
//!   text, on Phoenix builds where Evi finds where to put them (`has(Feature::Labels)` /
//!   `has(Feature::Notes)`; not on 2.0.101652). Changing the message itself (`Evi::replace_event`)
//!   works on every build.
//! - `timer`: a timer it set (`Evi::timer`) is due.
//! - `person`: lines under names and icons beside names, badges and timestamps. See [`Place`]
//!   for the rows Evi can find and [`Slot`] for where a plugin can put an icon.
//! - [`data`] works with JSON from existing callbacks.
//! - [`extensions`] covers optional commands, views and other host services. The host has to
//!   advertise each one. An older host can still use the rest of the plugin.
//! - `dialog` + `input`: what's in a dialog of its own that it opened (`Evi::show`), and what you
//!   typed, ticked or pressed in it.
//!
//! `EVENTS` may also name what you do in Phoenix, sent to `gateway` in gateway form as Evi sends
//! `LOAD_MESSAGES_SUCCESS`, on Phoenix builds where Evi finds them. Changing one changes nothing,
//! and `replace_event` answers false for it, except `MESSAGE_SEND`:
//! - `VOICE_CHANNEL_SELECT` (`Feature::VoiceSelect`): `{guild_id, channel_id}` for a voice channel
//!   you joined yourself, `channel_id` null when you left. Being moved is `VOICE_STATE_UPDATE`,
//!   which also follows each of these: Discord's answer comes after the event, never before it.
//!   A join or leave a plugin asked for (`Evi::voice`) counts as yours.
//! - `CHANNEL_SELECT` (`Feature::ChannelSelect`): `{guild_id, channel_id}` for a chat you opened,
//!   `guild_id` null for a DM and missing while Evi can't tell. Not sent again for the chat that's
//!   open already, nor for a thread beside it.
//! - `DRAFT_CHANGE` (`Feature::Drafts`): `{channel_id, content}` as you type: the first change at
//!   once, then one every half second at most, always ending with the last. `content` is what would
//!   be sent (a mention is `<@id>`), and "" once it's sent or emptied. It takes
//!   `Permission::Typing`; until they allow it none arrive.
//! - `API_REQUEST` (`Feature::Requests`): `{method, path}` of a request Phoenix itself is making to
//!   Discord's API ("DELETE", "/users/@me/relationships/5"), the path without its query. Never a
//!   body, never a route Evi refuses plugins (`Evi::discord`), and never a plugin's own requests.
//!   It's told as the request leaves, so it may still fail, and once more each time Phoenix tries
//!   again.
//! - `MESSAGE_SEND` (`Feature::Sending`): `{channel_id, content}` of a message you're sending,
//!   before it leaves. Discord gets the `content` that comes out of `gateway`, changed in place or
//!   with `replace_event`; Evi takes only that from it, so a plugin can't send elsewhere. Evi asks
//!   the person first (`Permission::Sending`); until they allow it none arrive. The chat shows what they typed until
//!   Discord answers, then what was sent.
//!
//! ```ignore
//! use evi_plugin::*;
//!
//! struct Hello { evi: Evi }
//! impl Plugin for Hello {
//!     const EVENTS: &'static str = "MESSAGE_CREATE";
//!     fn new(evi: Evi) -> Self { Hello { evi } }
//!     fn gateway(&self, event: &str, payload: &mut [u8]) { self.evi.log(&format!("{event}: {} bytes", payload.len())) }
//! }
//! export!(Hello);
//! ```
//!
//! And from Evi, through `Evi`: who you are and which channel is open (`me`, `here`), storage that
//! survives restarts (`load`, `save`), web requests (`fetch`, to the sites in `HOSTS`), a call back
//! later (`timer`), what Phoenix knows of servers, channels and people (`lookup`), toasts,
//! notifications and sounds (`notice`), requests to Discord as you (`discord`, to the routes in
//! `API`), joining, leaving and muting in voice (`voice`), text into the message box
//! (`insert_text`, `set_draft`, or an `extensions::Action` to hear how it went), dialogs of its own (`show`,
//! `hide`), and which of these work on
//! the Phoenix build running (`has`). Store builds can't touch files, the network or threads themselves: these
//! are how they do.
//!
//! The interface only grows. `Host` and `Vtable` carry their size, new entries only ever go at the
//! end, and each side reads an entry only if the other's table is big enough to have it. A plugin
//! built with a newer `evi_plugin` runs on an older Evi (what that Evi lacks answers "no"), and an
//! older plugin runs on a newer Evi.
//!
//! `docs/phoenix-plugins.md` lists what there is by what you want to do, with an example for most of it.
//!
//! Every call is caught: a plugin that panics is logged and stops being called, and Phoenix keeps
//! running. Build plugins with `panic = "unwind"` (the default) for that to work.
//!
//! Calls come from different threads (the gateway's, Evi's renderer), so a plugin is `Send + Sync`
//! and keeps its state behind a `Mutex`.

/// JSON support available to store plugins without their own Cargo manifest.
pub use serde_json;
pub mod data;
pub mod extensions;
pub mod links;

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};

/// The interface's family. Within it, `Host` and `Vtable` only grow (see their `size`), so this
/// stays 2; Evi refuses a plugin of another family.
pub const ABI: u32 = 2;

// ---- the C interface (what crosses the DLL boundary) ---------------------------------------------

/// A borrowed UTF-8 string
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Str {
    pub ptr: *const u8,
    pub len: usize,
}

impl Str {
    pub fn new(s: &str) -> Str {
        Str { ptr: s.as_ptr(), len: s.len() }
    }
    /// # Safety
    /// The string must still be alive and UTF-8.
    pub unsafe fn get<'a>(self) -> &'a str {
        if self.ptr.is_null() {
            return "";
        }
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(self.ptr, self.len))
    }
}

/// In Phoenix's window, in CSS px (Evi's zoom and DPI already applied)
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
}

/// Premultiplied-free RGBA, 0..1
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Colour(pub [f32; 4]);

impl Colour {
    pub fn alpha(self, a: f32) -> Colour {
        let [r, g, b, o] = self.0;
        Colour([r, g, b, o * a])
    }
}

/// Discord's text: size and line height in px, weight 400/500/600/700, gg sans (or gg mono)
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TextStyle {
    pub size: f32,
    pub weight: u32,
    pub colour: Colour,
    pub line_height: f32,
    pub mono: bool,
}

impl TextStyle {
    pub fn new(size: f32, weight: u32, colour: Colour, line_height: f32) -> TextStyle {
        TextStyle { size, weight, colour, line_height, mono: false }
    }
    pub fn mono(mut self) -> TextStyle {
        self.mono = true;
        self
    }
}

/// Borrowed bytes
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    pub ptr: *const u8,
    pub len: usize,
}

impl Bytes {
    pub fn new(b: &[u8]) -> Bytes {
        Bytes { ptr: b.as_ptr(), len: b.len() }
    }
    /// # Safety
    /// The bytes must still be alive.
    pub unsafe fn get<'a>(self) -> &'a [u8] {
        if self.ptr.is_null() || self.len == 0 {
            return &[];
        }
        std::slice::from_raw_parts(self.ptr, self.len)
    }
}

/// Receives a string from Evi (called once per string)
pub type Sink = unsafe extern "C" fn(*mut c_void, Str);

/// A web request, for `Host::fetch`
#[repr(C)]
pub struct RawRequest {
    pub method: Str,
    pub url: Str,
    /// "Name: value" lines, separated by "\n"
    pub headers: Str,
    pub body: Bytes,
}

/// Its answer: `status` 0 when there's none (then `error` says why)
#[repr(C)]
pub struct RawResponse {
    pub status: u32,
    pub error: Str,
    /// "Name: value" lines, separated by "\n"
    pub headers: Str,
    pub body: Bytes,
}

/// Called once with the answer, on one of Evi's threads
pub type FetchDone = unsafe extern "C" fn(*mut c_void, *const RawResponse);

/// A chat message Evi found on screen
#[repr(C)]
pub struct RawMessage {
    pub id: Str,
    pub row: Rect,
    pub has_content: bool,
    /// The message text's box (as wide as the message) and its text
    pub content: Rect,
    pub text: Str,
}

/// What Evi gives a plugin for its whole life. Grows at the end only; `size` says how much of it
/// the running Evi has.
#[repr(C)]
pub struct Host {
    pub abi: u32,
    /// Bytes of this table the running Evi has
    pub size: u32,
    pub ctx: *mut c_void,
    pub log: unsafe extern "C" fn(*mut c_void, Str),
    /// Look for the plugin's watched messages again and redraw
    pub refresh: unsafe extern "C" fn(*mut c_void),
    /// The local time now, in minutes past midnight
    pub local_minutes: unsafe extern "C" fn(*mut c_void) -> i32,
    /// Local time minus UTC, in minutes
    pub utc_offset: unsafe extern "C" fn(*mut c_void) -> i32,
    /// Whether a feature works on the Phoenix build running (`Feature::name`)
    pub has: unsafe extern "C" fn(*mut c_void, Str) -> bool,
    /// Your user id, once Discord has said (one string, or nothing)
    pub me: unsafe extern "C" fn(*mut c_void, *mut c_void, Sink),
    /// The open channel's id then its server's ("" for a DM), or nothing when no chat is open
    pub here: unsafe extern "C" fn(*mut c_void, *mut c_void, Sink),
    /// The value saved under a key (one string); false when there's none
    pub load: unsafe extern "C" fn(*mut c_void, Str, *mut c_void, Sink) -> bool,
    /// Saves a value under a key (a null `ptr` forgets it); false when it couldn't
    pub save: unsafe extern "C" fn(*mut c_void, Str, Str) -> bool,
    /// Starts a web request; `done` gets its answer later, on another thread. False when Evi
    /// won't make it (then `done` isn't called).
    pub fetch: unsafe extern "C" fn(*mut c_void, *const RawRequest, *mut c_void, FetchDone) -> bool,
    /// During `Plugin::gateway`: Phoenix gets this JSON instead of the event (any length). False
    /// outside `gateway`, or when this Phoenix can't take it.
    pub replace: unsafe extern "C" fn(*mut c_void, Str) -> bool,
    /// A message Phoenix has (channel id, message id): Discord's JSON for it, one string; false
    /// when Phoenix doesn't have it, or it isn't one the event being handled is about
    pub message: unsafe extern "C" fn(*mut c_void, Str, Str, *mut c_void, Sink) -> bool,
    /// Phoenix gets this gateway event (`{"t":...,"d":{...}}`) as if Discord had sent it, any
    /// time; false when this Phoenix can't take it
    pub dispatch: unsafe extern "C" fn(*mut c_void, Str) -> bool,
    /// Keeps a file under a name (null `ptr` forgets it); false when it couldn't
    pub keep_file: unsafe extern "C" fn(*mut c_void, Str, Bytes) -> bool,
    /// A kept file's address for Phoenix (one string); false when it isn't kept
    pub file_url: unsafe extern "C" fn(*mut c_void, Str, *mut c_void, Sink) -> bool,
    /// Calls `Vtable::timer` with this id once, about this many ms from now (a timer already set
    /// under the id moves; `u64::MAX` forgets it); false when it couldn't
    pub timer: unsafe extern "C" fn(*mut c_void, Str, u64) -> bool,
    /// What Phoenix knows of a thing: (kind, id) -> Discord's JSON for it, one string; false when
    /// Phoenix doesn't have it or the kind isn't one Evi answers (`Evi::lookup`)
    pub lookup: unsafe extern "C" fn(*mut c_void, Str, Str, *mut c_void, Sink) -> bool,
    /// Tells you something (`Notice::line`); false when it couldn't
    pub notice: unsafe extern "C" fn(*mut c_void, Str) -> bool,
    /// Starts a request to Discord's API as you, `url` a path under the API; `done` gets its
    /// answer later, on another thread. False when Evi won't make it (`Evi::discord`; then `done`
    /// isn't called).
    pub discord: unsafe extern "C" fn(*mut c_void, *const RawRequest, *mut c_void, FetchDone) -> bool,
    /// Changes where you are in voice (`Voice::line`); false when it couldn't
    pub voice: unsafe extern "C" fn(*mut c_void, Str) -> bool,
    /// Text into the open chat's message box: at the caret (false), or in place of all of it
    /// (true); false when no chat is open or it couldn't
    pub compose: unsafe extern "C" fn(*mut c_void, Str, bool) -> bool,
    /// Opens (true) or closes (false) the plugin's dialog with this id (`Vtable::dialog`); false
    /// when it couldn't
    pub show: unsafe extern "C" fn(*mut c_void, Str, bool) -> bool,
    /// Optional v1 extensions: one `extensions::Call` in, one `extensions::Answer` through the sink.
    pub extension: Option<extensions::Exchange>,
    // New entries go here, at the end
}

/// Drawing, valid during `draw_chat` only
#[repr(C)]
pub struct RawCanvas {
    pub ctx: *mut c_void,
    pub fill: unsafe extern "C" fn(*mut c_void, Rect, f32, Colour),
    pub stroke: unsafe extern "C" fn(*mut c_void, Rect, f32, f32, Colour),
    /// (text, x, y, max width, style, wrap) -> height drawn
    pub text: unsafe extern "C" fn(*mut c_void, Str, f32, f32, f32, *const TextStyle, bool) -> f32,
    /// (text, style, wrap width or 0, out width, out height)
    pub measure: unsafe extern "C" fn(*mut c_void, Str, *const TextStyle, f32, *mut f32, *mut f32),
    /// Where text laid out at a width ends: (text, style, width, out x, out top of its last line)
    pub text_end: unsafe extern "C" fn(*mut c_void, Str, *const TextStyle, f32, *mut f32, *mut f32),
    /// One of Evi's colours by name (see `Canvas::colour`)
    pub colour: unsafe extern "C" fn(*mut c_void, Str) -> Colour,
    /// (key, target, seconds) -> the value now, easing towards target frame by frame
    pub ease: unsafe extern "C" fn(*mut c_void, Str, f32, f32) -> f32,
    pub clip: unsafe extern "C" fn(*mut c_void, Rect),
    pub unclip: unsafe extern "C" fn(*mut c_void),
    /// (bounds, opacity, scale, origin x, origin y): what's drawn until `pop_layer` is faded and scaled
    pub push_layer: unsafe extern "C" fn(*mut c_void, Rect, f32, f32, f32, f32),
    pub pop_layer: unsafe extern "C" fn(*mut c_void),
}

/// What a plugin gives Evi, from its `evi_plugin` export. Grows at the end only, like `Host`.
#[repr(C)]
pub struct Vtable {
    pub abi: u32,
    /// Bytes of this table the plugin has
    pub size: u32,
    pub state: *mut c_void,
    /// Gateway events it reads, comma-separated
    pub events: Str,
    pub gateway: unsafe extern "C" fn(*mut c_void, Str, *mut u8, usize),
    pub settings: unsafe extern "C" fn(*mut c_void, Str),
    /// Calls the sink once per watched message id
    pub watched: unsafe extern "C" fn(*mut c_void, *mut c_void, unsafe extern "C" fn(*mut c_void, Str)),
    /// (canvas, messages, count, chat list rect, has mouse, mouse x, mouse y)
    pub draw_chat: unsafe extern "C" fn(*mut c_void, *const RawCanvas, *const RawMessage, usize, Rect, bool, f32, f32),
    /// Last call: free everything. Evi unloads the DLL right after.
    pub stop: unsafe extern "C" fn(*mut c_void),
    /// Sites `fetch` may reach, comma-separated hosts ("api.example.com,*.example.org")
    pub hosts: Str,
    /// Its settings and panel rows, one string each through the sink (`ui_line`)
    pub ui: unsafe extern "C" fn(*mut c_void, *mut c_void, Sink),
    /// A panel row's button was pressed (its id)
    pub pressed: unsafe extern "C" fn(*mut c_void, Str),
    /// Its items for a right-click menu (the target's line, `MenuTarget::line`), one line each
    /// through the sink (`MenuItem::line`)
    pub menu: unsafe extern "C" fn(*mut c_void, Str, *mut c_void, Sink),
    /// One of its menu items was clicked: (its id, the target's line)
    pub menu_pressed: unsafe extern "C" fn(*mut c_void, Str, Str),
    /// The line under someone's name (their user id), through the sink; nothing for none
    pub under_name: unsafe extern "C" fn(*mut c_void, Str, *mut c_void, Sink),
    /// A timer it set is due (its id)
    pub timer: unsafe extern "C" fn(*mut c_void, Str),
    /// What it adds to someone's row: (user id, `Place::name`) -> one line through the sink per
    /// decoration (`Decoration::line`). An Evi that calls this doesn't also call `under_name`:
    /// in the DM list, `under_name`'s line comes first here
    pub person: unsafe extern "C" fn(*mut c_void, Str, Str, *mut c_void, Sink),
    /// Requests `Host::discord` may make, comma-separated ("GET /users/*/profile")
    pub api: Str,
    /// What's in a dialog (its id), one line through the sink per part (`Dialog::lines`); nothing
    /// closes it
    pub dialog: unsafe extern "C" fn(*mut c_void, Str, *mut c_void, Sink),
    /// Something changed in a dialog: (its id, the part's id, the value now); a part id of ""
    /// means you closed it
    pub input: unsafe extern "C" fn(*mut c_void, Str, Str, Str),
    /// `extensions::Event` in, `extensions::Reply` out. Missing or unknown replies mean pass.
    pub extension: extensions::Exchange,
    /// `Plugin::CONSENT`, a line each (`Need::line`)
    pub consent: Str,
    // New entries go here, at the end
}

/// Whether a table of `size` bytes has the entry at `offset` (of `len` bytes)
#[doc(hidden)]
pub const fn covers(size: u32, offset: usize, len: usize) -> bool {
    size as usize >= offset + len
}

/// What a plugin does only with the person's consent. Each one it uses goes in `Plugin::CONSENT`.
///
/// - `Discord`: requests to Discord as them (`Plugin::API`, and the message operations of `DiscordOp`)
/// - `Voice`: joining and leaving voice for them (`Evi::voice`)
/// - `ReturnToVoice`: only rejoining the channel they were just moved out of or disconnected from
/// - `Writing`: putting text into their message box (`Evi::insert_text`, `Evi::set_draft`)
/// - `Typing`: reading what they type (`DRAFT_CHANGE`)
/// - `Sending`: changing messages they send (`MESSAGE_SEND`)
/// - `Status`: setting their status or custom status
/// - `Spotify`: seeing what their Spotify plays
/// - `SavedChats`: reading the messages saved on their PC, and their drafts
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Permission {
    Discord,
    Voice,
    ReturnToVoice,
    Writing,
    Typing,
    Sending,
    Status,
    Spotify,
    SavedChats,
}

impl Permission {
    pub const fn name(self) -> &'static str {
        match self {
            Permission::Discord => "discord",
            Permission::Voice => "voice",
            Permission::ReturnToVoice => "voice-return",
            Permission::Writing => "writing",
            Permission::Typing => "typing",
            Permission::Sending => "sending",
            Permission::Status => "status",
            Permission::Spotify => "spotify",
            Permission::SavedChats => "chat",
        }
    }
}

/// One permission a plugin needs, and why, as the person reads it when Evi asks them
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Need {
    pub permission: Permission,
    pub why: &'static str,
}

impl Need {
    pub const MAX_WHY: usize = 160;

    /// `why` is one plain sentence about what it's for: "Puts you back when someone moves you."
    pub const fn new(permission: Permission, why: &'static str) -> Need {
        Need { permission, why }
    }

    /// `name`, U+001F, `why`: one line of `Vtable::consent`
    #[doc(hidden)]
    pub fn line(&self) -> String {
        format!("{}\u{1f}{}", self.permission.name(), self.why.replace(['\n', '\r', '\u{1f}'], " "))
    }
}

const fn lists(list: &str, item: &str) -> bool {
    let (list, item) = (list.as_bytes(), item.as_bytes());
    let mut at = 0;
    while at < list.len() {
        while at < list.len() && (list[at] == b' ' || list[at] == b',') {
            at += 1;
        }
        let mut same = 0;
        while at + same < list.len() && same < item.len() && list[at + same] == item[same] {
            same += 1;
        }
        let end = at + same;
        if same == item.len() && (end == list.len() || list[end] == b',' || list[end] == b' ') {
            return true;
        }
        while at < list.len() && list[at] != b',' {
            at += 1;
        }
    }
    false
}

const fn needs(all: &[Need], permission: Permission) -> bool {
    let mut i = 0;
    while i < all.len() {
        if all[i].permission as u8 == permission as u8 {
            return true;
        }
        i += 1;
    }
    false
}

const fn check_consent(events: &str, api: &str, all: &[Need]) {
    assert!(api.is_empty() || needs(all, Permission::Discord), "API lists requests, so CONSENT needs Permission::Discord");
    assert!(!api.is_empty() || !needs(all, Permission::Discord), "CONSENT has Permission::Discord, so API needs the requests it's for");
    assert!(!lists(events, "DRAFT_CHANGE") || needs(all, Permission::Typing), "EVENTS has DRAFT_CHANGE, so CONSENT needs Permission::Typing");
    assert!(!lists(events, "MESSAGE_SEND") || needs(all, Permission::Sending), "EVENTS has MESSAGE_SEND, so CONSENT needs Permission::Sending");
    let mut i = 0;
    while i < all.len() {
        let (one, rest) = (all[i], all.split_at(i + 1).1);
        assert!(!one.why.is_empty() && one.why.len() <= Need::MAX_WHY, "each Need in CONSENT says why, in up to 160 bytes");
        assert!(!needs(rest, one.permission), "CONSENT has the same permission twice");
        i += 1;
    }
}

/// Run by `export!` as the plugin is compiled
#[doc(hidden)]
pub const fn __check<P: Plugin>() {
    check_consent(P::EVENTS, P::API, P::CONSENT);
}

/// What a plugin can ask Evi for (`Evi::has`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Feature {
    /// Gateway events (`Plugin::EVENTS`, `Plugin::gateway`)
    Gateway,
    /// Finding messages on screen and drawing near them (`watched`, `draw_chat`)
    Chat,
    /// Phoenix tinting rows (`Plugin::tinted`)
    Tint,
    /// Phoenix's labels after a message's text (`Plugin::labels`)
    Labels,
    /// Phoenix's lines under a message's text (`Plugin::notes`)
    Notes,
    /// Who you are (`Evi::me`)
    Me,
    /// Which channel is open (`Evi::here`)
    Here,
    /// Storage (`Evi::load`, `Evi::save`)
    Storage,
    /// Web requests (`Evi::fetch`)
    Fetch,
    /// Replacing a gateway event with one of any length (`Evi::replace_event`), so Phoenix itself
    /// shows what a plugin changed (a message's text, say) as if Discord had sent it
    Rewrite,
    /// The message a delete or edit is about, as Phoenix has it (`Evi::message`)
    Messages,
    /// Text marked with `RED` is drawn red (by GPUI, Phoenix's UI library, whatever Phoenix draws)
    Colour,
    /// Sending Phoenix gateway events of the plugin's own, any time (`Evi::dispatch`)
    Dispatch,
    /// Keeping files that Phoenix can show, a picture or a video (`Evi::keep_file`, `Evi::file_url`)
    Files,
    /// Items in Phoenix's right-click menus (`Plugin::menu`, `Plugin::menu_pressed`)
    Menus,
    /// Text after `HIDE` in a message is shown but never put in the edit box
    Hide,
    /// A line under people's names in Phoenix's lists (`Plugin::under_name`)
    UnderNames,
    /// Being called again later (`Evi::timer`, `Plugin::timer`)
    Timers,
    /// Text and choice settings (`Opt::text`, `Opt::select`)
    TextOptions,
    /// A tick in front of a menu item (`MenuItem::checked`)
    Checks,
    /// Decorations on rows in the DM list (`Plugin::person`, `Place::DmList`)
    DecorateDms,
    /// Decorations on rows in a server's member list (`Place::MemberList`)
    DecorateMembers,
    /// Decorations on the people under a voice channel (`Place::VoiceList`)
    DecorateVoice,
    /// What Phoenix knows of servers, channels and people (`Evi::lookup`)
    Lookup,
    /// Discord's own toasts (`Notice::Toast`)
    Toasts,
    /// Windows notifications (`Notice::System`)
    SystemNotices,
    /// Discord's own sounds (`Notice::Sound`)
    Sounds,
    /// `VOICE_CHANNEL_SELECT` in `EVENTS`: a voice channel you joined or left yourself
    VoiceSelect,
    /// `CHANNEL_SELECT` in `EVENTS`: a chat you opened
    ChannelSelect,
    /// `DRAFT_CHANGE` in `EVENTS`: what's in the message box, as you type
    Drafts,
    /// Requests to Discord's API as you (`Plugin::API`, `Evi::discord`)
    Discord,
    /// `API_REQUEST` in `EVENTS`: the method and path of a request Phoenix itself made
    Requests,
    /// Joining and leaving voice (`Voice::Join`, `Voice::Leave`)
    Voice,
    /// Muting yourself (`Voice::Mute`)
    Mute,
    /// Text into the message box (`Evi::insert_text`, `Evi::set_draft`)
    Compose,
    /// Items in the plus button's menu by the message box (`MenuKind::Attach`)
    AttachMenu,
    /// `MESSAGE_SEND` in `EVENTS`: a message you send, before it leaves, and changing it
    Sending,
    /// Dialogs of the plugin's own (`Plugin::dialog`, `Evi::show`)
    Dialogs,
    /// A row in Friends (`Place::FriendsList`)
    DecorateFriends,
    /// A person in Active Now (`Place::ActiveNow`)
    DecorateActiveNow,
    /// A message header, including messages loaded from history (`Place::ChatHeader`)
    DecorateChatHeaders,
    /// A profile panel or full profile (`Place::Profile`)
    DecorateProfiles,
    /// The small profile opened from an avatar (`Place::ProfilePopout`)
    DecorateProfilePopouts,
    /// Explicit icon positions in rows that also accept plain marks (`Mark::at`)
    MarkSlots,
    /// Phoenix lays out SDK person icons in Friends, DMs, member lists and chat
    /// headers. Use the normal `person` callback or `Decorate::Person`; no second
    /// drawing callback is needed. This does not imply support for voice rows.
    NativePersonRows,
    /// Versioned JSON calls. Check the individual service with `Evi::supports` as well.
    Extensions,
    /// Additional settings controls in `Plugin::fields`.
    RichSettings,
    /// Account-scoped channel history, pins, and search extensions (`Capability::History`).
    History,
    /// Account-scoped native store lookups and subscriptions (`Capability::Stores`).
    Stores,
    /// Narrow, confirmation- and rate-limit-gated Discord actions (`Capability::DiscordOps`).
    DiscordOps,
    /// Querying whether cooperating plugins are enabled (`Query::PluginEnabled`).
    InterPlugin,
    /// Rewriting outbound gateway `IDENTIFY` client properties (`Resource::IdentifyProperties`).
    IdentifyProperties,
    /// Clicks on a row's icons (`Rendered::clickable`) and a popup of your own over them (`Rendered::popup`)
    RowPopups,
    /// Muted texts by a name in chat, the member list, voice and profiles (`Piece::px`), and what's by a name
    /// for each message (`Decorate::Message`)
    RowText,
}

impl Feature {
    pub const ALL: [Feature; 54] = [
        Feature::Gateway,
        Feature::Chat,
        Feature::Tint,
        Feature::Labels,
        Feature::Notes,
        Feature::Me,
        Feature::Here,
        Feature::Storage,
        Feature::Fetch,
        Feature::Rewrite,
        Feature::Messages,
        Feature::Colour,
        Feature::Dispatch,
        Feature::Files,
        Feature::Menus,
        Feature::Hide,
        Feature::UnderNames,
        Feature::Timers,
        Feature::TextOptions,
        Feature::Checks,
        Feature::DecorateDms,
        Feature::DecorateMembers,
        Feature::DecorateVoice,
        Feature::Lookup,
        Feature::Toasts,
        Feature::SystemNotices,
        Feature::Sounds,
        Feature::VoiceSelect,
        Feature::ChannelSelect,
        Feature::Drafts,
        Feature::Discord,
        Feature::Requests,
        Feature::Voice,
        Feature::Mute,
        Feature::Compose,
        Feature::AttachMenu,
        Feature::Sending,
        Feature::Dialogs,
        Feature::DecorateFriends,
        Feature::DecorateActiveNow,
        Feature::DecorateChatHeaders,
        Feature::DecorateProfiles,
        Feature::DecorateProfilePopouts,
        Feature::MarkSlots,
        Feature::NativePersonRows,
        Feature::Extensions,
        Feature::RichSettings,
        Feature::History,
        Feature::Stores,
        Feature::DiscordOps,
        Feature::InterPlugin,
        Feature::IdentifyProperties,
        Feature::RowPopups,
        Feature::RowText,
    ];
    /// Its name between Evi and plugins
    pub fn name(self) -> &'static str {
        match self {
            Feature::Gateway => "gateway",
            Feature::Chat => "chat",
            Feature::Tint => "tint",
            Feature::Labels => "labels",
            Feature::Notes => "notes",
            Feature::Me => "me",
            Feature::Here => "here",
            Feature::Storage => "storage",
            Feature::Fetch => "fetch",
            Feature::Rewrite => "rewrite",
            Feature::Messages => "messages",
            Feature::Colour => "colour",
            Feature::Dispatch => "dispatch",
            Feature::Files => "files",
            Feature::Menus => "menus",
            Feature::Hide => "hide",
            Feature::UnderNames => "under_names",
            Feature::Timers => "timers",
            Feature::TextOptions => "text_options",
            Feature::Checks => "checks",
            Feature::DecorateDms => "decorate_dms",
            Feature::DecorateMembers => "decorate_members",
            Feature::DecorateVoice => "decorate_voice",
            Feature::Lookup => "lookup",
            Feature::Toasts => "toasts",
            Feature::SystemNotices => "system_notices",
            Feature::Sounds => "sounds",
            Feature::VoiceSelect => "voice_select",
            Feature::ChannelSelect => "channel_select",
            Feature::Drafts => "drafts",
            Feature::Discord => "discord",
            Feature::Requests => "requests",
            Feature::Voice => "voice",
            Feature::Mute => "mute",
            Feature::Compose => "compose",
            Feature::AttachMenu => "attach_menu",
            Feature::Sending => "sending",
            Feature::Dialogs => "dialogs",
            Feature::DecorateFriends => "decorate_friends",
            Feature::DecorateActiveNow => "decorate_active_now",
            Feature::DecorateChatHeaders => "decorate_chat_headers",
            Feature::DecorateProfiles => "decorate_profiles",
            Feature::DecorateProfilePopouts => "decorate_profile_popouts",
            Feature::MarkSlots => "mark_slots",
            Feature::NativePersonRows => "native_person_rows",
            Feature::Extensions => "extensions_v1",
            Feature::RichSettings => "fields_v1",
            Feature::History => "history",
            Feature::Stores => "stores",
            Feature::DiscordOps => "discord_ops",
            Feature::InterPlugin => "inter_plugin",
            Feature::IdentifyProperties => "identify_properties",
            Feature::RowPopups => "row_popups",
            Feature::RowText => "row_text",
        }
    }
}

/// Where you are in Discord (`Evi::here`)
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Here {
    /// The open channel (a DM's too)
    pub channel: String,
    /// Its server: None for a DM (or a server channel Evi hasn't heard of yet)
    pub guild: Option<String>,
    /// A DM or group DM. False in a server, and while Evi can't tell (then `guild` is None too)
    pub dm: bool,
}

/// A web request (`Evi::fetch`)
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Request {
    pub method: String,
    /// https only, to a site in the plugin's `HOSTS`
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Request {
        Request { method: "GET".into(), url: url.into(), ..Default::default() }
    }
    pub fn post(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Request {
        Request { method: "POST".into(), url: url.into(), body: body.into(), ..Default::default() }
    }
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Request {
        self.headers.push((name.into(), value.into()));
        self
    }
}

/// The answer to a `Request`, whatever its status
#[derive(Clone, Debug, Default)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

fn header_lines(h: &[(String, String)]) -> String {
    h.iter().map(|(k, v)| format!("{}: {}", k.replace(['\r', '\n', ':'], ""), v.replace(['\r', '\n'], " "))).collect::<Vec<_>>().join("\n")
}

fn parse_headers(s: &str) -> Vec<(String, String)> {
    s.lines().filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))).collect()
}

unsafe extern "C" fn push_string(sink: *mut c_void, s: Str) {
    (*(sink as *mut Vec<String>)).push(s.get().to_string());
}

type FetchJob = (Evi, Box<dyn FnOnce(Result<Response, String>) + Send>);

unsafe extern "C" fn fetch_done(user: *mut c_void, res: *const RawResponse) {
    let (evi, done) = *Box::from_raw(user as *mut FetchJob);
    let r = &*res;
    let answer = if r.status == 0 {
        Err(r.error.get().to_string())
    } else {
        Ok(Response { status: r.status as u16, headers: parse_headers(r.headers.get()), body: r.body.get().to_vec() })
    };
    if catch_unwind(AssertUnwindSafe(|| done(answer))).is_err() {
        evi.log("a fetch's callback crashed");
    }
}

/// The export Evi looks for: `evi_plugin`
pub type Entry = unsafe extern "C" fn(*const Host) -> *const Vtable;

// ---- the Rust side ------------------------------------------------------------------------------

/// Talking to Evi
#[derive(Clone, Copy)]
pub struct Evi {
    host: *const Host,
}

// The host lives as long as the plugin and its functions are thread-safe
unsafe impl Send for Evi {}
unsafe impl Sync for Evi {}

impl Evi {
    /// A line in Evi's log, under the plugin's name
    pub fn log(&self, line: &str) {
        unsafe { ((*self.host).log)((*self.host).ctx, Str::new(line)) }
    }
    /// The watched messages changed: find them again and redraw
    pub fn refresh(&self) {
        unsafe { ((*self.host).refresh)((*self.host).ctx) }
    }
    /// The local time now, in minutes past midnight
    pub fn local_minutes(&self) -> i32 {
        unsafe { ((*self.host).local_minutes)((*self.host).ctx) }
    }
    /// Local time minus UTC, in minutes
    pub fn utc_offset(&self) -> i32 {
        unsafe { ((*self.host).utc_offset)((*self.host).ctx) }
    }
    /// Whether the running Evi has the host entry at `offset`
    fn host_has(&self, offset: usize) -> bool {
        unsafe { covers((*self.host).size, offset, std::mem::size_of::<usize>()) }
    }
    /// Whether a feature works here: on this Evi and this Phoenix build. A feature a Discord update
    /// broke answers false until Evi catches up, so a plugin can say so or do without.
    pub fn has(&self, f: Feature) -> bool {
        self.host_has(std::mem::offset_of!(Host, has)) && unsafe { ((*self.host).has)((*self.host).ctx, Str::new(f.name())) }
    }
    fn strings(&self, offset: usize, call: impl FnOnce(*mut c_void, Sink)) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if self.host_has(offset) {
            call(&mut out as *mut Vec<String> as *mut c_void, push_string);
        }
        out
    }
    /// Your user id, once Discord has said (right after Phoenix connects)
    pub fn me(&self) -> Option<String> {
        self.strings(std::mem::offset_of!(Host, me), |sink, push| unsafe { ((*self.host).me)((*self.host).ctx, sink, push) }).into_iter().next().filter(|s| !s.is_empty())
    }
    /// Your confirmed numeric user id, once Discord has said
    pub fn account_id(self) -> Option<std::num::NonZeroU64> {
        let s = self.me()?;
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
    }
    /// The open channel and its server, None when no chat is open
    pub fn here(&self) -> Option<Here> {
        let v = self.strings(std::mem::offset_of!(Host, here), |sink, push| unsafe { ((*self.host).here)((*self.host).ctx, sink, push) });
        let channel = v.first().filter(|c| !c.is_empty())?.clone();
        // An older Evi sends only the channel and server
        Some(Here { channel, guild: v.get(1).filter(|g| !g.is_empty()).cloned(), dm: v.get(2).is_some_and(|k| k == "dm") })
    }
    /// What was saved under `key` (this plugin's own; it survives restarts and updates)
    pub fn load(&self, key: &str) -> Option<String> {
        let mut found = false;
        let v = self.strings(std::mem::offset_of!(Host, load), |sink, push| found = unsafe { ((*self.host).load)((*self.host).ctx, Str::new(key), sink, push) });
        if found {
            v.into_iter().next()
        } else {
            None
        }
    }
    /// Saves `value` under `key` (any key up to 64 bytes; values up to 8 MB, 64 MB in all).
    /// False when it couldn't.
    pub fn save(&self, key: &str, value: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, save)) && unsafe { ((*self.host).save)((*self.host).ctx, Str::new(key), Str::new(value)) }
    }
    /// Forgets what was saved under `key`
    pub fn forget(&self, key: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, save)) && unsafe { ((*self.host).save)((*self.host).ctx, Str::new(key), Str { ptr: std::ptr::null(), len: 0 }) }
    }
    /// Makes a web request on Evi's threads; `done` gets the answer (any status) or why there's
    /// none, later, on another thread. https only, only to the plugin's `HOSTS`, answers up to
    /// 16 MB, 30 s at most. False when Evi won't make it (then `done` isn't called).
    pub fn fetch(&self, req: Request, done: impl FnOnce(Result<Response, String>) + Send + 'static) -> bool {
        self.send(std::mem::offset_of!(Host, fetch), &req, Box::new(done), |raw, job| unsafe { ((*self.host).fetch)((*self.host).ctx, raw, job, fetch_done) })
    }
    /// Makes a request to Discord's API as you (the account `me` names), through Phoenix's own
    /// client, so it waits behind Phoenix's rate limits for its route. `req.url` is a path under
    /// the API, a query allowed ("/channels/5/messages?limit=100"); `done` gets the status,
    /// Discord's headers (its rate limit ones, `Retry-After` and `Content-Type`) and body, later,
    /// on another thread, whatever the status: a search that isn't indexed yet comes as Discord's
    /// 202 with its `retry_after`. The next request can be made from `done`. The plugin never holds
    /// your token: of its own headers only `X-Audit-Log-Reason` goes, and a body is JSON.
    ///
    /// It takes `Permission::Discord` in `Plugin::CONSENT`. Evi asks the person once, in plain words, as
    /// the plugin is installed, and again only when `API` grows. What can't be undone (a DELETE, a ban or a block, roles, a
    /// member's or a channel's settings) is only made in a run they started: by pressing a button or
    /// menu item of the plugin's or running its command, up to an hour ago, with no more than five
    /// minutes between such requests since. Shortcuts don't count.
    ///
    /// False when Evi won't make it (then `done` isn't called): a request the plugin's `API`
    /// doesn't list (`api_allows`); a route Evi makes for no plugin, whatever it lists. Messages,
    /// reactions, channels, servers, members, expressions, relationships, notes and profiles are
    /// open; signing in and out, tokens, MFA, your account and its settings, payments, purchases,
    /// quests, OAuth and webhooks aren't. Also while another of its requests is out; after Discord answered
    /// one with 401 or asked for a captcha or a verification, when Evi stops the plugin's
    /// requests and tells you; or on an Evi without it (`Feature::Discord`).
    pub fn discord(&self, req: Request, done: impl FnOnce(Result<Response, String>) + Send + 'static) -> bool {
        self.send(std::mem::offset_of!(Host, discord), &req, Box::new(done), |raw, job| unsafe { ((*self.host).discord)((*self.host).ctx, raw, job, fetch_done) })
    }
    fn send(&self, offset: usize, req: &Request, done: Box<dyn FnOnce(Result<Response, String>) + Send>, call: impl FnOnce(*const RawRequest, *mut c_void) -> bool) -> bool {
        if !self.host_has(offset) {
            return false;
        }
        let headers = header_lines(&req.headers);
        let raw = RawRequest { method: Str::new(&req.method), url: Str::new(&req.url), headers: Str::new(&headers), body: Bytes::new(&req.body) };
        let job: *mut FetchJob = Box::into_raw(Box::new((*self, done)));
        let started = call(&raw, job as *mut c_void);
        if !started {
            drop(unsafe { Box::from_raw(job) });
        }
        started
    }
    /// Inside `Plugin::gateway` only: Phoenix gets `json` instead of the event, whatever its length
    /// (the whole gateway message: `{"t":...,"s":...,"op":0,"d":{...}}`). Plugins after this one
    /// see the new one. Changing a message's text this way makes Phoenix draw it as part of the
    /// message, with its own markdown. False when this Phoenix can't (`Feature::Rewrite`).
    /// On `MESSAGE_SEND`, Discord gets this message's `content` instead (and only that).
    pub fn replace_event(&self, json: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, replace)) && unsafe { ((*self.host).replace)((*self.host).ctx, Str::new(json)) }
    }
    /// Replace a gateway dispatch's `d` payload while keeping envelope metadata and placing `"t"` first.
    pub fn replace_dispatch(&self, raw: &mut [u8], event: &str, data: &serde_json::Value) -> bool {
        crate::data::replace_dispatch(*self, raw, event, data)
    }
    /// Inside `Plugin::gateway`, for a `MESSAGE_DELETE`, `MESSAGE_DELETE_BULK` or `MESSAGE_UPDATE`
    /// from Discord: the message it's about, as Phoenix has it (its JSON: id, channel_id, author,
    /// content, timestamp...), even one from older history or from before Evi started. None for any
    /// other message, outside `gateway`, or when Phoenix doesn't have it (`Feature::Messages`):
    /// plugins can't read chats through this.
    pub fn message(&self, channel: &str, id: &str) -> Option<String> {
        let mut found = false;
        let v = self.strings(std::mem::offset_of!(Host, message), |sink, push| found = unsafe { ((*self.host).message)((*self.host).ctx, Str::new(channel), Str::new(id), sink, push) });
        if found {
            v.into_iter().next()
        } else {
            None
        }
    }
    /// Phoenix gets a gateway event of the plugin's own, any time, as if Discord had sent it: the
    /// whole message, `{"t":"MESSAGE_DELETE","d":{...}}` (`s` and `op` aren't needed). Message
    /// events only (`MESSAGE_CREATE`, `MESSAGE_UPDATE`, `MESSAGE_DELETE`, `MESSAGE_DELETE_BULK`),
    /// for the account Evi last heard from. Plugins don't see their own events in `gateway`.
    /// False when this Phoenix can't take it (`Feature::Dispatch`).
    pub fn dispatch(&self, json: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, dispatch)) && unsafe { ((*self.host).dispatch)((*self.host).ctx, Str::new(json)) }
    }
    /// Keeps a file (letters, digits, '.', '_' and '-' in its name; 100 MB each, 2 GB in all), for
    /// Phoenix to show through `file_url`. False when it couldn't.
    pub fn keep_file(&self, name: &str, data: &[u8]) -> bool {
        self.host_has(std::mem::offset_of!(Host, keep_file)) && unsafe { ((*self.host).keep_file)((*self.host).ctx, Str::new(name), Bytes::new(data)) }
    }
    /// Forgets a kept file
    pub fn forget_file(&self, name: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, keep_file)) && unsafe { ((*self.host).keep_file)((*self.host).ctx, Str::new(name), Bytes { ptr: std::ptr::null(), len: 0 }) }
    }
    /// A kept file's address, for a message Phoenix shows (an attachment's `url` and `proxy_url`):
    /// Phoenix loads it from this PC. None when it isn't kept (`Feature::Files`).
    pub fn file_url(&self, name: &str) -> Option<String> {
        let mut found = false;
        let v = self.strings(std::mem::offset_of!(Host, file_url), |sink, push| found = unsafe { ((*self.host).file_url)((*self.host).ctx, Str::new(name), sink, push) });
        if found {
            v.into_iter().next()
        } else {
            None
        }
    }
    /// Calls `Plugin::timer` with `id` once, about `after_ms` from now, on one of Evi's threads.
    /// Setting an id that's already waiting moves it. Evi rounds short waits up to 250 ms, keeps at
    /// most 32 timers a plugin, and drops them all when the plugin stops. For work that repeats,
    /// set it again from `Plugin::timer`. False when Evi can't (`Feature::Timers`).
    pub fn timer(&self, id: &str, after_ms: u64) -> bool {
        self.host_has(std::mem::offset_of!(Host, timer)) && unsafe { ((*self.host).timer)((*self.host).ctx, Str::new(id), after_ms.min(u64::MAX - 1)) }
    }
    /// Forgets a timer that hasn't come due
    pub fn forget_timer(&self, id: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, timer)) && unsafe { ((*self.host).timer)((*self.host).ctx, Str::new(id), u64::MAX) }
    }
    /// A partial JSON description if the host has one (`Feature::Lookup`).
    /// Windows Phoenix answers for the confirmed account, from what Discord saved on
    /// this PC and what it said since, then from names on screen. Nothing is fetched.
    /// It can take some milliseconds: not while rows are drawn. Treat missing fields
    /// and `None` as unknown, and never use a name as a permission or an identifier.
    pub fn lookup(&self, kind: &str, id: &str) -> Option<String> {
        let mut found = false;
        let v = self.strings(std::mem::offset_of!(Host, lookup), |sink, push| found = unsafe { ((*self.host).lookup)((*self.host).ctx, Str::new(kind), Str::new(id), sink, push) });
        if found {
            v.into_iter().next()
        } else {
            None
        }
    }
    /// A server: `id`, `name` and more when known.
    pub fn guild(&self, id: &str) -> Option<String> {
        self.lookup("guild", id)
    }
    /// A conversation: `id`, `name` (the other person's in a DM), `dm`, `recipient_ids` and a `guild_id` when known.
    pub fn channel(&self, id: &str) -> Option<String> {
        self.lookup("channel", id)
    }
    /// A person: `id`, `display_name` (it can be a nickname) and more when known.
    pub fn user(&self, id: &str) -> Option<String> {
        self.lookup("user", id)
    }
    /// Member details on supporting hosts. Unavailable on Windows Phoenix.
    pub fn member(&self, guild: &str, user: &str) -> Option<String> {
        self.lookup("member", &format!("{guild}/{user}"))
    }
    /// Voice state on supporting hosts. Unavailable on Windows Phoenix.
    pub fn voice_state(&self, user: &str) -> Option<String> {
        self.lookup("voice_state", user)
    }
    /// Tells you something: a toast in Phoenix, a Windows notification, or one of Discord's
    /// sounds. Evi names the plugin in every one, follows Discord's notification settings and
    /// volume, and drops bursts. False when it couldn't (`Feature::Toasts`,
    /// `Feature::SystemNotices`, `Feature::Sounds`).
    pub fn notice(&self, n: Notice) -> bool {
        self.host_has(std::mem::offset_of!(Host, notice)) && unsafe { ((*self.host).notice)((*self.host).ctx, Str::new(&n.line())) }
    }
    /// Convenience wrapper for a plain Discord toast (`Notice::Toast`)
    pub fn toast(self, text: impl Into<String>, tone: Tone) -> bool {
        self.notice(Notice::Toast { text: text.into(), tone, icon: None })
    }
    /// Requests a voice change. Check `Feature::Mute` separately from `Feature::Voice`.
    /// On hosts that ask first, true means queued for approval, not that the mic changed.
    /// `Voice::Join` takes `Permission::Voice`, or `Permission::ReturnToVoice` when it only ever does the
    /// first of these, and then a reason to believe they want that channel,
    /// by Evi's own knowledge rather than the plugin's:
    /// - they were in it a few minutes ago and didn't leave by themselves, or
    /// - their press just now was about it: `Event::IconClick` with `double` on someone who is in it, or
    ///   an item in that person's or the channel's menu.
    ///
    /// For any other channel it has to follow a press on something of the plugin's, and Evi asks by the
    /// channel's name each time. It never unmutes them, and Evi limits how often.
    pub fn voice(&self, v: Voice) -> bool {
        self.host_has(std::mem::offset_of!(Host, voice)) && unsafe { ((*self.host).voice)((*self.host).ctx, Str::new(&v.line())) }
    }
    /// Puts text into the open chat's message box at the caret, in place of what's selected, as
    /// typing it would, up to 4,000 characters of plain text. Nothing is sent. Right after a press on
    /// something of the plugin's own it goes in at once, one for each press, unless they said no. Any other
    /// time it needs their yes. It takes `Permission::Writing`. True means it's on its way or asked about.
    /// Use `extensions::Action::InsertComposer` for a completion event (`Feature::Compose`).
    pub fn insert_text(&self, text: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, compose)) && unsafe { ((*self.host).compose)((*self.host).ctx, Str::new(text), false) }
    }
    /// Puts `text` in place of everything in the open chat's message box ("" empties it).
    /// Nothing is sent. Also after a press it needs the person's yes, as it takes away what they typed.
    pub fn set_draft(&self, text: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, compose)) && unsafe { ((*self.host).compose)((*self.host).ctx, Str::new(text), true) }
    }
    /// Opens the plugin's dialog `id` in Phoenix, drawn with Phoenix's own modal and the same
    /// components as settings, or brings it to the front; `Plugin::dialog` says what's in it.
    /// False when this Evi can't (`Feature::Dialogs`).
    pub fn show(&self, id: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, show)) && unsafe { ((*self.host).show)((*self.host).ctx, Str::new(id), true) }
    }
    /// Closes the plugin's dialog `id`
    pub fn hide(&self, id: &str) -> bool {
        self.host_has(std::mem::offset_of!(Host, show)) && unsafe { ((*self.host).show)((*self.host).ctx, Str::new(id), false) }
    }
    /// What `show` ("show") and `hide` ("hide") were given on this thread, under `for_tests`
    #[doc(hidden)]
    pub fn shown_for_tests() -> Vec<(&'static str, String)> {
        TEST_SHOWN.with(|r| std::mem::take(&mut *r.borrow_mut()))
    }
    /// What `insert_text` ("insert") and `set_draft` ("draft") were given on this thread, under
    /// `for_tests`
    #[doc(hidden)]
    pub fn composed_for_tests() -> Vec<(&'static str, String)> {
        TEST_COMPOSED.with(|r| std::mem::take(&mut *r.borrow_mut()))
    }
    /// The `discord` requests waiting on this thread under `for_tests`, as (method, path, body),
    /// oldest first
    #[doc(hidden)]
    pub fn discord_for_tests() -> Vec<(String, String, Vec<u8>)> {
        TEST_DISCORD.with(|r| r.borrow().iter().map(|w| (w.method.clone(), w.path.clone(), w.body.clone())).collect())
    }
    /// Under `for_tests`: the oldest waiting `discord` request gets this answer now, on this
    /// thread (status 0 for none, with `body` as why). False when none waits.
    #[doc(hidden)]
    pub fn answer_discord_for_tests(status: u16, body: &str) -> bool {
        let Some(w) = TEST_DISCORD.with(|r| {
            let mut waiting = r.borrow_mut();
            (!waiting.is_empty()).then(|| waiting.remove(0))
        }) else {
            return false;
        };
        let (error, body) = if status == 0 { (body, "") } else { ("", body) };
        let res = RawResponse { status: status as u32, error: Str::new(error), headers: Str::new(""), body: Bytes::new(body.as_bytes()) };
        unsafe { (w.done)(w.user, &res) };
        true
    }
    /// What `voice` was given on this thread, under `for_tests`, as lines (`Voice::line`)
    #[doc(hidden)]
    pub fn voice_for_tests() -> Vec<String> {
        TEST_VOICE.with(|r| std::mem::take(&mut *r.borrow_mut()))
    }
    /// Under `for_tests`: `lookup` finds this
    #[doc(hidden)]
    pub fn put_for_tests(kind: &str, id: &str, json: &str) {
        TEST_LOOKUPS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(format!("{kind}:{id}"), json.to_string());
    }
    /// What `notice` was given on this thread, under `for_tests`, as lines (`Notice::line`)
    #[doc(hidden)]
    pub fn notices_for_tests() -> Vec<String> {
        TEST_NOTICES.with(|r| std::mem::take(&mut *r.borrow_mut()))
    }
    /// The timers waiting on this thread under `for_tests`, as (id, ms), in the order they were set.
    /// A test then calls `Plugin::timer` itself.
    #[doc(hidden)]
    pub fn timers_for_tests() -> Vec<(String, u64)> {
        TEST_TIMERS.with(|r| std::mem::take(&mut *r.borrow_mut()))
    }
    /// What `dispatch` was given on this thread, under `for_tests`
    #[doc(hidden)]
    pub fn dispatched_for_tests() -> Vec<String> {
        TEST_DISPATCHED.with(|r| std::mem::take(&mut *r.borrow_mut()))
    }
    /// Under `for_tests`: `message` finds this one
    #[doc(hidden)]
    pub fn put_message_for_tests(channel: &str, id: &str, json: &str) {
        TEST_MESSAGES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(format!("{channel}:{id}"), json.to_string());
    }
    /// What `replace_event` was last given on this thread, under `for_tests`
    #[doc(hidden)]
    pub fn replaced_for_tests() -> Option<String> {
        TEST_REPLACED.with(|r| r.borrow_mut().take())
    }
    /// A time as Discord's English UI shows it: "1:05 AM", from minutes past midnight
    pub fn clock(minutes: i32) -> String {
        let m = minutes.rem_euclid(1440);
        let (h24, min) = (m / 60, m % 60);
        let h = h24 % 12;
        format!("{}:{:02} {}", if h == 0 { 12 } else { h }, min, if h24 < 12 { "AM" } else { "PM" })
    }
    /// The time now, as Discord shows it
    pub fn now_label(&self) -> String {
        Self::clock(self.local_minutes())
    }
    /// The date and time now, as Discord's English UI shows a full timestamp: "Saturday, December
    /// 13, 2026 1:05 AM"
    pub fn now_long_label(&self) -> String {
        let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        Self::long_date(utc / 60 + self.utc_offset() as i64)
    }
    /// "Saturday, December 13, 2026 1:05 AM", from local minutes since 1970-01-01 00:00
    pub fn long_date(minutes: i64) -> String {
        const DAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];
        const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
        let days = minutes.div_euclid(1440);
        // Days to a civil date (Howard Hinnant's days_from_civil, inverted)
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + (m <= 2) as i64;
        format!("{}, {} {d}, {y} {}", DAYS[days.rem_euclid(7) as usize], MONTHS[(m - 1) as usize], Self::clock(minutes.rem_euclid(1440) as i32))
    }
    /// A Discord timestamp ("2026-12-13T01:39:12.345000+00:00") in local time, as Discord shows it
    pub fn time_label(&self, iso: &str) -> String {
        let num = |r: std::ops::Range<usize>| iso.get(r).and_then(|v| v.parse::<i32>().ok());
        match (num(11..13), num(14..16)) {
            (Some(h), Some(m)) => Self::clock(h * 60 + m + self.utc_offset()),
            _ => self.now_label(),
        }
    }
    /// For tests: an Evi that logs nowhere, at local time = UTC, 1:05 AM, with storage in memory
    /// (shared by every test Evi), you as user "1", no chat open and no web requests. Requests to
    /// Discord wait for `answer_discord_for_tests`.
    #[doc(hidden)]
    pub fn for_tests() -> Evi {
        use std::collections::HashMap;
        use std::sync::Mutex;
        static STORE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
        unsafe extern "C" fn log(_: *mut c_void, _: Str) {}
        unsafe extern "C" fn refresh(_: *mut c_void) {}
        unsafe extern "C" fn minutes(_: *mut c_void) -> i32 {
            65
        }
        unsafe extern "C" fn offset(_: *mut c_void) -> i32 {
            0
        }
        unsafe extern "C" fn has(_: *mut c_void, f: Str) -> bool {
            let f = f.get();
            matches!(f, "me" | "storage" | "rewrite" | "messages" | "colour" | "dispatch" | "files" | "timers" | "text_options" | "checks" | "lookup" | "toasts" | "sounds" | "mark_slots" | "system_notices" | "discord" | "voice" | "mute" | "compose" | "dialogs")
                || Place::ALL.iter().any(|p| p.feature().name() == f)
        }
        unsafe extern "C" fn me(_: *mut c_void, sink: *mut c_void, push: Sink) {
            push(sink, Str::new("1"));
        }
        unsafe extern "C" fn here(_: *mut c_void, _: *mut c_void, _: Sink) {}
        unsafe extern "C" fn load(_: *mut c_void, key: Str, sink: *mut c_void, push: Sink) -> bool {
            let g = STORE.lock().unwrap_or_else(|e| e.into_inner());
            match g.as_ref().and_then(|m| m.get(key.get())) {
                Some(v) => {
                    push(sink, Str::new(v));
                    true
                }
                None => false,
            }
        }
        unsafe extern "C" fn save(_: *mut c_void, key: Str, value: Str) -> bool {
            let mut g = STORE.lock().unwrap_or_else(|e| e.into_inner());
            let m = g.get_or_insert_with(HashMap::new);
            if value.ptr.is_null() {
                m.remove(key.get());
            } else {
                m.insert(key.get().to_string(), value.get().to_string());
            }
            true
        }
        unsafe extern "C" fn fetch(_: *mut c_void, _: *const RawRequest, _: *mut c_void, _: FetchDone) -> bool {
            false
        }
        unsafe extern "C" fn replace(_: *mut c_void, json: Str) -> bool {
            TEST_REPLACED.with(|r| *r.borrow_mut() = Some(json.get().to_string()));
            true
        }
        unsafe extern "C" fn message(_: *mut c_void, channel: Str, id: Str, sink: *mut c_void, push: Sink) -> bool {
            let g = TEST_MESSAGES.lock().unwrap_or_else(|e| e.into_inner());
            match g.as_ref().and_then(|m| m.get(&format!("{}:{}", channel.get(), id.get()))) {
                Some(v) => {
                    push(sink, Str::new(v));
                    true
                }
                None => false,
            }
        }
        unsafe extern "C" fn dispatch(_: *mut c_void, json: Str) -> bool {
            TEST_DISPATCHED.with(|r| r.borrow_mut().push(json.get().to_string()));
            true
        }
        unsafe extern "C" fn keep_file(_: *mut c_void, name: Str, data: Bytes) -> bool {
            let mut g = TEST_FILES.lock().unwrap_or_else(|e| e.into_inner());
            let m = g.get_or_insert_with(HashMap::new);
            if data.ptr.is_null() {
                m.remove(name.get());
            } else {
                m.insert(name.get().to_string(), data.get().to_vec());
            }
            true
        }
        unsafe extern "C" fn file_url(_: *mut c_void, name: Str, sink: *mut c_void, push: Sink) -> bool {
            let g = TEST_FILES.lock().unwrap_or_else(|e| e.into_inner());
            if g.as_ref().is_some_and(|m| m.contains_key(name.get())) {
                push(sink, Str::new(&format!("http://127.0.0.1:9/evi/test/{}", name.get())));
                true
            } else {
                false
            }
        }
        unsafe extern "C" fn timer(_: *mut c_void, id: Str, ms: u64) -> bool {
            TEST_TIMERS.with(|r| {
                let mut list = r.borrow_mut();
                list.retain(|(i, _)| i != id.get());
                if ms != u64::MAX {
                    list.push((id.get().to_string(), ms));
                }
            });
            true
        }
        unsafe extern "C" fn lookup(_: *mut c_void, kind: Str, id: Str, sink: *mut c_void, push: Sink) -> bool {
            let g = TEST_LOOKUPS.lock().unwrap_or_else(|e| e.into_inner());
            match g.as_ref().and_then(|m| m.get(&format!("{}:{}", kind.get(), id.get()))) {
                Some(v) => {
                    push(sink, Str::new(v));
                    true
                }
                None => false,
            }
        }
        unsafe extern "C" fn notice(_: *mut c_void, line: Str) -> bool {
            TEST_NOTICES.with(|r| r.borrow_mut().push(line.get().to_string()));
            true
        }
        unsafe extern "C" fn discord(_: *mut c_void, req: *const RawRequest, user: *mut c_void, done: FetchDone) -> bool {
            let r = &*req;
            TEST_DISCORD.with(|l| l.borrow_mut().push(TestRequest { method: r.method.get().into(), path: r.url.get().into(), body: r.body.get().to_vec(), user, done }));
            true
        }
        unsafe extern "C" fn voice(_: *mut c_void, line: Str) -> bool {
            TEST_VOICE.with(|r| r.borrow_mut().push(line.get().to_string()));
            true
        }
        unsafe extern "C" fn show(_: *mut c_void, id: Str, open: bool) -> bool {
            TEST_SHOWN.with(|r| r.borrow_mut().push((if open { "show" } else { "hide" }, id.get().to_string())));
            true
        }
        unsafe extern "C" fn compose(_: *mut c_void, text: Str, all: bool) -> bool {
            TEST_COMPOSED.with(|r| r.borrow_mut().push((if all { "draft" } else { "insert" }, text.get().to_string())));
            true
        }
        let host: &'static Host = Box::leak(Box::new(Host {
            abi: ABI,
            size: std::mem::size_of::<Host>() as u32,
            ctx: std::ptr::null_mut(),
            log,
            refresh,
            local_minutes: minutes,
            utc_offset: offset,
            has,
            me,
            here,
            load,
            save,
            fetch,
            replace,
            message,
            dispatch,
            keep_file,
            file_url,
            timer,
            lookup,
            notice,
            discord,
            voice,
            compose,
            show,
            extension: None,
        }));
        Evi { host }
    }
}

static TEST_MESSAGES: std::sync::Mutex<Option<std::collections::HashMap<String, String>>> = std::sync::Mutex::new(None);
static TEST_LOOKUPS: std::sync::Mutex<Option<std::collections::HashMap<String, String>>> = std::sync::Mutex::new(None);
static TEST_FILES: std::sync::Mutex<Option<std::collections::HashMap<String, Vec<u8>>>> = std::sync::Mutex::new(None);

std::thread_local! {
    static TEST_REPLACED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_DISPATCHED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    static TEST_TIMERS: std::cell::RefCell<Vec<(String, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
    static TEST_NOTICES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    static TEST_DISCORD: std::cell::RefCell<Vec<TestRequest>> = const { std::cell::RefCell::new(Vec::new()) };
    static TEST_VOICE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    static TEST_SHOWN: std::cell::RefCell<Vec<(&'static str, String)>> = const { std::cell::RefCell::new(Vec::new()) };
    static TEST_COMPOSED: std::cell::RefCell<Vec<(&'static str, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct TestRequest {
    method: String,
    path: String,
    body: Vec<u8>,
    user: *mut c_void,
    done: FetchDone,
}

/// Whether a plugin's `API` list lets it make a request, as Evi checks it: each entry is a method,
/// a space and a path, `*` standing for any one part of it ("DELETE /channels/*/messages/*").
/// The query isn't matched. A path with a part that isn't plain is never allowed, whatever the
/// list says: `.` or `..`, an empty part (`//`, a trailing `/`), a backslash, an escaped dot,
/// slash or backslash (`%2e`, `%2f`, `%5c`), spaces or other than ASCII. Cleaned up by an HTTP
/// client, those would reach a route the list doesn't name: `/channels/5/messages/..` is
/// `/channels/5`, and DELETE on that deletes the channel.
pub fn api_allows(api: &str, method: &str, path: &str) -> bool {
    let Some(path) = path.split('?').next().and_then(|p| p.strip_prefix('/')) else { return false };
    let path: Vec<&str> = path.split('/').collect();
    if !path.iter().all(|part| plain_part(part)) {
        return false;
    }
    api.split(',').filter_map(|entry| entry.trim().split_once(' ')).any(|(m, pattern)| {
        let Some(pattern) = pattern.trim().strip_prefix('/') else { return false };
        let pattern: Vec<&str> = pattern.split('/').collect();
        m.eq_ignore_ascii_case(method) && pattern.len() == path.len() && pattern.iter().zip(&path).all(|(p, part)| *p == "*" || p == part)
    })
}

/// One part of a path that goes where it says: not a dot segment, empty, or an escaped separator
fn plain_part(part: &str) -> bool {
    let lower = part.to_ascii_lowercase();
    !part.is_empty()
        && part != "."
        && part != ".."
        && !["%2e", "%2f", "%5c"].iter().any(|e| lower.contains(e))
        && part.bytes().all(|b| b.is_ascii_graphic() && b != b'\\' && b != b'#')
}

/// Put at the end of a line of text (after a space, so a link before it stays whole), it makes GPUI
/// draw that text red, wherever Phoenix draws it (`Feature::Colour`). Three rare spaces (U+2005
/// U+200A U+2005): where colour isn't on, they show as a little space at the end of the line. Phoenix
/// strips invisible characters like U+2063 before drawing, so the marker is spaces. Message Logger marks
/// a deleted message's lines with it, in the text it sends Phoenix (`Evi::replace_event`).
pub const RED: &str = "\u{2005}\u{200A}\u{2005}";

/// Put right after a message's own text, before text a plugin adds to it (Message Logger's
/// previous versions under your own message), it keeps that text out of the edit box when you
/// edit the message: Phoenix shows all of it, and your edit starts from the text before the marker
/// (`Feature::Hide`). Three rare spaces (U+2005 U+2005 U+200A), so it draws as nothing at the end
/// of a line. Only for text at the end of a message: everything after it is left out.
pub const HIDE: &str = "\u{2005}\u{2005}\u{200A}";

/// A label Phoenix shows after a message's text (see `Plugin::labels`)
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    /// The message's id
    pub id: String,
    /// Short, in the theme's red, with the message's text red too: "Deleted 1:05 AM". Empty keeps
    /// Phoenix's own "(edited)" as it is and only sets its tooltip (for a message Phoenix knows was
    /// edited: on any other message Phoenix would show "(edited)").
    pub text: String,
    /// Shown on hover, line breaks kept: "Deleted Saturday, December 13, 2026 1:05 AM"
    pub tooltip: String,
}

/// A setting a plugin has (`Plugin::options`). Evi shows it in the plugin's settings and keeps its
/// value in `plugins.<id>.settings` (shared with the plugin's desktop copy, so give it the same key);
/// the plugin gets every change through `Plugin::settings`.
#[derive(Clone, Debug, PartialEq)]
pub struct Opt {
    pub key: String,
    pub label: String,
    pub description: String,
    pub kind: OptKind,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum OptKind {
    /// On or off, and which it is until changed
    Switch(bool),
    /// A whole number from `min` to `max` in steps of `step`
    Number { default: i64, min: i64, max: i64, step: i64 },
    /// One line of text, at most `max` bytes, with a hint shown while it's empty. `secret` shows
    /// dots in place of the text (an API key)
    Text { default: String, placeholder: String, max: usize, secret: bool },
    /// One of a few choices, each a value and the label shown for it, and the value it has until
    /// changed
    Select { default: String, choices: Vec<(String, String)> },
    /// One of the others, which Evi doesn't show (`Opt::hidden`)
    Hidden(Box<OptKind>),
}

impl Opt {
    pub fn switch(key: &str, label: &str, description: &str, default: bool) -> Opt {
        Opt { key: key.into(), label: label.into(), description: description.into(), kind: OptKind::Switch(default) }
    }
    pub fn number(key: &str, label: &str, description: &str, default: i64, min: i64, max: i64, step: i64) -> Opt {
        Opt { key: key.into(), label: label.into(), description: description.into(), kind: OptKind::Number { default, min, max, step: step.max(1) } }
    }
    /// A line of text (a string in `plugins.<id>.settings`, as desktop's `string` setting). Evi
    /// shows it on hosts with `Feature::TextOptions`; others leave it out, and the plugin gets no
    /// value for it.
    pub fn text(key: &str, label: &str, description: &str, default: &str, placeholder: &str) -> Opt {
        Opt { key: key.into(), label: label.into(), description: description.into(), kind: OptKind::Text { default: default.into(), placeholder: placeholder.into(), max: 2000, secret: false } }
    }
    /// At most this many bytes (for a text setting)
    pub fn max(mut self, bytes: usize) -> Opt {
        if let OptKind::Text { max, .. } = &mut self.kind {
            *max = bytes.max(1);
        }
        self
    }
    /// Shown as dots, never written to Evi's log (for a text setting)
    pub fn secret(mut self) -> Opt {
        if let OptKind::Text { secret, .. } = &mut self.kind {
            *secret = true;
        }
        self
    }
    /// One of `choices`, each (value, label); the value is a string in `plugins.<id>.settings`
    pub fn select(key: &str, label: &str, description: &str, default: &str, choices: &[(&str, &str)]) -> Opt {
        let choices = choices.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect();
        Opt { key: key.into(), label: label.into(), description: description.into(), kind: OptKind::Select { default: default.into(), choices } }
    }
    /// Not shown by Evi, for a setting your own design in `Mount::SettingsPage` changes with
    /// `Action::SetSetting`: Evi takes only what this setting's kind and limits allow, as for a shown
    /// one. Last, after `max` and `secret`.
    pub fn hidden(mut self) -> Opt {
        if !matches!(self.kind, OptKind::Hidden(_)) {
            self.kind = OptKind::Hidden(Box::new(self.kind));
        }
        self
    }
    /// Whether every Evi that shows settings shows this one (switches and numbers)
    #[doc(hidden)]
    pub fn basic(&self) -> bool {
        matches!(self.kind, OptKind::Switch(_) | OptKind::Number { .. })
    }
}

/// A row under a plugin's settings (`Plugin::panel`): a title, a line saying how things are, and
/// a button (Message Logger's "Logged right now: 3 deleted, 1 edited" with "Clear logged messages").
/// Evi asks again while the settings are open, so the text can change.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// What `Plugin::pressed` gets
    pub id: String,
    pub title: String,
    pub text: String,
    /// The button's label; None for no button
    pub button: Option<String>,
    /// A red button (for something that can't be undone)
    pub danger: bool,
    /// The button can be pressed
    pub enabled: bool,
}

/// A dialog of the plugin's own (`Plugin::dialog`): a title, its parts top to bottom, and buttons
/// along its foot. Evi asks again after each `input`, so it can change as you use it: a search
/// field that narrows a list of ticks, say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dialog {
    pub title: String,
    pub items: Vec<Item>,
    pub buttons: Vec<Button>,
}

/// A part of a dialog. Its id comes back to `Plugin::input` with its value as text: "1" or "0" for
/// a switch or a tick, the number, the text, or the choice's id; "" for a button.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Item {
    /// A paragraph
    Text(String),
    /// A field, as in settings: a switch, a number, text or a choice (`Opt`)
    Field(Opt),
    /// A row with a tick box, for picking from a list
    Check { id: String, title: String, text: String, on: bool },
    /// A row with a button, as in settings
    Row(Row),
}

impl Item {
    pub fn text(s: &str) -> Item {
        Item::Text(s.into())
    }
    pub fn check(id: &str, title: &str, text: &str, on: bool) -> Item {
        Item::Check { id: id.into(), title: title.into(), text: text.into(), on }
    }
    fn line(&self) -> String {
        match self {
            Item::Text(text) => ui_line(&["text", text]),
            Item::Field(o) => o.line(),
            Item::Check { id, title, text, on } => ui_line(&["check", id, title, text, if *on { "1" } else { "0" }]),
            Item::Row(r) => r.line(),
        }
    }
}

impl From<Opt> for Item {
    fn from(o: Opt) -> Item {
        Item::Field(o)
    }
}

impl From<Row> for Item {
    fn from(r: Row) -> Item {
        Item::Row(r)
    }
}

/// A button along a dialog's foot. Pressing one doesn't close the dialog: `Evi::hide` does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub id: String,
    pub label: String,
    /// Red, for something that can't be undone
    pub danger: bool,
    /// Pressing Enter presses it
    pub primary: bool,
}

impl Button {
    pub fn new(id: &str, label: &str) -> Button {
        Button { id: id.into(), label: label.into(), danger: false, primary: false }
    }
    pub fn danger(mut self) -> Button {
        self.danger = true;
        self
    }
    pub fn primary(mut self) -> Button {
        self.primary = true;
        self
    }
}

impl Dialog {
    pub fn new(title: &str) -> Dialog {
        Dialog { title: title.into(), ..Default::default() }
    }
    pub fn item(mut self, i: impl Into<Item>) -> Dialog {
        self.items.push(i.into());
        self
    }
    pub fn button(mut self, b: Button) -> Dialog {
        self.buttons.push(b);
        self
    }
    #[doc(hidden)]
    pub fn lines(&self) -> Vec<String> {
        let flag = |b: bool| if b { "1" } else { "0" };
        std::iter::once(ui_line(&["dialog", &self.title]))
            .chain(self.items.iter().map(Item::line))
            .chain(self.buttons.iter().map(|b| ui_line(&["button", &b.id, &b.label, flag(b.danger), flag(b.primary)])))
            .collect()
    }
}

/// One setting or row as a line for Evi: fields after a kind, each after a `LABEL_SEP`
#[doc(hidden)]
pub fn ui_line(fields: &[&str]) -> String {
    fields.iter().map(|f| f.replace(LABEL_SEP, " ")).collect::<Vec<_>>().join(&LABEL_SEP.to_string())
}

/// What a right-click menu is about
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum MenuKind {
    /// A menu Evi can't tell (plugins get no target ids for it)
    #[default]
    Other,
    /// A chat message (`channel`, `message`, and its author in `user` when Evi has seen it)
    Message,
    /// A channel, thread or group DM in the list (`channel`)
    Channel,
    /// A person (`user`; `channel` too when it's a DM in the list)
    User,
    /// A server (`guild`)
    Guild,
    /// The plus button's menu by the message box (`channel`, the chat it's in), on Phoenix
    /// builds where Evi finds it (`Feature::AttachMenu`)
    Attach,
}

/// The thing a right-click menu was opened on; ids Evi could tell
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuTarget {
    pub kind: MenuKind,
    pub channel: Option<String>,
    pub message: Option<String>,
    pub user: Option<String>,
    pub guild: Option<String>,
}

impl MenuTarget {
    #[doc(hidden)]
    pub fn line(&self) -> String {
        let kind = match self.kind {
            MenuKind::Other => "other",
            MenuKind::Message => "message",
            MenuKind::Channel => "channel",
            MenuKind::User => "user",
            MenuKind::Guild => "guild",
            MenuKind::Attach => "attach",
        };
        let f = |o: &Option<String>| o.clone().unwrap_or_default();
        ui_line(&[kind, &f(&self.channel), &f(&self.message), &f(&self.user), &f(&self.guild)])
    }

    #[doc(hidden)]
    pub fn parse(line: &str) -> MenuTarget {
        let mut p = line.split(LABEL_SEP);
        let kind = match p.next().unwrap_or("") {
            "message" => MenuKind::Message,
            "channel" => MenuKind::Channel,
            "user" => MenuKind::User,
            "guild" => MenuKind::Guild,
            "attach" => MenuKind::Attach,
            _ => MenuKind::Other,
        };
        let mut id = || p.next().filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())).map(String::from);
        let (channel, message, user, guild) = (id(), id(), id(), id());
        MenuTarget { kind, channel, message, user, guild }
    }
}

/// An item a plugin adds to a right-click menu, after Discord's own
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    /// Its id within the plugin (`Plugin::menu_pressed` gets it back)
    pub id: String,
    pub label: String,
    /// A smaller line under the label ("3 deleted, 1 edited")
    pub subtext: Option<String>,
    /// Red, as Discord's own destructive items
    pub danger: bool,
    /// A tick box in front, ticked or not, as Discord's own checkbox items; None for a plain item
    pub checked: Option<bool>,
    /// Greyed out, as Discord's own items that can't be picked now
    pub disabled: bool,
}

impl MenuItem {
    pub fn new(id: &str, label: &str) -> MenuItem {
        MenuItem { id: id.into(), label: label.into(), subtext: None, danger: false, checked: None, disabled: false }
    }

    /// A tick box in front of the label. Evis without `Feature::Checks` show a plain item, so say
    /// which it is in the label or the subtext there.
    pub fn checked(mut self, on: bool) -> MenuItem {
        self.checked = Some(on);
        self
    }

    pub fn subtext(mut self, text: &str) -> MenuItem {
        self.subtext = (!text.is_empty()).then(|| text.to_string());
        self
    }

    pub fn danger(mut self) -> MenuItem {
        self.danger = true;
        self
    }

    /// Greyed out; Evi doesn't pass its press on. Evis from before this show it as any other.
    pub fn disabled(mut self, off: bool) -> MenuItem {
        self.disabled = off;
        self
    }

    #[doc(hidden)]
    pub fn line(&self) -> String {
        let mut fields = vec![self.id.as_str(), self.label.as_str(), if self.danger { "1" } else { "0" }, self.subtext.as_deref().unwrap_or("")];
        // A plain item's line is what it always was; a tick box adds a fifth field, greyed out a sixth
        match self.checked {
            Some(on) => fields.push(if on { "1" } else { "0" }),
            None if self.disabled => fields.push(""),
            None => {}
        }
        if self.disabled {
            fields.push("1");
        }
        ui_line(&fields)
    }

    #[doc(hidden)]
    pub fn parse(line: &str) -> Option<MenuItem> {
        let mut p = line.split(LABEL_SEP);
        let (id, label) = (p.next()?, p.next()?);
        let danger = p.next() == Some("1");
        let subtext = p.next().filter(|s| !s.is_empty()).map(String::from);
        // Plugins built before ticks send no fifth field
        let checked = match p.next() {
            Some("1") => Some(true),
            Some("0") => Some(false),
            _ => None,
        };
        let disabled = p.next() == Some("1");
        (!id.is_empty() && !label.is_empty()).then(|| MenuItem { id: id.into(), label: label.into(), subtext, danger, checked, disabled })
    }
}

impl Opt {
    #[doc(hidden)]
    pub fn line(&self) -> String {
        match &self.kind {
            OptKind::Switch(on) => ui_line(&["opt", &self.key, "switch", &self.label, &self.description, if *on { "1" } else { "0" }]),
            OptKind::Number { default, min, max, step } => {
                ui_line(&["opt", &self.key, "number", &self.label, &self.description, &default.to_string(), &min.to_string(), &max.to_string(), &step.to_string()])
            }
            OptKind::Text { default, placeholder, max, secret } => {
                ui_line(&["opt", &self.key, "text", &self.label, &self.description, default, placeholder, &max.to_string(), if *secret { "1" } else { "0" }])
            }
            // The choices follow the default: value, label, value, label...
            OptKind::Select { default, choices } => {
                let mut fields = vec!["opt", self.key.as_str(), "select", self.label.as_str(), self.description.as_str(), default.as_str()];
                fields.extend(choices.iter().flat_map(|(v, l)| [v.as_str(), l.as_str()]));
                ui_line(&fields)
            }
            // As the line of a shown one, under a name an older Evi passes over
            OptKind::Hidden(kind) => {
                let shown = Opt { kind: (**kind).clone(), ..self.clone() }.line();
                format!("hidden{}", shown.trim_start_matches("opt"))
            }
        }
    }
}

impl Row {
    /// Informational row with no button.
    pub fn info(title: impl Into<String>, text: impl Into<String>) -> Row {
        Row { id: String::new(), title: title.into(), text: text.into(), button: None, danger: false, enabled: true }
    }
    /// Interactive row with an enabled button.
    pub fn action(id: impl Into<String>, title: impl Into<String>, text: impl Into<String>, button: impl Into<String>) -> Row {
        Row { id: id.into(), title: title.into(), text: text.into(), button: Some(button.into()), danger: false, enabled: true }
    }
    #[doc(hidden)]
    pub fn line(&self) -> String {
        ui_line(&["row", &self.id, &self.title, &self.text, self.button.as_deref().unwrap_or(""), if self.danger { "1" } else { "0" }, if self.enabled { "1" } else { "0" }])
    }
}

/// A line Phoenix shows under a message's text, small and in the muted text colour (see
/// `Plugin::notes`)
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// The message's id
    pub id: String,
    /// One line: "8:16 AM  see you at 8" (line breaks become spaces; long text is cut with "…")
    pub text: String,
    /// Shown on hover, line breaks kept (the whole text, say)
    pub tooltip: String,
    /// The text is Discord markdown, drawn as Phoenix draws a message's text (formatting, emoji,
    /// links, line breaks kept) in the muted colour at 14px, not cut. Mentions show as Phoenix
    /// shows unknown ones. Evi hosts older than this show it as plain text.
    pub formatted: bool,
}

mod inline;
pub use inline::{InlineRow, Slot};

/// Where Phoenix is drawing someone ([`Plugin::person`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum Place {
    /// The DM list
    DmList,
    /// A server's member list
    MemberList,
    /// The people under a voice channel in the channel list
    VoiceList,
    /// A row in Friends
    FriendsList,
    /// A person in Active Now
    ActiveNow,
    /// A message header, including messages loaded from history
    ChatHeader,
    /// A profile panel or full profile
    Profile,
    /// The small profile opened from an avatar
    ProfilePopout,
}

impl Place {
    pub const ALL: [Place; 8] = [
        Place::DmList, Place::MemberList, Place::VoiceList, Place::FriendsList,
        Place::ActiveNow, Place::ChatHeader, Place::Profile, Place::ProfilePopout,
    ];
    /// Its name between Evi and plugins
    pub fn name(self) -> &'static str {
        match self {
            Place::DmList => "dm",
            Place::MemberList => "members",
            Place::VoiceList => "voice",
            Place::FriendsList => "friends",
            Place::ActiveNow => "active_now",
            Place::ChatHeader => "chat_header",
            Place::Profile => "profile",
            Place::ProfilePopout => "profile_popout",
        }
    }
    #[doc(hidden)]
    pub fn parse(name: &str) -> Option<Place> {
        Place::ALL.into_iter().find(|p| p.name() == name)
    }
    /// Whether Evi can find this row on the current Phoenix build.
    pub fn feature(self) -> Feature {
        match self {
            Place::DmList => Feature::DecorateDms,
            Place::MemberList => Feature::DecorateMembers,
            Place::VoiceList => Feature::DecorateVoice,
            Place::FriendsList => Feature::DecorateFriends,
            Place::ActiveNow => Feature::DecorateActiveNow,
            Place::ChatHeader => Feature::DecorateChatHeaders,
            Place::Profile => Feature::DecorateProfiles,
            Place::ProfilePopout => Feature::DecorateProfilePopouts,
        }
    }
    /// Conventional icon slot for this row kind.
    pub fn default_slot(self) -> Slot {
        match self {
            Place::ChatHeader => Slot::BeforeTimestamp,
            Place::Profile | Place::ProfilePopout => Slot::ProfileBadges,
            _ => Slot::AfterName,
        }
    }
}

/// One of Discord's own icons, by the name Phoenix knows it by, drawn by Phoenix at the row's
/// icon size. Discord's marks of who someone is (staff, badges, crowns, moderators, Nitro and
/// boosts) are refused, so a plugin's icon can't pass for Discord's word about a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Icon(&'static str);

impl Icon {
    pub const VOICE: Icon = Icon("VoiceNormal");
    pub const MICROPHONE: Icon = Icon("Microphone");
    pub const MUTED: Icon = Icon("MicrophoneSlash");
    pub const HEADPHONES: Icon = Icon("Headphones");
    pub const DEAFENED: Icon = Icon("HeadphonesSlash");
    pub const STREAMING: Icon = Icon("ScreenStream");
    pub const VIDEO: Icon = Icon("Video");
    pub const CLOCK: Icon = Icon("Clock");
    pub const CALENDAR: Icon = Icon("Calendar");
    pub const STAR: Icon = Icon("Star");
    pub const HEART: Icon = Icon("Heart");
    pub const BELL: Icon = Icon("Bell");
    pub const EYE: Icon = Icon("Eye");
    pub const EYE_SLASH: Icon = Icon("EyeSlash");
    pub const PIN: Icon = Icon("Pin");
    pub const LOCK: Icon = Icon("Lock");
    pub const GLOBE: Icon = Icon("GlobeEarth");
    pub const INFO: Icon = Icon("CircleInformation");
    pub const CHECK: Icon = Icon("CircleCheck");
    pub const WARNING: Icon = Icon("Warning");

    const WHO_SOMEONE_IS: [&'static str; 6] = ["Badge", "Staff", "Crown", "Moderator", "Nitro", "Boost"];

    /// Any other icon of Discord's, by its name ("CalendarPlus"); `None` for one Discord uses to
    /// say who someone is, or a name that can't be one. Evi draws nothing for a name its Phoenix
    /// build doesn't have.
    pub fn named(name: &'static str) -> Option<Icon> {
        Self::valid(name).then_some(Icon(name))
    }
    fn valid(name: &str) -> bool {
        let shaped = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric());
        let says_who = Icon::WHO_SOMEONE_IS.iter().any(|w| name.contains(w));
        shaped && !says_who
    }
    pub fn name(self) -> &'static str {
        self.0
    }
}

/// One of Discord's colour tokens, as its themes name them, so a colour follows the theme
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token(&'static str);

impl Token {
    pub const TEXT_DEFAULT: Token = Token("text-default");
    pub const TEXT_MUTED: Token = Token("text-muted");
    pub const TEXT_STRONG: Token = Token("text-strong");
    pub const TEXT_BRAND: Token = Token("text-brand");
    pub const ICON_DEFAULT: Token = Token("icon-default");
    pub const ICON_MUTED: Token = Token("icon-muted");
    pub const STATUS_DANGER: Token = Token("status-danger");
    pub const STATUS_POSITIVE: Token = Token("status-positive");
    pub const STATUS_WARNING: Token = Token("status-warning");

    /// Any other token of Discord's, by its name ("status-idle"); `None` for a name that can't
    /// be one. Evi uses its default colour for a name its Phoenix build doesn't have.
    pub fn named(name: &'static str) -> Option<Token> {
        Self::valid(name).then_some(Token(name))
    }
    fn valid(name: &str) -> bool {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    }
    pub fn name(self) -> &'static str {
        self.0
    }
}

/// An icon with a tooltip. Defaults to [`Slot::AfterName`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub icon: Icon,
    /// Shown on hover: "In General, muted"
    pub tooltip: String,
    /// `Token::ICON_MUTED` unless set
    pub colour: Token,
}

impl Mark {
    pub fn new(icon: Icon, tooltip: &str) -> Mark {
        Mark { icon, tooltip: tooltip.into(), colour: Token::ICON_MUTED }
    }
    /// Put the icon in a particular part of the row. See [`Slot::fits`].
    pub fn at(self, slot: Slot) -> Decoration {
        Decoration::At(slot, self)
    }
    pub fn colour(mut self, token: Token) -> Mark {
        self.colour = token;
        self
    }
}

/// Something a plugin adds to a person's row (`Plugin::person`), drawn by Phoenix in the row's
/// own style
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Decoration {
    /// A line under the name, small and in `Token::TEXT_MUTED`, where the row has room for one
    /// (the DM and member lists, where Phoenix shows no line of its own); one per row, the first
    /// plugin's
    Line(String),
    /// An icon after the name; several plugins' sit side by side
    Mark(Mark),
    /// An icon at a particular point in the row (`Mark::at`).
    At(Slot, Mark),
}

impl From<Mark> for Decoration {
    fn from(m: Mark) -> Decoration {
        Decoration::Mark(m)
    }
}

impl Decoration {
    #[doc(hidden)]
    pub fn line(&self) -> String {
        match self {
            Decoration::Line(text) => ui_line(&["line", text]),
            Decoration::Mark(m) | Decoration::At(Slot::AfterName, m) => ui_line(&["mark", m.icon.name(), m.colour.name(), &m.tooltip]),
            Decoration::At(slot, m) => ui_line(&["at", slot.name(), m.icon.name(), m.colour.name(), &m.tooltip]),
        }
    }
}

/// Which of Discord's toasts
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Tone {
    #[default]
    Info,
    Success,
    Failure,
}

impl Tone {
    pub fn name(self) -> &'static str {
        match self {
            Tone::Info => "info",
            Tone::Success => "success",
            Tone::Failure => "failure",
        }
    }
}

/// One of Discord's own sounds, by the name Phoenix knows it by
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sound(&'static str);

impl Sound {
    pub const MESSAGE: Sound = Sound("message1");
    pub const MENTION: Sound = Sound("mention2");
    pub const SUCCESS: Sound = Sound("success");
    pub const USER_JOIN: Sound = Sound("user_join");
    pub const USER_LEAVE: Sound = Sound("user_leave");
    pub const USER_MOVED: Sound = Sound("user_moved");
    pub const DISCONNECT: Sound = Sound("disconnect");

    /// Any other sound of Discord's, by its name ("stream_started"); `None` for a name that can't
    /// be one. Evi plays nothing for a name its Phoenix build doesn't have.
    pub fn named(name: &'static str) -> Option<Sound> {
        let shaped = !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        shaped.then_some(Sound(name))
    }
    pub fn name(self) -> &'static str {
        self.0
    }
}

/// Something to tell you (`Evi::notice`), shown or played by Phoenix and Windows
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Notice {
    /// One of Discord's toasts at the bottom of Phoenix's window
    Toast { text: String, tone: Tone, icon: Option<Icon> },
    /// A Windows notification, shown only while Phoenix isn't in front (`notice` is false while it
    /// is, so a toast can stand in); clicking it brings Phoenix forward
    System { title: String, text: String },
    Sound(Sound),
    /// Discord's own status toast: a pill at the top of the window, one at a time, the rest waiting
    /// their turn. Up for `ms` (1 to 30 seconds; Discord's own stay 3).
    Status { text: String, tone: Tone, ms: u32 },
    /// One of Discord's sounds at a volume, 0 to 100. False within a second of the last one; a name
    /// this Phoenix doesn't have plays nothing.
    Play { sound: Sound, volume: u8 },
    /// A Windows notification about someone, in front or not: their picture beside it, and a click
    /// opens your DM with them (their profile when you have none). A new one takes the place of your
    /// last with the same `tag`. Silent. False on Do Not Disturb, unless `busy_too`.
    Person { user: String, tag: String, title: String, text: String, busy_too: bool },
    /// A message in this channel that only you can see, as Discord's own commands answer. For a command
    /// that has to ask first; one that knows returns `Outcome::Reply`, which looks the same.
    OnlyYou { channel: String, text: String },
}

impl Notice {
    pub fn toast(text: &str, tone: Tone) -> Notice {
        Notice::Toast { text: text.into(), tone, icon: None }
    }
    pub fn system(title: &str, text: &str) -> Notice {
        Notice::System { title: title.into(), text: text.into() }
    }
    pub fn status(text: &str, tone: Tone, ms: u32) -> Notice {
        Notice::Status { text: text.into(), tone, ms }
    }
    pub fn play(sound: Sound, volume: u8) -> Notice {
        Notice::Play { sound, volume }
    }
    pub fn person(user: &str, tag: &str, title: &str, text: &str) -> Notice {
        Notice::Person { user: user.into(), tag: tag.into(), title: title.into(), text: text.into(), busy_too: false }
    }
    pub fn only_you(channel: &str, text: &str) -> Notice {
        Notice::OnlyYou { channel: channel.into(), text: text.into() }
    }
    /// On Do Not Disturb too, for one about someone: only for people who asked for that in your settings
    pub fn busy_too(mut self, on: bool) -> Notice {
        if let Notice::Person { busy_too, .. } = &mut self {
            *busy_too = on;
        }
        self
    }
    /// A toast's icon; nothing for other notices
    pub fn icon(mut self, with: Icon) -> Notice {
        if let Notice::Toast { icon, .. } = &mut self {
            *icon = Some(with);
        }
        self
    }
    #[doc(hidden)]
    pub fn line(&self) -> String {
        match self {
            Notice::Toast { text, tone, icon } => ui_line(&["toast", tone.name(), icon.map_or("", Icon::name), text]),
            Notice::System { title, text } => ui_line(&["system", title, text]),
            Notice::Sound(s) => ui_line(&["sound", s.name()]),
            Notice::Status { text, tone, ms } => ui_line(&["status", tone.name(), &ms.to_string(), text]),
            Notice::Play { sound, volume } => ui_line(&["play", sound.name(), &volume.to_string()]),
            Notice::Person { user, tag, title, text, busy_too } => ui_line(&["person", user, tag, title, text, if *busy_too { "1" } else { "" }]),
            Notice::OnlyYou { channel, text } => ui_line(&["only_you", channel, text]),
        }
    }
}

/// A change to where you are in voice (`Evi::voice`)
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Voice {
    /// Joins a voice channel as clicking it does; `guild` None for a DM or group call
    Join { guild: Option<String>, channel: String },
    Leave,
    /// Mutes (true) or unmutes you, as the mute button does
    Mute(bool),
}

impl Voice {
    pub fn join(guild: Option<&str>, channel: &str) -> Voice {
        Voice::Join { guild: guild.map(String::from), channel: channel.into() }
    }
    #[doc(hidden)]
    pub fn line(&self) -> String {
        match self {
            Voice::Join { guild, channel } => ui_line(&["join", guild.as_deref().unwrap_or(""), channel]),
            Voice::Leave => ui_line(&["leave"]),
            Voice::Mute(on) => ui_line(&["mute", if *on { "1" } else { "0" }]),
        }
    }
}

/// Between a label's parts on their way to Evi (in the `watched` call)
#[doc(hidden)]
pub const LABEL_SEP: char = '\u{1f}';

/// A message on screen
pub struct Message<'a> {
    pub id: &'a str,
    pub row: Rect,
    /// The text's box (as wide as the message) and the text, when it has text
    pub content: Option<(Rect, &'a str)>,
}

/// Drawing over Phoenix's chat, with Discord's fonts and Evi's colours
pub struct Canvas<'a> {
    raw: &'a RawCanvas,
}

impl Canvas<'_> {
    pub fn fill(&mut self, r: Rect, radius: f32, c: Colour) {
        unsafe { (self.raw.fill)(self.raw.ctx, r, radius, c) }
    }
    pub fn stroke(&mut self, r: Rect, radius: f32, width: f32, c: Colour) {
        unsafe { (self.raw.stroke)(self.raw.ctx, r, radius, width, c) }
    }
    /// Draws text at (x, y), at most `w` wide; returns its height
    pub fn text(&mut self, s: &str, x: f32, y: f32, w: f32, style: &TextStyle, wrap: bool) -> f32 {
        unsafe { (self.raw.text)(self.raw.ctx, Str::new(s), x, y, w, style, wrap) }
    }
    /// (width, height) of text, wrapped at `wrap` when it's above 0
    pub fn measure(&self, s: &str, style: &TextStyle, wrap: f32) -> (f32, f32) {
        let (mut w, mut h) = (0.0, 0.0);
        unsafe { (self.raw.measure)(self.raw.ctx, Str::new(s), style, wrap, &mut w, &mut h) };
        (w, h)
    }
    /// Where text laid out `width` wide ends: (x after its last character, top of its last line),
    /// relative to where it starts
    pub fn text_end(&self, s: &str, style: &TextStyle, width: f32) -> (f32, f32) {
        let (mut x, mut y) = (0.0, 0.0);
        unsafe { (self.raw.text_end)(self.raw.ctx, Str::new(s), style, width, &mut x, &mut y) };
        (x, y)
    }
    /// Evi's colours, from Phoenix's theme: "default", "strong", "muted", "subtle", "critical",
    /// "danger", "positive", "warning", "brand", "pane", "popout", "popout_border", "hover", "divider"
    pub fn colour(&self, name: &str) -> Colour {
        unsafe { (self.raw.colour)(self.raw.ctx, Str::new(name)) }
    }
    /// A value easing towards `target` over about `secs`, kept per key between frames; Evi keeps
    /// drawing while it moves
    pub fn ease(&mut self, key: &str, target: f32, secs: f32) -> f32 {
        unsafe { (self.raw.ease)(self.raw.ctx, Str::new(key), target, secs) }
    }
    pub fn clip(&mut self, r: Rect) {
        unsafe { (self.raw.clip)(self.raw.ctx, r) }
    }
    pub fn unclip(&mut self) {
        unsafe { (self.raw.unclip)(self.raw.ctx) }
    }
    /// What `draw` draws is faded to `opacity` and scaled by `scale` about `origin`
    pub fn layer(&mut self, bounds: Rect, opacity: f32, scale: f32, origin: (f32, f32), draw: impl FnOnce(&mut Self)) {
        unsafe { (self.raw.push_layer)(self.raw.ctx, bounds, opacity, scale, origin.0, origin.1) };
        draw(self);
        unsafe { (self.raw.pop_layer)(self.raw.ctx) };
    }
}

/// A plugin. Only `new` is required.
pub trait Plugin: Send + Sync + Sized + 'static {
    /// Gateway events to receive, comma-separated ("MESSAGE_CREATE,MESSAGE_DELETE")
    const EVENTS: &'static str = "";
    /// Sites `Evi::fetch` may reach, comma-separated hosts; "*.example.com" takes its subdomains
    /// too. Store review checks the list; empty (the default) means no web requests.
    const HOSTS: &'static str = "";
    /// Requests `Evi::discord` may make, comma-separated: a method, a space and a path under
    /// Discord's API, `*` for any one part of it ("GET /users/*/profile,DELETE
    /// /users/@me/relationships/*"). Store review checks the list; empty (the default) means none.
    const API: &'static str = "";
    /// Everything it does that takes the person's consent, and why. Evi asks for all of it once, right
    /// after the plugin is installed or an update adds to it, and they can change their answer any time
    /// in Plugins > Consent. What isn't listed is refused, whatever else the plugin does. Expect a no:
    /// it comes back as false or `Error::Refused`, and the rest of the plugin should still work.
    const CONSENT: &'static [Need] = &[];
    fn new(evi: Evi) -> Self;
    /// A gateway event's JSON payload (`{"t":…,"s":…,"op":0,"d":…}`), before Phoenix reads it.
    /// Change it only in place: the length can't change.
    fn gateway(&self, _event: &str, _payload: &mut [u8]) {}
    /// Its settings (the JSON object of `plugins.<id>.settings`, `{}` when there are none)
    fn settings(&self, _json: &str) {}
    /// Message ids to find on screen for `draw_chat`
    fn watched(&self) -> Vec<String> {
        Vec::new()
    }
    /// Message ids Phoenix tints red as part of their row (as Message Logger does for deleted
    /// messages): drawn by Phoenix with the message, so the tint never trails it while scrolling.
    /// Evi hosts older than this ignore it.
    fn tinted(&self) -> Vec<String> {
        Vec::new()
    }
    /// Labels Phoenix shows after a message's text, in place of its "(edited)" (as Message Logger's
    /// "Deleted 1:05 AM"), in the theme's red, with a tooltip; or, with no text, a tooltip of its
    /// own on Phoenix's "(edited)" (Message Logger's previous versions). Drawn by Phoenix with the
    /// message, so they never trail it while scrolling. Evi hosts older than this ignore it.
    fn labels(&self) -> Vec<Label> {
        Vec::new()
    }
    /// Lines Phoenix shows under a message's text, in this order, small and in the muted text
    /// colour, each with a tooltip (Message Logger's "Edited from:" and the previous versions).
    /// Drawn by Phoenix with the message, so they never trail it while scrolling. Evi hosts older
    /// than this ignore it.
    fn notes(&self) -> Vec<Note> {
        Vec::new()
    }
    /// Draw over the chat: the watched messages on screen, the chat list's rect, the mouse
    fn draw_chat(&self, _canvas: &mut Canvas, _messages: &[Message], _clip: Rect, _mouse: Option<(f32, f32)>) {}
    /// Its settings, shown in Evi in this order. Evis older than this show none.
    fn options(&self) -> Vec<Opt> {
        Vec::new()
    }
    /// Extra settings. Hosts without `fields_v1` get ordinary controls where possible.
    fn fields(&self) -> Vec<extensions::settings::Field> {
        Vec::new()
    }
    /// Requests from an extensions host. See [`extensions`] for a working command example.
    fn extension(&self, _event: extensions::Event) -> extensions::Reply {
        extensions::Reply::Pass
    }
    /// Rows under its settings, each with a button (see `Row`). Evis older than this show none.
    fn panel(&self) -> Vec<Row> {
        Vec::new()
    }
    /// A row's button was pressed
    fn pressed(&self, _id: &str) {}
    /// What's in its dialog `id`, which it opened with `Evi::show`; None closes it. Evi asks
    /// while it's open, again after each `input`. Evis older than this never ask.
    fn dialog(&self, _id: &str) -> Option<Dialog> {
        None
    }
    /// Something changed in its dialog `dialog`: the part `id` now has `value` (see `Item`). An
    /// `id` of "" means you closed it.
    fn input(&self, _dialog: &str, _id: &str, _value: &str) {}
    /// Its items for a right-click menu on `target` (none by default); called each time Phoenix
    /// builds the menu, so keep it quick
    fn menu(&self, _target: &MenuTarget) -> Vec<MenuItem> {
        Vec::new()
    }
    /// One of its menu items (`MenuItem::id`) was clicked, on `target`
    fn menu_pressed(&self, _id: &str, _target: &MenuTarget) {}
    /// A line under someone's name (`user`, their id) where Phoenix shows none of its own: in the
    /// DM list, small and muted, as a group DM's "2 Members" (Last Seen's "Last seen 3h ago").
    /// Called as Phoenix draws the row, so keep it quick; the first plugin with one wins.
    fn under_name(&self, _user: &str) -> Option<String> {
        None
    }
    /// A timer set with `Evi::timer` is due (its id). Called on one of Evi's threads, one call at a
    /// time for a plugin's timers. Evis older than this never call it.
    fn timer(&self, _id: &str) {}
    /// Called once per row, with the user id Phoenix is drawing. In chat this is the
    /// author, not the message id. Use [`Mark::at`] to choose a position in the row.
    /// Check `evi.has(place.feature())` for the row and [`Feature::MarkSlots`] for
    /// explicit positions. Older hosts can still show a DM line through `under_name`.
    ///
    /// This runs during layout. If `try_lock` fails, skip the row.
    ///
    /// ```
    /// use evi_plugin::{Decoration, Evi, Icon, Mark, Place, Plugin, Slot};
    /// pub struct LocalTime;
    /// impl Plugin for LocalTime {
    ///     fn new(_: Evi) -> Self { LocalTime }
    ///     fn person(&self, user: &str, place: Place) -> Vec<Decoration> {
    ///         if user != "42" { return vec![]; }
    ///         let slot = match place {
    ///             Place::ChatHeader => Slot::BeforeTimestamp,
    ///             Place::Profile | Place::ProfilePopout => Slot::ProfileBadges,
    ///             Place::FriendsList | Place::MemberList | Place::DmList => Slot::AfterBadges,
    ///             _ => Slot::AfterName,
    ///         };
    ///         vec![Mark::new(Icon::CLOCK, "UTC+2").at(slot)]
    ///     }
    /// }
    /// ```
    fn person(&self, _user: &str, _place: Place) -> Vec<Decoration> {
        Vec::new()
    }
}

struct Boxed<P> {
    plugin: P,
    evi: Evi,
    /// It panicked once: it's not called again
    broken: AtomicBool,
}

impl<P> Boxed<P> {
    fn guard(&self, what: &str, f: impl FnOnce()) {
        if self.broken.load(Ordering::Relaxed) {
            return;
        }
        if catch_unwind(AssertUnwindSafe(f)).is_err() {
            self.broken.store(true, Ordering::Relaxed);
            self.evi.log(&format!("stopped after a crash in {what}"));
        }
    }
}

unsafe extern "C" fn gateway<P: Plugin>(s: *mut c_void, event: Str, ptr: *mut u8, len: usize) {
    let b = &*(s as *const Boxed<P>);
    b.guard("gateway", || b.plugin.gateway(event.get(), std::slice::from_raw_parts_mut(ptr, len)));
}

unsafe extern "C" fn settings<P: Plugin>(s: *mut c_void, json: Str) {
    let b = &*(s as *const Boxed<P>);
    b.guard("settings", || b.plugin.settings(json.get()));
}

unsafe extern "C" fn watched<P: Plugin>(s: *mut c_void, sink: *mut c_void, push: unsafe extern "C" fn(*mut c_void, Str)) {
    let b = &*(s as *const Boxed<P>);
    b.guard("watched", || {
        for id in b.plugin.watched() {
            push(sink, Str::new(&id));
        }
        // Tinted ids go through the same call, marked (the host tells them apart)
        for id in b.plugin.tinted() {
            push(sink, Str::new(&format!("tint:{id}")));
        }
        // And labels, as "label:<id>" then the text and the tooltip, each after a LABEL_SEP
        for l in b.plugin.labels() {
            let clean = |s: &str| s.replace(LABEL_SEP, " ");
            push(sink, Str::new(&format!("label:{}{LABEL_SEP}{}{LABEL_SEP}{}", l.id, clean(&l.text), clean(&l.tooltip))));
        }
        // And notes, as "note:<id>" then their place, 1 if formatted, the text and the tooltip
        // (the host sorts what it's given, so the place keeps them in order)
        for (i, n) in b.plugin.notes().into_iter().enumerate() {
            let clean = |s: &str| s.replace(LABEL_SEP, " ");
            let f = if n.formatted { "1" } else { "0" };
            push(sink, Str::new(&format!("note:{}{LABEL_SEP}{i}{LABEL_SEP}{f}{LABEL_SEP}{}{LABEL_SEP}{}", n.id, clean(&n.text), clean(&n.tooltip))));
        }
    });
}

unsafe extern "C" fn draw_chat<P: Plugin>(s: *mut c_void, canvas: *const RawCanvas, msgs: *const RawMessage, n: usize, clip: Rect, has_mouse: bool, mx: f32, my: f32) {
    let b = &*(s as *const Boxed<P>);
    b.guard("draw_chat", || {
        let raw = if n == 0 { &[][..] } else { std::slice::from_raw_parts(msgs, n) };
        let list: Vec<Message> = raw.iter().map(|m| Message { id: m.id.get(), row: m.row, content: m.has_content.then(|| (m.content, m.text.get())) }).collect();
        b.plugin.draw_chat(&mut Canvas { raw: &*canvas }, &list, clip, has_mouse.then_some((mx, my)));
    });
}

unsafe extern "C" fn ui<P: Plugin>(s: *mut c_void, sink: *mut c_void, push: Sink) {
    let b = &*(s as *const Boxed<P>);
    b.guard("ui", || {
        // An Evi from before text and choice settings is never sent one
        let newer = b.evi.has(Feature::TextOptions);
        for o in b.plugin.options() {
            if newer || o.basic() {
                push(sink, Str::new(&o.line()));
            }
        }
        let fields = b.plugin.fields();
        if !fields.is_empty() {
            let rich = b.evi.has(Feature::RichSettings);
            for field in fields {
                if let Some(line) = field.line(rich, newer) {
                    push(sink, Str::new(&line));
                }
            }
        }
        for r in b.plugin.panel() {
            push(sink, Str::new(&r.line()));
        }
    });
}

unsafe extern "C" fn dialog<P: Plugin>(s: *mut c_void, id: Str, sink: *mut c_void, push: Sink) {
    let b = &*(s as *const Boxed<P>);
    b.guard("dialog", || {
        for line in b.plugin.dialog(id.get()).iter().flat_map(Dialog::lines) {
            push(sink, Str::new(&line));
        }
    });
}

unsafe extern "C" fn input<P: Plugin>(s: *mut c_void, dialog: Str, id: Str, value: Str) {
    let b = &*(s as *const Boxed<P>);
    b.guard("input", || b.plugin.input(dialog.get(), id.get(), value.get()));
}

unsafe extern "C" fn pressed<P: Plugin>(s: *mut c_void, id: Str) {
    let b = &*(s as *const Boxed<P>);
    b.guard("pressed", || b.plugin.pressed(id.get()));
}

unsafe extern "C" fn menu<P: Plugin>(s: *mut c_void, target: Str, sink: *mut c_void, push: Sink) {
    let b = &*(s as *const Boxed<P>);
    b.guard("menu", || {
        // An Evi from before tick boxes gets plain items
        let ticks = b.evi.has(Feature::Checks);
        for mut i in b.plugin.menu(&MenuTarget::parse(target.get())) {
            if !ticks {
                i.checked = None;
            }
            push(sink, Str::new(&i.line()));
        }
    });
}

unsafe extern "C" fn menu_pressed<P: Plugin>(s: *mut c_void, id: Str, target: Str) {
    let b = &*(s as *const Boxed<P>);
    b.guard("menu_pressed", || b.plugin.menu_pressed(id.get(), &MenuTarget::parse(target.get())));
}

unsafe extern "C" fn under_name<P: Plugin>(s: *mut c_void, user: Str, sink: *mut c_void, push: Sink) {
    let b = &*(s as *const Boxed<P>);
    b.guard("under_name", || {
        let user = user.get();
        let from_person = || {
            b.plugin.person(user, Place::DmList).into_iter().find_map(|d| match d {
                Decoration::Line(text) => Some(text),
                Decoration::Mark(_) | Decoration::At(..) => None,
            })
        };
        if let Some(line) = b.plugin.under_name(user).or_else(from_person) {
            push(sink, Str::new(&line));
        }
    });
}

unsafe extern "C" fn timer<P: Plugin>(s: *mut c_void, id: Str) {
    let b = &*(s as *const Boxed<P>);
    b.guard("timer", || b.plugin.timer(id.get()));
}

unsafe extern "C" fn person<P: Plugin>(s: *mut c_void, user: Str, place: Str, sink: *mut c_void, push: Sink) {
    let b = &*(s as *const Boxed<P>);
    b.guard("person", || {
        // A list this SDK doesn't know gets nothing, rather than a guess at which one it is
        let Some(place) = Place::parse(place.get()) else { return };
        let user = user.get();
        let under = (place == Place::DmList).then(|| b.plugin.under_name(user)).flatten().map(Decoration::Line);
        let mut mark_slots = None;
        for d in under.into_iter().chain(b.plugin.person(user, place)) {
            if let Decoration::At(slot, _) = &d {
                if !slot.fits(place)
                    || (*slot != Slot::AfterName
                        && !*mark_slots.get_or_insert_with(|| b.evi.has(Feature::MarkSlots)))
                {
                    continue;
                }
            }
            push(sink, Str::new(&d.line()));
        }
    });
}

unsafe extern "C" fn stop<P: Plugin>(s: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(Box::from_raw(s as *mut Boxed<P>));
    }));
}

#[doc(hidden)]
pub unsafe fn __export<P: Plugin>(host: *const Host) -> *const Vtable {
    // Evi's own interface family, with at least what this family started with
    if host.is_null() || (*host).abi != ABI || !covers((*host).size, std::mem::offset_of!(Host, fetch), std::mem::size_of::<usize>()) {
        return std::ptr::null();
    }
    let evi = Evi { host };
    let made = catch_unwind(|| P::new(evi));
    let Ok(plugin) = made else {
        evi.log("couldn't start: it crashed");
        return std::ptr::null();
    };
    let state = Box::into_raw(Box::new(Boxed { plugin, evi, broken: AtomicBool::new(false) })) as *mut c_void;
    let consent = P::CONSENT.iter().map(Need::line).collect::<Vec<_>>().join("\n").leak();
    // One table per load (tiny); Evi keeps it until it unloads the DLL
    Box::into_raw(Box::new(Vtable {
        abi: ABI,
        size: std::mem::size_of::<Vtable>() as u32,
        state,
        events: Str::new(P::EVENTS),
        gateway: gateway::<P>,
        settings: settings::<P>,
        watched: watched::<P>,
        draw_chat: draw_chat::<P>,
        stop: stop::<P>,
        hosts: Str::new(P::HOSTS),
        ui: ui::<P>,
        pressed: pressed::<P>,
        menu: menu::<P>,
        menu_pressed: menu_pressed::<P>,
        under_name: under_name::<P>,
        timer: timer::<P>,
        person: person::<P>,
        api: Str::new(P::API),
        dialog: dialog::<P>,
        input: input::<P>,
        extension: extensions::receive::<P>,
        consent: Str::new(consent),
    }))
}

/// Makes the type the DLL's plugin: `export!(MyPlugin);`
///
/// In the store's builds (`--cfg evi_store_build`) it only names the type: evi.rest's own wrapper
/// crate makes the export, so the plugin's code needs no `unsafe` at all (the store forbids it).
#[macro_export]
macro_rules! export {
    ($t:ty) => {
        const _: () = $crate::__check::<$t>();
        #[cfg(not(evi_store_build))]
        #[no_mangle]
        pub unsafe extern "C" fn evi_plugin(host: *const $crate::Host) -> *const $crate::Vtable {
            $crate::__export::<$t>(host)
        }
        #[cfg(evi_store_build)]
        pub type __EviPlugin = $t;
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_is_checked_against_what_a_plugin_uses() {
        use Permission::*;
        const fn need(p: Permission) -> Need {
            Need::new(p, "It's for this.")
        }
        check_consent("", "", &[]);
        check_consent("READY, DRAFT_CHANGE,MESSAGE_SEND", "GET /users/*", &[need(Typing), need(Sending), need(Discord)]);
        check_consent("DRAFT_CHANGED,MY_MESSAGE_SEND", "", &[need(Voice)]);
        let refused: [(&str, &str, &[Need]); 7] = [
            ("", "GET /users/*", &[need(Voice)]),
            ("", "", &[need(Discord)]),
            ("READY,DRAFT_CHANGE", "", &[]),
            ("MESSAGE_SEND", "", &[need(Typing)]),
            ("", "", &[Need::new(Voice, "")]),
            ("", "", &[Need::new(Voice, "0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789+")]),
            ("", "", &[need(Voice), need(Voice)]),
        ];
        for (events, api, all) in refused {
            assert!(std::panic::catch_unwind(|| check_consent(events, api, all)).is_err(), "{events} {api} {all:?}");
        }
        assert_eq!(need(SavedChats).line(), "chat\u{1f}It's for this.");
    }

    #[test]
    fn storage_round_trip() {
        let evi = Evi::for_tests();
        assert_eq!(evi.load("sdk-test"), None);
        assert!(evi.save("sdk-test", "hello"));
        assert_eq!(evi.load("sdk-test").as_deref(), Some("hello"));
        assert!(evi.forget("sdk-test"));
        assert_eq!(evi.load("sdk-test"), None);
    }

    #[test]
    fn who_and_what() {
        let evi = Evi::for_tests();
        assert_eq!(evi.me().as_deref(), Some("1"));
        assert_eq!(evi.here(), None);
        assert!(evi.has(Feature::Storage));
        assert!(!evi.has(Feature::Fetch));
        assert!(!evi.fetch(Request::get("https://example.com"), |_| panic!("not called")));
    }

    #[test]
    fn where_you_are() {
        fn with(here: unsafe extern "C" fn(*mut c_void, *mut c_void, Sink)) -> Option<Here> {
            let mut h: Host = unsafe { std::ptr::read(Evi::for_tests().host) };
            h.here = here;
            Evi { host: Box::leak(Box::new(h)) }.here()
        }
        unsafe extern "C" fn dm(_: *mut c_void, sink: *mut c_void, push: Sink) {
            push(sink, Str::new("5"));
            push(sink, Str::new(""));
            push(sink, Str::new("dm"));
        }
        unsafe extern "C" fn server(_: *mut c_void, sink: *mut c_void, push: Sink) {
            push(sink, Str::new("6"));
            push(sink, Str::new("7"));
            push(sink, Str::new("server"));
        }
        unsafe extern "C" fn older(_: *mut c_void, sink: *mut c_void, push: Sink) {
            push(sink, Str::new("6"));
            push(sink, Str::new("7"));
        }
        assert_eq!(with(dm), Some(Here { channel: "5".into(), guild: None, dm: true }));
        assert_eq!(with(server), Some(Here { channel: "6".into(), guild: Some("7".into()), dm: false }));
        assert_eq!(with(older), Some(Here { channel: "6".into(), guild: Some("7".into()), dm: false }));
    }

    #[test]
    fn older_evi_answers_no() {
        // An Evi whose table ends before `has`: everything newer is "not supported", without calling
        let host = Evi::for_tests().host;
        let mut old: Host = unsafe { std::ptr::read(host) };
        old.size = std::mem::offset_of!(Host, has) as u32;
        let old: &'static Host = Box::leak(Box::new(old));
        let evi = Evi { host: old };
        assert!(!evi.has(Feature::Storage));
        assert_eq!(evi.me(), None);
        assert_eq!(evi.load("x"), None);
        assert!(!evi.save("x", "y"));
        assert!(!evi.fetch(Request::get("https://example.com"), |_| ()));
        assert_eq!(evi.local_minutes(), 65);
        assert_eq!(evi.guild("1"), None);
        assert!(!evi.notice(Notice::toast("x", Tone::Info)));
        assert!(!evi.discord(Request::get("/users/@me"), |_| panic!("not called")));
        assert!(!evi.voice(Voice::Leave));
        assert!(!evi.insert_text("x"));
        assert!(!evi.show("x"));
    }

    #[test]
    fn dialogs_of_its_own() {
        struct Picker {
            evi: Evi,
            query: std::sync::Mutex<String>,
            picked: std::sync::Mutex<Vec<String>>,
        }
        impl Plugin for Picker {
            fn new(evi: Evi) -> Self {
                Picker { evi, query: Default::default(), picked: Default::default() }
            }
            fn dialog(&self, id: &str) -> Option<Dialog> {
                (id == "pick").then(|| {
                    let q = self.query.lock().unwrap().to_lowercase();
                    let picked = self.picked.lock().unwrap();
                    [("5", "Ada"), ("6", "Grace")]
                        .into_iter()
                        .filter(|(_, n)| n.to_lowercase().contains(&q))
                        .fold(Dialog::new("Remove Friends").item(Item::text("Tick the friends to remove.")).item(Opt::text("q", "Search", "", "", "A name")), |d, (u, n)| d.item(Item::check(u, n, "", picked.iter().any(|p| p == u))))
                        .button(Button::new("cancel", "Cancel"))
                        .button(Button::new("go", "Remove").danger().primary())
                })
            }
            fn input(&self, dialog: &str, id: &str, value: &str) {
                match (dialog, id) {
                    ("pick", "q") => *self.query.lock().unwrap() = value.into(),
                    ("pick", "go" | "cancel" | "") => {
                        self.evi.hide("pick");
                    }
                    ("pick", user) if value == "1" => self.picked.lock().unwrap().push(user.into()),
                    _ => {}
                }
            }
        }
        let evi = Evi::for_tests();
        assert!(evi.has(Feature::Dialogs));
        assert!(evi.show("pick"));
        let t: &'static Vtable = unsafe { &*__export::<Picker>(evi.host) };
        let ask = |id: &str| {
            let mut out: Vec<String> = Vec::new();
            unsafe { (t.dialog)(t.state, Str::new(id), &mut out as *mut Vec<String> as *mut c_void, push_string) };
            out.into_iter().map(|l| l.replace(LABEL_SEP, "|")).collect::<Vec<_>>()
        };
        let input = |id: &str, v: &str| unsafe { (t.input)(t.state, Str::new("pick"), Str::new(id), Str::new(v)) };
        assert_eq!(
            ask("pick"),
            [
                "dialog|Remove Friends",
                "text|Tick the friends to remove.",
                "opt|q|text|Search|||A name|2000|0",
                "check|5|Ada||0",
                "check|6|Grace||0",
                "button|cancel|Cancel|0|0",
                "button|go|Remove|1|1"
            ]
        );
        input("q", "gra");
        input("6", "1");
        assert_eq!(&ask("pick")[3..], ["check|6|Grace||1", "button|cancel|Cancel|0|0", "button|go|Remove|1|1"]);
        assert!(ask("other").is_empty(), "None closes it");
        input("", "");
        assert_eq!(Evi::shown_for_tests(), [("show", "pick".to_string()), ("hide", "pick".to_string())]);
        unsafe { (t.stop)(t.state) };
    }

    #[test]
    fn the_message_box() {
        let evi = Evi::for_tests();
        assert!(evi.has(Feature::Compose));
        assert!(evi.insert_text("<t:1798761600:R>"));
        assert!(evi.set_draft(""));
        assert_eq!(Evi::composed_for_tests(), [("insert", "<t:1798761600:R>".to_string()), ("draft", String::new())]);

        let plus = MenuTarget { kind: MenuKind::Attach, channel: Some("20".into()), ..Default::default() };
        assert_eq!(MenuTarget::parse(&plus.line()), plus);

        struct Stamps(Evi);
        impl Plugin for Stamps {
            const EVENTS: &'static str = "MESSAGE_SEND";
            fn new(evi: Evi) -> Self {
                Stamps(evi)
            }
            fn gateway(&self, event: &str, payload: &mut [u8]) {
                let text = String::from_utf8_lossy(payload);
                if event == "MESSAGE_SEND" && text.contains("at noon") {
                    self.0.replace_event(&text.replace("at noon", "at <t:1798804800:t>"));
                }
            }
        }
        let p = Stamps::new(evi);
        let mut sent = br#"{"t":"MESSAGE_SEND","d":{"channel_id":"20","content":"lunch at noon"}}"#.to_vec();
        p.gateway("MESSAGE_SEND", &mut sent);
        assert_eq!(Evi::replaced_for_tests().as_deref(), Some(r#"{"t":"MESSAGE_SEND","d":{"channel_id":"20","content":"lunch at <t:1798804800:t>"}}"#));
    }

    #[test]
    fn discord_as_you_and_voice() {
        let evi = Evi::for_tests();
        assert!([Feature::Discord, Feature::Voice, Feature::Mute].into_iter().all(|f| evi.has(f)));
        let (tx, rx) = std::sync::mpsc::channel();
        let again = tx.clone();
        assert!(evi.discord(Request { method: "DELETE".into(), url: "/users/@me/relationships/5".into(), ..Default::default() }, move |r| tx.send(r.map(|r| r.status)).unwrap()));
        assert!(evi.discord(Request::post("/users/@me/channels", r#"{"recipient_id":"5"}"#), move |r| again.send(r.map(|r| r.status)).unwrap()));
        assert_eq!(
            Evi::discord_for_tests(),
            [("DELETE".into(), "/users/@me/relationships/5".into(), Vec::new()), ("POST".into(), "/users/@me/channels".into(), br#"{"recipient_id":"5"}"#.to_vec())]
        );
        assert!(rx.try_recv().is_err(), "answered only when the test says");
        assert!(Evi::answer_discord_for_tests(204, ""));
        assert!(Evi::answer_discord_for_tests(0, "offline"));
        assert!(!Evi::answer_discord_for_tests(200, ""), "none left");
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Ok(204), Err("offline".into())]);

        assert!(evi.voice(Voice::join(Some("10"), "20")));
        assert!(evi.voice(Voice::join(None, "30")));
        assert!(evi.voice(Voice::Mute(true)));
        assert!(evi.voice(Voice::Leave));
        let told: Vec<Vec<String>> = Evi::voice_for_tests().iter().map(|l| l.split(LABEL_SEP).map(String::from).collect()).collect();
        assert_eq!(told, [vec!["join", "10", "20"], vec!["join", "", "30"], vec!["mute", "1"], vec!["leave"]]);
    }

    #[test]
    fn api_lists() {
        let api = "GET /users/*/profile, DELETE /channels/*/messages/*,delete /users/@me/relationships/*";
        assert!(api_allows(api, "GET", "/users/5/profile?with_mutual_guilds=true"));
        assert!(api_allows(api, "DELETE", "/channels/1/messages/2"));
        assert!(api_allows(api, "DELETE", "/users/@me/relationships/5"));
        assert!(!api_allows(api, "PUT", "/users/@me/relationships/5"), "another method");
        assert!(!api_allows(api, "GET", "/users/5/profile/x"), "a longer path");
        assert!(!api_allows(api, "GET", "/users//profile"), "* is never nothing");
        assert!(!api_allows(api, "DELETE", "/channels/1/messages"));
        assert!(!api_allows("", "GET", "/users/@me"));
        // Paths an HTTP client would clean up into a route the list doesn't name
        for sneaky in ["/channels/1/messages/..", "/channels/1/messages/.", "/channels/1/messages/%2e%2E", "/channels/1/messages/%2F", "/channels/1/messages/a%5cb", "/channels/1/messages/a\\b", "/channels//messages/2", "/channels/1/messages/2/", "/channels/1/messages/a b", "channels/1/messages/2"] {
            assert!(!api_allows(api, "DELETE", sneaky), "{sneaky}");
        }
        // Escapes that aren't separators still go, as reactions need
        let reactions = "PUT /channels/*/messages/*/reactions/*/@me";
        assert!(api_allows(reactions, "PUT", "/channels/1/messages/2/reactions/%F0%9F%91%8D/@me"));
        assert!(api_allows(reactions, "PUT", "/channels/1/messages/2/reactions/evi:123/@me"));
    }

    #[test]
    fn lookups_and_notices() {
        let evi = Evi::for_tests();
        Evi::put_for_tests("guild", "10", r#"{"id":"10","name":"Evi"}"#);
        Evi::put_for_tests("member", "10/5", r#"{"nick":"Five"}"#);
        Evi::put_for_tests("voice_state", "5", r#"{"guild_id":"10","channel_id":"20"}"#);
        assert_eq!(evi.guild("10").as_deref(), Some(r#"{"id":"10","name":"Evi"}"#));
        assert_eq!(evi.member("10", "5").as_deref(), Some(r#"{"nick":"Five"}"#));
        assert!(evi.voice_state("5").is_some());
        assert_eq!(evi.channel("20"), None, "not one Phoenix has");
        assert_eq!(evi.lookup("messages", "20"), None, "not a kind there is");

        assert!([Feature::Toasts, Feature::SystemNotices, Feature::Sounds].into_iter().all(|f| evi.has(f)));
        assert!(evi.notice(Notice::toast(&format!("Saved{LABEL_SEP}twice"), Tone::Success).icon(Icon::CHECK)));
        assert!(evi.notice(Notice::system("Removed", "Five left Evi").icon(Icon::CHECK)));
        assert!(evi.notice(Notice::Sound(Sound::MENTION)));
        let told: Vec<Vec<String>> = Evi::notices_for_tests().iter().map(|l| l.split(LABEL_SEP).map(String::from).collect()).collect();
        assert_eq!(told, [vec!["toast", "success", "CircleCheck", "Saved twice"], vec!["system", "Removed", "Five left Evi"], vec!["sound", "mention2"]]);
        evi.notice(Notice::status(&format!("Five{LABEL_SEP}is online"), Tone::Info, 5000));
        evi.notice(Notice::play(Sound::MESSAGE, 40));
        evi.notice(Notice::person("5", "online", "Five", "is online"));
        evi.notice(Notice::person("5", "game", "Five", "is playing").busy_too(true));
        let told: Vec<Vec<String>> = Evi::notices_for_tests().iter().map(|l| l.split(LABEL_SEP).map(String::from).collect()).collect();
        assert_eq!(told, [vec!["status", Tone::Info.name(), "5000", "Five is online"], vec!["play", "message1", "40"], vec!["person", "5", "online", "Five", "is online", ""], vec!["person", "5", "game", "Five", "is playing", "1"]]);
        assert_eq!(Sound::named("stream_started").map(Sound::name), Some("stream_started"));
        assert_eq!(Sound::named("../x.mp3"), None);
    }

    #[test]
    fn headers_survive_the_trip() {
        let h = header_lines(&[("A".into(), "1".into()), ("Bad:\nName".into(), "x\r\ny".into())]);
        assert_eq!(parse_headers(&h), vec![("A".to_string(), "1".to_string()), ("BadName".to_string(), "x  y".to_string())]);
    }

    /// Settings and rows reach Evi as lines it can split back up, whatever their text holds
    #[test]
    fn settings_and_rows_as_lines() {
        let sep = LABEL_SEP.to_string();
        let o = Opt::switch("keepDeleted", "Keep deleted messages", &format!("a{sep}b"), true);
        assert_eq!(o.line().split(LABEL_SEP).collect::<Vec<_>>(), ["opt", "keepDeleted", "switch", "Keep deleted messages", "a b", "1"]);
        let n = Opt::number("limit", "Per channel", "", 50, 10, 200, 0);
        assert_eq!(n.line().split(LABEL_SEP).collect::<Vec<_>>(), ["opt", "limit", "number", "Per channel", "", "50", "10", "200", "1"]);
        let r = Row { id: "clear".into(), title: "Logged right now".into(), text: "3 deleted".into(), button: Some("Clear".into()), danger: true, enabled: false };
        assert_eq!(r.line().split(LABEL_SEP).collect::<Vec<_>>(), ["row", "clear", "Logged right now", "3 deleted", "Clear", "1", "0"]);
    }

    #[test]
    fn menu_lines_round_trip() {
        let t = MenuTarget { kind: MenuKind::Channel, channel: Some("12".into()), ..Default::default() };
        assert_eq!(MenuTarget::parse(&t.line()), t);
        assert_eq!(MenuTarget::parse("nonsense").kind, MenuKind::Other);
        let i = MenuItem::new("clear", "Clear Logged Messages").danger();
        assert_eq!(MenuItem::parse(&i.line()), Some(i.clone()));
        let i = i.subtext("3 deleted, 1 edited");
        assert_eq!(MenuItem::parse(&i.line()), Some(i));
    }

    #[test]
    fn tables_only_grow() {
        // The first entries keep their places for good
        assert_eq!(std::mem::offset_of!(Host, size), 4);
        assert_eq!(std::mem::offset_of!(Host, ctx), 8);
        assert_eq!(std::mem::offset_of!(Vtable, size), 4);
        assert_eq!(std::mem::offset_of!(Vtable, state), 8);
        assert_eq!(Feature::ALL.len(), 54);
        let names: std::collections::HashSet<_> = Feature::ALL.into_iter().map(Feature::name).collect();
        assert_eq!(names.len(), Feature::ALL.len(), "feature names must be unique");
        assert_eq!(std::mem::offset_of!(Vtable, menu), std::mem::offset_of!(Vtable, pressed) + 8);
        assert_eq!(std::mem::offset_of!(Vtable, menu_pressed), std::mem::offset_of!(Vtable, menu) + 8);
        assert_eq!(std::mem::offset_of!(Host, replace), std::mem::offset_of!(Host, fetch) + 8);
        assert_eq!(std::mem::offset_of!(Host, message), std::mem::offset_of!(Host, replace) + 8);
        assert_eq!(std::mem::offset_of!(Host, dispatch), std::mem::offset_of!(Host, message) + 8);
        assert_eq!(std::mem::offset_of!(Host, file_url), std::mem::offset_of!(Host, keep_file) + 8);
        assert_eq!(std::mem::offset_of!(Host, timer), std::mem::offset_of!(Host, file_url) + 8);
        assert_eq!(std::mem::offset_of!(Host, lookup), std::mem::offset_of!(Host, timer) + 8);
        assert_eq!(std::mem::offset_of!(Host, notice), std::mem::offset_of!(Host, lookup) + 8);
        assert_eq!(std::mem::offset_of!(Vtable, timer), std::mem::offset_of!(Vtable, under_name) + 8);
        assert_eq!(std::mem::offset_of!(Vtable, person), std::mem::offset_of!(Vtable, timer) + 8);
        assert_eq!(std::mem::offset_of!(Host, discord), std::mem::offset_of!(Host, notice) + 8);
        assert_eq!(std::mem::offset_of!(Host, voice), std::mem::offset_of!(Host, discord) + 8);
        assert_eq!(std::mem::offset_of!(Vtable, api), std::mem::offset_of!(Vtable, person) + 8);
        assert_eq!(std::mem::offset_of!(Host, compose), std::mem::offset_of!(Host, voice) + 8);
        assert_eq!(std::mem::offset_of!(Host, show), std::mem::offset_of!(Host, compose) + 8);
        assert_eq!(std::mem::offset_of!(Host, extension), std::mem::offset_of!(Host, show) + 8);
        assert_eq!(std::mem::offset_of!(Vtable, dialog), std::mem::offset_of!(Vtable, api) + 16);
        assert_eq!(std::mem::offset_of!(Vtable, input), std::mem::offset_of!(Vtable, dialog) + 8);
        assert_eq!(std::mem::offset_of!(Vtable, extension), std::mem::offset_of!(Vtable, input) + 8);
        assert_eq!(std::mem::offset_of!(Vtable, consent), std::mem::offset_of!(Vtable, extension) + 8);
    }

    #[test]
    fn decorations_on_people() {
        struct InVoice;
        impl Plugin for InVoice {
            fn new(_: Evi) -> Self {
                InVoice
            }
            fn person(&self, user: &str, place: Place) -> Vec<Decoration> {
                match (user, place) {
                    ("5", Place::VoiceList) => vec![Mark::new(Icon::MUTED, &format!("muted{LABEL_SEP}in General")).colour(Token::STATUS_DANGER).into()],
                    ("5", _) => vec![Decoration::Line("In General".into()), Mark::new(Icon::VOICE, "In General").into()],
                    _ => Vec::new(),
                }
            }
        }
        struct OnlyUnder;
        impl Plugin for OnlyUnder {
            fn new(_: Evi) -> Self {
                OnlyUnder
            }
            fn under_name(&self, _: &str) -> Option<String> {
                Some("Last seen 3h ago".into())
            }
        }
        unsafe fn ask(vt: &Vtable, user: &str, place: &str) -> Vec<Vec<String>> {
            let mut out: Vec<String> = Vec::new();
            (vt.person)(vt.state, Str::new(user), Str::new(place), &mut out as *mut Vec<String> as *mut c_void, push_string);
            out.iter().map(|l| l.split(LABEL_SEP).map(String::from).collect()).collect()
        }
        unsafe fn under(vt: &Vtable, user: &str) -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            (vt.under_name)(vt.state, Str::new(user), &mut out as *mut Vec<String> as *mut c_void, push_string);
            out
        }
        let voice = unsafe { &*__export::<InVoice>(Evi::for_tests().host) };
        let old = unsafe { &*__export::<OnlyUnder>(Evi::for_tests().host) };
        unsafe {
            assert_eq!(ask(voice, "5", "dm"), [vec!["line", "In General"], vec!["mark", "VoiceNormal", "icon-muted", "In General"]]);
            assert_eq!(ask(voice, "5", "voice"), [["mark", "MicrophoneSlash", "status-danger", "muted in General"]]);
            assert!(ask(voice, "6", "members").is_empty());
            assert!(ask(voice, "5", "a list from a newer Evi").is_empty());
            assert_eq!(under(voice, "5"), ["In General"], "an older Evi gets the DM list's line");
            assert_eq!(ask(old, "1", "dm"), [["line", "Last seen 3h ago"]], "under_name, for a newer Evi");
            assert!(ask(old, "1", "members").is_empty());
            assert_eq!(under(old, "1"), ["Last seen 3h ago"]);
            (voice.stop)(voice.state);
            (old.stop)(old.state);
        }
        for p in Place::ALL {
            assert_eq!(Place::parse(p.name()), Some(p));
            assert!(Evi::for_tests().has(p.feature()));
        }
        assert_eq!(Icon::named("CalendarPlus").map(Icon::name), Some("CalendarPlus"));
        for who in ["StaffBadge", "Badge", "Crown", "StageModerator", "NitroWheel", "BoostTier3", "", "Clock\u{1f}x"] {
            assert_eq!(Icon::named(who), None, "{who}");
        }
        assert_eq!(Token::named("status-idle").map(Token::name), Some("status-idle"));
        assert_eq!(Token::named("Status Idle"), None);
    }

    #[test]
    fn timers_set_move_and_forget() {
        let evi = Evi::for_tests();
        assert!(evi.has(Feature::Timers));
        assert!(evi.timer("poll", 5000));
        assert!(evi.timer("save", 60_000));
        assert!(evi.timer("poll", 15_000));
        assert!(evi.forget_timer("save"));
        assert_eq!(Evi::timers_for_tests(), vec![("poll".to_string(), 15_000)]);
        // An Evi from before timers: nothing is set
        let mut old: Host = unsafe { std::ptr::read(evi.host) };
        old.size = std::mem::offset_of!(Host, timer) as u32;
        let old = Evi { host: Box::leak(Box::new(old)) };
        assert!(!old.timer("poll", 5000));
        assert!(!old.forget_timer("poll"));
        assert_eq!(Evi::timers_for_tests(), vec![]);
    }

    #[test]
    fn text_and_choices_as_lines() {
        let sep = LABEL_SEP.to_string();
        let t = Opt::text("apiKey", "API key", "From your VirusTotal profile.", "", "64 letters and digits").max(64).secret();
        assert_eq!(t.line().split(LABEL_SEP).collect::<Vec<_>>(), ["opt", "apiKey", "text", "API key", "From your VirusTotal profile.", "", "64 letters and digits", "64", "1"]);
        assert!(!t.basic());
        let s = Opt::select("gap", "Time between deletions", "", "1500", &[("1000", "1 s"), ("1500", &format!("1.5{sep}s"))]);
        assert_eq!(s.line().split(LABEL_SEP).collect::<Vec<_>>(), ["opt", "gap", "select", "Time between deletions", "", "1500", "1000", "1 s", "1500", "1.5 s"]);
        assert!(Opt::switch("on", "On", "", true).basic());
        // `max` and `secret` are for text only
        assert_eq!(Opt::switch("on", "On", "", true).max(3).secret(), Opt::switch("on", "On", "", true));
        let line = Opt::number("n", "N", "", 3, 1, 9, 2).hidden().hidden().line();
        assert_eq!(line.split(LABEL_SEP).collect::<Vec<_>>(), ["hidden", "n", "number", "N", "", "3", "1", "9", "2"]);
    }

    #[test]
    fn ticked_menu_items_round_trip() {
        let i = MenuItem::new("move", "Don't F Move Me").checked(true);
        assert_eq!(i.line().split(LABEL_SEP).collect::<Vec<_>>(), ["move", "Don't F Move Me", "0", "", "1"]);
        assert_eq!(MenuItem::parse(&i.line()), Some(i));
        let off = MenuItem::new("move", "Don't F Move Me").checked(false);
        assert_eq!(MenuItem::parse(&off.line()), Some(off));
        // A plain item's line is as it was before ticks, and reads back plain
        let plain = MenuItem::new("clear", "Clear").danger();
        assert_eq!(plain.line(), ui_line(&["clear", "Clear", "1", ""]));
        assert_eq!(MenuItem::parse(&plain.line()), Some(plain));
        // Greyed out comes after the tick, which Evis from before it read as ever
        for i in [MenuItem::new("on", "Alerts").disabled(true), MenuItem::new("on", "Alerts").checked(true).disabled(true)] {
            assert_eq!(i.line().split(LABEL_SEP).nth(5), Some("1"));
            assert_eq!(MenuItem::parse(&i.line()), Some(i));
        }
    }
}
