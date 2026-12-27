//! Keeps an Evi that crashes Phoenix as it starts from doing that at every start (evi_chain's
//! guard.rs has the rules: two crashes in a row and Evi stays out, for a few hours).
//!
//! On Windows a program outside waits to read how Phoenix ended. Here every start leaves a file with
//! a lock on it, and takes it away when Phoenix closes or has run for a minute. The lock goes with
//! the process however it ends, so a file nobody holds is a start that ended in its first minute
//! without closing: a crash. (Killing Phoenix by force in that minute looks the same. It takes two in
//! a row to count, and Evi is back after the next good start or a few hours.)

use std::ffi::CString;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

#[path = "../../../evi_chain/src/guard.rs"]
#[allow(dead_code)]
mod guard;

pub(super) use guard::{Pair, HEALTHY};

/// This start's file, open with its lock. Never freed, and changed in one step: Phoenix can end in a
/// signal's handler, which can have stopped any thread anywhere, so waiting for a lock or giving memory
/// back there could hang it for good.
struct Mark {
    path: CString,
    _lock: std::fs::File,
}

/// Null when this start is over
static MARK: AtomicPtr<Mark> = AtomicPtr::new(std::ptr::null_mut());
/// The process that has it. A fork of Phoenix ends on its way to another program, which isn't Phoenix
/// ending
static PROCESS: AtomicU32 = AtomicU32::new(0);

/// Counts the starts before this one that crashed, and marks this one. Whether Evi may go in.
/// `dir`: Evi's own folder. If it can't be written to, nothing is counted and Evi goes in.
pub(super) fn begin(dir: &Path, pair: Pair) -> bool {
    let starts = dir.join("starts");
    count(dir, &starts);
    let with = !guard::left_out(dir, pair);
    let path = starts.join(std::process::id().to_string());
    let marked = std::fs::create_dir_all(&starts).and_then(|_| {
        let mut f = std::fs::File::create(&path)?;
        f.try_lock()?;
        write!(f, "{} {:016x} {:016x}", if with { "with" } else { "without" }, pair.evi, pair.phoenix)?;
        Ok(Mark { path: CString::new(path.as_os_str().as_bytes())?, _lock: f })
    });
    match marked {
        Ok(mark) => {
            PROCESS.store(std::process::id(), Ordering::SeqCst);
            MARK.store(Box::into_raw(Box::new(mark)), Ordering::SeqCst);
        }
        Err(e) => crate::log(&format!("start: a crash of this start won't be noticed: {e}")),
    }
    with
}

/// Notes the starts nobody holds any more, each with when it was
fn count(dir: &Path, starts: &Path) {
    for path in std::fs::read_dir(starts).into_iter().flatten().flatten().map(|e| e.path()) {
        // (another Phoenix that's still in its first minute holds its own)
        let Ok(mut f) = std::fs::File::open(&path) else { continue };
        if f.try_lock().is_err() {
            continue;
        }
        let mut text = String::new();
        let at = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        if let (Some((with, pair)), Some(at)) = (f.read_to_string(&mut text).ok().and_then(|_| parse(&text)), at) {
            crate::log(&format!("start: Phoenix ended in its first minute with{} Evi, without closing", if with { "" } else { "out" }));
            guard::note_at(dir, pair, if with { guard::Event::Crash } else { guard::Event::Own }, at.as_secs());
        }
        let _ = std::fs::remove_file(&path);
    }
}

fn parse(text: &str) -> Option<(bool, Pair)> {
    let mut words = text.split(' ');
    let with = match words.next()? {
        "with" => true,
        "without" => false,
        _ => return None,
    };
    let mut id = || u64::from_str_radix(words.next()?, 16).ok();
    Some((with, Pair { evi: id()?, phoenix: id()? }))
}

/// This start is over, or ran long enough: it didn't crash
pub(super) fn over() {
    if PROCESS.load(Ordering::SeqCst) != std::process::id() {
        return;
    }
    if let Some(mark) = unsafe { MARK.swap(std::ptr::null_mut(), Ordering::SeqCst).as_ref() } {
        unsafe { libc::unlink(mark.path.as_ptr()) };
    }
}

