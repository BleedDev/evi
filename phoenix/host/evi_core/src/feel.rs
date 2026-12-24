//! What makes Phoenix's window stutter, measured from inside: how long each message to the window
//! keeps its thread (frames are drawn inside messages), and what came before the slow ones: input,
//! the window changing (in front, resized), a Discord event. Only kinds are kept (a key, the wheel,
//! an event's name), never which key, where or what it said. Two clock reads per message. In the
//! log: a line a minute while frames are drawn, with how busy the PC and Phoenix's window thread
//! were, and one for each of the first slow frames.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use crate::log;

/// A frame at 30 a second: from here a stutter shows
const SLOW_MS: f64 = 33.0;
/// Slow frames written one by one, each run
const LINES: u32 = 150;
const MINUTE: f64 = 60_000.0;
/// What came this long before a slow frame is named with it
const NEAR_MS: f64 = 250.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Nothing,
    Move,
    Click,
    Wheel,
    Key,
}
const KINDS: [(Kind, &str); 5] = [(Kind::Nothing, "nothing"), (Kind::Move, "the mouse moving"), (Kind::Click, "a click"), (Kind::Wheel, "scrolling"), (Kind::Key, "typing")];

fn kind(msg: u32) -> Kind {
    match msg {
        0x200 => Kind::Move,
        0x201..=0x209 | 0x20b..=0x20d => Kind::Click,
        0x20a | 0x20e => Kind::Wheel,
        0x100..=0x109 => Kind::Key,
        _ => Kind::Nothing,
    }
}

const FRONT: &str = "the window coming to the front or leaving it";

/// A message saying the window itself changed
fn window_event(msg: u32) -> Option<&'static str> {
    match msg {
        0x6 | 0x1c => Some(FRONT),
        0x7 | 0x8 => Some("the keyboard focus changing"),
        0x5 => Some("the window changing size"),
        0x2a3 => Some("the mouse leaving the window"),
        _ => None,
    }
}

/// Discord events by name; anything else is "another event"
const EVENTS: [&str; 24] = [
    "READY", "READY_SUPPLEMENTAL", "RESUMED", "MESSAGE_CREATE", "MESSAGE_UPDATE", "MESSAGE_DELETE", "MESSAGE_DELETE_BULK", "MESSAGE_ACK",
    "MESSAGE_REACTION_ADD", "MESSAGE_REACTION_REMOVE", "LOAD_MESSAGES_SUCCESS", "TYPING_START", "PRESENCE_UPDATE", "VOICE_STATE_UPDATE",
    "GUILD_CREATE", "GUILD_UPDATE", "GUILD_MEMBERS_CHUNK", "GUILD_MEMBER_UPDATE", "GUILD_MEMBER_LIST_UPDATE", "CHANNEL_UPDATE",
    "CHANNEL_UNREAD_UPDATE", "PASSIVE_UPDATE_V2", "SESSIONS_REPLACE", "USER_SETTINGS_PROTO_UPDATE",
];
/// The last Discord event: microseconds since `START`, and its place in EVENTS (the low byte)
static EVENT: AtomicU64 = AtomicU64::new(0);
static START: OnceLock<Instant> = OnceLock::new();

fn since_start(now: Instant) -> u64 {
    now.saturating_duration_since(*START.get_or_init(Instant::now)).as_micros() as u64
}

/// A Discord event is on its way to Phoenix (plugins.rs, on its thread)
pub fn gateway(event: &str) {
    let i = EVENTS.iter().position(|e| *e == event).unwrap_or(EVENTS.len());
    EVENT.store((since_start(Instant::now()).max(1)) << 8 | i as u64, Ordering::Relaxed);
}

/// The event in `packed` and how many ms before `now_us` it came
fn event_in(packed: u64, now_us: u64) -> Option<(&'static str, f64)> {
    let name = EVENTS.get((packed & 0xff) as usize).copied().unwrap_or("another event");
    (packed != 0).then(|| (name, now_us.saturating_sub(packed >> 8) as f64 / 1e3))
}

/// ", <what> 12 ms before" for something `ago` ms before the end of a frame of `ms`, when it's near
fn near(what: &str, ago: f64, ms: f64) -> Option<String> {
    let before = ago - ms;
    match before {
        b if b >= NEAR_MS => None,
        b if b <= 0.0 => Some(format!(", {what} during it")),
        b => Some(format!(", {what} {b:.0} ms before")),
    }
}

