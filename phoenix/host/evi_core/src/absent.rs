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

/// What Linux has by now and the Mac doesn't
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;
