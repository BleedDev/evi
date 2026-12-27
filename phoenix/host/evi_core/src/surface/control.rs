//! How `evi settings` reaches the Evi that's running: a Unix socket of the user's own, one for each
//! Phoenix. One line each way: what's asked, then "ok" and the answer, or "no" and why not.

use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A line longer than this isn't one of Evi's
const MOST: u64 = 1024;
/// How long the other side gets for its line. Evi's answer can take longer: it opens the window first
const LINE_BY: Duration = Duration::from_secs(2);
const ANSWER_BY: Duration = Duration::from_secs(12);

/// What `ask` says when there's none to ask
pub const NOT_RUNNING: &str = "Discord isn't running with Evi.";

/// Answers `ask` from now on, on a thread of its own
pub fn listen() {
    let listening = folder().and_then(|dir| bind(&dir.join(format!("phoenix-{}", std::process::id()))));
    let started = listening.and_then(|l| {
        let own = std::thread::Builder::new().name("evi-control".into());
        own.spawn(move || serve(&l, answer)).map_err(|e| e.to_string())
    });
    if let Err(e) = started {
        crate::log(&format!("window: \"evi settings\" can't reach this Evi: {e}"));
    }
}

/// Asks the running Evi: "settings", "settings <tab>" or "status". Its answer, or why there's none.
/// With several running, the one started last is asked
pub fn ask(command: &str) -> Result<String, String> {
    ask_in(&folder()?, command)
}

/// What the running Evi says to a line
fn answer(line: &str) -> Result<String, String> {
    let mut words = line.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("settings"), tab, None) if tab.is_none_or(is_name) => super::open_now(tab).map(|()| "The settings are open.".into()),
        (Some("status"), None, None) => {
            let on: Vec<&str> = crate::host::features().into_iter().filter(|f| f.1).map(|f| f.0).collect();
            let window = if super::shown() { "open" } else { "closed" };
            Ok(format!("Evi {} is running; settings {window}; works here: {}", env!("CARGO_PKG_VERSION"), on.join(", ")))
        }
        _ => Err("This Evi doesn't know that command.".into()),
    }
}

fn is_name(tab: &str) -> bool {
    tab.len() <= 64 && tab.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_/:.".contains(&b))
}

/// The folder the sockets are in, for this user alone. Another's is never used: whoever has it could
/// answer for Evi
fn folder() -> Result<PathBuf, String> {
    let own = || std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.is_absolute()).map(|d| d.join("evi"));
    let dir = own().or_else(|| Some(crate::sys::evi_local()?.join("run"))).ok_or("there's no folder for it (XDG_RUNTIME_DIR and HOME aren't set)")?;
    keep_to_user(&dir)?;
    Ok(dir)
}

fn keep_to_user(dir: &Path) -> Result<(), String> {
    let why = |e: std::io::Error| format!("{}: {e}", dir.display());
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(why(e)),
        _ => {}
    }
    // (of the link itself, if it is one)
    let is = std::fs::symlink_metadata(dir).map_err(why)?;
    if !is.is_dir() || is.uid() != user() {
        return Err(format!("{} isn't a folder of this user", dir.display()));
    }
    if is.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(why)?;
    }
    Ok(())
}

fn user() -> u32 {
    unsafe { libc::geteuid() }
}

fn bind(path: &Path) -> Result<UnixListener, String> {
    // Left by a process of this number that ended
    let _ = std::fs::remove_file(path);
    let why = |e: std::io::Error| format!("{}: {e}", path.display());
    let l = UnixListener::bind(path).map_err(why)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(why)?;
    Ok(l)
}

/// Whether the other end is a program of this user
#[cfg(target_os = "macos")]
fn same_user(s: &UnixStream) -> bool {
    let (mut uid, mut gid) = (u32::MAX, u32::MAX);
    unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == user() }
}

/// Whether the other end is a program of this user
#[cfg(target_os = "linux")]
fn same_user(s: &UnixStream) -> bool {
    let mut who = libc::ucred { pid: 0, uid: u32::MAX, gid: u32::MAX };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    let got = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut who).cast(), &mut len) };
    got == 0 && who.uid == user()
}

/// Answers one after the other: there's only the user to ask
fn serve(l: &UnixListener, answer: fn(&str) -> Result<String, String>) {
    let mut failed = 0;
    while failed < 100 {
        let Ok((mut s, _)) = l.accept() else {
            // (no more files to open, for one: not again and again without a pause)
            failed += 1;
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };
        failed = 0;
        if !same_user(&s) {
            continue;
        }
        let Some(line) = read_line(&mut s, LINE_BY) else { continue };
        let said = match answer(&line) {
            Ok(text) => format!("ok {text}\n"),
            Err(why) => format!("no {why}\n"),
        };
        let _ = s.set_write_timeout(Some(LINE_BY));
        send(&s, said.as_bytes());
    }
}