/// CPU time so far in 100 ns: the whole PC's idle and in all, and this thread's
#[derive(Clone, Copy, Debug, PartialEq)]
struct Usage {
    idle: u64,
    all: u64,
    thread: u64,
}

fn usage() -> Option<Usage> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentThread, GetSystemTimes, GetThreadTimes};
    let n = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    let [mut idle, mut kernel, mut user, mut made, mut gone, mut own_kernel, mut own_user] = [FILETIME::default(); 7];
    unsafe {
        GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()?;
        GetThreadTimes(GetCurrentThread(), &mut made, &mut gone, &mut own_kernel, &mut own_user).ok()?;
    }
    // Windows counts idle time as kernel time too
    Some(Usage { idle: n(idle), all: n(kernel) + n(user), thread: n(own_kernel) + n(own_user) })
}

/// How busy the PC was between two readings (%), and the ms this thread ran
fn busy(a: Usage, b: Usage) -> (f64, f64) {
    let (idle, all) = (b.idle.saturating_sub(a.idle), b.all.saturating_sub(a.all));
    let pc = if all == 0 { 0.0 } else { 100.0 * all.saturating_sub(idle) as f64 / all as f64 };
    (pc, b.thread.saturating_sub(a.thread) as f64 / 1e4)
}

/// Frames up to these many ms: 300, 144 and 60 a second, then what's felt
const STEPS: [f64; 6] = [3.4, 7.0, 16.7, 33.0, 50.0, 100.0];

#[derive(Default)]
struct Sums {
    messages: u64,
    frames: [u64; STEPS.len() + 1],
    frame_ms: f64,
    worst: f64,
    /// Messages that drew nothing, by kind: how many and their ms
    quiet: [(u64, f64); 5],
    /// Slow frames, by what came just before
    slow: [u32; 5],
    /// Slow frames with the window changing or a Discord event just before
    slow_window: u32,
    slow_event: u32,
}

struct Feel {
    depth: u32,
    since: Option<Instant>,
    last: Kind,
    last_at: Option<Instant>,
    window: Option<(&'static str, Instant)>,
    usage: Option<Usage>,
    sums: Sums,
    lines: u32,
}

thread_local! {
    static FEEL: RefCell<Feel> = const { RefCell::new(Feel { depth: 0, since: None, last: Kind::Nothing, last_at: None, window: None, usage: None, sums: Sums { messages: 0, frames: [0; STEPS.len() + 1], frame_ms: 0.0, worst: 0.0, quiet: [(0, 0.0); 5], slow: [0; 5], slow_window: 0, slow_event: 0 }, lines: 0 }) };
}
impl Feel {
    /// The window changed. Noted as it arrives, at any depth: Windows sends a new size and the focus
    /// from inside its handling of another message
    fn window(&mut self, msg: u32, at: Instant) {
        let Some(e) = window_event(msg) else { return };
        // The focus follows the window to the front, which says more
        let follows = matches!(msg, 0x7 | 0x8) && self.window.is_some_and(|(e, t)| e == FRONT && at.duration_since(t).as_millis() < 100);
        if !follows {
            self.window = Some((e, at));
        }
    }

    /// One message done: `ms` in Phoenix, `drawn` frames finished meanwhile. What to log, if anything
    fn add(&mut self, now: Instant, msg: u32, ms: f64, drawn: u64) -> Option<String> {
        let k = kind(msg);
        if k != Kind::Nothing {
            (self.last, self.last_at) = (k, Some(now));
        }
        let s = &mut self.sums;
        s.messages += 1;
        if drawn == 0 {
            let q = &mut s.quiet[k as usize];
            *q = (q.0 + 1, q.1 + ms);
            return None;
        }
        // The kind of input in the quarter second before it, if any
        let after = match self.last_at {
            Some(t) if now.duration_since(t).as_secs_f64() * 1e3 - ms < 250.0 => self.last,
            _ => Kind::Nothing,
        };
        s.frames[STEPS.iter().position(|&x| ms <= x).unwrap_or(STEPS.len())] += 1;
        s.frame_ms += ms;
        s.worst = s.worst.max(ms);
        if ms < SLOW_MS {
            return None;
        }
        s.slow[after as usize] += 1;
        let window = self.window.and_then(|(e, at)| near(e, now.duration_since(at).as_secs_f64() * 1e3, ms));
        let event = event_in(EVENT.load(Ordering::Relaxed), since_start(now)).and_then(|(e, ago)| near(e, ago, ms));
        s.slow_window += window.is_some() as u32;
        s.slow_event += event.is_some() as u32;
        self.lines += 1;
        (self.lines <= LINES).then(|| {
            format!("feel: a frame took {ms:.0} ms after {} (message {msg:#x}, {drawn} drawn{}{})", name(after), window.unwrap_or_default(), event.unwrap_or_default())
        })
    }

