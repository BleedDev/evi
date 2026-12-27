//! Which Evi page is open in Phoenix's settings and where, which chat is open, and which account
//! Phoenix shows. All of it comes from Phoenix's own calls and frames: settings' header hook
//! (lib.rs), the settings window's background quad (frame.rs), and the calls that lay out the chat
//! and the user panel (native_ui/history_ops.rs).
//!
//! Never from Phoenix's accessibility tree: one UI Automation call on its window makes Phoenix build
//! that tree with every frame until it's restarted, which made a chat with messages in it stutter
//! (2026-12-22). Nothing in Evi may use UI Automation.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(windows)]
mod settings;
#[cfg(not(windows))]
pub mod window_page;
#[cfg(not(windows))]
pub use window_page::start;
#[cfg(windows)]
pub use settings::{element_at, of_row, open, phoenix_shows, settings_at, start, Open};
#[cfg(not(windows))]
pub(crate) use crate::absent::settings_at;

/// Evi's rows, as Phoenix titles their pages, and Evi's page ids.
pub const PAGES: [(&str, &str); 5] =
    [("Plugins", "plugins"), ("Themes", "themes"), ("General", "general"), ("Advanced", "advanced"), ("Developers", "developers")];

/// Phoenix's main window, once found
pub static MAIN: Mutex<Option<isize>> = Mutex::new(None);

pub fn main_hwnd() -> Option<isize> {
    MAIN.try_lock().ok().and_then(|g| *g)
}

// ---- The worker thread -----------------------------------------------------------------------------

static WORKER: OnceLock<std::thread::Thread> = OnceLock::new();

/// The worker looks again now (any thread, never waits)
pub(crate) fn wake() {
    if let Some(t) = WORKER.get() {
        t.unpark();
    }
}

// ---- The open chat ---------------------------------------------------------------------------------

/// The chats Phoenix lays out: the open one, and one beside it (a thread's pane)
struct Chats {
    open: u64,
    /// The frame `open` was last laid out for, and when
    frame: u64,
    at: Option<Instant>,
    beside: u64,
}

static CHATS: Mutex<Chats> = Mutex::new(Chats { open: 0, frame: 0, at: None, beside: 0 });

impl Chats {
    /// A chat was laid out for `frame` (0: not known, then what's laid out within a few milliseconds
    /// counts as one frame). The open chat comes first in a frame; another in the same
    /// frame is beside it, and on its own (only it changed) it stays beside it
    fn laid_out(&mut self, channel: u64, frame: u64, now: Instant) {
        if channel == 0 {
            return;
        }
        if channel != self.open {
            let same = if frame != 0 { self.frame == frame } else { self.at.is_some_and(|t| now.duration_since(t) < Duration::from_millis(5)) };
            if self.open != 0 && same {
                self.beside = channel;
                return;
            }
            if channel == self.beside && self.at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1)) {
                return;
            }
            (self.open, self.beside) = (channel, 0);
        }
        (self.frame, self.at) = (frame, Some(now));
    }
}

/// Phoenix lays out a chat (its UI thread: never waits)
pub(crate) fn chat_laid_out(channel: u64) {
    if let Ok(mut c) = CHATS.try_lock() {
        c.laid_out(channel, crate::frame::current(), Instant::now());
    }
}

/// The channel open in Phoenix's main window (on Friends and the like: the last one), and whether
/// it's a DM, once Discord has said. None before a chat was open for the account shown.
pub fn here() -> Option<(String, Option<bool>)> {
    let channel = CHATS.lock().unwrap_or_else(|e| e.into_inner()).open;
    if channel == 0 {
        return None;
    }
    let dm = if crate::discord::known_guild(channel).is_some() {
        Some(false)
    } else {
        crate::discord::private_channel(channel, None).then_some(true)
    };
    Some((channel.to_string(), dm))
}

// ---- The account -----------------------------------------------------------------------------------

/// The account Phoenix's user panel is drawn for (0 before it first is)
static ACCOUNT: AtomicU64 = AtomicU64::new(0);
static ACCOUNT_CHANGED: AtomicBool = AtomicBool::new(false);

pub(crate) fn account() -> u64 {
    ACCOUNT.load(Ordering::Acquire)
}

/// Phoenix draws its user panel for this account (its UI thread: never waits, the worker tells the rest)
pub(crate) fn account_shows(user: u64) {
    if user != 0 && ACCOUNT.swap(user, Ordering::AcqRel) != user {
        // The other account's chat isn't open for this one (one laid out in this very frame is)
        if let Ok(mut c) = CHATS.try_lock() {
            let frame = crate::frame::current();
            if frame == 0 || c.frame != frame {
                *c = Chats { open: 0, frame: 0, at: None, beside: 0 };
            }
        }
        ACCOUNT_CHANGED.store(true, Ordering::Release);
        wake();
    }
}

/// For tests and previews: the account and the chat that Phoenix would show
pub(crate) fn fixture_panel(name: Option<&str>, channel: Option<(&str, bool)>) {
    ACCOUNT.store(name.and_then(crate::discord::fixture_id).unwrap_or(0), Ordering::Release);
    CHATS.lock().unwrap_or_else(|e| e.into_inner()).open = channel.map_or(0, |(id, _)| id.parse().unwrap());
    crate::discord::refresh_panel();
}

#[cfg(test)]
mod page_tests {
    use super::*;

    #[test]
    fn the_open_chat_isnt_the_thread_beside_it() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        let mut c = Chats { open: 0, frame: 0, at: None, beside: 0 };
        c.laid_out(0, 1, t);
        assert_eq!(c.open, 0);
        c.laid_out(10, 1, t);
        c.laid_out(20, 2, t + ms(5));
        assert_eq!(c.open, 20, "another chat");
        // A thread opens beside it, then only the thread changes
        c.laid_out(20, 3, t + ms(10));
        c.laid_out(21, 3, t + ms(10));
        c.laid_out(21, 4, t + ms(20));
        assert_eq!(c.open, 20);
        // The thread on its own
        c.laid_out(21, 90, t + ms(1500));
        assert_eq!(c.open, 21);
        c.laid_out(20, 91, t + ms(1510));
        assert_eq!(c.open, 20);
    }

    /// evi.rest can turn the frame hook off: then there are no frame numbers
    #[test]
    fn the_open_chat_is_known_without_frame_numbers() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        let mut c = Chats { open: 0, frame: 0, at: None, beside: 0 };
        c.laid_out(10, 0, t);
        c.laid_out(20, 0, t + ms(300));
        assert_eq!(c.open, 20, "another chat");
        c.laid_out(20, 0, t + ms(320));
        c.laid_out(21, 0, t + ms(321));
        c.laid_out(21, 0, t + ms(340));
        assert_eq!(c.open, 20, "a thread beside it");
        c.laid_out(10, 0, t + ms(400));
        assert_eq!(c.open, 10);
    }
}
