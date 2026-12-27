//! Native Phoenix 2.0.101989 history trigger & safe account-scoped `Client` capture.
//!
//! Captures the active account's `ArcInner<ClientInner>` from verified `ops::history::ensure_window`
//! call sites without detouring non-`.pdata` leaf thunks (`Client::cache_read`) or colliding with
//! `Client::spawn` hooks. Every captured pointer is bound to `(user_id, discord::revision())`,
//! validated via non-blocking `CacheLock::try_read` against `discord::confirmed()`, pinned by a
//! transient `Arc` strong-count bump (`strong >= 2`) only for the duration of the synchronous
//! trigger call, and cleared immediately on `reset()` / `LOGOUT` / account switch.
//!
//! Where all of that is, and how Evi gets in front of it: history_ops/windows.rs and linux.rs.
use std::{
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
#[path = "history_ops/linux.rs"]
mod places;
#[cfg(windows)]
#[path = "history_ops/windows.rs"]
mod places;

#[cfg(windows)]
pub(super) use places::group;
#[cfg(target_os = "linux")]
pub(crate) use places::install;
use places::{CACHE_LOCK_INNER_OFF, CLIENT_MIN_READABLE};

static READY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CapturedClient {
    arc_inner: usize,
    user_id: u64,
    revision: u64,
}

static CAPTURED: Mutex<Option<CapturedClient>> = Mutex::new(None);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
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

/// Non-blocking shared read of Phoenix's `CacheLock<Cache>` for a client Evi kept: its memory is
/// checked first. See `read_cache`.
pub(super) unsafe fn try_read_cache<R>(
    arc_inner: usize,
    read: impl FnOnce(usize) -> R,
) -> Option<R> {
    let (lock_off, barrier_off) = (places::cache(), places::barrier());
    if arc_inner == 0 || arc_inner % 8 != 0 || !crate::frame::readable(arc_inner, lock_off + 8) {
        return None;
    }
    let lock_ptr = cache_of(arc_inner)?;
    if !crate::frame::readable(lock_ptr, barrier_off + 8) {
        return None;
    }
    read_cache(lock_ptr, read)
}

/// The cache of a client Phoenix is passing right now, so its memory is there. (Asking Windows about
/// it, as for a kept one, took longer than the rest of these hooks, on every layout of the chat.)
unsafe fn cache_of(arc_inner: usize) -> Option<usize> {
    if arc_inner == 0 || arc_inner % 8 != 0 {
        return None;
    }
    let cache_arc = ((arc_inner + places::cache()) as *const usize).read();
    (cache_arc != 0 && cache_arc % 8 == 0).then_some(cache_arc + CACHE_LOCK_INNER_OFF)
}

/// Via `parking_lot::RawRwLock`: passes `lock_ptr` (`&Cache`) to `read` only when `barrier == 0` and
/// guarantees unlock on unwind. None when the cache is being written.
unsafe fn read_cache<R>(lock_ptr: usize, read: impl FnOnce(usize) -> R) -> Option<R> {
    let barrier_off = places::barrier();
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
        let slow: unsafe extern "C" fn(usize) = transmute(places::unlock_slow());
        slow(lock_ptr);
    }
    result
}

/// `self_user_id` in a cache that may be read
unsafe fn self_user_id(lock_ptr: usize) -> Option<u64> {
    let tag = ((lock_ptr + places::tag()) as *const places::Tag).read();
    if tag != 2 {
        let uid = ((lock_ptr + places::id()) as *const u64).read();
        (uid != 0).then_some(uid)
    } else {
        None
    }
}

/// Whose client it is, for one Phoenix is passing right now. Its cache may be locked for a moment by
/// a gateway event: tried again for at most `wait`.
unsafe fn user_of(arc_inner: usize, wait: Duration) -> Option<u64> {
    let lock_ptr = cache_of(arc_inner)?;
    if let Some(user) = read_cache(lock_ptr, |c| self_user_id(c)) {
        return user;
    }
    let start = Instant::now();
    while start.elapsed() < wait {
        (0..200).for_each(|_| std::hint::spin_loop());
        if let Some(user) = read_cache(lock_ptr, |c| self_user_id(c)) {
            return user;
        }
    }
    None
}

