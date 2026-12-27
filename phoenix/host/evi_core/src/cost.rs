//! What Evi's parts cost Phoenix, for the log: each part's calls, total and slowest time, and how
//! many of its calls ran on Phoenix's UI thread (the one drawing frames: time there is time the
//! chat can't redraw or take keys). One line every 5 minutes for the parts that ran, and a line at
//! once for a call over 50 ms (a few per part in those 5 minutes).
//!
//! Evi's hooks on the UI thread each take microseconds, hundreds of times a frame, so what counts is
//! their sum: `ui(group, ..)` adds a hook's time to its frame, one frame in `EVERY`. The 5 minutes'
//! line says what 99 of 100 frames stay under, the worst one, and which group it went to. Wrap only
//! Evi's part of a hook, never the call to Phoenix's own function.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::log;

pub struct Part {
    name: &'static str,
    calls: AtomicU64,
    on_ui: AtomicU64,
    total_us: AtomicU64,
    max_us: AtomicU64,
    /// Slow calls written in these 5 minutes
    slow: AtomicU32,
}

impl Part {
    pub const fn new(name: &'static str) -> Part {
        Part { name, calls: AtomicU64::new(0), on_ui: AtomicU64::new(0), total_us: AtomicU64::new(0), max_us: AtomicU64::new(0), slow: AtomicU32::new(0) }
    }
}

pub static GATEWAY: Part = Part::new("Discord events to plugins");
pub static LISTS: Part = Part::new("plugins' tinted, labels and notes lists");
pub static FRAME: Part = Part::new("reading each frame");
pub static HISTORY: Part = Part::new("loaded messages to plugins");
pub static UNREAD: Part = Part::new("counting what's unread");
static PARTS: [&Part; 5] = [&GATEWAY, &LISTS, &FRAME, &HISTORY, &UNREAD];

/// Phoenix's UI thread: the one GPUI draws frames on (frame.rs says which)
static UI_THREAD: AtomicU32 = AtomicU32::new(0);
/// Slow calls written for each part in 5 minutes
const SLOW_LINES: u32 = 6;

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
}

pub fn ui_thread_is_this() {
    if UI_THREAD.load(Ordering::Relaxed) == 0 {
        UI_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    }
}

/// Whether this is the thread Phoenix draws on (false until its first frame or window message)
pub fn on_ui_thread() -> bool {
    let ui = UI_THREAD.load(Ordering::Relaxed);
    ui != 0 && ui == unsafe { GetCurrentThreadId() }
}

pub fn time<R>(part: &'static Part, f: impl FnOnce() -> R) -> R {
    let t = Instant::now();
    let r = f();
    let us = t.elapsed().as_micros() as u64;
    part.calls.fetch_add(1, Ordering::Relaxed);
    part.total_us.fetch_add(us, Ordering::Relaxed);
    part.max_us.fetch_max(us, Ordering::Relaxed);
    let on_ui = on_ui_thread();
    if on_ui {
        part.on_ui.fetch_add(1, Ordering::Relaxed);
    }
    if us >= 50_000 && part.slow.fetch_add(1, Ordering::Relaxed) < SLOW_LINES {
        log(&format!("cost: {} took {} ms{}", part.name, us / 1000, if on_ui { " on Phoenix's UI thread" } else { "" }));
    }
    r
}

/// What Evi does on Phoenix's UI thread, by where it's hooked in
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Group {
    /// Evi's part of each frame (frame.rs)
    Frame,
    /// Marks beside names in Phoenix's rows (native_rows)
    Rows,
    /// Lines under names (under.rs)
    Lines,
    /// Window messages over Evi's pages (render.rs)
    Window,
    /// Text being laid out or painted (gpui_text.rs)
    Text,
    /// Tints, labels and notes on messages (tint.rs, label.rs)
    Marks,
    Menu,
    /// Sidebar, channel header, history: Phoenix's own views (native_ui)
    Views,
    /// Evi's layers (comp.rs)
    Layers,
}
const GROUPS: [(Group, &str); 9] = [
    (Group::Frame, "reading the frame"),
    (Group::Rows, "marks beside names"),
    (Group::Lines, "lines under names"),
    (Group::Window, "window messages"),
    (Group::Text, "text"),
    (Group::Marks, "message marks"),
    (Group::Menu, "menus"),
    (Group::Views, "Phoenix's views"),
    (Group::Layers, "Evi's layers"),
];
/// One frame in this many is measured
const EVERY: u32 = 8;
/// Four steps to each doubling of a frame's microseconds, up to a second
const BUCKETS: usize = 80;

