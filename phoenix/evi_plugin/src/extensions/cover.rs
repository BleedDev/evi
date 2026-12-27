//! Keeping parts of Discord out of your own screen share.
//!
//! Register `Resource::StreamCover` with the areas to keep private. While a Go Live stream of yours
//! runs, viewers see a black box there. You see Discord as always, and clicks go through. Only its
//! preview in Alt+Tab and on the taskbar is an icon meanwhile, since that preview would be uncovered.
//!
//! ```
//! use evi_plugin::extensions::{cover::Area, Resource};
//! let private = Resource::StreamCover { areas: vec![Area::DmList, Area::Chat], channels: vec![] };
//! assert!(private.validate().is_ok());
//! ```
//!
//! - **Sharing a screen:** the areas are black, by what each frame Discord draws says is where. A new
//!   place is black before its frame is presented, the old one until the next frame is composed, also
//!   as Discord's window moves or changes size. A chat's areas are its whole column, from its header's
//!   or call's left edge to the window's right, whichever of `Chat`, `SidePanel` and `MessageBox` you
//!   name; with no chat on the page there is nothing to cover.
//! - **All of Discord instead:** as a stream starts, while Discord is hidden or minimised and as it
//!   comes back, while Evi's own settings or dialogs are open or the mouse is on one of its notices,
//!   and if Evi can't read a frame or lost track of what it draws. Popped-out windows, menus in
//!   windows of their own and Activities are always black, since Evi can't tell what's in them.
//! - **Sharing Discord's own window:** single areas can't be covered there. The whole window is black
//!   for as long as you share it, and three seconds more when you change to something else, so tell the person: `Event::StreamCover` says
//!   `Sharing::DiscordWindow`.
//! - **Not covered:** Discord's in-game overlay, tooltips and other small hints outside the areas,
//!   Windows notifications and sound.
//!
//! # Some chats only
//!
//! With `channels` (`MAX_CHATS` at most) the areas are those chats': `Chat`, `SidePanel` and
//! `MessageBox` are covered only while one of them is on the screen, `Entry` whichever chat is.
//! Without any channels it's always, not never.
//!
//! ```
//! use evi_plugin::extensions::{cover::Area, Resource};
//! let one = std::num::NonZeroU64::new(80).unwrap();
//! let private = Resource::StreamCover { areas: vec![Area::Chat, Area::SidePanel, Area::Entry], channels: vec![one] };
//! assert!(private.validate().is_ok());
//! ```
//!
//! - **On the screen:** the chat's header or its DM call is in the frame. A picture viewer over it
//!   has its picture and sender covered too. Menus and dialogs are black only where they lie over it.
//! - **Not covered:** its messages or name shown without that header or call, as in a menu, a
//!   profile, the inbox or the quick switcher.
//!
//! # Single rows: `Entry`
//!
//! The row and the server bar picture of each named DM, found in every frame, so they stay covered as
//! they scroll, reorder or the window moves. While they do, black can reach 16 pixels past them.
//!
//! - **Covered too:** the unread count on the picture, and the name shown as you point at it.
//! - **Not covered:** the chat's name or picture anywhere else, as in the call panel, the quick
//!   switcher, menus and profiles.
//!
//! Every area but `Window` is refused where Evi can't find what Discord draws (a Discord version it
//! has yet to learn): ask for `Area::Window` then.
//!
//! When your plugin is updated or withdrawn while a stream runs, its areas stay covered until the
//! stream ends. They go at once when the person switches it off, or you drop the handle.
//!
//! Evi says once that your plugin hides parts of Discord, and its settings have a row that says so.
//!
//! The cover also shows in your own screenshots and recordings while the stream runs.
//!
//! # Any recording: `CaptureCover`
//!
//! `Resource::CaptureCover` takes the same areas and chats, and covers them for as long as it's
//! registered, stream or not. An Evi that has only `StreamCover` refuses it: `Evi::probe` says so.
//!
//! - **Covered:** everything that records the screen, as OBS, a clip tool or another app's call does.
//! - **Not covered:** a recording of Discord's window by itself, as OBS' window capture makes. Evi can't
//!   see one, and single areas aren't part of that window. Only `Area::Window` is black there too.
//! - **Tell the person:** their own screenshots are black there as well, Discord's preview in Alt+Tab
//!   and on the taskbar is an icon, and its window opens and closes without Windows' animation, all the
//!   time. Let them switch it.
//! - `CoverState::sharing` still tells of streams alone. `covered` counts these areas too.
//! - Without a stream, the areas of a plugin that's updated or withdrawn stay covered for 30 seconds.
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

pub const MAX_CHATS: usize = 200;

/// Parts of Discord's main window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Area {
    /// The open chat from top to bottom, with its header, message box and the panel beside it
    Chat,
    /// Your direct messages and the user panel under them. Nothing while a server is open
    DmList,
    /// Whatever is right of the chat: the member list, a profile, a thread, pins, search
    SidePanel,
    /// Everything under the messages of the open chat
    MessageBox,
    /// Your servers, and over them the pictures of DMs with new messages
    ServerBar,
    /// All of Discord. The only one that's as good on a share of Discord's own window
    Window,
    /// The named chats' row in the DM list and picture in the server bar, whichever chat is open.
    /// Only with `channels`
    Entry,
}

/// What your stream shows
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Sharing {
    /// You aren't streaming
    #[default]
    No,
    Screen,
    /// One of Discord's own windows: areas can't be covered alone, all of it is black
    DiscordWindow,
    /// Another app's window or a game. Discord isn't in the picture, and stays covered anyway
    OtherWindow,
    /// Evi couldn't tell. Treated like `DiscordWindow`
    Unknown,
}

/// What is covered, once Windows has agreed. With areas registered, `Nothing` while a stream runs (or
/// at any time, with `CaptureCover`) means it refused and viewers may see everything: warn the person.
/// `Areas` can be none right now, as with a server open instead of the DM list, or a chat you didn't
/// name on the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Covered { #[default] Nothing, Areas, Window }

/// `Event::StreamCover` and `Query::StreamCover`. `covered` counts every plugin's areas together.
/// Short changes from areas to the whole window, as when Discord moves, aren't told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverState {
    pub sharing: Sharing,
    pub covered: Covered,
}

pub(super) fn valid(areas: &[Area], channels: &[NonZeroU64]) -> bool {
    let distinct: std::collections::HashSet<_> = channels.iter().collect();
    let of_a_chat = |a: &Area| matches!(a, Area::Chat | Area::SidePanel | Area::MessageBox | Area::Entry);
    !areas.is_empty()
        && areas.iter().enumerate().all(|(i, a)| !areas[..i].contains(a))
        && channels.len() <= MAX_CHATS
        && distinct.len() == channels.len()
        && if channels.is_empty() { !areas.contains(&Area::Entry) } else { areas.iter().all(of_a_chat) }
}