/// Whose client a function was given that a scan found: nothing checked how it takes it, so its
/// memory is checked first
pub(crate) unsafe fn owner(arc_inner: usize) -> Option<u64> {
    if !available() {
        return None;
    }
    owner_within(Duration::from_micros(100), || try_read_cache(arc_inner, |c| self_user_id(c))).flatten()
}

/// Whether an `HttpClient` is the one in the shown account's client
#[cfg(windows)]
pub(super) fn shown_is_behind(http_client: usize) -> bool {
    let Some(http) = super::rest::client_http() else { return false };
    has_client() && CAPTURED.lock().is_ok_and(|c| c.is_some_and(|c| c.arc_inner + http == http_client))
}

/// Records an observed `ArcInner<ClientInner>` (`user_id`'s) if it matches the currently confirmed account.
fn capture(arc_inner: usize, user_id: u64, revision: u64) {
    if revision % 2 != 0 || crate::discord::confirmed() != Some(user_id) || crate::discord::revision() != revision {
        return;
    }
    if let Ok(mut slot) = CAPTURED.try_lock() {
        *slot = Some(CapturedClient { arc_inner, user_id, revision });
    }
}

type EnsureWindowFn = unsafe extern "C" fn(*const *const u8, u64, u8) -> u8;
type PanelFn = unsafe extern "C" fn(*const *const u8) -> usize;

unsafe fn observe_client_slot(client: *const *const u8) {
    if available() && !client.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| {
            let arc_inner = client.read() as usize;
            let revision = crate::discord::revision();
            // The one it has already (with_pinned_client checks it in full before using it)
            if CAPTURED.try_lock().is_ok_and(|g| g.is_some_and(|c| c.arc_inner == arc_inner && c.revision == revision)) {
                return;
            }
            if let Some(user) = user_of(arc_inner, Duration::ZERO) {
                capture(arc_inner, user, revision);
            }
        })));
    }
}

unsafe extern "C" fn detour_ensure(client: *const *const u8, channel_id: u64, flag: u8) -> u8 {
    observe_client_slot(client);
    let orig: EnsureWindowFn = transmute(places::ensure_window());
    orig(client, channel_id, flag)
}

/// The chat list lays out this channel's messages
unsafe extern "C" fn detour_chat(client: *const *const u8, channel_id: u64, flag: u8) -> u8 {
    if available() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(|| crate::pages::chat_laid_out(channel_id)));
    }
    detour_ensure(client, channel_id, flag)
}

/// The user panel is drawn for this client's account
unsafe extern "C" fn detour_panel(client: *const *const u8) -> usize {
    if available() && !client.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| {
            // Read every time, the client Evi has too: this is how Evi learns of an account switch.
            // The panel may not be drawn again soon, so a locked cache is waited for a little
            let arc_inner = client.read() as usize;
            if let Some(user) = user_of(arc_inner, Duration::from_micros(100)) {
                crate::pages::account_shows(user);
                capture(arc_inner, user, crate::discord::revision());
            }
        })));
    }
    let orig: PanelFn = transmute(places::panel());
    orig(client)
}

/// Long enough for Phoenix to finish a write to its cache, short enough for any thread
const BUSY_WAIT: Duration = Duration::from_millis(5);

/// `read`'s answer, asked again for at most `wait` while the cache is being written (`None`)
fn owner_within(wait: Duration, mut read: impl FnMut() -> Option<Option<u64>>) -> Option<Option<u64>> {
    let start = Instant::now();
    loop {
        let owner = read();
        if owner.is_some() || start.elapsed() >= wait {
            return owner;
        }
        std::thread::yield_now();
    }
}