thread_local! {
    /// This frame is measured: only ever true on the UI thread
    static SAMPLING: Cell<bool> = const { Cell::new(false) };
    static FRAMES: Cell<u32> = const { Cell::new(0) };
    /// Nanoseconds in this frame so far, by group, each without the groups called inside it
    static SPENT: Cell<[u64; GROUPS.len()]> = const { Cell::new([0; GROUPS.len()]) };
    /// Nanoseconds the calls inside the one running took
    static INSIDE: Cell<u64> = const { Cell::new(0) };
}

struct Frames {
    buckets: [AtomicU32; BUCKETS],
    /// Microseconds and its largest group (the low byte), so both change together
    worst: AtomicU64,
    group_us: [AtomicU64; GROUPS.len()],
}
static FRAME_COSTS: Frames = Frames { buckets: [const { AtomicU32::new(0) }; BUCKETS], worst: AtomicU64::new(0), group_us: [const { AtomicU64::new(0) }; GROUPS.len()] };

/// Runs Evi's part of a hook on the UI thread, its time added to the frame when that's measured
#[inline]
pub fn ui<R>(group: Group, f: impl FnOnce() -> R) -> R {
    if !SAMPLING.get() {
        return f();
    }
    let outer = INSIDE.replace(0);
    let t = Instant::now();
    let r = f();
    let ns = t.elapsed().as_nanos() as u64;
    let own = ns.saturating_sub(INSIDE.replace(outer + ns));
    let mut spent = SPENT.get();
    spent[group as usize] += own;
    SPENT.set(spent);
    r
}

/// The UI thread's frame is done: what was measured is noted, and whether the next one is
pub fn frame_done() {
    let n = FRAMES.get().wrapping_add(1);
    FRAMES.set(n);
    if SAMPLING.replace(n % EVERY == 0) {
        FRAME_COSTS.add(SPENT.get());
    }
    SPENT.set([0; GROUPS.len()]);
    INSIDE.set(0);
}

fn bucket(us: u64) -> usize {
    if us == 0 {
        return 0;
    }
    let e = us.ilog2();
    ((e * 4) as usize + ((us << 2 >> e) & 3) as usize).min(BUCKETS - 1)
}

/// The most microseconds a bucket's frames took
fn up_to(bucket: usize) -> f64 {
    2f64.powi(bucket as i32 / 4) * (1.0 + (bucket % 4 + 1) as f64 / 4.0)
}

impl Frames {
    fn add(&self, ns: [u64; GROUPS.len()]) {
        let us = ns.iter().sum::<u64>() / 1000;
        self.buckets[bucket(us)].fetch_add(1, Ordering::Relaxed);
        let mut most = 0;
        for (i, n) in ns.iter().enumerate() {
            self.group_us[i].fetch_add(n / 1000, Ordering::Relaxed);
            if *n > ns[most] {
                most = i;
            }
        }
        self.worst.fetch_max(us << 8 | most as u64, Ordering::Relaxed);
    }

    /// The frames measured since the last time, and starts over
    fn take(&self) -> Option<String> {
        let counts: Vec<u64> = self.buckets.iter().map(|b| b.swap(0, Ordering::Relaxed) as u64).collect();
        let worst = self.worst.swap(0, Ordering::Relaxed);
        let mut groups: Vec<(u64, &str)> = self.group_us.iter().zip(GROUPS).map(|(g, (_, name))| (g.swap(0, Ordering::Relaxed), name)).filter(|g| g.0 > 0).collect();
        let frames: u64 = counts.iter().sum();
        if frames == 0 {
            return None;
        }
        let (mut seen, mut p99) = (0, 0);
        for (i, n) in counts.iter().enumerate() {
            seen += n;
            if seen * 100 >= frames * 99 {
                p99 = i;
                break;
            }
        }
        groups.sort_by_key(|g| std::cmp::Reverse(g.0));
        let groups: Vec<String> = groups.iter().take(4).map(|(us, name)| format!("{name} {:.1} ms", *us as f64 / 1000.0)).collect();
        let ms = |us: f64| us / 1000.0;
        // The bucket's end can be past the worst frame in it
        let worst_us = (worst >> 8) as f64;
        Some(format!(
            "Evi's time in each frame ({frames} measured): 99% within {:.2} ms, worst {:.2} ms (mostly {}); in all: {}",
            ms(up_to(p99).min(worst_us)),
            ms(worst_us),
            GROUPS[(worst & 0xff) as usize].1,
            if groups.is_empty() { "nothing".into() } else { groups.join(", ") }
        ))
    }
}

