//! Keeps an Evi that crashes Discord as it starts from doing that at every start. Whoever puts Evi
//! into a new Phoenix (evi_chain in Discord's launcher, evi_core when Discord restarts itself) also
//! starts `evi_starter --heal --watch`, which waits outside Discord for the first minute and reads
//! how Phoenix ended. Only an ending that is a crash is written down: closing Discord, Task Manager,
//! Windows shutting down, a second Discord that hands over to the first, an update's restart and a
//! power cut leave nothing. A minute of running clears it all.
//!
//! After two crashes in a row of the same evi_core.dll in the same Phoenix, Discord starts without Evi.
//! A new Evi or a new Phoenix is another pair, so Evi is back at once; else it's tried again after a
//! few hours. If Discord crashes without Evi too, it may well not be Evi, so the next start has it again.
//!
//! The file is a line per event, and only ever a hint: if it's missing, locked or nonsense, Discord
//! starts with Evi as always.
//!
//! Linux has no starter: there a start that ends without saying so is the crash (evi_core's
//! start/crashes.rs), and the rest is the same.

use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(windows)]
use windows::Win32::System::Threading::PROCESS_INFORMATION;

#[cfg(windows)]
use super::inject;

/// This many crashes in a row leave Evi out
const MOST: usize = 2;
/// For this long; then one more try
const RETRY: Duration = Duration::from_secs(6 * 3600);
/// A Phoenix that ran this long started well
pub const HEALTHY: Duration = Duration::from_secs(60);

/// One evi_core.dll in one Phoenix: both files' `inject::build_of`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub evi: u64,
    pub phoenix: u64,
}

/// What the file's lines say happened
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Phoenix crashed in its first minute, with Evi
    Crash,
    /// It did so without Evi: Discord's own trouble
    Own,
    /// The user was told that Evi is left out
    Told,
    /// Evi's updates were asked for a newer Evi, because of this
    Checked,
}

const NAMES: [(Event, &str); 4] = [(Event::Crash, "crash"), (Event::Own, "own"), (Event::Told, "told"), (Event::Checked, "checked")];

fn file(dir: &Path) -> PathBuf {
    dir.join("crashes.txt")
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The pair's events in the file's text, with their times (Unix seconds)
fn events(text: &str, pair: Pair) -> Vec<(Event, u64)> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split(' ');
            let what = w.next()?;
            let event = NAMES.iter().find(|n| n.1 == what)?.0;
            let at = w.next()?.parse().ok()?;
            let hex = |s: &str| u64::from_str_radix(s, 16).ok();
            (Pair { evi: hex(w.next()?)?, phoenix: hex(w.next()?)? } == pair).then_some((event, at))
        })
        .collect()
}

fn read(dir: &Path, pair: Pair) -> Vec<(Event, u64)> {
    use std::io::Read;
    let mut text = Vec::new();
    if let Ok(f) = std::fs::File::open(file(dir)) {
        let _ = f.take(64 * 1024).read_to_end(&mut text);
    }
    events(&String::from_utf8_lossy(&text), pair)
}

/// Whether these events leave Evi out at `now`. A last crash that's in the future (the PC's clock was
/// changed) doesn't.
fn leaves_out(events: &[(Event, u64)], now: u64) -> bool {
    let crashes = events.iter().filter(|e| e.0 == Event::Crash).count();
    let last = events.iter().rev().find(|e| matches!(e.0, Event::Crash | Event::Own));
    crashes >= MOST && last.is_some_and(|&(e, at)| e == Event::Crash && now.checked_sub(at).is_some_and(|ago| ago < RETRY.as_secs()))
}

/// `dir`: Evi's folder, where evi_core.dll is
pub fn left_out(dir: &Path, pair: Pair) -> bool {
    leaves_out(&read(dir, pair), now())
}

/// How long ago this last happened to the pair
pub fn since(dir: &Path, pair: Pair, event: Event) -> Option<Duration> {
    let at = read(dir, pair).iter().rev().find(|e| e.0 == event)?.1;
    Some(Duration::from_secs(now().saturating_sub(at)))
}

