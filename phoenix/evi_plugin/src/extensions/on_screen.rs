//! Where Discord shows a chat on the screen right now.
//!
//! Register `Resource::OnScreen` with the parts to follow, of some chats or of all. `Event::OnScreen`
//! then has the whole list: once right away, and again whenever something in it moved, came or went.
//!
//! ```
//! use evi_plugin::extensions::{on_screen::Part, Resource};
//! let rows = Resource::OnScreen { parts: vec![Part::DmRow, Part::ChatHeader], channels: vec![] };
//! assert!(rows.validate().is_ok());
//! ```
//!
//! - **It's what Discord drew**, in its main window: scrolled, reordered and resized included. A part
//!   that's scrolled out isn't in the list, and one that's half out has the half that shows. Something
//!   may still lie over it, such as a menu or a dialog.
//! - **It comes after the frame**, at most about 30 times a second while things move, and always with
//!   where they came to rest. That's for putting something of yours where Discord's own is. To hide
//!   something from viewers it's too late: that's what `cover` does, before the frame is out.
//! - **While Discord is minimised** the list stays as it was drawn last. It's empty when Evi couldn't
//!   read a frame.
//! - Refused where Evi can't find what Discord draws (a Discord version it has yet to learn).
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

pub const MAX_CHATS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Part {
    /// A DM's or group's row in the DM list
    DmRow,
    /// A DM's picture in the server bar, there while it has new messages
    DmPicture,
    /// The bar over the open chat, of a DM or a server's channel. Its messages are under it
    ChatHeader,
    /// A DM's call, which takes the place of that bar
    DmCall,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    pub channel: NonZeroU64,
    pub part: Part,
    /// The part of it that shows
    pub rect: crate::Rect,
}

pub(super) fn valid(parts: &[Part], channels: &[NonZeroU64]) -> bool {
    let distinct: std::collections::HashSet<_> = channels.iter().collect();
    !parts.is_empty() && parts.iter().enumerate().all(|(i, p)| !parts[..i].contains(p)) && channels.len() <= MAX_CHATS && distinct.len() == channels.len()
}
