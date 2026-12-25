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
    time::{Duration, Instant},
};

static READY: AtomicBool = AtomicBool::new(false);

// Offsets in 2.0.101989, used as names (sigs.rs finds them in the build that's running).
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
// Phoenix adds to these structs from build to build, so they're read from its code (`Slot`).
static CLIENT_CACHE_LOCK: AtomicUsize = AtomicUsize::new(0x7e8);
/// The client's `HttpClient`, for messages_http and quests
pub(super) static CLIENT_HTTP: AtomicUsize = AtomicUsize::new(0x7e0);
const CLIENT_MIN_READABLE: usize = 0x2100;
const CACHE_LOCK_INNER_OFF: usize = 0x10;
static CACHE_SELF_TAG: AtomicUsize = AtomicUsize::new(0x3880);
static CACHE_SELF_ID: AtomicUsize = AtomicUsize::new(0x38a8);
static CACHE_BARRIER: AtomicUsize = AtomicUsize::new(0xbd90);

pub(super) fn slot(s: &AtomicUsize) -> usize {
    s.load(Ordering::Relaxed)
}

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

static SLOTS: [Slot; 4] = [
    Slot::new(0x7e8, &CLIENT_CACHE_LOCK),
    Slot::new(0x3880, &CACHE_SELF_TAG),
    Slot::new(0x38a8, &CACHE_SELF_ID),
    Slot::new(0xbd90, &CACHE_BARRIER),
];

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
        slots: &SLOTS,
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
    arc_inner: usize,
    read: impl FnOnce(usize) -> R,
) -> Option<R> {
    if arc_inner == 0 || arc_inner % 8 != 0 || !crate::frame::readable(arc_inner, slot(&CLIENT_CACHE_LOCK) + 8) {
        return None;
    }
    let cache_arc = ((arc_inner + slot(&CLIENT_CACHE_LOCK)) as *const usize).read();
    let barrier_off = slot(&CACHE_BARRIER);
    if cache_arc == 0 || cache_arc % 8 != 0 || !crate::frame::readable(cache_arc, CACHE_LOCK_INNER_OFF + barrier_off + 8) {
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
    let barrier = ((lock_ptr + barrier_off) as *const u64).read();
    let result = if barrier == 0 {
        catch_unwind(AssertUnwindSafe(|| read(lock_ptr))).ok()
    } else {
        None
    };
    let prev = lock.fetch_sub(0x10, Ordering::Release);
    if (prev & !0xd) == 0x12 {
        let slow: unsafe extern "C" fn(usize) = transmute(at(UNLOCK_SHARED_SLOW_FN));
        slow(lock_ptr);
    }
    result
}

/// Whose client this is, by a non-blocking read of its cache: `Some(None)` when it's signed out,
/// `None` when the lock was busy.
unsafe fn try_read_owner(arc_inner: usize) -> Option<Option<u64>> {
    try_read_cache(arc_inner, |lock_ptr| {
        let tag = ((lock_ptr + slot(&CACHE_SELF_TAG)) as *const u64).read();
        if tag != 2 {
            let uid = ((lock_ptr + slot(&CACHE_SELF_ID)) as *const u64).read();
            (uid != 0).then_some(uid)
        } else {
            None
        }
    })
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
    // This runs on Phoenix's own thread, so it can't sleep, but a reader coming or going is over in no time
    let owner = (0..64).find_map(|_| unsafe { try_read_owner(arc_inner) }.or_else(|| {
        std::hint::spin_loop();
        None
    }));
    let Some(Some(user_id)) = owner else { return };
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
    observe_client_slot(client);
    let orig: EnsureWindowFn = transmute(at(ENSURE_WINDOW_FN));
    orig(client, channel_id, flag)
}

unsafe extern "C" fn detour_quest_bar_state(client: *const *const u8) -> u8 {
    observe_client_slot(client);
    let orig: QuestBarStateFn = transmute(at(QUEST_BAR_STATE_FN));
    orig(client)
}

unsafe extern "C" fn detour_refresh_quests(client: *const *const u8) {
    observe_client_slot(client);
    let orig: RefreshQuestsFn = transmute(at(REFRESH_QUESTS_FN));
    orig(client);
}

/// Why the captured `Client` couldn't be used just now
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoClient {
    /// The hooks are off
    Off,
    /// Phoenix shows another account, or none
    Account,
    /// No `Client` seen for this account yet
    Unseen,
    /// Phoenix is writing to its cache, so whose `Client` this is can't be read this instant
    Busy,
}

impl NoClient {
    pub(crate) fn why(self) -> &'static str {
        match self {
            Self::Off => "hooks are off",
            Self::Account => "Phoenix shows another account, or none",
            Self::Unseen => "no client seen for this account yet",
            Self::Busy => "Phoenix's cache stayed busy",
        }
    }

    /// Whether the next try can go differently. Waiting for a client to be seen only helps a caller with time.
    fn passes(self, patient: bool) -> bool {
        match self {
            Self::Busy => true,
            Self::Unseen => patient,
            Self::Off | Self::Account => false,
        }
    }
}