/// Returns whether it's written down (if it isn't, it counts as not having happened)
pub fn note(dir: &Path, pair: Pair, event: Event) -> bool {
    note_at(dir, pair, event, now())
}

/// The same for what happened at `at` (Unix seconds)
pub fn note_at(dir: &Path, pair: Pair, event: Event, at: u64) -> bool {
    use std::io::Write;
    let name = NAMES.iter().find(|n| n.0 == event).unwrap().1;
    let line = format!("{name} {at} {:016x} {:016x}\n", pair.evi, pair.phoenix);
    std::fs::OpenOptions::new().create(true).append(true).open(file(dir)).and_then(|mut f| f.write_all(line.as_bytes())).is_ok()
}

/// Phoenix ran well with Evi: what was before doesn't count any more
pub fn healthy(dir: &Path) {
    let _ = std::fs::remove_file(file(dir));
}

/// Whether a process that ended with `code` crashed: Windows ends it with the exception's own code
/// (0xc0000005, 0xc0000409 for Rust's abort, 0xe06d7363 for C++). Programs that are closed or killed
/// end with small numbers, -1, or 0x4001xxxx when Windows shuts down.
pub fn crashed(code: u32) -> bool {
    // Closed with its console, and a DLL that can't start any more because Windows is shutting down
    const NOT: [u32; 3] = [0xc000_013a, 0xc000_0142, 0xc000_026b];
    (0x8000_0000..0xf000_0000).contains(&code) && !NOT.contains(&code)
}

/// Puts `core` (evi_core.dll) into the Phoenix `p`, just made and still suspended, and has its first
/// minute watched; or, when Evi is to be left out, says why.
#[cfg(windows)]
pub unsafe fn load(p: &PROCESS_INFORMATION, core: &Path, exe: &Path) -> Result<(), String> {
    let dir = core.parent().ok_or("Evi has no folder")?;
    let pair = inject::build_of(core).zip(inject::build_of(exe)).map(|(evi, phoenix)| Pair { evi, phoenix });
    let out = pair.is_some_and(|pair| left_out(dir, pair));
    if !out {
        inject::queue_dll(p.hProcess, p.hThread, core)?;
    }
    if let Some(pair) = pair {
        if let Err(e) = watch(p, dir, pair, !out) {
            inject::log(&format!("starter: Discord's start isn't watched: {e}"));
        }
    }
    if out {
        return Err("Discord crashed right after starting with it, twice in a row".into());
    }
    Ok(())
}

