//! Native Phoenix 2.0.101989 history trigger & safe account-scoped `Client` capture.
//!
//! Captures the active account's `ArcInner<ClientInner>` from verified `ops::history::ensure_window`
//! call sites without detouring non-`.pdata` leaf thunks (`Client::cache_read`) or colliding with
//! `Client::spawn` hooks. Every captured pointer is bound to `(user_id, discord::revision())`,
//! validated via non-blocking `CacheLock::try_read` against `discord::confirmed()`, pinned by a
//! transient `Arc` strong-count bump (`strong >= 2`) only for the duration of the synchronous
//! trigger call, and cleared immediately on `reset()` / `LOGOUT` / account switch.
use super::*;
use std::{
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Mutex,
};

static READY: AtomicBool = AtomicBool::new(false);

// Verified against Phoenix 2.0.101989 (BUILD = 0x12b9_0a00_ca39_6af2).
const ENSURE_SITE_1: usize = 0x05f9_63e1;
const ENSURE_SITE_2: usize = 0x0615_4270;
const QUEST_BAR_SITE: usize = 0x10bd_2c08;
const REFRESH_QUESTS_SITE: usize = 0x1130_65fb;
const ENSURE_WINDOW_FN: usize = 0x0c8d_f570;
const QUEST_BAR_STATE_FN: usize = 0x10c0_2713;
const REFRESH_QUESTS_FN: usize = 0x10bd_cf22;
const PRELOAD_CHANNEL_FN: usize = 0x0c8e_2330;
const FETCH_CHANNEL_MESSAGES_FN: usize = 0x0c8d_ee70;
const UNLOCK_SHARED_SLOW_FN: usize = 0x13f4_cace;

// Verified `ArcInner<ClientInner>` and `CacheLock<Cache>` field offsets.
const CLIENT_CACHE_LOCK_OFF: usize = 0x7e8;
const CLIENT_MIN_READABLE: usize = 0x2100;
const CACHE_LOCK_INNER_OFF: usize = 0x10;
const CACHE_LOCK_SELF_TAG_OFF: usize = 0x3880;
const CACHE_LOCK_SELF_ID_OFF: usize = 0x38a8;
const CACHE_LOCK_BARRIER_OFF: usize = 0xbd90;
const CACHE_LOCK_MIN_READABLE: usize = CACHE_LOCK_INNER_OFF + CACHE_LOCK_BARRIER_OFF + 8;

/// Which native history fetch direction/anchor to trigger on Phoenix's `Client`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FetchTrigger {
    /// Preload the latest window for the channel via `ops::history::preload_channel` (`r8 = 0`, `r9 = 0`).
    Latest,
    /// Anchored history fetch (not supported by `preload_channel`; returns `false` so callers fall back cleanly).
    Around(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CapturedClient {
    arc_inner: usize,
    user_id: u64,
    revision: u64,
}

static CAPTURED: Mutex<Option<CapturedClient>> = Mutex::new(None);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && base() != 0
}

pub(crate) fn has_client() -> bool {
    if !available() {
        return false;
    }
    let Some(confirmed) = crate::discord::confirmed() else { return false };
    let revision = crate::discord::revision();
    if revision % 2 != 0 {
        return false;
    }
    CAPTURED.try_lock().ok().and_then(|g| *g).is_some_and(|c| c.user_id == confirmed && c.revision == revision)
}

/// Immediately drops any retained `Client` pointer (must be called on `panel_changed` / `LOGOUT`).
pub(crate) fn reset() {
    if let Ok(mut slot) = CAPTURED.lock() {
        *slot = None;
    }
}

