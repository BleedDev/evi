//! evi_core: Evi inside Discord Phoenix.
//!
//! Adds an "Evi" section to Phoenix's own User Settings sidebar, right above Billing, with
//! Evi's pages as rows (Plugins, Themes, General, Advanced), as Evi does in Discord.
//!
//! Phoenix builds the sidebar from a static table of six sections, each a list of page ids,
//! and drops pages that `is_visible(page, ctx)` rejects. A normal account never sees the
//! "Staff Only" section, so Evi takes its slot in the table and borrows its staff-only page
//! ids for its rows: it makes them visible and names them. Phoenix then draws the heading
//! and rows itself, so hover, selection, focus and scrolling are native.
//!
//! Most addresses are discovered from strings and instruction shapes. Native row and UI
//! adapters also require an exact build and their instruction/layout checks to match.

// Most of what uses the shared parts isn't on other systems yet
#![cfg_attr(not(windows), allow(dead_code, unused_imports))]

#[cfg(any(windows, target_os = "linux"))]
pub mod badges;
pub mod colours;
mod cost;
mod data;
mod discord;
mod feel;
mod gateway;
mod handoff;
#[cfg(any(windows, target_os = "linux"))]
mod history;
pub mod hook;
mod host;
mod icons;
pub mod image;
/// The name the rest of Evi knows it by
pub use image as scan;
mod json_spans;
mod marks;
mod media;
mod messages;
mod net;
pub(crate) mod util;
mod notices;
mod pages;
pub mod paint;
pub mod phoenix;
pub mod plugins;
mod pulls;
pub mod scans;
mod secret;
mod start;
pub(crate) mod stores;
mod stream;
#[cfg(not(windows))]
pub mod surface;
mod svgpath;
mod sys;
mod tabs;
mod timers;
pub mod ui;

// What Evi draws, and what it does inside Phoenix's own code: on Windows so far
#[cfg(windows)]
pub mod backdrop;
#[cfg(windows)]
mod bars;
#[cfg(windows)]
mod chain;
#[cfg(windows)]
mod comp;
#[cfg(windows)]
mod composer;
#[cfg(windows)]
mod cover;
#[cfg(any(windows, target_os = "linux"))]
mod frame;
#[cfg(any(windows, target_os = "linux"))]
mod gpui_abi;
#[cfg(any(windows, target_os = "linux"))]
mod gpui_text;
#[cfg(windows)]
mod glass;
#[cfg(windows)]
mod in_frame;
pub mod inject;
#[cfg(windows)]
mod label;
#[cfg(any(windows, target_os = "linux"))]
mod menus;
#[cfg(any(windows, target_os = "linux"))]
mod native_commands;
#[cfg_attr(target_os = "macos", path = "native_rows/macos.rs")]
mod native_rows;
#[cfg_attr(target_os = "linux", path = "native_ui/linux.rs")]
#[cfg_attr(target_os = "macos", path = "native_ui/macos.rs")]
mod native_ui;
#[cfg(any(windows, target_os = "linux"))]
pub mod places;
#[cfg(windows)]
mod on_screen;
#[cfg(windows)]
mod page_body;
#[cfg(windows)]
mod page_element;
mod own_sounds;
pub mod preview;
#[cfg(windows)]
mod redraw;
#[cfg(windows)]
mod render;
#[cfg(any(windows, target_os = "linux"))]
mod settings_section;
#[cfg(windows)]
mod sounds;
#[cfg(any(windows, target_os = "linux"))]
mod stand_in;
#[cfg(windows)]
mod tint;
#[cfg(windows)]
mod trace;
#[cfg(any(windows, target_os = "linux"))]
mod under;
#[cfg(any(windows, target_os = "linux"))]
pub mod update;

#[cfg(not(windows))]
mod absent;
#[cfg(not(windows))]
use absent::{composer, cover, glass, in_frame, on_screen, redraw, sounds};
#[cfg(target_os = "linux")]
use absent::comp;
#[cfg(target_os = "macos")]
use absent::{frame, label, menus, native_commands, stand_in, tint, under, update};
#[cfg(not(windows))]
pub use pages::window_page as render;
#[cfg(target_os = "linux")]
mod rows;
#[cfg(target_os = "linux")]
use rows::{label, tint};

#[cfg(windows)]
pub use settings_section::ROUTE;
#[cfg(any(windows, target_os = "linux"))]
pub use settings_section::{evi_sections, icon_ids, locate, Found, Section, EVI_ICON_NAMES, ROWS};
pub use start::check_build;
#[cfg(target_os = "linux")]
pub use start::{goodbye, in_phoenix, start};
#[cfg(target_os = "macos")]
pub use start::{in_phoenix, start};

use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};