/// The slowest call into a plugin on the UI thread: its microseconds, and the plugin and the call
static PLUGIN_US: AtomicU64 = AtomicU64::new(0);
static PLUGIN: Mutex<(String, &str)> = Mutex::new((String::new(), ""));

/// A call into a plugin took this long: noted when it's the slowest on the UI thread so far
pub fn plugin_call(us: u64, what: &'static str, id: impl FnOnce() -> String) {
    if us > PLUGIN_US.load(Ordering::Relaxed) && on_ui_thread() {
        if let Ok(mut g) = PLUGIN.try_lock() {
            PLUGIN_US.store(us, Ordering::Relaxed);
            *g = (id(), what);
        }
    }
}

pub fn start() {
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(300));
        let mut line = Vec::new();
        for p in PARTS {
            let calls = p.calls.swap(0, Ordering::Relaxed);
            let on_ui = p.on_ui.swap(0, Ordering::Relaxed);
            let total = p.total_us.swap(0, Ordering::Relaxed);
            let max = p.max_us.swap(0, Ordering::Relaxed);
            p.slow.store(0, Ordering::Relaxed);
            if calls > 0 {
                line.push(format!("{} {} calls {} ms (slowest {:.1} ms, {} on the UI thread)", p.name, calls, total / 1000, max as f64 / 1000.0, on_ui));
            }
        }
        line.extend(FRAME_COSTS.take());
        if let Ok(g) = PLUGIN.lock() {
            let us = PLUGIN_US.swap(0, Ordering::Relaxed);
            if us > 0 {
                line.push(format!("slowest plugin call on the UI thread {:.2} ms ({} of {})", us as f64 / 1000.0, g.1, g.0));
            }
        }
        line.extend(crate::tint::summary());
        if !line.is_empty() {
            log(&format!("cost in 5 min: {}", line.join("; ")));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_match_their_names() {
        for (i, (g, _)) in GROUPS.iter().enumerate() {
            assert_eq!(*g as usize, i);
        }
    }

    #[test]
    fn buckets_hold_what_they_say() {
        for us in [1u64, 2, 3, 5, 9, 100, 1000, 4097, 33_000, 900_000] {
            let b = bucket(us);
            assert!(us as f64 <= up_to(b), "{us} is over {}", up_to(b));
            assert!(us as f64 >= up_to(b) / 1.5, "{us} is far under {}", up_to(b));
        }
        assert_eq!((bucket(0), bucket(u64::MAX >> 8)), (0, BUCKETS - 1));
    }

    #[test]
    fn a_line_names_the_worst_frames_group() {
        let f = Frames { buckets: [const { AtomicU32::new(0) }; BUCKETS], worst: AtomicU64::new(0), group_us: [const { AtomicU64::new(0) }; GROUPS.len()] };
        assert_eq!(f.take(), None);
        for _ in 0..199 {
            let mut ns = [0; GROUPS.len()];
            ns[Group::Text as usize] = 100_000;
            f.add(ns);
        }
        let mut ns = [0; GROUPS.len()];
        (ns[Group::Text as usize], ns[Group::Rows as usize]) = (100_000, 7_900_000);
        f.add(ns);
        let l = f.take().unwrap();
        assert!(l.contains("200 measured") && l.contains("99% within 0.11 ms") && l.contains("worst 8.00 ms (mostly marks beside names)"), "{l}");
        assert!(l.contains("text 20.0 ms, marks beside names 7.9 ms") || l.contains("in all: text 20.0 ms"), "{l}");
        assert_eq!(f.take(), None, "starts over");
    }

    #[test]
    fn time_inside_another_group_counts_once() {
        let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
        ui(Group::Rows, || wait(1));
        assert_eq!(SPENT.get(), [0; GROUPS.len()], "not measured");
        SAMPLING.set(true);
        ui(Group::Rows, || {
            wait(4);
            ui(Group::Lines, || wait(30));
        });
        let s = SPENT.get();
        assert!(s[Group::Lines as usize] >= 30_000_000, "{s:?}");
        assert!(s[Group::Rows as usize] >= 4_000_000 && s[Group::Rows as usize] < 25_000_000, "{s:?}");
        SPENT.set([0; GROUPS.len()]);
        // One in EVERY from here on
        SAMPLING.set(false);
        INSIDE.set(0);
        let on = (0..EVERY * 3).filter(|_| {
            frame_done();
            SAMPLING.get()
        });
        assert_eq!(on.count(), 3);
        SAMPLING.set(false);
    }
}