/// What reading a captured client's account says about it. `None` is a lock that was busy, which says nothing.
fn check_owner(read: Option<Option<u64>>, confirmed: u64) -> Result<(), NoClient> {
    match read {
        None => Err(NoClient::Busy),
        Some(Some(id)) if id == confirmed => Ok(()),
        Some(_) => Err(NoClient::Account),
    }
}

/// Drops `stale`, unless a newer client was captured in the meantime
fn forget(stale: CapturedClient) {
    if let Ok(mut slot) = CAPTURED.lock() {
        if *slot == Some(stale) {
            *slot = None;
        }
    }
}

/// Runs `f(&client_slot)` with the confirmed account's `ArcInner<ClientInner>` pinned
/// (`strong >= 2` transient bump) and verified against `discord::confirmed()` + `revision()`.
/// Returns `None` cleanly if hooks are unavailable, no validated `Client` has been captured, or an
/// account switch is in progress.
pub(crate) fn with_pinned_client<R>(f: impl FnOnce(*const *const u8) -> R) -> Option<R> {
    client_within(BUSY_WAIT, false, f).ok().flatten()
}

/// Long enough for Phoenix to finish a write to its cache, short enough for any thread
const BUSY_WAIT: Duration = Duration::from_millis(20);

/// `with_pinned_client` for a worker thread: waits up to `wait` for a client of the account that's shown now.
/// `f` runs at most once, and never for another account. `Ok(None)` means it panicked.
pub(crate) fn with_client_within<R>(wait: Duration, f: impl FnOnce(*const *const u8) -> R) -> Result<Option<R>, NoClient> {
    client_within(wait, true, f)
}

fn client_within<R>(wait: Duration, patient: bool, f: impl FnOnce(*const *const u8) -> R) -> Result<Option<R>, NoClient> {
    if cfg!(test) || !available() {
        return Err(NoClient::Off);
    }
    let account = crate::discord::confirmed().ok_or(NoClient::Account)?;
    let mut f = Some(f);
    retry(wait, patient, || try_client(account, &mut f))
}

/// Tries until it works, can't work, or `wait` is over
fn retry<R>(wait: Duration, patient: bool, mut attempt: impl FnMut() -> Result<R, NoClient>) -> Result<R, NoClient> {
    let until = Instant::now() + wait;
    let mut nap = Duration::from_millis(1);
    loop {
        match attempt() {
            Err(why) if why.passes(patient) && Instant::now() < until => {
                std::thread::sleep(nap.min(until.saturating_duration_since(Instant::now())));
                nap = (nap * 2).min(Duration::from_millis(50));
            }
            done => return done,
        }
    }
}