pub(super) fn group() -> Group {
    Group {
        name: "native_history_ops",
        active: &READY,
        sites: vec![
            Site::new(ENSURE_SITE_1, ENSURE_WINDOW_FN, detour_ensure as *const ()),
            Site::new(ENSURE_SITE_2, ENSURE_WINDOW_FN, detour_ensure as *const ()),
            // Early post-login `&Client` capture sites so `with_pinned_client` works before any text channel opens.
            Site::new(QUEST_BAR_SITE, QUEST_BAR_STATE_FN, detour_quest_bar_state as *const ()),
            Site::new(REFRESH_QUESTS_SITE, REFRESH_QUESTS_FN, detour_refresh_quests as *const ()),
        ],
        hook: None,
        data: &[],
        evidence: &[
            // Call site 1 context around `call ops::history::ensure_window`
            (0x05f9_63d2, &[0xe8, 0xb9, 0x5b, 0x43, 0x04, 0x90, 0x49, 0x8b, 0x16, 0x45, 0x8a, 0x07, 0x48, 0x89, 0xc1]),
            (0x05f9_63e6, &[0x90, 0x89, 0xc3]),
            // Call site 2 context around `call ops::history::ensure_window`
            (0x0615_4260, &[0x48, 0x8d, 0x8d, 0xc8, 0x04, 0x00, 0x00, 0x48, 0x89, 0x01, 0x48, 0x89, 0xf2, 0x45, 0x89, 0xe0]),
            (0x0615_4275, &[0x90, 0x89, 0xc3]),
            // Early post-login quest bar call site (`rcx = &Client`) & target prologue (`(&Client) -> bool`)
            (0x10bd_2c05, &[0x48, 0x89, 0xf1, 0xe8, 0x06, 0xfb, 0x02, 0x00, 0x48, 0x8d, 0x54, 0x24, 0x28, 0x48, 0x89, 0x3a]),
            (QUEST_BAR_STATE_FN, &[0x56, 0x48, 0x81, 0xec, 0x40, 0x07, 0x00, 0x00, 0x48, 0x89, 0xca, 0x48, 0x8d, 0xb4, 0x24, 0xb0, 0x03, 0x00, 0x00, 0x48, 0x89, 0xf1, 0xe8, 0x82]),
            // Early post-login quest refresh call site (`rcx = &Client`) & target prologue (`(&Client)`)
            (0x1130_65f5, &[0x48, 0x89, 0xd6, 0x48, 0x89, 0xd1, 0xe8, 0x22, 0x69, 0x8d, 0xff, 0x48, 0x89, 0xf1, 0x48, 0x83]),
            (REFRESH_QUESTS_FN, &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x15, 0xb6, 0xc7, 0x9d, 0x0f, 0xe8, 0xd1, 0x50, 0xfa, 0xff, 0x48, 0x89, 0xc7]),
            // `ops::history::ensure_window(&Client, channel_id: u64, flag: u8) -> u8`
            (ENSURE_WINDOW_FN, &[0x48, 0x83, 0xec, 0x38, 0x48, 0x89, 0x54, 0x24, 0x30, 0x44, 0x88, 0x44, 0x24, 0x2f, 0x4c, 0x8d, 0x0d, 0x23, 0x62, 0x66, 0x0b, 0x48, 0x8d, 0x54, 0x24, 0x30]),
            // `ops::history::preload_channel(&Client, channel_id: u64, guild_hint_tag: u64, guild_hint_id: u64) -> u8`
            (PRELOAD_CHANNEL_FN, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x00, 0x02, 0x00, 0x00, 0x48, 0x8d, 0xac]),
            (0x0c8e_2354, &[0x48, 0x89, 0xce, 0x48, 0x89, 0x95, 0x70, 0x01, 0x00, 0x00, 0x4c, 0x89, 0x85, 0xe0, 0x00, 0x00, 0x00, 0x4c, 0x89, 0x8d, 0xe8, 0x00, 0x00, 0x00]),
            // `ops::history::fetch_channel_messages` prologue
            (FETCH_CHANNEL_MESSAGES_FN, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xb8, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80]),
            // `state_access::self_user_id` (+0x7e8 CacheLock ptr, +0x3880 tag != 2, +0x38a8 user_id)
            (0x0c84_5b8f, &[0x48, 0x8b, 0x02, 0x48, 0x8b, 0x90, 0xe8, 0x07, 0x00, 0x00, 0x48, 0x83, 0xc2, 0x10]),
            (0x0c84_5bb1, &[0x4c, 0x8b, 0xb9, 0x80, 0x38, 0x00, 0x00, 0x49, 0x83, 0xff, 0x02, 0x74, 0x07, 0x4c, 0x8b, 0xb1, 0xa8, 0x38, 0x00, 0x00]),
            // `CacheLock::read` CAS + `+0xbd90` barrier check
            (0x0d35_acc0, &[0xf0, 0x48, 0x0f, 0xb1, 0x0e, 0x75, 0x3f, 0x48, 0x83, 0xbe, 0x90, 0xbd, 0x00, 0x00, 0x00, 0x74, 0x4c]),
            // `parking_lot::RawRwLock::unlock_shared_slow`
            (UNLOCK_SHARED_SLOW_FN, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x48]),
        ],
    }
}