/// Writes all of it if the other side is there. (Not `write`: that ends a program that doesn't ignore
/// SIGPIPE when the other side is gone)
fn send(s: &UnixStream, mut bytes: &[u8]) -> bool {
    #[cfg(target_os = "macos")]
    let quiet = 0;
    #[cfg(target_os = "macos")]
    unsafe {
        let on: libc::c_int = 1;
        libc::setsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_NOSIGPIPE, (&raw const on).cast(), 4);
    }
    #[cfg(target_os = "linux")]
    let quiet = libc::MSG_NOSIGNAL;
    while !bytes.is_empty() {
        let n = unsafe { libc::send(s.as_raw_fd(), bytes.as_ptr().cast(), bytes.len(), quiet) };
        match usize::try_from(n) {
            Ok(n) if n > 0 => bytes = &bytes[n.min(bytes.len())..],
            _ => return false,
        }
    }
    true
}

fn read_line(s: &mut UnixStream, by: Duration) -> Option<String> {
    s.set_read_timeout(Some(by)).ok()?;
    let mut line = Vec::new();
    let mut piece = [0u8; 256];
    while !line.contains(&b'\n') {
        let n = s.take(MOST + 1 - line.len() as u64).read(&mut piece).ok().filter(|&n| n > 0)?;
        line.extend_from_slice(&piece[..n]);
        if line.len() as u64 > MOST {
            return None;
        }
    }
    line.truncate(line.iter().position(|&b| b == b'\n')?);
    String::from_utf8(line).ok()
}

fn ask_in(dir: &Path, command: &str) -> Result<String, String> {
    let mut sockets: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .filter(|f| f.file_name().to_str().is_some_and(|n| n.starts_with("phoenix-")))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .collect();
    sockets.sort();
    for (_, path) in sockets.into_iter().rev() {
        match UnixStream::connect(&path) {
            Ok(s) if same_user(&s) => return ask_one(s, command),
            Ok(_) => {}
            // Its Phoenix ended
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
                let _ = std::fs::remove_file(&path);
            }
            Err(_) => {}
        }
    }
    Err(NOT_RUNNING.into())
}

fn ask_one(mut s: UnixStream, command: &str) -> Result<String, String> {
    let line = format!("{}\n", command.replace('\n', " "));
    let _ = s.set_write_timeout(Some(LINE_BY));
    let said = if send(&s, line.as_bytes()) { read_line(&mut s, ANSWER_BY) } else { None };
    let said = said.ok_or("Evi doesn't answer.")?;
    match said.split_once(' ') {
        Some(("ok", text)) => Ok(text.into()),
        Some(("no", why)) => Err(why.into()),
        _ => Err("Evi's answer can't be read.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn test_folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("evi-control-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn asks_the_one_that_runs() {
        let dir = test_folder("ask");
        // One that others could look into is closed to them
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        keep_to_user(&dir).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        assert!(ask_in(&dir, "status").is_err());

        let l = bind(&dir.join("phoenix-1")).unwrap();
        assert_eq!(std::fs::metadata(dir.join("phoenix-1")).unwrap().mode() & 0o777, 0o600);
        std::thread::spawn(move || serve(&l, |line| if line == "status" { Ok("fine".into()) } else { Err(format!("not {line}")) }));
        // Started later, and ended since
        std::thread::sleep(Duration::from_millis(20));
        std::mem::drop(bind(&dir.join("phoenix-2")).unwrap());
        // (a program another test starts right now has a copy of it, for a moment)
        while UnixStream::connect(dir.join("phoenix-2")).is_ok() {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(ask_in(&dir, "status"), Ok("fine".into()));
        assert!(!dir.join("phoenix-2").exists());
        assert_eq!(ask_in(&dir, "a\nb"), Err("not a b".into()));
        // One that says too much, and one that leaves, don't keep it from the next
        let mut s = UnixStream::connect(dir.join("phoenix-1")).unwrap();
        let _ = s.write_all(&[b'x'; 3000]);
        assert_eq!(read_line(&mut s, LINE_BY), None);
        std::mem::drop(UnixStream::connect(dir.join("phoenix-1")).unwrap());
        assert_eq!(ask_in(&dir, "status"), Ok("fine".into()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_is_no_folder_of_evis() {
        let dir = test_folder("link");
        std::os::unix::fs::symlink(std::env::temp_dir(), &dir).unwrap();
        assert!(keep_to_user(&dir).is_err());
        std::fs::remove_file(&dir).unwrap();
    }

    #[test]
    fn takes_only_its_commands() {
        for line in ["", "settings a b", "settings a;b", "settings \u{10d}", "restart", "status now"] {
            assert!(answer(line).is_err(), "{line}");
        }
        assert!(is_name("plugins/message-logger") && !is_name(&"a".repeat(65)));
        assert!(answer("status").unwrap().contains("settings closed"));
    }
}
