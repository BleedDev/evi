//! Your presence (online, custom status, activities), sent over the gateway: what makes others see a
//! new custom status at once. Saving it in your settings alone doesn't, and Discord takes only a few
//! saves a minute.
//!
//! Phoenix has one function that works out your presence from its own state, sends it when it
//! changed, and otherwise does nothing. Discord takes 5 in 20 s; past that Phoenix holds the newest
//! back until there's room. Evi calls the one its event dispatcher uses, `fn(&Client)`, which is the
//! only one that says "presence failed" when it can't: that's how it's found in every build.
use super::*;
use crate::scan::Image;
use history_ops::NoClient;
use std::{
    mem::transmute,
    time::{Duration, Instant},
};

static SEND: AtomicUsize = AtomicUsize::new(0);
static HEALTH: Mutex<Health> = Mutex::new(Health { failures: 0, retry_at: None });

const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(300);

/// Whether sending works. After a failure it's left alone for a while, longer each time.
struct Health {
    failures: u32,
    retry_at: Option<Instant>,
}

impl Health {
    fn ready(&self, now: Instant) -> bool {
        self.retry_at.is_none_or(|at| now >= at)
    }

    fn record(&mut self, ok: bool, now: Instant) {
        if ok {
            return self.reset();
        }
        let wait = FIRST_WAIT.saturating_mul(1 << self.failures.min(16)).min(LONGEST_WAIT);
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(now + wait);
    }

    fn reset(&mut self) {
        (self.failures, self.retry_at) = (0, None);
    }
}

fn health() -> std::sync::MutexGuard<'static, Health> {
    HEALTH.lock().unwrap_or_else(|e| e.into_inner())
}

/// `mov rdx, rcx; lea rcx, [rbp-??]; xor r8d, r8d; xor r9d, r9d; call`: the client is its only argument
const HEAD: [Option<u8>; 14] = [
    Some(0x48), Some(0x89), Some(0xca), Some(0x48), Some(0x8d), Some(0x4d), None,
    Some(0x45), Some(0x31), Some(0xc0), Some(0x45), Some(0x31), Some(0xc9), Some(0xe8),
];

fn takes_only_a_client(head: &[u8]) -> bool {
    head.windows(HEAD.len()).any(|w| w.iter().zip(HEAD).all(|(b, h)| h.is_none_or(|h| h == *b)))
}

pub(crate) fn find(img: &Image) -> Result<usize, String> {
    let fits = |f: usize| {
        img.function_bounds(f).is_some_and(|(start, end)| {
            start == f && takes_only_a_client(unsafe { std::slice::from_raw_parts(f as *const u8, (end - f).min(0x60)) })
        })
    };
    let found = img.memo_found("presence:send1", fits, || img.fns_referencing(b"presence failed").into_iter().filter(|&f| fits(f)).collect());
    match found[..] {
        [f] => Ok(f),
        _ => Err(format!("what sends your presence: {} candidates", found.len())),
    }
}

pub(crate) fn install(img: &Image) -> Result<(), String> {
    SEND.store(find(img)?, Ordering::Release);
    Ok(())
}

/// Whether a changed status can reach others through here now
pub(crate) fn available() -> bool {
    SEND.load(Ordering::Acquire) != 0 && history_ops::available() && health().ready(Instant::now())
}

/// Sends `account`'s presence. `Ok(false)`: Evi's side of the call panicked. A panic of Phoenix's own
/// isn't caught: it can't unwind out of an `extern "C"` call.
fn send(account: u64) -> Result<bool, NoClient> {
    let f = SEND.load(Ordering::Acquire);
    if f == 0 {
        return Err(NoClient::Off);
    }
    let sent = history_ops::with_client_within(Some(account), Duration::from_secs(2), |client| unsafe {
        let send: unsafe extern "C" fn(*const *const u8) = transmute(f);
        send(client);
    });
    sent.map(|done| done.is_some())
}

fn note(sent: Result<bool, NoClient>) {
    // You switched accounts, which says nothing about the one shown now
    if sent == Err(NoClient::Account) {
        return;
    }
    let ok = sent == Ok(true);
    let failed_before = {
        let mut h = health();
        let before = h.failures > 0;
        h.record(ok, Instant::now());
        before
    };
    if failed_before == ok {
        crate::log(&format!("presence: {}", match sent {
            Ok(true) => "works again",
            Ok(false) => "sending it failed",
            Err(why) => why.why(),
        }));
    }
}

/// How often it's sent while it keeps changing, and how much sooner one may go when there was a
/// break: never more than 5 in 20 s, and never five at once and then a long silence
const EVERY: Duration = Duration::from_millis(4_500);
const EARLY: Duration = Duration::from_millis(2_400);
/// Phoenix takes in an event on a thread of its own
const SETTLE: Duration = Duration::from_millis(120);
const SURE: Duration = Duration::from_millis(400);

