//! Keeps plugins' chat marks on their messages while the chat moves (wheel, scroll bar, keys, new
//! messages, the list's ends), in the frame Phoenix moves the text.
//!
//! Phoenix's accessibility tree (AccessKit) is read in process, right after each of Phoenix's frames
//! goes out (comp.rs counts its Presents and wakes the reader, uia.rs), so the marks are drawn from
//! where the messages are in that very frame. Phoenix handles input, lays out, paints and presents
//! on one thread: a wheel turn noted when n frames were out is on screen from frame n+1.
//!
//! If the tree turns out to trail Phoenix's picture (measured on wheel turns: `lag` frames), Evi
//! covers those frames by moving the marks by the turns Phoenix has drawn but the tree doesn't show
//! yet: a notch is the system's wheel lines x 20 DIP (GPUI's list) until a turn shows the real step.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::uia::ChatMark;

/// How many frames Phoenix has presented (all its windows)
pub static FRAMES: AtomicU64 = AtomicU64::new(0);

/// What happened in the last second, for the log
#[derive(Default)]
struct Diag {
    since: Option<std::time::Instant>,
    frames: u32,
    reads: u32,
    skipped: u32,
    read_ms: f32,
    read_max: f32,
    turns: u32,
    waits: u32,
    late: u32,
    wait_ms: f32,
    wait_max: f32,
    drawn: u32,
}

static DIAG: Mutex<Option<Diag>> = Mutex::new(None);

fn diag(f: impl FnOnce(&mut Diag)) {
    let Ok(mut g) = DIAG.try_lock() else { return };
    let d = g.get_or_insert_with(Diag::default);
    f(d);
    let since = *d.since.get_or_insert_with(std::time::Instant::now);
    if since.elapsed().as_secs_f32() >= 1.0 {
        if d.turns > 0 || d.waits > 0 {
            crate::log(&format!(
                "scroll: 1 s: {} Phoenix frames, {} wheel turns, {} reads ({} skipped, {:.1} ms avg, {:.1} worst), {} marks frames drawn, {} frames waited ({:.1} ms avg, {:.1} worst, {} ran out)",
                d.frames,
                d.turns,
                d.reads,
                d.skipped,
                d.read_ms / d.reads.max(1) as f32,
                d.read_max,
                d.drawn,
                d.waits,
                d.wait_ms / d.waits.max(1) as f32,
                d.wait_max,
                d.late
            ));
        }
        *d = Diag { since: Some(std::time::Instant::now()), ..Default::default() };
    }
}

pub fn diag_frame() {
    diag(|d| d.frames += 1);
}

pub fn diag_read(ms: f32) {
    diag(|d| {
        d.reads += 1;
        d.read_ms += ms;
        d.read_max = d.read_max.max(ms);
    });
}

pub fn diag_drawn() {
    diag(|d| d.drawn += 1);
}

/// The last of Phoenix's frames whose chat marks Evi has on screen (or found it has none to change)
static DONE: Mutex<u64> = Mutex::new(0);
static DONE_CV: std::sync::Condvar = std::sync::Condvar::new();

/// Evi's marks for Phoenix's frame `f` are presented (or need no change)
pub fn done(f: u64) {
    let mut g = DONE.lock().unwrap();
    if f > *g {
        *g = f;
    }
    drop(g);
    DONE_CV.notify_all();
}

/// On Phoenix's thread, before its frame `f` goes out: wait (at most 12 ms) for Evi's marks for it
pub fn wait_drawn(f: u64) {
    if SYNC_OFF.lock().map_or(false, |g| g.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(2))) {
        return;
    }
    let start = std::time::Instant::now();
    let deadline = start + std::time::Duration::from_millis(12);
    let mut g = DONE.lock().unwrap();
    let mut late = false;
    while *g < f {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            late = true;
            break;
        }
        g = DONE_CV.wait_timeout(g, left).unwrap().0;
    }
    drop(g);
    let ms = start.elapsed().as_secs_f32() * 1000.0;
    diag(|d| {
        d.waits += 1;
        d.wait_ms += ms;
        d.wait_max = d.wait_max.max(ms);
        d.late += late as u32;
    });
    let mut st = WAITS.lock().unwrap();
    st.0 = if late { st.0 + 1 } else { 0 };
    st.1 += 1;
    st.2 += ms;
    st.3 = st.3.max(ms);
    if st.0 >= 3 {
        // Evi's reads need Phoenix's own thread (which is waiting here): don't hold its frames
        *SYNC_OFF.lock().unwrap() = Some(std::time::Instant::now());
        st.0 = 0;
        crate::log("scroll: Evi's marks weren't ready within Phoenix's frame 3 times; its frames don't wait for 2 s");
    }
    if st.1 >= 300 {
        crate::log(&format!("scroll: Phoenix's frames waited {:.2} ms on average for Evi's marks, {:.2} ms at worst", st.2 / st.1 as f32, st.3));
        *st = (st.0, 0, 0.0, 0.0);
    }
}

/// Phoenix's frames stopped waiting for Evi's marks (they couldn't be ready in time)
static SYNC_OFF: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// (timeouts in a row, waits, total ms, worst ms) since last logged
static WAITS: Mutex<(u32, u32, f32, f32)> = Mutex::new((0, 0, 0.0, 0.0));