/// Why the captured `Client` couldn't be used just now
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoClient {
    /// The hooks are off
    Off,
    /// Phoenix shows another account
    Account,
    /// No account shown, or no `Client` seen for it yet
    Unseen,
    /// Phoenix is writing to its cache, so whose `Client` this is can't be read this instant
    Busy,
}

impl NoClient {
    pub(crate) fn why(self) -> &'static str {
        match self {
            Self::Off => "hooks are off",
            Self::Account => "Phoenix shows another account",
            Self::Unseen => "no client seen for this account yet",
            Self::Busy => "Phoenix's cache stayed busy",
        }
    }

    /// Whether the next try can go differently
    fn passes(self) -> bool {
        matches!(self, Self::Busy | Self::Unseen)
    }
}

/// What reading a captured client's account says about it. `None` is a cache that was busy all along,
/// which says nothing about whose it is.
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
    if cfg!(test) || !available() {
        return None;
    }
    try_client(crate::discord::confirmed()?, &mut Some(f)).ok().flatten()
}

/// `with_pinned_client` for a worker thread: waits up to `wait` for a client of `account`, or of the
/// account that's shown now. `f` runs at most once, and never for another account. `Ok(None)` means
/// it panicked.
pub(crate) fn with_client_within<R>(account: Option<u64>, wait: Duration, f: impl FnOnce(*const *const u8) -> R) -> Result<Option<R>, NoClient> {
    if cfg!(test) || !available() {
        return Err(NoClient::Off);
    }
    let (mut account, mut f) = (account, Some(f));
    retry(wait, || {
        let id = the_account(&mut account, crate::discord::confirmed())?;
        try_client(id, &mut f)
    })
}

/// The account to wait for: once it's known it stays the same, whichever is shown later
fn the_account(wanted: &mut Option<u64>, shown: Option<u64>) -> Result<u64, NoClient> {
    *wanted = wanted.or(shown);
    wanted.ok_or(NoClient::Unseen)
}