/// One try. Takes `f` only when it's about to run it.
fn try_client<R, F: FnOnce(*const *const u8) -> R>(account: u64, f: &mut Option<F>) -> Result<Option<R>, NoClient> {
    // The panel can be unreadable for a moment, which is no other account
    match crate::discord::confirmed() {
        Some(id) if id == account => {}
        Some(_) => return Err(NoClient::Account),
        None => return Err(NoClient::Unseen),
    }
    let revision = crate::discord::revision();
    if revision % 2 != 0 {
        return Err(NoClient::Busy);
    }
    let captured = CAPTURED.lock().ok().and_then(|slot| *slot).ok_or(NoClient::Unseen)?;
    if captured.user_id != account || captured.revision != revision {
        forget(captured);
        return Err(NoClient::Unseen);
    }

    let arc_inner = captured.arc_inner;
    if arc_inner == 0 || arc_inner % 8 != 0 || !crate::frame::readable(arc_inner, CLIENT_MIN_READABLE) {
        forget(captured);
        return Err(NoClient::Unseen);
    }

    // Pin the Arc strong count (`ArcInner` offset +0x00) strictly while strong >= 2 so Phoenix
    // cannot deallocate `ClientInner` mid-call and we never become the dropping last owner.
    unsafe {
        let strong = &*(arc_inner as *const AtomicUsize);
        let mut cur = strong.load(Ordering::Acquire);
        loop {
            if cur < 2 || cur >= (isize::MAX as usize) / 2 {
                forget(captured);
                return Err(NoClient::Unseen);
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

        if crate::discord::revision() != revision || crate::discord::confirmed() != Some(account) {
            return Err(NoClient::Busy);
        }
        // Only another account's client is thrown away: a busy lock is no reason to, and the next one
        // is only seen when you open a channel.
        if let Err(why) = check_owner(try_read_owner(arc_inner), account) {
            if why == NoClient::Account {
                forget(captured);
                return Err(NoClient::Unseen);
            }
            return Err(why);
        }

        let Some(f) = f.take() else { return Err(NoClient::Off) };
        let client_slot = arc_inner as *const u8;
        Ok(catch_unwind(AssertUnwindSafe(|| f(&client_slot))).ok())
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
    with_pinned_client(|client| unsafe {
        let preload_fn: unsafe extern "C" fn(*const *const u8, u64, u64, u64) -> u8 =
            transmute(at(PRELOAD_CHANNEL_FN));
        preload_fn(client, channel_id, 0u64, 0u64) != 0
    })
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_structure_and_checks() {
        let g = group();
        assert_eq!(g.name, "native_history_ops");
        assert_eq!(g.sites.len(), 4);
        assert!(g.hook.is_none());
        assert!(!g.evidence.is_empty());
        assert!(g.verify_text(&sigs::Places::reference(), 0, &[]).is_err());
        assert!(!available());
        assert!(!has_client());
        assert!(!trigger_fetch(42, FetchTrigger::Latest));
        assert!(!trigger_fetch(42, FetchTrigger::Around(100)));
        reset();
        assert!(!has_client());
    }

    #[test]
    fn a_busy_lock_is_not_another_account() {
        assert_eq!(check_owner(Some(Some(7)), 7), Ok(()));
        assert_eq!(check_owner(None, 7), Err(NoClient::Busy));
        assert_eq!(check_owner(Some(Some(8)), 7), Err(NoClient::Account));
        assert_eq!(check_owner(Some(None), 7), Err(NoClient::Account));
    }

    #[test]
    fn a_busy_client_is_tried_again() {
        let run = |patient, answers: &[Result<u8, NoClient>]| {
            let mut n = 0;
            let out = retry(Duration::from_secs(5), patient, || {
                n += 1;
                answers[n - 1]
            });
            (out, n)
        };
        use NoClient::*;
        assert_eq!(run(false, &[Err(Busy), Err(Busy), Ok(1)]), (Ok(1), 3));
        assert_eq!(run(true, &[Err(Unseen), Err(Busy), Ok(1)]), (Ok(1), 3));
        assert_eq!(run(false, &[Err(Unseen), Ok(1)]), (Err(Unseen), 1));
        assert_eq!(run(true, &[Err(Account), Ok(1)]), (Err(Account), 1));
        assert_eq!(run(true, &[Err(Off), Ok(1)]), (Err(Off), 1));
        // and it gives up when the time is over
        let start = Instant::now();
        assert_eq!(retry(Duration::from_millis(20), true, || Err::<(), _>(Busy)), Err(Busy));
        assert!(start.elapsed() >= Duration::from_millis(20) && start.elapsed() < Duration::from_secs(2));
    }
}
