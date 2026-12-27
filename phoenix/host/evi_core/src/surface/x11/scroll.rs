//! Smooth scrolling (XInput 2): touchpads and wheels count up, and what they counted since the last event
//! is how far to scroll.

use x11rb::protocol::xinput::{ConnectionExt as _, DeviceClassData, Fp3232, ScrollType, XIDeviceInfo};
use x11rb::rust_connection::RustConnection;

/// CSS pixels for a wheel's notch
pub(super) const NOTCH: f32 = 100.0;

struct Counter {
    device: u16,
    number: u16,
    down: bool,
    /// What a notch counts. Under 0 when it counts the other way
    notch: f64,
    last: Option<f64>,
}

#[derive(Default)]
pub(super) struct Scroll {
    counters: Vec<Counter>,
}

fn number(f: Fp3232) -> f64 {
    f64::from(f.integral) + f64::from(f.frac) / 4_294_967_296.0
}

impl Scroll {
    /// Which devices scroll smoothly, and what they count now. They go on counting while the pointer is
    /// over other windows, so it's also asked again when it comes back
    pub(super) fn read(&mut self, conn: &RustConnection) {
        // (0: all devices)
        if let Some(r) = conn.xinput_xi_query_device(0u16).ok().and_then(|c| c.reply().ok()) {
            self.set(&r.infos);
        }
    }

    fn set(&mut self, devices: &[XIDeviceInfo]) {
        self.counters.clear();
        for d in devices {
            for c in &d.classes {
                let DeviceClassData::Scroll(s) = &c.data else { continue };
                let notch = number(s.increment);
                if notch == 0.0 {
                    continue;
                }
                let last = d.classes.iter().find_map(|c| match &c.data {
                    DeviceClassData::Valuator(v) if v.number == s.number => Some(number(v.value)),
                    _ => None,
                });
                self.counters.push(Counter { device: d.deviceid, number: s.number, down: s.scroll_type == ScrollType::VERTICAL, notch, last });
            }
        }
    }

    /// Whether the device scrolls smoothly: its button presses for the wheel are then only for programs
    /// that don't know of this
    pub(super) fn has(&self, device: u16) -> bool {
        self.counters.iter().any(|c| c.device == device)
    }

    /// How far to scroll (right, down) after an event of `device` with these counts
    pub(super) fn by(&mut self, device: u16, mask: &[u32], values: &[Fp3232]) -> Option<(f32, f32)> {
        let mut by = (0.0, 0.0);
        let set = (0..mask.len() * 32).filter(|i| mask[i / 32] >> (i % 32) & 1 != 0);
        for (i, v) in set.zip(values) {
            let Some(c) = self.counters.iter_mut().find(|c| c.device == device && usize::from(c.number) == i) else { continue };
            let now = number(*v);
            // (without a last count, how far it went isn't known)
            let went = c.last.replace(now).map_or(0.0, |last| ((now - last) / c.notch) as f32 * NOTCH);
            *(if c.down { &mut by.1 } else { &mut by.0 }) += went;
        }
        (by != (0.0, 0.0)).then_some(by)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(n: f64) -> Fp3232 {
        let whole = n.floor();
        Fp3232 { integral: whole as i32, frac: ((n - whole) * 4_294_967_296.0) as u32 }
    }

    #[test]
    fn counts_become_distances() {
        let counter = |number, down, notch, last| Counter { device: 11, number, down, notch, last };
        let mut s = Scroll { counters: vec![counter(2, false, 15.0, Some(0.0)), counter(3, true, -120.0, None)] };
        assert!(s.has(11) && !s.has(12));
        // The pointer's place (0 and 1) isn't scrolling, another device's counts aren't these
        assert_eq!(s.by(11, &[0b11], &[count(5.0), count(6.0)]), None);
        assert_eq!(s.by(12, &[0b100], &[count(15.0)]), None);
        // The first count only says where it starts
        assert_eq!(s.by(11, &[0b1101], &[count(5.0), count(7.5), count(-10.0)]), Some((50.0, 0.0)));
        // It counts the other way: up to a lower number is down
        assert_eq!(s.by(11, &[0b1000], &[count(-70.0)]), Some((0.0, 50.0)));
        assert_eq!(s.by(11, &[0b1000], &[count(-70.0)]), None);
        // Fewer counts than the mask says
        assert_eq!(s.by(11, &[0b1100], &[]), None);
    }
}