/// Tries until it works, can't work, or `wait` is over
fn retry<R>(wait: Duration, mut attempt: impl FnMut() -> Result<R, NoClient>) -> Result<R, NoClient> {
    let until = Instant::now() + wait;
    let mut nap = Duration::from_millis(1);
    loop {
        match attempt() {
            Err(why) if why.passes() && Instant::now() < until => {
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
        // Only another account's client is thrown away: a busy cache is no reason to
        let owner = owner_within(BUSY_WAIT, || try_read_cache(arc_inner, |c| self_user_id(c)));
        if crate::discord::revision() != revision || crate::discord::confirmed() != Some(account) {
            return Err(NoClient::Busy);
        }
        if let Err(why) = check_owner(owner, account) {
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

/// Triggers an asynchronous Phoenix fetch of a channel's latest messages
/// (`ops::history::preload_channel`, `r8 = 0`, `r9 = 0`) on the confirmed account's validated `Client`.
///
/// Results arrive asynchronously through `crate::history` (`LOAD_MESSAGES_SUCCESS`) ->
/// `crate::plugins::services::history::on_loaded_page`. Returns `false` cleanly if exact-build
/// hooks are unavailable, no validated `Client` has been observed for the confirmed account, or an
/// account switch is in progress.
pub(crate) fn trigger_fetch(channel: u64) -> bool {
    if channel == 0 {
        return false;
    }
    with_pinned_client(|client| unsafe {
        let preload_fn: unsafe extern "C" fn(*const *const u8, u64, u64, u64) -> u8 =
            transmute(places::preload_channel());
        preload_fn(client, channel, 0u64, 0u64) != 0
    })
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client and its cache as Phoenix lays them out, for user 42
    fn made_up() -> (Vec<u64>, Vec<u64>) {
        let mut cache = vec![0u64; (CACHE_LOCK_INNER_OFF + places::barrier()) / 8 + 1];
        cache[(CACHE_LOCK_INNER_OFF + places::id()) / 8] = 42;
        let mut client = vec![0u64; places::cache() / 8 + 1];
        client[places::cache() / 8] = cache.as_ptr() as u64;
        (client, cache)
    }

    #[test]
    fn whose_client_it_is() {
        let (client, mut cache) = made_up();
        let c = cache.as_mut_ptr();
        let arc = client.as_ptr() as usize;
        let set = |at: usize, v: u64| unsafe { c.add((CACHE_LOCK_INNER_OFF + at) / 8).write_volatile(v) };
        let soon = Duration::from_micros(100);
        unsafe {
            assert_eq!(user_of(arc, Duration::ZERO), Some(42));
            assert_eq!(try_read_cache(arc, |c| self_user_id(c)), Some(Some(42)));
            assert_eq!(c.add(CACHE_LOCK_INNER_OFF / 8).read(), 0, "still locked");
            // Nobody logged in: an answer, not something to wait for
            set(places::tag(), 2);
            assert_eq!(user_of(arc, Duration::from_secs(60)), None);
            set(places::tag(), 0);
            // Being written: given up soon, and read once that's over
            set(0, 8);
            let t = Instant::now();
            assert_eq!(user_of(arc, soon), None);
            assert!(t.elapsed() >= soon && t.elapsed() < Duration::from_millis(50));
            let at = c as usize + CACHE_LOCK_INNER_OFF;
            let writer = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(5));
                (*(at as *const AtomicUsize)).store(0, Ordering::Release);
            });
            assert_eq!(user_of(arc, Duration::from_secs(10)), Some(42));
            writer.join().unwrap();
            assert_eq!(user_of(0, soon), None);
        }
    }

    #[test]
    fn a_busy_cache_is_asked_again() {
        let mut busy = 3;
        let read = || {
            busy -= 1;
            (busy == 0).then_some(Some(42))
        };
        assert_eq!(owner_within(Duration::from_secs(10), read), Some(Some(42)));
        // Never free: no answer, which isn't the answer "nobody"
        assert_eq!(owner_within(Duration::from_millis(1), || None), None);
        assert_eq!(owner_within(Duration::from_secs(10), || Some(None)), Some(None));
    }

    #[test]
    #[cfg(windows)]
    fn group_structure() {
        let g = group();
        assert_eq!(g.name, "native_history_ops");
        assert_eq!(g.sites.len(), 5);
        assert!(g.hook.is_none());
        assert!(!g.evidence.is_empty());
        assert!(!available());
        assert!(!has_client());
        assert!(!trigger_fetch(42));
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
    fn the_account_waited_for_never_changes() {
        let mut any = None;
        assert_eq!(the_account(&mut any, None), Err(NoClient::Unseen));
        assert_eq!(the_account(&mut any, Some(7)), Ok(7));
        assert_eq!(the_account(&mut any, Some(8)), Ok(7));
        assert_eq!(the_account(&mut Some(9), Some(8)), Ok(9));
        assert_eq!(with_client_within(Some(9), Duration::from_secs(5), |_| ()), Err(NoClient::Off));
    }

    #[test]
    fn a_busy_client_is_tried_again() {
        let run = |answers: &[Result<u8, NoClient>]| {
            let mut n = 0;
            let out = retry(Duration::from_secs(5), || {
                n += 1;
                answers[n - 1]
            });
            (out, n)
        };
        use NoClient::*;
        assert_eq!(run(&[Err(Unseen), Err(Busy), Ok(1)]), (Ok(1), 3));
        assert_eq!(run(&[Err(Account), Ok(1)]), (Err(Account), 1));
        assert_eq!(run(&[Err(Off), Ok(1)]), (Err(Off), 1));
        // and it gives up when the time is over
        let start = Instant::now();
        assert_eq!(retry(Duration::from_millis(20), || Err::<(), _>(Busy)), Err(Busy));
        assert!(start.elapsed() >= Duration::from_millis(20) && start.elapsed() < Duration::from_secs(2));
    }
}