/// Starts the program that waits for how `p` ends (the starter's `watch`)
#[cfg(windows)]
unsafe fn watch(p: &PROCESS_INFORMATION, dir: &Path, pair: Pair, with_evi: bool) -> Result<(), String> {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
    use windows::Win32::System::Threading::{CreateProcessW, GetCurrentProcess, CREATE_NO_WINDOW, STARTF_FORCEOFFFEEDBACK, STARTUPINFOW};
    let starter = dir.join("evi_starter.exe");
    if !starter.is_file() {
        return Err("evi_starter.exe isn't beside Evi".into());
    }
    // --heal first: a starter from before --watch only checks Discord's shortcuts then, where an
    // option it doesn't know would have it start Discord again
    let cmd = format!("\"{}\" --heal {} {} {:016x} {:016x}", starter.display(), if with_evi { "--watch" } else { "--without" }, p.dwProcessId, pair.evi, pair.phoenix);
    let mut cmd: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, dwFlags: STARTF_FORCEOFFFEEDBACK, ..Default::default() };
    let mut w = PROCESS_INFORMATION::default();
    // Nothing of Discord's is passed on (its files, or its folder as the current one): an update may
    // want to move those while this still waits
    CreateProcessW(&HSTRING::from(starter.as_os_str()), PWSTR(cmd.as_mut_ptr()), None, None, false, CREATE_NO_WINDOW, None, &HSTRING::from(dir.as_os_str()), &si, &mut w).map_err(|e| e.to_string())?;
    // Phoenix's process as a handle of the watcher's, never closed: how it ended (and its id) stays
    // there to read even if it's over before the watcher gets to look
    let mut kept = HANDLE::default();
    let r = DuplicateHandle(GetCurrentProcess(), p.hProcess, w.hProcess, &mut kept, 0, false, DUPLICATE_SAME_ACCESS);
    let _ = CloseHandle(w.hThread);
    let _ = CloseHandle(w.hProcess);
    r.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Pair = Pair { evi: 1, phoenix: 2 };

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("evi-guard-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn two_crashes_in_a_row_leave_evi_out() {
        let d = dir("two");
        assert!(!left_out(&d, A));
        assert!(note(&d, A, Event::Crash));
        assert!(!left_out(&d, A));
        note(&d, A, Event::Crash);
        assert!(left_out(&d, A));
        // A new Evi, or a new Phoenix, gets its own tries
        assert!(!left_out(&d, Pair { evi: 3, ..A }));
        assert!(!left_out(&d, Pair { phoenix: 3, ..A }));
        assert!(since(&d, A, Event::Told).is_none());
        note(&d, A, Event::Told);
        assert!(since(&d, A, Event::Told).unwrap() < Duration::from_secs(60));
        assert!(left_out(&d, A));
        healthy(&d);
        assert!(!left_out(&d, A));
        assert!(since(&d, A, Event::Told).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn evi_is_tried_again() {
        let c = |at| (Event::Crash, at);
        let six = RETRY.as_secs();
        assert!(leaves_out(&[c(1000), c(1010)], 1010));
        assert!(leaves_out(&[c(1000), c(1010)], 1009 + six));
        assert!(!leaves_out(&[c(1000), c(1010)], 1010 + six));
        // That try crashed too: another wait
        assert!(leaves_out(&[c(1000), c(1010), c(1010 + six)], 1020 + six));
        // The clock went back
        assert!(!leaves_out(&[c(1000), c(1010)], 900));
        // Discord crashed without Evi as well
        let own = (Event::Own, 1020);
        assert!(!leaves_out(&[c(1000), c(1010), own], 1030));
        // But with it again
        assert!(leaves_out(&[c(1000), c(1010), own, c(1030)], 1040));
    }

    /// A file that can't be used never keeps Evi out, or Discord from starting
    #[test]
    fn a_broken_file_changes_nothing() {
        let d = dir("broken");
        let f = file(&d);
        for text in [&b"\xff\xfe\0\0garbage"[..], b"", b"crash\ncrash x 1 2\ncrash 5\n", b"crash 99999999999999999999999 1 2\ncrash 1 zz 2\n"] {
            std::fs::write(&f, text).unwrap();
            assert!(!left_out(&d, A));
        }
        // After a half-written line, whole ones still count
        std::fs::write(&f, format!("cra\ncrash {0} 1 2\ncrash {0} 1 2\n", now())).unwrap();
        assert!(left_out(&d, A));
        // Locked by another program
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let lock = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&f).unwrap();
            assert!(!left_out(&d, A));
            assert!(!note(&d, A, Event::Crash));
            healthy(&d);
            drop(lock);
        }
        // A folder in its place, and no folder at all
        std::fs::remove_file(&f).unwrap();
        std::fs::create_dir(&f).unwrap();
        assert!(!left_out(&d, A) && !note(&d, A, Event::Crash));
        assert!(!left_out(&d.join("none"), A) && !note(&d.join("none"), A, Event::Crash));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_crashes_count() {
        for code in [0xc000_0005, 0xc000_0409, 0xc000_041d, 0xc000_00fd, 0xe06d_7363, 0x8000_0003] {
            assert!(crashed(code), "{code:#x}");
        }
        // Closed, handed over, Task Manager, Windows shutting down (three ways), killed by a script
        for code in [0, 1, 101, 259, 0x4001_0004, 0xc000_013a, 0xc000_0142, 0xc000_026b, u32::MAX] {
            assert!(!crashed(code), "{code:#x}");
        }
    }
}