struct State {
    /// Wheel turns over the chat the tree may not show yet: (frames out when it came, notches)
    turns: Vec<(u64, f32)>,
    /// How many frames the tree trails Phoenix's picture (0 when it's updated before the Present)
    lag: u64,
    /// A turn after a quiet spell, to measure `lag` by: (frames out when it came, rows before it)
    probe: Option<(u64, Vec<(String, i32)>)>,
    /// Device px the chat moves per notch, as seen (signed: + = toward the bottom of the screen)
    per_notch: Option<f32>,
    /// A direction that doesn't scroll (the list's top or bottom is reached): sign of the notches
    edge: f32,
    /// The answer drawn from: the frame it shows, and where each mark's row was
    base: Option<(u64, Vec<(String, i32)>)>,
    loaded: bool,
}

static STATE: Mutex<State> = Mutex::new(State { turns: Vec::new(), lag: 0, probe: None, per_notch: None, edge: 0.0, base: None, loaded: false });

fn saved() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(r"Evi\phoenix-tree-lag.txt")
}

fn load(s: &mut State) {
    if !s.loaded {
        s.loaded = true;
        s.lag = std::fs::read_to_string(saved()).ok().and_then(|t| t.trim().parse::<u64>().ok()).filter(|l| *l <= 4).unwrap_or(0);
    }
}

/// A wheel turn over the chat (WM_MOUSEWHEEL's delta)
pub fn wheel(delta: i16) {
    let Ok(mut s) = STATE.try_lock() else { return };
    let n = delta as f32 / 120.0;
    if n.signum() != s.edge {
        s.edge = 0.0;
    }
    let at = FRAMES.load(Ordering::SeqCst);
    if s.turns.is_empty() && s.probe.is_none() {
        let rows = s.base.as_ref().map(|b| b.1.clone()).unwrap_or_default();
        s.probe = Some((at, rows));
    }
    s.turns.push((at, n));
    diag(|d| d.turns += 1);
    if s.turns.len() > 512 {
        s.turns.remove(0);
    }
}

/// Whether Evi draws ahead of the tree now (then it redraws on each of Phoenix's Presents)
pub fn ahead() -> bool {
    STATE.try_lock().map_or(false, |s| s.lag > 0 && !s.turns.is_empty())
}

fn moved(rows: &[(String, i32)], marks: &[ChatMark]) -> Option<i32> {
    marks.iter().find_map(|m| rows.iter().find(|(id, _)| *id == m.id).map(|(_, top)| m.row.top - top))
}

/// A tree answer, read while Phoenix's frame count went from `f0` to `f1`. Returns whether to use it:
/// not when a turn came in that window (it can't be told if the answer shows it yet).
pub fn answer(f0: u64, f1: u64, marks: &[ChatMark]) -> bool {
    let mut s = STATE.lock().unwrap();
    load(&mut s);
    if s.turns.iter().any(|&(n, _)| n >= f0 && n < f1) {
        diag(|d| d.skipped += 1);
        return false;
    }
    // How many frames behind the picture the tree is: the first answer that shows a turn moved
    if let Some((at, rows)) = s.probe.clone() {
        match moved(&rows, marks) {
            Some(d) if d != 0 => {
                let lag = f1.saturating_sub(at + 1).min(4);
                crate::log(&format!("scroll: the tree shows a scroll {lag} frame(s) after Phoenix draws it (turn at frame {at}, seen at {f1})"));
                if lag != s.lag {
                    let _ = std::fs::write(saved(), format!("{lag}"));
                }
                s.lag = lag;
                s.probe = None;
            }
            _ if f1 > at + 6 => s.probe = None,
            _ => {}
        }
    }
    // The frame this answer shows, and the turns in it that the last one didn't show
    let c = f1.saturating_sub(s.lag);
    let shown: f32 = s.turns.iter().filter(|&&(n, _)| n < c).map(|&(_, v)| v).sum();
    if let Some(d) = s.base.as_ref().and_then(|(_, rows)| moved(rows, marks)) {
        if shown.abs() >= 0.5 {
            if d == 0 {
                // Turned, didn't move: the list's end that way
                s.edge = shown.signum();
            } else if s.edge == 0.0 {
                s.per_notch = Some(d as f32 / shown);
            }
        }
    }
    s.turns.retain(|&(n, _)| n >= c);
    s.base = Some((c, marks.iter().map(|m| (m.id.clone(), m.row.top)).collect()));
    true
}

/// How far (device px, down +) the chat has moved on screen beyond the answer being drawn: only while
/// the tree trails the picture
pub fn shift(scale: f32) -> i32 {
    let Ok(s) = STATE.try_lock() else { return 0 };
    if s.lag == 0 {
        return 0;
    }
    let Some((c, _)) = s.base.as_ref() else { return 0 };
    let now = FRAMES.load(Ordering::SeqCst);
    // Turns Phoenix has drawn: noted before the frame now on screen
    let n: f32 = s.turns.iter().filter(|&&(n, v)| n >= *c && n < now && v.signum() != s.edge).map(|&(_, v)| v).sum();
    let k = s.per_notch.unwrap_or_else(|| wheel_lines() * 20.0 * scale);
    (n * k).round() as i32
}

/// Lines a wheel notch scrolls (Windows' setting)
fn wheel_lines() -> f32 {
    let mut lines = 3u32;
    let _ = unsafe {
        windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SPI_GETWHEELSCROLLLINES,
            0,
            Some(&mut lines as *mut u32 as *mut _),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if lines == u32::MAX { 3.0 } else { lines as f32 }
}

/// No chat marks: start over
pub fn clear() {
    if let Ok(mut s) = STATE.try_lock() {
        s.turns.clear();
        s.base = None;
        s.probe = None;
    }
}