    /// The minute's line, once it's over
    fn minute(&mut self, now: Instant) -> Option<String> {
        let since = *self.since.get_or_insert_with(|| {
            self.usage = usage();
            now
        });
        let ms = now.duration_since(since).as_secs_f64() * 1e3;
        if ms < MINUTE {
            return None;
        }
        self.since = Some(now);
        let s = std::mem::take(&mut self.sums);
        let used = usage();
        let was = std::mem::replace(&mut self.usage, used);
        let n: u64 = s.frames.iter().sum();
        if n == 0 {
            return None;
        }
        let mut steps: Vec<String> = STEPS.iter().zip(s.frames).map(|(t, n)| format!("{n} to {t}")).collect();
        steps.push(format!("{} over", s.frames[STEPS.len()]));
        let quiet: Vec<String> = KINDS.iter().filter(|(k, _)| s.quiet[*k as usize].0 > 0).map(|(k, n)| format!("{n} {} in {:.0} ms", s.quiet[*k as usize].0, s.quiet[*k as usize].1)).collect();
        let slow: Vec<String> = KINDS.iter().filter(|(k, _)| s.slow[*k as usize] > 0).map(|(k, n)| format!("{n} {}", s.slow[*k as usize])).collect();
        let slow = if slow.is_empty() {
            "none".into()
        } else {
            format!("{} (with the window changing just before {}, with a Discord event {})", slow.join(", "), s.slow_window, s.slow_event)
        };
        let cpu = was.zip(used).map_or(String::new(), |(a, b)| {
            let (pc, own) = busy(a, b);
            format!("; the PC was {pc:.0}% busy, this thread ran {own:.0} ms")
        });
        Some(format!(
            "feel: {:.0} s, {n} frames in {:.0} ms, worst {:.0} (ms: {}); messages that drew nothing: {}; slow frames came after: {}{cpu}",
            ms / 1e3,
            s.frame_ms,
            s.worst,
            steps.join(", "),
            quiet.join(", "),
            slow
        ))
    }
}

fn name(k: Kind) -> &'static str {
    KINDS[k as usize].1
}

