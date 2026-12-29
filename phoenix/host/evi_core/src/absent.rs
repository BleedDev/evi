//! Parts of Evi that aren't on this system yet: what the rest asks of them, answered as Evi does on a
//! Phoenix where their hooks didn't go in. A part that arrives leaves this file (lib.rs).

/// Where Phoenix's settings window is (`window` a GPUI window's address, `rect` in device pixels):
/// Evi's pages go there
pub(crate) fn settings_at(_window: isize, _rect: [f32; 4], _scale: f32) {}

/// A picture behind Phoenix: none is shown here
pub(crate) mod backdrop {
    pub struct Wall;

    pub fn under_panels() -> bool {
        false
    }

    pub fn needs_restart() -> bool {
        false
    }

    pub fn wall() -> Option<Wall> {
        None
    }

    pub fn see_through(_names: &[String], _colours: &mut [Vec<u32>], _wall: &Wall) -> usize {
        0
    }

    pub fn refresh() {}

    pub const PANELS: [(usize, &[&str]); 0] = [];
}

/// Phoenix's frames see-through, for a picture under them
pub(crate) mod glass {
    pub fn ready() -> bool {
        false
    }

    pub fn failed() -> bool {
        false
    }

    pub fn colours(_names: &[String], _now: &[Vec<u32>], _solid: &[Vec<u32>], _on: bool) {}

    pub fn clear(_on: bool) {}
}

/// Evi's pages as a part of Phoenix's own frame: they're a window over it here
pub(crate) mod in_frame {
    pub fn opens(_page: &'static str) {}
}

/// Evi's layer in Phoenix's window
pub(crate) mod comp {
    /// Phoenix's settings left the frame being drawn: Evi's page goes with it
    pub fn off_with_phoenix(_window: isize) {}
}

/// Parts of Discord kept out of screenshots and streams: nothing is here, and plugins that ask for it are
/// told so
#[path = "cover/asked.rs"]
mod asked;

pub(crate) mod cover {
    use std::sync::atomic::AtomicU64;

    use evi_plugin::extensions::cover::CoverState;

    pub(crate) use super::asked::*;

    pub(crate) static GEN: AtomicU64 = AtomicU64::new(0);

    pub(crate) fn hiding() -> Vec<(String, bool)> {
        Vec::new()
    }

    pub(crate) fn reads_frames() -> bool {
        false
    }

    pub(crate) fn watching() -> bool {
        false
    }

    pub(crate) fn mouse() -> Option<(i32, i32)> {
        None
    }

    pub(crate) fn listed(_listed: Listed) {}

    pub(crate) fn unread() {}

    pub(crate) fn blind() {}

    pub(crate) fn lose() {}

    pub(crate) fn new_window() {}

    pub(crate) fn heard() {}

    pub(crate) fn gateway(_event: &str, _bytes: &[u8]) {}

    pub(crate) fn refresh() {}

    pub(crate) fn keep(_plugin: &str) {}

    pub(crate) fn let_go(_plugin: &str) {}

    pub(crate) fn current() -> CoverState {
        CoverState::default()
    }
}

/// Where Discord's rows and headers are on the screen
pub(crate) mod on_screen {
    pub(crate) fn refresh() {}
}

/// What was typed into Discord's message box: it isn't followed here
pub(crate) mod composer {
    pub(crate) const TYPED: &str = "DRAFT_CHANGE";
}

/// All of Discord's window with its next frame
pub(crate) mod redraw {
    pub fn everything() {
        crate::frame::redraw();
    }

    pub fn soon() {
        crate::frame::redraw();
    }

    pub fn seen(_scene: *const u8, _size: [f32; 2]) {}

    /// Showing the last frame again isn't there yet: what moves by that stands still (native_ui/motion.rs)
    #[cfg(target_os = "linux")]
    pub fn ready() -> bool {
        false
    }

    #[cfg(target_os = "linux")]
    pub fn replay() {}
}

/// Discord's own sounds
pub(crate) mod sounds {
    pub(crate) fn play(_id: &str, _name: &str, _volume: &str) -> bool {
        false
    }
}

/// What Linux has by now and the Mac doesn't
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;
