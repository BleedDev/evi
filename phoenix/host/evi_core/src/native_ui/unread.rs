//! How much is unread: the number behind Read All's button (`StoreKind::Unread`).
//!
//! Phoenix has the two functions "Mark Folder As Read" picks channels with: a server's channels (those
//! you can see, and the threads you're in), and which of a list are unread. They only read the cache,
//! which Evi holds for one server at a time, on a thread of its own, never while a frame is drawn. The
//! second doesn't look at what's muted, as marking doesn't either (`guild_has_unread`, which the server
//! list uses, leaves it out).
//!
//! Counted again as desktop's Read All does it: once Discord has been quiet for a second and a half,
//! after five seconds at the most, and only while a running plugin asks for it.
use super::{read_all::PhxVec, *};
use evi_plugin::extensions::stores::UnreadCounts;
use std::{
    mem::{transmute, MaybeUninit},
    sync::Condvar,
    time::{Duration, Instant},
};

static READY: AtomicBool = AtomicBool::new(false);

/// `(*mut Vec<u64>, &Cache, server)`: empty for a server this account isn't in
const SERVER_CHANNELS_FN: usize = 0x0cc7_4130;
/// `(*mut Vec<(channel, message)>, &Cache, ids, len)`: each once
const UNREAD_FN: usize = 0x0cc6_d1d0;
/// `(&Vec, align, size of one)`: frees what it holds
const FREE_FN: usize = 0x0a33_71c5;
const SERVER_CHANNELS_CALL: usize = 0x0bf6_357e;
const UNREAD_CALL: usize = 0x03c5_e440;
/// Phoenix's cache comes after its lock, which is what `try_read_cache` gives
const CACHE_AFTER_LOCK: usize = 0x10;

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && super::history_ops::available() || cfg!(test) && now().is_some()
}

pub(super) fn group() -> Group {
    Group {
        name: "native_unread",
        active: &READY,
        layout: Layout { leads: &[(SERVER_CHANNELS_CALL, SERVER_CHANNELS_FN), (UNREAD_CALL, UNREAD_FN)], ..Default::default() },
        uses: &[SERVER_CHANNELS_FN, UNREAD_FN, FREE_FN],
        sites: vec![],
        hook: None,
        data: &[],
        evidence: &[
            // `server_channels(&mut out, &cache, server)`, then its (cap, ptr, len) of 8 bytes each
            (0x0bf6_3573, &[
                0x49, 0x8b, 0x57, 0x50, 0x4c, 0x8b, 0, 0x48, 0x8d, 0x4d, 0xc8, 0xe8, 0xad, 0x0b, 0xd1, 0, 0x48, 0x8b, 0x5d, 0xc8, 0x48, 0x83, 0xfb, 0xff, 0x0f, 0x84, 0xcc, 0,
                0, 0, 0x48, 0x8b, 0x7d, 0xd0, 0x48, 0x8b, 0x45, 0xd8, 0x4c, 0x8d, 0x34, 0xc7,
            ]),
            (SERVER_CHANNELS_FN, &[
                0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x38, 1, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0,
            ]),
            // The locked cache, 16 bytes on; `unread(&mut out, &cache, ids, len)`
            (0x03c5_e419, &[
                0x48, 0x8b, 0x95, 8, 2, 0, 0, 0x48, 0x83, 0xc2, 0x10, 0x48, 0x8b, 0x85, 0x60, 4, 0, 0, 0x4c, 0x8b, 0x80, 0xf0, 0, 0, 0, 0x4c, 0x8b, 0x88,
                0xf8, 0, 0, 0, 0x48, 0x8d, 0x8d, 0, 4, 0, 0, 0xe8, 0x8b, 0xed, 0, 9,
            ]),
            (UNREAD_FN, &[
                0x55, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x78, 0x48, 0x8d, 0x6c, 0x24, 0x70, 0x48, 0xc7, 0x45, 0, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x4b, 0x8d, 4, 0xc8,
                0x4c, 0x89, 0x45, 0xb8, 0x48, 0x89, 0x45, 0xc0, 0x48, 0x89, 0x55, 0xc8, 0x48, 0x89, 0x55, 0xd0,
            ]),
            // `free(&{cap, ptr}, align, size)`: nothing for one without room
            (FREE_FN, &[
                0x48, 0x83, 0xec, 0x10, 0x48, 0x89, 0xe0, 0x4d, 0x85, 0xc0, 0x74, 0x1b, 0x4c, 0x8b, 9, 0x4d, 0x85, 0xc9, 0x74, 0x13, 0x4d, 0x0f, 0xaf, 0xc8, 0x48, 0x8b, 0x49, 8,
                0x48, 0x89, 0x14, 0x24, 0x48, 0x8d, 0x44, 0x24, 8, 0xeb, 3, 0x45, 0x31, 0xc9,
            ]),
        ],
    }
}

