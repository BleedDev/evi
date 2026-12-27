//! Tells plugins where DM rows, server bar pictures, chat headers and calls are (`Resource::OnScreen`),
//! by the last frame cover.rs was given. Phoenix's thread only says that there was one.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use evi_plugin::extensions::on_screen::{Part, Shown};

use crate::cover::{Kind, Mark};

/// Between two lists: more often is more than a plugin can draw
const PAUSE: Duration = Duration::from_millis(33);
/// A plugin that was busy or is changing accounts is asked again after this
const AGAIN: Duration = Duration::from_millis(250);

static WANTED: AtomicBool = AtomicBool::new(false);
static CHANGED: Mutex<bool> = Mutex::new(false);
static WAKE: Condvar = Condvar::new();

pub(crate) fn wanted() -> bool {
    WANTED.load(Ordering::Relaxed)
}

/// On Phoenix's thread, after each frame of its main window
pub(crate) fn drawn() {
    if WANTED.load(Ordering::Relaxed) {
        changed();
    }
}

fn changed() {
    *CHANGED.lock().unwrap_or_else(|e| e.into_inner()) = true;
    WAKE.notify_one();
}

/// A plugin asked for positions, for others, or no longer
pub(crate) fn refresh() {
    static START: std::sync::Once = std::sync::Once::new();
    WANTED.store(true, Ordering::Relaxed);
    // Tests share the process, and its plugins
    if !cfg!(test) {
        START.call_once(|| {
            let _ = std::thread::Builder::new().name("evi on screen".into()).spawn(tell);
        });
    }
    changed();
}

#[cfg(test)]
pub(crate) fn take_changed() -> bool {
    std::mem::take(&mut *CHANGED.lock().unwrap_or_else(|e| e.into_inner()))
}

fn tell() {
    let mut told = Default::default();
    loop {
        let mut g = CHANGED.lock().unwrap_or_else(|e| e.into_inner());
        while !std::mem::take(&mut *g) {
            g = WAKE.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        drop(g);
        let (marks, scale) = crate::cover::last_drawn();
        let all_told = crate::plugins::services::tell_on_screen(&shown(&marks, scale), &mut told);
        let wanted = !all_told || !told.is_empty();
        WANTED.store(wanted, Ordering::Relaxed);
        if wanted && !crate::cover::has_read() {
            // The last frame was drawn while nobody wanted it read
            crate::redraw::everything();
        }
        std::thread::sleep(if all_told { PAUSE } else { AGAIN });
        if !all_told {
            changed();
        }
    }
}

pub(crate) fn shown(marks: &[Mark], scale: f32) -> Vec<Shown> {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let mut out: Vec<Shown> = marks
        .iter()
        .filter_map(|m| {
            let part = match m.kind {
                Kind::Row => Part::DmRow,
                Kind::Bubble => Part::DmPicture,
                Kind::Header => Part::ChatHeader,
                Kind::Call => Part::DmCall,
                Kind::Viewer => return None,
            };
            let [l, t, r, b] = m.rect.map(|v| v as f32 / scale);
            Some(Shown { channel: m.channel.try_into().ok()?, part, rect: evi_plugin::Rect::new(l, t, r - l, b - t) })
        })
        .collect();
    out.sort_by(|a, b| a.part.cmp(&b.part).then(a.rect.y.total_cmp(&b.rect.y)).then(a.rect.x.total_cmp(&b.rect.x)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_get_css_pixels_from_top_to_bottom_and_no_viewer() {
        let mark = |channel, kind, rect| Mark { channel, kind, rect, clip: [0, 0, 2000, 2000] };
        let marks = [mark(1, Kind::Viewer, [0, 0, 9, 9]), mark(82, Kind::Header, [630, 48, 1800, 120]), mark(81, Kind::Row, [108, 516, 636, 582]), mark(80, Kind::Row, [108, 450, 636, 516])];
        let of = |channel: u64, part, rect| Shown { channel: channel.try_into().unwrap(), part, rect };
        assert_eq!(
            shown(&marks, 1.5),
            [
                of(80, Part::DmRow, evi_plugin::Rect::new(72.0, 300.0, 352.0, 44.0)),
                of(81, Part::DmRow, evi_plugin::Rect::new(72.0, 344.0, 352.0, 44.0)),
                of(82, Part::ChatHeader, evi_plugin::Rect::new(420.0, 32.0, 780.0, 48.0)),
            ]
        );
        assert!(shown(&[], 0.0).is_empty());
    }
}