/// For evi_linux's examples, where nobody is signed in: as if Phoenix's user panel showed this account
#[cfg(target_os = "linux")]
pub fn panel_shows(user: u64) {
    pages::account_shows(user);
}

/// The log, kept open: opening and closing it for every line took half a millisecond, at times far more
static LOG: OnceLock<std::fs::File> = OnceLock::new();
/// A log over this is put aside at start, as evi_phoenix.log.1 (one is kept)
const LOG_MOST: u64 = 5 << 20;

/// A line in Evi's log. Each is one write to the end of the file, so lines from several threads and
/// processes stay whole, and Windows has them even if Phoenix crashes right after.
pub fn log(msg: &str) {
    use std::io::Write;
    let Some(mut f) = LOG.get().or_else(|| {
        // Unit tests don't write into the log of the Evi that's in use
        let name = if cfg!(test) { "evi_phoenix_tests.log" } else { "evi_phoenix.log" };
        let path = std::env::var_os("EVI_PHOENIX_LOG").map_or_else(|| sys::log_dir().join(name), std::path::PathBuf::from);
        let f = open_log(&path, LOG_MOST).ok()?;
        Some(LOG.get_or_init(|| f))
    }) else {
        return;
    };
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let _ = f.write_all(format!("[{t}] {msg}\n").as_bytes());
}

fn open_log(path: &std::path::Path, most: u64) -> std::io::Result<std::fs::File> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > most) {
        let mut old = path.as_os_str().to_os_string();
        old.push(".1");
        // On Windows this fails while another Discord has it open, which then goes on in the same file.
        // On Linux that one goes on in the file put aside
        let _ = std::fs::rename(path, old);
    }
    sys::open_shared(path)
}

/// Holds a lock, also one a panic was caught under (`catch_unwind`): that panic cost one call, and
/// mustn't cost every call after it
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The same without waiting: None only while someone else holds it
pub(crate) fn try_lock<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Says in the log what went wrong and where, for every panic. One under a `catch_unwind` ends there
/// and what it guards goes off or is skipped; one that gets as far as an `extern "C"`/`"system"` hook
/// aborts, as nothing may unwind into Phoenix. Functions Phoenix calls as Rust's would let it through:
/// those (native_ui/rest.rs, native_ui/requests.rs) do all of Evi's own work under a `catch_unwind`
fn log_panics() {
    std::panic::set_hook(Box::new(|p| {
        let thread = std::thread::current();
        log(&format!("evi_core: panic on thread {:?}: {}", thread.name().unwrap_or("?"), p.to_string().replace('\n', " ")));
    }));
}

#[cfg(test)]
mod log_tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn a_big_log_is_put_aside_unless_it_is_open() {
        let dir = std::env::temp_dir().join(format!("evi-log-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, old) = (dir.join("evi.log"), dir.join("evi.log.1"));
        std::fs::write(&path, "first\n".repeat(10)).unwrap();
        std::fs::write(&old, "older").unwrap();
        let held = open_log(&path, 1000).unwrap();
        // Another Discord's start: the first goes on in the file it has
        let second = open_log(&path, 10).unwrap();
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "older");
        // The starter's lines get in while both have it open
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&path).unwrap(), b"starter\n").unwrap();
        drop((held, second));
        drop(open_log(&path, 10).unwrap());
        assert!(std::fs::read_to_string(&old).unwrap().ends_with("first\nstarter\n"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "run by a_panic_is_in_the_log"]
    fn panics() {
        log_panics();
        panic!("on\npurpose");
    }

    #[test]
    fn a_panic_is_in_the_log() {
        let file = std::env::temp_dir().join(format!("evi-panic-test-{}.log", std::process::id()));
        let r = std::process::Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "log_tests::panics"]).env("EVI_PHOENIX_LOG", &file).output().unwrap();
        assert!(!r.status.success());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("evi_core: panic on thread") && text.contains("lib.rs:") && text.trim_end().ends_with("on purpose"), "{text}");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn a_caught_panic_doesnt_cost_the_lock() {
        let m = Mutex::new(1);
        let caught = std::panic::catch_unwind(|| {
            let mut g = lock(&m);
            *g = 2;
            panic!("on purpose, holding the lock");
        });
        assert!(caught.is_err() && m.is_poisoned());
        assert_eq!(*lock(&m), 2);
        assert_eq!(try_lock(&m).map(|g| *g), Some(2));
        let _held = lock(&m);
        assert!(try_lock(&m).is_none(), "someone holds it");
    }
}

/// The folder this DLL is in
pub(crate) fn own_dir() -> Option<std::path::PathBuf> {
    unsafe { sys::own_path() }.and_then(|p| p.parent().map(|d| d.to_path_buf()))
}
