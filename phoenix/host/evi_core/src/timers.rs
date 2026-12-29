//! Plugins' timers (`Evi::timer`, `Plugin::timer`): store builds can't start threads, so Evi calls
//! them back. One thread for every plugin's timers, so a plugin's timers come one at a time. Short
//! waits are rounded up to 250 ms, a plugin keeps at most 32, and they go when it stops.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::log;

const MIN: Duration = Duration::from_millis(250);
const MAX_EACH: usize = 32;

struct Timer {
    plugin: String,
    id: String,
    due: Instant,
}

static TIMERS: Mutex<Vec<Timer>> = Mutex::new(Vec::new());
static WAKE: Condvar = Condvar::new();

/// Sets (or moves) a plugin's timer; `u64::MAX` forgets it. False when it has too many.
pub fn set(plugin: &str, id: &str, after_ms: u64) -> bool {
    start();
    let mut g = crate::lock(&TIMERS);
    g.retain(|t| !(t.plugin == plugin && t.id == id));
    if after_ms == u64::MAX {
        return true;
    }
    if g.iter().filter(|t| t.plugin == plugin).count() >= MAX_EACH {
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            log(&format!("{plugin}: a timer wasn't set: {MAX_EACH} are waiting already"));
        }
        return false;
    }
    let wait = Duration::from_millis(after_ms.min(30 * 24 * 3600 * 1000)).max(MIN);
    g.push(Timer { plugin: plugin.to_string(), id: id.to_string(), due: Instant::now() + wait });
    WAKE.notify_one();
    true
}

/// A plugin stopped: its timers go
pub fn forget(plugin: &str) {
    crate::lock(&TIMERS).retain(|t| t.plugin != plugin);
}

fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(|| loop {
            let due = {
                let mut g = crate::lock(&TIMERS);
                loop {
                    let now = Instant::now();
                    if let Some(i) = g.iter().enumerate().filter(|(_, t)| t.due <= now).min_by_key(|(_, t)| t.due).map(|(i, _)| i) {
                        break g.swap_remove(i);
                    }
                    let wait = g.iter().map(|t| t.due - now).min().unwrap_or(Duration::from_secs(3600));
                    g = WAKE.wait_timeout(g, wait).unwrap_or_else(|e| e.into_inner()).0;
                }
            };
            // Without the lock: the plugin may set timers while it handles this one
            crate::plugins::timer(&due.plugin, &due.id);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_move_forget_and_limit() {
        let p = "timers-test";
        assert!(set(p, "a", 10_000));
        assert!(set(p, "a", 20_000));
        assert_eq!(TIMERS.lock().unwrap().iter().filter(|t| t.plugin == p).count(), 1, "the same id moves");
        assert!(set(p, "a", u64::MAX));
        assert_eq!(TIMERS.lock().unwrap().iter().filter(|t| t.plugin == p).count(), 0);
        for i in 0..MAX_EACH {
            assert!(set(p, &i.to_string(), 60_000));
        }
        assert!(!set(p, "one too many", 60_000));
        forget(p);
        assert_eq!(TIMERS.lock().unwrap().iter().filter(|t| t.plugin == p).count(), 0);
    }
}