/// Non-blocking shared read of Phoenix's `CacheLock<Cache>` via `parking_lot::RawRwLock`.
/// Passes `lock_ptr` (`&Cache`) to `read` only when `barrier == 0` and guarantees unlock on unwind.
pub(super) unsafe fn try_read_cache<R>(
    img_base: usize,
    arc_inner: usize,
    read: impl FnOnce(usize) -> R,
) -> Option<R> {
    if arc_inner == 0 || arc_inner % 8 != 0 || !crate::frame::readable(arc_inner, CLIENT_CACHE_LOCK_OFF + 8) {
        return None;
    }
    let cache_arc = ((arc_inner + CLIENT_CACHE_LOCK_OFF) as *const usize).read();
    if cache_arc == 0 || cache_arc % 8 != 0 || !crate::frame::readable(cache_arc, CACHE_LOCK_MIN_READABLE) {
        return None;
    }
    let lock_ptr = cache_arc + CACHE_LOCK_INNER_OFF;
    let lock = &*(lock_ptr as *const AtomicUsize);
    let state = lock.load(Ordering::Relaxed);
    // Reject if WRITER_BIT (0x8) or READERS_PARKED_BIT (0x1) is set, or reader count near overflow.
    if (state & 0x9) != 0 || state > usize::MAX - 0x11 {
        return None;
    }
    if lock.compare_exchange(state, state + 0x10, Ordering::Acquire, Ordering::Relaxed).is_err() {
        return None;
    }
    let barrier = ((lock_ptr + CACHE_LOCK_BARRIER_OFF) as *const u64).read();
    let result = if barrier == 0 {
        catch_unwind(AssertUnwindSafe(|| read(lock_ptr))).ok()
    } else {
        None
    };
    let prev = lock.fetch_sub(0x10, Ordering::Release);
    if (prev & !0xd) == 0x12 {
        let slow: unsafe extern "C" fn(usize) = transmute(img_base + UNLOCK_SHARED_SLOW_FN);
        slow(lock_ptr);
    }
    result
}

/// Non-blocking read of `self_user_id` from `ArcInner<ClientInner>` via `parking_lot::RawRwLock`.
unsafe fn try_read_self_user_id(img_base: usize, arc_inner: usize) -> Option<u64> {
    try_read_cache(img_base, arc_inner, |lock_ptr| {
        let tag = ((lock_ptr + CACHE_LOCK_SELF_TAG_OFF) as *const u64).read();
        if tag != 2 {
            let uid = ((lock_ptr + CACHE_LOCK_SELF_ID_OFF) as *const u64).read();
            (uid != 0).then_some(uid)
        } else {
            None
        }
    })
    .flatten()
}

/// Records an observed `ArcInner<ClientInner>` if it matches the currently confirmed account.
pub(crate) fn observe_client(arc_inner: usize) {
    if cfg!(test) || !available() || arc_inner == 0 || arc_inner % 8 != 0 {
        return;
    }
    let revision = crate::discord::revision();
    if revision % 2 != 0 {
        return;
    }
    let Some(confirmed) = crate::discord::confirmed() else { return };
    let img_base = base();
    let Some(user_id) = (unsafe { try_read_self_user_id(img_base, arc_inner) }) else { return };
    if user_id != confirmed || crate::discord::revision() != revision {
        return;
    }
    if let Ok(mut slot) = CAPTURED.try_lock() {
        *slot = Some(CapturedClient { arc_inner, user_id, revision });
    }
}

type EnsureWindowFn = unsafe extern "C" fn(*const *const u8, u64, u8) -> u8;
type QuestBarStateFn = unsafe extern "C" fn(*const *const u8) -> u8;
type RefreshQuestsFn = unsafe extern "C" fn(*const *const u8);

unsafe fn observe_client_slot(client: *const *const u8) {
    if available() && !client.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if crate::frame::readable(client as usize, std::mem::size_of::<usize>()) {
                let arc_inner = client.read() as usize;
                observe_client(arc_inner);
            }
        }));
    }
}

unsafe extern "C" fn detour_ensure(client: *const *const u8, channel_id: u64, flag: u8) -> u8 {
    let img_base = base();
    observe_client_slot(client);
    let orig: EnsureWindowFn = transmute(img_base + ENSURE_WINDOW_FN);
    orig(client, channel_id, flag)
}

unsafe extern "C" fn detour_quest_bar_state(client: *const *const u8) -> u8 {
    let img_base = base();
    observe_client_slot(client);
    let orig: QuestBarStateFn = transmute(img_base + QUEST_BAR_STATE_FN);
    orig(client)
}