/// Runs Phoenix's own handling of a window message, timed. Messages sent inside another are part of it
pub fn message<R>(msg: u32, f: impl FnOnce() -> R) -> R {
    let (frames, t) = (crate::frame::number(), Instant::now());
    let outer = FEEL.with(|x| x.try_borrow_mut().is_ok_and(|mut x| {
        x.window(msg, t);
        x.depth += 1;
        x.depth == 1
    }));
    let r = f();
    let now = Instant::now();
    let lines = FEEL.with(|x| {
        let Ok(mut x) = x.try_borrow_mut() else { return [None, None] };
        x.depth = x.depth.saturating_sub(1);
        if !outer {
            return [None, None];
        }
        let ms = now.duration_since(t).as_secs_f64() * 1e3;
        [x.add(now, msg, ms, crate::frame::number() - frames), x.minute(now)]
    });
    for l in lines.into_iter().flatten() {
        log(&l);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn feel() -> Feel {
        Feel { depth: 0, since: None, last: Kind::Nothing, last_at: None, window: None, usage: None, sums: Sums::default(), lines: 0 }
    }

    #[test]
    fn a_slow_frame_says_the_window_changed() {
        let (mut f, t) = (feel(), Instant::now());
        f.window(0x5, t);
        let l = f.add(t + Duration::from_millis(80), 0xf, 50.0, 1).unwrap();
        assert!(l.contains(", the window changing size 30 ms before"), "{l}");
        // Resizing draws inside its own message
        f.window(0x5, t + Duration::from_millis(140));
        let l = f.add(t + Duration::from_millis(200), 0x5, 60.0, 1).unwrap();
        assert!(l.contains("the window changing size during it"), "{l}");
        assert!(!f.add(t + Duration::from_millis(900), 0xf, 50.0, 1).unwrap().contains("window"));
        assert_eq!(f.sums.slow_window, 2);
    }

    #[test]
    fn a_window_change_inside_another_message_counts() {
        let window = || FEEL.with(|x| x.borrow().window);
        // As Windows does it: the size from inside WM_WINDOWPOSCHANGED, the focus from WM_ACTIVATE
        message(0x47, || message(0x5, || ()));
        assert_eq!(window().map(|w| w.0), Some("the window changing size"));
        message(0x8, || ());
        assert_eq!(window().map(|w| w.0), Some("the keyboard focus changing"));
        message(0x6, || message(0x7, || ()));
        assert_eq!(window().map(|w| w.0), Some(FRONT));
        // Drawn in the message it arrived in
        let before = Instant::now();
        message(0x47, || message(0x5, || ()));
        let l = FEEL.with(|x| x.borrow_mut().add(before + Duration::from_millis(60), 0x47, 60.0, 1)).unwrap();
        assert!(l.contains("the window changing size during it"), "{l}");
    }

    #[test]
    fn events_are_kept_by_name_only() {
        let at = |ms: u64, i: u64| (ms * 1000) << 8 | i;
        assert_eq!(event_in(0, 5), None);
        assert_eq!(event_in(at(10, 3), 22_000), Some(("MESSAGE_CREATE", 12.0)));
        assert_eq!(event_in(at(10, EVENTS.len() as u64), 10_000), Some(("another event", 0.0)));
        assert_eq!(near("READY", 45.0, 40.0).as_deref(), Some(", READY 5 ms before"));
        assert_eq!(near("READY", 20.0, 40.0).as_deref(), Some(", READY during it"));
        assert_eq!(near("READY", 300.0, 40.0), None);
        gateway("SOMETHING_NEW");
        assert_eq!(EVENT.load(Ordering::Relaxed) & 0xff, EVENTS.len() as u64);
    }

    #[test]
    fn busy_is_what_isnt_idle() {
        let a = Usage { idle: 100, all: 200, thread: 0 };
        assert_eq!(busy(a, Usage { idle: 175, all: 300, thread: 50_000 }), (25.0, 5.0));
        assert_eq!(busy(a, a), (0.0, 0.0));
        let now = usage().unwrap();
        assert!(now.all >= now.idle);
    }

    #[test]
    fn kinds_match_their_names() {
        for (i, (k, _)) in KINDS.iter().enumerate() {
            assert_eq!(*k as usize, i);
        }
        assert_eq!((kind(0x200), kind(0x20a), kind(0x100), kind(0x201), kind(0xf)), (Kind::Move, Kind::Wheel, Kind::Key, Kind::Click, Kind::Nothing));
    }

    #[test]
    fn a_slow_frame_says_what_came_before_it() {
        let (mut f, t) = (feel(), Instant::now());
        assert_eq!(f.add(t, 0x100, 0.2, 0), None);
        assert_eq!(f.add(t + Duration::from_millis(5), 0xf, 4.0, 1), None);
        let l = f.add(t + Duration::from_millis(60), 0xf, 50.0, 1).unwrap();
        assert!(l.contains("50 ms after typing"), "{l}");
        // Long after the key: not its doing. A slow frame's own time isn't counted as waiting
        assert!(f.add(t + Duration::from_millis(900), 0xf, 40.0, 1).unwrap().contains("after nothing"));
        assert!(f.add(t + Duration::from_millis(400), 0xf, 300.0, 1).unwrap().contains("after typing"));
    }

    #[test]
    fn a_minute_is_summed_once() {
        let (mut f, t) = (feel(), Instant::now());
        assert_eq!(f.minute(t), None);
        f.add(t, 0x200, 1.0, 0);
        f.add(t, 0xf, 3.0, 1);
        f.add(t, 0xf, 120.0, 1);
        assert_eq!(f.minute(t + Duration::from_secs(59)), None);
        let l = f.minute(t + Duration::from_secs(61)).unwrap();
        assert!(l.contains("2 frames in 123 ms, worst 120") && l.contains("1 to 3.4") && l.contains("1 over") && l.contains("the mouse moving 1 in 1 ms"), "{l}");
        assert_eq!(f.minute(t + Duration::from_secs(125)), None, "nothing drawn since");
    }

    #[test]
    fn messages_inside_a_message_are_part_of_it() {
        let r = message(0xf, || {
            message(0x200, || 1);
            FEEL.with(|x| assert_eq!((x.borrow().depth, x.borrow().sums.messages), (1, 0)));
            7
        });
        assert_eq!(r, 7);
        FEEL.with(|x| assert_eq!((x.borrow().depth, x.borrow().sums.messages), (0, 1)));
    }

    #[test]
    fn only_the_first_slow_frames_are_written() {
        let (mut f, t) = (feel(), Instant::now());
        assert_eq!((0..LINES + 20).filter(|_| f.add(t, 0xf, 80.0, 1).is_some()).count() as u32, LINES);
    }
}
