//! Phoenix's own operations for joining and leaving voice on the account it shows. They're what its
//! buttons run, so its rate limits, settings and voice engine follow as usual.
//!
//! Each is found by which functions call it (known by strings of their own), then by its first
//! instructions, which show where it reads every argument. Anything else and it stays off. Neither
//! needs Phoenix's runtime on the calling thread.
use super::*;
use std::{collections::HashSet, mem::transmute};

static JOIN: AtomicUsize = AtomicUsize::new(0);
static LEAVE: AtomicUsize = AtomicUsize::new(0);

type Client = *const *const u8;
/// `(out, &Client, channel, mute, deafen)`; the last two are added to what you chose in Phoenix
type JoinFn = unsafe extern "C" fn(*mut Outcome, Client, u64, bool, bool) -> *mut Outcome;
type LeaveFn = unsafe extern "C" fn(*mut Outcome, Client) -> *mut Outcome;
/// Phoenix's `Result<(), Error>`. An error's text isn't freed: a few bytes, for a refused request.
#[repr(C, align(16))]
struct Outcome([u32; 32]);

impl Outcome {
    const fn new() -> Self {
        Self([0; 32])
    }
    fn result(&self) -> Result<(), String> {
        match self.0[0] {
            u32::MAX => Ok(()),
            kind => Err(format!("Phoenix refused (error {kind})")),
        }
    }
}

const JOIN_HEAD: &str = "56 57 48 81 ec e8 00 00 00 48 89 d7 48 89 ce 0f b6 84 24 20 01 00 00 4c 89 44 24 ?? 44 88 4c 24 ?? 88 44 24 ?? 48 89 54 24";
const LEAVE_HEAD: &str = "55 56 57 48 81 ec c0 00 00 00 48 8d ac 24 80 00 00 00 48 c7 45 ?? fe ff ff ff 48 89 d7 48 89 ce 48 8d 4d ?? 45 31 c0 41 b1 01 e8";

fn starts_with(img: &Image, f: usize, head: &str) -> bool {
    img.function_start(f) == Some(f)
        && head.split(' ').enumerate().all(|(i, b)| {
            u8::from_str_radix(b, 16).map_or(true, |b| img.contains(f + i) && unsafe { *((f + i) as *const u8) } == b)
        })
}

/// What every function using each string calls, in one pass over the code
fn callees<const N: usize>(img: &Image, strings: [&[u8]; N]) -> [HashSet<usize>; N] {
    let at = strings.map(|s| img.find_bytes_anywhere(s));
    let uses = img.find_leas(&at.concat());
    at.map(|at| {
        let users: HashSet<usize> =
            uses.iter().filter(|&&a| at.contains(&img.rel32_target(a + 3))).filter_map(|&a| img.function_start(a)).collect();
        let calls = |f| img.function_bounds(f).map(|(start, end)| img.calls_in(start, end).into_iter().collect()).unwrap_or_default();
        users.into_iter().map(calls).reduce(|a: HashSet<usize>, b| &a & &b).unwrap_or_default()
    })
}

fn search(img: &Image) -> Result<Vec<usize>, String> {
    let [rpc, activities, switch, window] = callees(
        img,
        [
            b"User is already joined to a voice channel.",
            b"frame join voice channel",
            b"voice: another account took the voice slot during the join; not sending it",
            b"voice: another window joined a call; leaving ours",
        ],
    );
    let only = |what: &str, set: HashSet<usize>, head: &str| match set.into_iter().filter(|&f| starts_with(img, f, head)).collect::<Vec<_>>()[..] {
        [one] => Ok(one),
        ref found => Err(format!("{what}: {} candidates", found.len())),
    };
    Ok(vec![only("joining voice", &rpc & &activities, JOIN_HEAD)?, only("leaving voice", &(&rpc & &switch) & &window, LEAVE_HEAD)?])
}

/// Join and leave
pub(crate) fn find(img: &Image) -> Result<[usize; 2], String> {
    let mut err = String::from("joining and leaving voice not found");
    let found = img.memo_found("ops:voice1", |f| starts_with(img, f, JOIN_HEAD) || starts_with(img, f, LEAVE_HEAD), || {
        search(img).unwrap_or_else(|e| {
            err = e;
            Vec::new()
        })
    });
    match found[..] {
        [join, leave] if starts_with(img, join, JOIN_HEAD) && starts_with(img, leave, LEAVE_HEAD) => Ok([join, leave]),
        _ => Err(err),
    }
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let [join, leave] = find(img)?;
    JOIN.store(join, Ordering::Release);
    LEAVE.store(leave, Ordering::Release);
    Ok(())
}

pub(crate) fn available() -> bool {
    LEAVE.load(Ordering::Acquire) != 0 && history_ops::available()
}

/// Waits a few milliseconds for Phoenix's locks, so never call this on its own threads
fn on_client(op: &AtomicUsize, run: impl FnOnce(usize, *mut Outcome, Client)) -> Result<(), String> {
    let f = op.load(Ordering::Acquire);
    if f == 0 {
        return Err("this Phoenix's operation wasn't found".into());
    }
    let mut out = Outcome::new();
    history_ops::with_pinned_client(|client| run(f, &mut out, client)).ok_or("Phoenix's client for the account shown isn't known or is busy")?;
    out.result()
}

pub(crate) fn join_voice(channel: u64) -> Result<(), String> {
    on_client(&JOIN, |f, out, client| unsafe {
        transmute::<usize, JoinFn>(f)(out, client, channel, false, false);
    })
}

pub(crate) fn leave_voice() -> Result<(), String> {
    on_client(&LEAVE, |f, out, client| unsafe {
        transmute::<usize, LeaveFn>(f)(out, client);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_runs_before_it_was_found() {
        assert!(!available());
        assert!(join_voice(1).is_err() && leave_voice().is_err());
    }

    #[test]
    fn answers_are_as_large_as_phoenix_writes() {
        assert_eq!(std::mem::size_of::<Outcome>(), 0x80);
        let mut out = Outcome::new();
        assert!(out.result().is_err(), "an answer never written is no success");
        out.0[0] = u32::MAX;
        assert_eq!(out.result(), Ok(()));
    }
}
