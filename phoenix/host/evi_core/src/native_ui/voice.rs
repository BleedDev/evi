//! Stream button enum tracker via a lock-free atomic snapshot. Found via Phoenix's
//! screen-share i18n keys and switch table (scans.rs), detoured directly.
use super::*;
use retour::GenericDetour;
use std::{
    panic::catch_unwind,
    sync::{atomic::{fence, AtomicU64, Ordering}, LazyLock},
    time::{Duration, Instant},
};

type LabelFn = unsafe extern "C" fn(*mut u8, u8) -> *mut u8;
static HOOK: OnceLock<GenericDetour<LabelFn>> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);
static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
static STREAM_SEQ: AtomicU64 = AtomicU64::new(0);
static STREAM_RESET: AtomicU64 = AtomicU64::new(0);
static STREAM_USER: AtomicU64 = AtomicU64::new(0);
static STREAM_META: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
struct Rendered {
    user: u64,
    state: u8,
    at_ms: u64,
}

fn now_ms() -> u64 {
    ORIGIN.elapsed().as_millis().min((1u128 << 56) - 1) as u64
}

fn store_rendered(user: u64, state: u8) {
    let meta = (u64::from(state) << 56) | now_ms();
    let seq = STREAM_SEQ.load(Ordering::Relaxed);
    STREAM_SEQ.store(seq.wrapping_add(1), Ordering::Release);
    fence(Ordering::Release);
    STREAM_USER.store(user, Ordering::Relaxed);
    STREAM_META.store(meta, Ordering::Relaxed);
    STREAM_SEQ.store(seq.wrapping_add(2), Ordering::Release);
}

fn load_rendered() -> Option<Rendered> {
    let (r1, s1) = (STREAM_RESET.load(Ordering::Acquire), STREAM_SEQ.load(Ordering::Acquire));
    if s1 & 1 != 0 {
        return None;
    }
    let (user, meta) = (STREAM_USER.load(Ordering::Relaxed), STREAM_META.load(Ordering::Relaxed));
    fence(Ordering::Acquire);
    if s1 != STREAM_SEQ.load(Ordering::Acquire) || r1 != STREAM_RESET.load(Ordering::Acquire) || user == 0 {
        return None;
    }
    Some(Rendered { user, state: (meta >> 56) as u8, at_ms: meta & ((1u64 << 56) - 1) })
}

pub(crate) fn find(img: &Image) -> Result<usize, String> {
    let mut err = String::new();
    let found = img.memo_found(
        "voice:label1",
        |f| img.function_start(f) == Some(f) && img.switch_cases(f).is_some_and(|c| c.len() >= 3),
        || match scan_label(img) {
            Ok(f) => vec![f],
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    match found[..] {
        [label] => Ok(label),
        _ => Err(if err.is_empty() { "stream label function not found".into() } else { err }),
    }
}

fn scan_label(img: &Image) -> Result<usize, String> {
    let share = img.fns_referencing(b"SHARE_YOUR_SCREEN");
    let stop = img.fns_referencing(b"STOP_STREAMING");
    let cands: Vec<usize> = share
        .intersection(&stop)
        .copied()
        .filter(|&f| img.switch_cases(f).is_some_and(|c| c.len() >= 3))
        .collect();
    match cands[..] {
        [label] => Ok(label),
        _ => Err(format!("stream label ambiguous ({} candidates)", cands.len())),
    }
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let target = find(img)?;
    let hook = GenericDetour::<LabelFn>::new(std::mem::transmute::<usize, LabelFn>(target), stream_label)
        .map_err(|e| format!("voice hook: {e}"))?;
    HOOK.set(hook).map_err(|_| "voice hook already installed")?;
    HOOK.get().unwrap().enable().map_err(|e| e.to_string())?;
    READY.store(true, Ordering::Release);
    Ok(())
}

unsafe extern "C" fn stream_label(out: *mut u8, state: u8) -> *mut u8 {
    let orig = HOOK.get().unwrap();
    let _ = catch_unwind(|| {
        if READY.load(Ordering::Acquire) {
            store_rendered(crate::discord::confirmed().unwrap_or(0), state);
        }
    });
    orig.call(out, state)
}

pub(crate) fn reset() {
    STREAM_RESET.fetch_add(1, Ordering::AcqRel);
    STREAM_USER.store(0, Ordering::Release);
}

fn eligible(label: &str, native: bool, rendered: Option<Rendered>, account: Option<u64>, now: u64) -> bool {
    if !native {
        return label == "Share Your Screen";
    }
    !matches!(label, "Stop Streaming" | "Screen Sharing Unavailable")
        && rendered.is_some_and(|r| {
            r.state == 0
                && account == Some(r.user)
                && Duration::from_millis(now.saturating_sub(r.at_ms)) <= Duration::from_secs(30)
        })
}

pub(crate) fn can_open(label: &str) -> bool {
    eligible(label, READY.load(Ordering::Acquire), load_rendered(), crate::discord::confirmed(), now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_current_inactive_button_opens_the_picker() {
        let now = 100_000u64;
        let mut last = Rendered { user: 12, state: 0, at_ms: now };
        for state in [0, 1, 2, 3, 255] {
            last.state = state;
            assert_eq!(eligible("Screen", true, Some(last), Some(12), now), state == 0);
        }
        last.state = 0;
        assert!(!eligible("Stop Streaming", true, Some(last), Some(12), now));
        assert!(!eligible("Screen", true, Some(last), Some(24), now));
        last.at_ms = now - 31_000;
        assert!(!eligible("Screen", true, Some(last), Some(12), now));
        assert!(!eligible("Screen", false, None, None, now));
        assert!(eligible("Share Your Screen", false, None, None, now));
    }
}