/// Whether the user is still to be told that Evi is left out (once: from here on they are)
pub(super) fn to_be_told(dir: &Path, pair: Pair) -> bool {
    guard::since(dir, pair, guard::Event::Told).is_none() && guard::note(dir, pair, guard::Event::Told)
}

/// What crashed is turned off now: Evi goes in again at the next start
pub(super) fn forgiven(dir: &Path) {
    guard::healthy(dir);
}

/// Phoenix can be asked to end (its window's program, a session that's over, Ctrl+C) before it's far
/// enough to close by itself: then the signal ends it, and that's no crash either. Phoenix's own way of
/// closing takes the place of this one, or has it run as well.
pub(super) fn may_be_ended() {
    unsafe extern "C" fn asked(signal: libc::c_int) {
        over();
        // Still nobody else's: it ends as it would have without this
        let mut now: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(signal, std::ptr::null(), &mut now) == 0 && now.sa_sigaction == asked as *const () as usize {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe {
            let mut now: libc::sigaction = std::mem::zeroed();
            // (ignored, as `nohup` has it: that stays)
            if libc::sigaction(signal, std::ptr::null(), &mut now) != 0 || now.sa_sigaction != libc::SIG_DFL {
                continue;
            }
            now.sa_sigaction = asked as *const () as usize;
            now.sa_flags = libc::SA_RESTART;
            libc::sigaction(signal, &now, std::ptr::null_mut());
        }
    }
}

/// Phoenix ran well with Evi: what was before doesn't count any more
pub(super) fn healthy(dir: &Path) {
    guard::healthy(dir);
    over();
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAIR: Pair = Pair { evi: 1, phoenix: 2 };
    /// A fork holds this process's locks too for as long as it lives
    static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn two_starts_that_dont_say_goodbye_leave_evi_out() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("evi-crashes-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // The process is gone: its lock is too, its file isn't
        let crash = || {
            let mark = unsafe { Box::from_raw(MARK.swap(std::ptr::null_mut(), Ordering::SeqCst)) };
            // (all starts here have one process's name)
            let path = Path::new(std::ffi::OsStr::from_bytes(mark.path.as_bytes()));
            std::fs::rename(path, path.with_extension("gone")).unwrap();
        };
        assert!(begin(&dir, PAIR));
        crash();
        // One that closes says so, and the one before still counts
        assert!(begin(&dir, PAIR));
        over();
        assert!(begin(&dir, PAIR));
        // A second Phoenix, while the first still holds its file: that's no crash
        count(&dir, &dir.join("starts"));
        assert!(!guard::left_out(&dir, PAIR));
        crash();
        assert!(!begin(&dir, PAIR));
        assert_eq!(std::fs::read_dir(dir.join("starts")).unwrap().count(), 1);
        over();
        // Another Evi gets its own tries
        assert!(begin(&dir, Pair { evi: 3, ..PAIR }));
        over();
        assert!(!begin(&dir, PAIR));
        // Without Evi it crashed as well: it isn't Evi
        crash();
        assert!(begin(&dir, PAIR));
        healthy(&dir);
        assert!(!dir.join("crashes.txt").exists());
        assert_eq!(std::fs::read_dir(dir.join("starts")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn being_asked_to_end_is_no_crash() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("evi-ended-test-{}", std::process::id()));
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            let _ = std::fs::remove_dir_all(&dir);
            let child = unsafe { libc::fork() };
            if child == 0 {
                unsafe { libc::signal(signal, libc::SIG_DFL) };
                begin(&dir, PAIR);
                may_be_ended();
                unsafe {
                    libc::raise(signal);
                    libc::_exit(1)
                }
            }
            let mut how = 0;
            unsafe { libc::waitpid(child, &mut how, 0) };
            assert!(libc::WIFSIGNALED(how) && libc::WTERMSIG(how) == signal, "{signal}: {how:x}");
            assert_eq!(std::fs::read_dir(dir.join("starts")).unwrap().count(), 0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_counts_nothing() {
        for text in ["", "with", "with 1", "with x 2", "perhaps 1 2"] {
            assert_eq!(parse(text), None);
        }
        assert_eq!(parse("without 00000000000000ff 2"), Some((false, Pair { evi: 255, phoenix: 2 })));
    }
}