unsafe extern "C" fn detour_refresh_quests(client: *const *const u8) {
    let img_base = base();
    observe_client_slot(client);
    let orig: RefreshQuestsFn = transmute(img_base + REFRESH_QUESTS_FN);
    orig(client);
}

/// Runs `f(img_base, &client_slot)` with the confirmed account's `ArcInner<ClientInner>` pinned
/// (`strong >= 2` transient bump) and verified against `discord::confirmed()` + `revision()`.
/// Returns `None` cleanly if hooks are unavailable, no validated `Client` has been captured, or an
/// account switch is in progress.
pub(crate) fn with_pinned_client<R>(f: impl FnOnce(usize, *const *const u8) -> R) -> Option<R> {
    if cfg!(test) || !available() {
        return None;
    }
    let img_base = base();
    let revision = crate::discord::revision();
    if revision % 2 != 0 {
        return None;
    }
    let confirmed = crate::discord::confirmed()?;

    let captured = match CAPTURED.lock() {
        Ok(mut slot) => match *slot {
            Some(c) if c.user_id == confirmed && c.revision == revision => c,
            Some(_) => {
                *slot = None;
                return None;
            }
            None => return None,
        },
        Err(_) => return None,
    };

    let arc_inner = captured.arc_inner;
    if arc_inner == 0 || arc_inner % 8 != 0 || !crate::frame::readable(arc_inner, CLIENT_MIN_READABLE) {
        reset();
        return None;
    }

    // Pin the Arc strong count (`ArcInner` offset +0x00) strictly while strong >= 2 so Phoenix
    // cannot deallocate `ClientInner` mid-call and we never become the dropping last owner.
    unsafe {
        let strong = &*(arc_inner as *const AtomicUsize);
        let mut cur = strong.load(Ordering::Acquire);
        loop {
            if cur < 2 || cur >= (isize::MAX as usize) / 2 {
                reset();
                return None;
            }
            match strong.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break,
                Err(next) => cur = next,
            }
        }

        struct PinGuard<'a>(&'a AtomicUsize);
        impl Drop for PinGuard<'_> {
            fn drop(&mut self) {
                // Intentionally never invoke a cross-allocator destructor; because we required
                // strong >= 2 before bumping, `prev` is expected to stay >= 2.
                let _ = self.0.fetch_sub(1, Ordering::Release);
            }
        }
        let _pin = PinGuard(strong);

        if crate::discord::revision() != revision
            || crate::discord::confirmed() != Some(confirmed)
            || try_read_self_user_id(img_base, arc_inner) != Some(confirmed)
        {
            reset();
            return None;
        }

        let client_slot = arc_inner as *const u8;
        catch_unwind(AssertUnwindSafe(|| f(img_base, &client_slot))).ok()
    }
}

/// Triggers an asynchronous Phoenix history fetch (`ops::history::preload_channel`) for
/// `channel_id` on the confirmed account's validated `Client`.
///
/// Results arrive asynchronously through `crate::history` (`LOAD_MESSAGES_SUCCESS`) ->
/// `crate::plugins::services::history::on_loaded_page`. Returns `false` cleanly if exact-build
/// hooks are unavailable, no validated `Client` has been observed for the confirmed account, or an
/// account switch is in progress.
pub(crate) fn trigger_fetch(channel_id: u64, trigger: FetchTrigger) -> bool {
    match trigger {
        FetchTrigger::Latest => {}
        FetchTrigger::Around(_) => return false,
    }
    if channel_id == 0 {
        return false;
    }
    with_pinned_client(|img_base, client| unsafe {
        let preload_fn: unsafe extern "C" fn(*const *const u8, u64, u64, u64) -> u8 =
            transmute(img_base + PRELOAD_CHANNEL_FN);
        preload_fn(client, channel_id, 0u64, 0u64) != 0
    })
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_structure_and_version_gate() {
        let g = group();
        assert_eq!(g.name, "native_history_ops");
        assert_eq!(g.sites.len(), 4);
        assert!(g.hook.is_none());
        assert!(!g.evidence.is_empty());
        assert!(g.verify_text(0, 0, &[]).is_err());
        assert!(g.verify_text(BUILD, 0, &[]).is_err());
        assert!(!available());
        assert!(!has_client());
        assert!(!trigger_fetch(42, FetchTrigger::Latest));
        assert!(!trigger_fetch(42, FetchTrigger::Around(100)));
        reset();
        assert!(!has_client());
    }
}