/// A list Phoenix made: Evi gives it back
pub(super) struct List {
    pub(super) vec: PhxVec,
    /// Of one of what's in it
    size: usize,
}

impl Drop for List {
    fn drop(&mut self) {
        unsafe {
            let free: unsafe extern "C" fn(*const PhxVec, usize, usize) = transmute(at(FREE_FN));
            free(&self.vec, 8, self.size);
        }
    }
}

/// What `read` finds in the client's cache. Phoenix writes to it with every event, for a moment each:
/// asked again until it's free, but not forever.
unsafe fn with_cache<R>(client: *const *const u8, read: impl Fn(*const u8) -> R) -> Option<R> {
    let start = Instant::now();
    loop {
        let found = super::history_ops::try_read_cache(client.read() as usize, |lock| read((lock + CACHE_AFTER_LOCK) as *const u8));
        if found.is_some() || start.elapsed() > Duration::from_millis(250) {
            return found;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

unsafe fn unread_in(cache: *const u8, ids: *const u64, len: usize) -> List {
    let unread: unsafe extern "C" fn(*mut PhxVec, *const u8, *const u64, usize) = transmute(at(UNREAD_FN));
    let mut out = MaybeUninit::<PhxVec>::uninit();
    unread(out.as_mut_ptr(), cache, ids, len);
    List { vec: out.assume_init(), size: 16 }
}

/// The unread ones of these channels, each with its last message. `available()`, a pinned client.
pub(super) unsafe fn unread_of(client: *const *const u8, channels: &[u64]) -> Option<List> {
    with_cache(client, |cache| unread_in(cache, channels.as_ptr(), channels.len()))
}

/// How much is unread in these servers (one that's another account's has nothing) and conversations
pub(super) unsafe fn count(client: *const *const u8, servers: &[u64], dms: &[u64]) -> Option<UnreadCounts> {
    let channels_of: unsafe extern "C" fn(*mut PhxVec, *const u8, u64) = transmute(at(SERVER_CHANNELS_FN));
    let mut n = UnreadCounts::default();
    for &server in servers {
        let unread = with_cache(client, |cache| {
            let mut out = MaybeUninit::<PhxVec>::uninit();
            channels_of(out.as_mut_ptr(), cache, server);
            let all = List { vec: out.assume_init(), size: 8 };
            unread_in(cache, all.vec.ptr.cast(), all.vec.len).vec.len as u32
        })?;
        n.channels += unread;
        n.servers += u32::from(unread > 0);
    }
    if !dms.is_empty() {
        n.dms = unread_of(client, dms)?.vec.len as u32;
    }
    Some(n)
}

/// After the last thing that happened
const QUIET: Duration = Duration::from_millis(1500);
/// After the first one, however much happens
const AT_MOST: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Wait {
    /// Running plugins that ask for the number
    users: usize,
    running: bool,
    at_once: bool,
    /// When something first and last happened since it was counted
    since: Option<(Instant, Instant)>,
}

impl Wait {
    fn poke(&mut self, now: Instant) {
        self.since = Some((self.since.map_or(now, |s| s.0), now));
    }

    /// How long until it's to be counted, if it is
    fn left(&self, now: Instant) -> Option<Duration> {
        if self.at_once {
            return Some(Duration::ZERO);
        }
        self.since.map(|(first, last)| (last + QUIET).min(first + AT_MOST).saturating_duration_since(now))
    }
}

static WAIT: Mutex<Wait> = Mutex::new(Wait { users: 0, running: false, at_once: false, since: None });
static WAKE: Condvar = Condvar::new();
static USED: AtomicBool = AtomicBool::new(false);
/// As last counted
static NOW: Mutex<Option<UnreadCounts>> = Mutex::new(None);

fn wait() -> std::sync::MutexGuard<'static, Wait> {
    WAIT.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn now() -> Option<UnreadCounts> {
    *NOW.lock().unwrap_or_else(|e| e.into_inner())
}

/// As if it had been counted
#[cfg(test)]
pub(crate) fn pretend(counts: Option<UnreadCounts>) {
    *NOW.lock().unwrap() = counts;
    crate::plugins::unread_changed();
}

/// A plugin asks for the number for the first time
pub(crate) fn start_use() {
    let mut w = wait();
    w.users += 1;
    w.at_once = true;
    USED.store(true, Ordering::Release);
    if !w.running {
        w.running = std::thread::Builder::new().name("evi unread".into()).spawn(keep_counting).is_ok();
    }
    WAKE.notify_all();
}

pub(crate) fn end_use() {
    let mut w = wait();
    w.users = w.users.saturating_sub(1);
    if w.users == 0 {
        USED.store(false, Ordering::Release);
        WAKE.notify_all();
    }
}

/// Something was read, or came
pub(crate) fn poke() {
    if USED.load(Ordering::Acquire) {
        let mut w = wait();
        let first = w.since.is_none();
        w.poke(Instant::now());
        if first {
            WAKE.notify_all();
        }
    }
}

/// Another account shows, or none: what was counted was the last one's
pub(crate) fn reset() {
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if USED.load(Ordering::Acquire) {
        wait().at_once = true;
        WAKE.notify_all();
    }
}

/// A gateway event, before Phoenix has it
pub(crate) fn seen(event: &str) {
    if changes(event) {
        poke();
    }
}

fn changes(event: &str) -> bool {
    matches!(event, "MESSAGE_CREATE" | "MESSAGE_ACK" | "CHANNEL_UNREAD_UPDATE" | "PASSIVE_UPDATE_V2" | "READY" | "READY_SUPPLEMENTAL" | "RESUMED" | "GUILD_CREATE" | "GUILD_DELETE" | "GUILD_FEATURE_ACK")
        || ["CHANNEL_CREATE", "CHANNEL_DELETE", "CHANNEL_UPDATE", "THREAD_"].iter().any(|e| event.starts_with(e))
}

fn keep_counting() {
    loop {
        let mut w = wait();
        loop {
            if w.users == 0 {
                (w.running, w.since) = (false, None);
                return;
            }
            w = match w.left(Instant::now()) {
                None => WAKE.wait(w).unwrap_or_else(|e| e.into_inner()),
                Some(Duration::ZERO) => break,
                Some(left) => WAKE.wait_timeout(w, left).unwrap_or_else(|e| e.into_inner()).0,
            };
        }
        (w.at_once, w.since) = (false, None);
        drop(w);
        // No answer while nobody is signed in: a sign-in counts again by itself
        if !count_now() && crate::discord::confirmed().is_some() {
            poke();
        }
    }
}

/// Whether it could be counted
fn count_now() -> bool {
    let revision = crate::discord::revision();
    let (servers, dms) = (crate::discord::servers(), crate::discord::dms());
    let counted = crate::cost::time(&crate::cost::UNREAD, || super::history_ops::with_pinned_client(|client| unsafe { count(client, &servers, &dms) }).flatten());
    let Some(counted) = counted.filter(|_| available()) else { return false };
    {
        let mut now = NOW.lock().unwrap_or_else(|e| e.into_inner());
        if crate::discord::revision() != revision {
            return false;
        }
        if now.replace(counted) == Some(counted) {
            return true;
        }
    }
    crate::plugins::unread_changed();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_function_is_the_one_phoenix_calls() {
        super::super::read_all::tests::leads_are_calls(&group());
        assert!(!available());
    }

    #[test]
    fn it_waits_for_quiet_but_not_forever() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut w = Wait::default();
        assert_eq!(w.left(start), None);
        w.poke(start);
        assert_eq!(w.left(start), Some(QUIET));
        w.poke(ms(1000));
        assert_eq!(w.left(ms(1000)), Some(QUIET));
        assert_eq!(w.left(ms(2500)), Some(Duration::ZERO));
        // Something every second: after five of them all the same
        (2..5).for_each(|n| w.poke(ms(n * 1000)));
        assert_eq!(w.left(ms(4000)), Some(Duration::from_secs(1)));
        assert_eq!(w.left(ms(6000)), Some(Duration::ZERO));
        w.at_once = true;
        assert_eq!(w.left(start), Some(Duration::ZERO));
    }

    #[test]
    fn only_what_can_change_the_number_counts_it_again() {
        for e in ["MESSAGE_CREATE", "MESSAGE_ACK", "THREAD_LIST_SYNC", "CHANNEL_UNREAD_UPDATE", "GUILD_DELETE"] {
            assert!(changes(e), "{e}");
        }
        for e in ["PRESENCE_UPDATE", "TYPING_START", "MESSAGE_UPDATE", "VOICE_STATE_UPDATE", "CHANNEL_PINS_UPDATE"] {
            assert!(!changes(e), "{e}");
        }
    }
}
