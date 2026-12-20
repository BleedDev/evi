//! What Evi's parts cost Phoenix, for the log: each part's calls, total and slowest time, and how
//! many of its calls ran on Phoenix's UI thread (the one drawing frames: time there is time the
//! chat can't redraw or take keys). One line every 5 minutes for the parts that ran, and a line at
//! once for a call over 50 ms (the first 30).

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::log;

pub struct Part {
    name: &'static str,
    calls: AtomicU64,
    on_ui: AtomicU64,
    total_us: AtomicU64,
    max_us: AtomicU64,
}

impl Part {
    pub const fn new(name: &'static str) -> Part {
        Part { name, calls: AtomicU64::new(0), on_ui: AtomicU64::new(0), total_us: AtomicU64::new(0), max_us: AtomicU64::new(0) }
    }
}

pub static GATEWAY: Part = Part::new("Discord events to plugins");
pub static LISTS: Part = Part::new("plugins' tinted, labels and notes lists");
pub static FRAME: Part = Part::new("reading each frame");
pub static HISTORY: Part = Part::new("loaded messages to plugins");
/// UI Automation: Phoenix answers these itself, so their time is Phoenix's too
pub static CHAT_READS: Part = Part::new("reading the chat's accessibility tree");
pub static PAGE_READS: Part = Part::new("finding the open page in the accessibility tree");
static PARTS: [&Part; 6] = [&GATEWAY, &LISTS, &FRAME, &HISTORY, &CHAT_READS, &PAGE_READS];

/// Phoenix's UI thread: the one GPUI draws frames on (frame.rs says which)
static UI_THREAD: AtomicU32 = AtomicU32::new(0);
static SLOW: AtomicU32 = AtomicU32::new(0);

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
}

pub fn ui_thread_is_this() {
    if UI_THREAD.load(Ordering::Relaxed) == 0 {
        UI_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    }
}

pub fn time<R>(part: &'static Part, f: impl FnOnce() -> R) -> R {
    let t = Instant::now();
    let r = f();
    let us = t.elapsed().as_micros() as u64;
    part.calls.fetch_add(1, Ordering::Relaxed);
    part.total_us.fetch_add(us, Ordering::Relaxed);
    part.max_us.fetch_max(us, Ordering::Relaxed);
    let ui = UI_THREAD.load(Ordering::Relaxed);
    let on_ui = ui != 0 && ui == unsafe { GetCurrentThreadId() };
    if on_ui {
        part.on_ui.fetch_add(1, Ordering::Relaxed);
    }
    if us >= 50_000 && SLOW.fetch_add(1, Ordering::Relaxed) < 30 {
        log(&format!("cost: {} took {} ms{}", part.name, us / 1000, if on_ui { " on Phoenix's UI thread" } else { "" }));
    }
    r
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
            if calls > 0 {
                line.push(format!("{} {} calls {} ms (slowest {:.1} ms, {} on the UI thread)", p.name, calls, total / 1000, max as f64 / 1000.0, on_ui));
            }
        }
        if !line.is_empty() {
            log(&format!("cost in 5 min: {}", line.join("; ")));
        }
    });
}