struct Pace {
    /// When the next would go out if they were evenly spread
    even: Option<Instant>,
    waiting: bool,
    changes: u64,
    /// Whose status changed last
    account: u64,
}
static PACE: Mutex<Pace> = Mutex::new(Pace { even: None, waiting: false, changes: 0, account: 0 });

fn pace() -> std::sync::MutexGuard<'static, Pace> {
    PACE.lock().unwrap_or_else(|e| e.into_inner())
}

/// When the next one goes out, and `even` after it
fn slot(even: Option<Instant>, now: Instant) -> (Instant, Instant) {
    let even = even.map_or(now, |e| e.max(now));
    let at = even.checked_sub(EARLY).map_or(now, |e| e.max(now));
    (at, even + EVERY)
}

/// `account`'s status changed in Phoenix's own state: sent as soon as the pace allows, as it is by then
pub(crate) fn changed(account: u64) {
    let at = {
        let mut p = pace();
        p.changes += 1;
        p.account = account;
        if p.waiting {
            return;
        }
        let (at, even) = slot(p.even, Instant::now() + SETTLE);
        (p.waiting, p.even) = (true, Some(even));
        at
    };
    let sender = std::thread::Builder::new().name("evi-presence".into()).spawn(move || {
        std::thread::sleep(at.saturating_duration_since(Instant::now()));
        let (changes, account) = {
            let mut p = pace();
            p.waiting = false;
            (p.changes, p.account)
        };
        let mut sent = send(account);
        // In case Phoenix hadn't taken the event in yet. Nothing goes out when it had.
        std::thread::sleep(SURE);
        let same = pace().changes == changes;
        if same {
            sent = send(account);
        }
        note(sent);
    });
    if sender.is_err() {
        pace().waiting = false;
    }
}

/// Another account, or none: failures before it no longer count
pub(crate) fn try_again() {
    health().reset();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn well() -> Health {
        Health { failures: 0, retry_at: None }
    }

    #[test]
    fn one_failure_recovers_after_its_wait() {
        let (mut h, now) = (well(), Instant::now());
        assert!(h.ready(now));
        h.record(false, now);
        assert!(!h.ready(now));
        assert!(!h.ready(now + FIRST_WAIT - Duration::from_millis(1)));
        assert!(h.ready(now + FIRST_WAIT));
    }

    #[test]
    fn waits_grow_and_stop_at_the_cap() {
        let (mut h, mut now) = (well(), Instant::now());
        for secs in [5, 10, 20, 40, 80, 160, 300, 300] {
            h.record(false, now);
            let until = now + Duration::from_secs(secs);
            assert_eq!(h.retry_at, Some(until));
            now = until;
        }
        h.failures = u32::MAX;
        h.record(false, now);
        assert_eq!(h.retry_at, Some(now + LONGEST_WAIT));
    }

    #[test]
    fn success_resets() {
        let (mut h, now) = (well(), Instant::now());
        h.record(false, now);
        h.record(false, now);
        h.record(true, now);
        assert!(h.ready(now));
        h.record(false, now);
        assert_eq!(h.retry_at, Some(now + FIRST_WAIT), "it starts over");
    }

    #[test]
    fn try_again_resets() {
        let now = Instant::now();
        health().record(false, now);
        try_again();
        let h = health();
        assert!(h.ready(now) && h.failures == 0);
    }

    #[test]
    fn never_more_than_five_in_twenty_seconds() {
        let start = Instant::now();
        for step in [300u64, 1_300, 2_500, 4_000, 7_000] {
            let (mut even, mut sent, mut busy_until) = (None, Vec::<Instant>::new(), start);
            for i in 0..400 {
                let now = start + Duration::from_millis(step * i);
                if now < busy_until {
                    continue;
                }
                let (at, next) = slot(even, now);
                assert!(at >= now);
                (even, busy_until) = (Some(next), at);
                sent.push(at);
            }
            for w in sent.windows(6) {
                assert!(w[5] - w[0] > Duration::from_secs(20), "every {step} ms");
            }
            for w in sent.windows(2) {
                assert!(w[1] - w[0] <= Duration::from_millis(7_000), "no long silence, every {step} ms");
            }
        }
    }

    #[test]
    fn the_first_one_goes_out_at_once() {
        let now = Instant::now();
        assert_eq!(slot(None, now).0, now);
        assert_eq!(slot(Some(now), now + Duration::from_secs(60)).0, now + Duration::from_secs(60));
    }

    #[test]
    fn only_the_function_with_one_argument_fits() {
        let head = [0x55, 0x48, 0x89, 0xca, 0x48, 0x8d, 0x4d, 0xa0, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xe8, 1, 2, 3, 4];
        assert!(takes_only_a_client(&head));
        let mut other = head;
        other[8] = 0x44;
        assert!(!takes_only_a_client(&other));
        assert!(!takes_only_a_client(&head[..10]));
    }
}
