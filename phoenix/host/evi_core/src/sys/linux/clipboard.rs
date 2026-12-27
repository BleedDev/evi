//! The clipboard. Here the program that copied keeps the text and gives it to each that pastes: Evi's
//! window's thread does (surface), which is on X11 on every desktop.
//!
//! A Wayland desktop only listens to that one while Evi's window has the keyboard. Copying in Phoenix's
//! own window (a plugin's menu) goes another way there: KDE and the wlroots desktops have a protocol
//! for clipboard programs, and others can have `wl-copy`.

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// What text goes by
const KINDS: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"];

/// Whether this has to go through Wayland
fn wayland() -> bool {
    super::on_wayland() && crate::render::foreground() == 0
}

/// Puts `text` on the clipboard. (Whoever is `owner`: only Windows asks.) Never waits: that it failed
/// after all is in the log
pub(crate) fn write_clipboard(text: &str, _owner: isize) -> bool {
    // This PC's clipboard isn't the tests'
    if cfg!(test) {
        return false;
    }
    let x11 = super::kept("DISPLAY").is_some();
    if !wayland() {
        crate::surface::clipboard_set(text);
        return x11;
    }
    let text = text.to_string();
    std::thread::Builder::new().name("evi clipboard".into()).spawn(move || {
        if display().and_then(|d| keep_on_wayland(&d, &text, || {})).is_some() || wl_copy(&text).is_some() {
            return;
        }
        // Some desktops pass it on from there
        crate::surface::clipboard_set(&text);
        crate::log("clipboard: this desktop has no way to copy without a window; the X server beside it has the text");
    }).is_ok()
}

/// The clipboard's text, all of it. Can take a second: not for Phoenix's threads
pub(crate) fn read_clipboard() -> String {
    if cfg!(test) {
        return String::new();
    }
    if wayland() {
        let mut c = super::program("wl-paste");
        c.args(["--no-newline", "--type", "text"]);
        if let Some((0, out)) = super::run_tool(c, Duration::from_secs(1)) {
            return String::from_utf8_lossy(&out).into_owned();
        }
    }
    crate::surface::clipboard_get().unwrap_or_default()
}

fn wl_copy(text: &str) -> Option<()> {
    let mut running = super::program("wl-copy").args(["--type", "text/plain;charset=utf-8"]).stdin(Stdio::piped()).spawn().ok()?;
    let written = running.stdin.take()?.write_all(text.as_bytes());
    // It goes on by itself in the background: this one ends right away
    (running.wait().ok()?.success() && written.is_ok()).then_some(())
}

// ---- Wayland ---------------------------------------------------------------------------------------

/// The compositor's socket
fn display() -> Option<PathBuf> {
    let name = super::kept("WAYLAND_DISPLAY")?;
    Some(if Path::new(&name).is_absolute() { name.into() } else { Path::new(&super::kept("XDG_RUNTIME_DIR")?).join(name) })
}

/// The few of Wayland's messages this takes
struct Compositor {
    stream: UnixStream,
    read: Vec<u8>,
    files: VecDeque<OwnedFd>,
}

fn word(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn put(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u32 + 1).to_ne_bytes());
    out.extend(s.as_bytes());
    out.push(0);
    out.resize(out.len().next_multiple_of(4), 0);
}

/// The text at `at`, and where what follows it starts
fn text_at(b: &[u8], at: usize) -> Option<(&str, usize)> {
    let n = word(b, at)? as usize;
    let s = b.get(at + 4..(at + 4).checked_add(n.checked_sub(1)?)?)?;
    Some((std::str::from_utf8(s).ok()?, at + 4 + n.next_multiple_of(4)))
}

impl Compositor {
    fn say(&mut self, object: u32, what: u16, args: &[u8]) -> Option<()> {
        let mut m = object.to_ne_bytes().to_vec();
        m.extend((u32::try_from(8 + args.len()).ok()? << 16 | u32::from(what)).to_ne_bytes());
        m.extend(args);
        self.stream.write_all(&m).ok()
    }

    /// The next message: from which object, which one, with what
    fn next(&mut self) -> Option<(u32, u16, Vec<u8>)> {
        loop {
            if let Some(head) = word(&self.read, 4) {
                let n = (head >> 16) as usize;
                if n < 8 {
                    return None;
                }
                if self.read.len() >= n {
                    let m: Vec<u8> = self.read.drain(..n).collect();
                    return Some((word(&m, 0)?, head as u16, m[8..].to_vec()));
                }
            }
            self.more()?;
        }
    }

    /// Reads what has come, files that came with it too
    fn more(&mut self) -> Option<()> {
        let mut b = [0u8; 4096];
        let mut room = [0u64; 32];
        unsafe {
            let mut part = libc::iovec { iov_base: b.as_mut_ptr().cast(), iov_len: b.len() };
            let mut m: libc::msghdr = std::mem::zeroed();
            (m.msg_iov, m.msg_iovlen) = (&mut part, 1);
            (m.msg_control, m.msg_controllen) = (room.as_mut_ptr().cast(), size_of_val(&room));
            let n = loop {
                let n = libc::recvmsg(self.stream.as_raw_fd(), &mut m, libc::MSG_CMSG_CLOEXEC);
                if n >= 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    break n;
                }
            };
            let mut c = libc::CMSG_FIRSTHDR(&m);
            while !c.is_null() {
                if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                    let count = ((*c).cmsg_len - libc::CMSG_LEN(0) as usize) / size_of::<i32>();
                    let fds: *const i32 = libc::CMSG_DATA(c).cast();
                    for i in 0..count {
                        self.files.push_back(OwnedFd::from_raw_fd(fds.add(i).read_unaligned()));
                    }
                }
                c = libc::CMSG_NXTHDR(&m, c);
            }
            let n = usize::try_from(n).ok().filter(|n| *n > 0)?;
            self.read.extend(&b[..n]);
        }
        Some(())
    }

    /// Waits until the compositor has done all it was told, each message on the way to `seen`
    fn done(&mut self, callback: u32, mut seen: impl FnMut(u32, u16, &[u8])) -> Option<()> {
        self.say(1, 0, &callback.to_ne_bytes())?;
        loop {
            match self.next()? {
                // It says what was wrong with a message, and hangs up
                (1, 0, _) => return None,
                (o, 0, _) if o == callback => return Some(()),
                (o, what, args) => seen(o, what, &args),
            }
        }
    }
}

/// The two names of the protocol clipboard programs use (they work the same), the new one first
const MANAGERS: [&str; 2] = ["ext_data_control_manager_v1", "zwlr_data_control_manager_v1"];

/// Copies `text`, calls `there`, and gives it out until something else is copied. None: it wasn't copied
fn keep_on_wayland(socket: &Path, text: &str, there: impl FnOnce()) -> Option<()> {
    const REGISTRY: u32 = 2;
    const MANAGER: u32 = 4;
    const SEAT: u32 = 5;
    const SOURCE: u32 = 6;
    const DEVICE: u32 = 7;
    let mut c = Compositor { stream: UnixStream::connect(socket).ok()?, read: vec![], files: VecDeque::new() };
    c.stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    c.stream.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
    c.say(1, 1, &REGISTRY.to_ne_bytes())?;
    let (mut seat, mut managers) = (None, [None; 2]);
    c.done(3, |object, what, args| {
        if (object, what) != (REGISTRY, 0) {
            return;
        }
        let (Some(number), Some((name, _))) = (word(args, 0), text_at(args, 4)) else { return };
        if name == "wl_seat" {
            seat = seat.or(Some(number));
        } else if let Some(i) = MANAGERS.iter().position(|m| *m == name) {
            managers[i] = Some(number);
        }
    })?;
    let (seat, manager) = (seat?, (0..2).find(|&i| managers[i].is_some())?);
    for (number, name, id) in [(managers[manager]?, MANAGERS[manager], MANAGER), (seat, "wl_seat", SEAT)] {
        let mut args = number.to_ne_bytes().to_vec();
        put(&mut args, name);
        args.extend(1u32.to_ne_bytes());
        args.extend(id.to_ne_bytes());
        c.say(REGISTRY, 0, &args)?;
    }
    c.say(MANAGER, 0, &SOURCE.to_ne_bytes())?;
    for kind in KINDS {
        let mut args = Vec::new();
        put(&mut args, kind);
        c.say(SOURCE, 0, &args)?;
    }
    c.say(MANAGER, 1, &[DEVICE.to_ne_bytes(), SEAT.to_ne_bytes()].concat())?;
    c.say(DEVICE, 0, &SOURCE.to_ne_bytes())?;
    // A paste can be asked for already
    let mut early = 0;
    let mut gone = false;
    c.done(8, |object, what, _| match (object, what) {
        (SOURCE, 0) => early += 1,
        (SOURCE, 1) => gone = true,
        _ => {}
    })?;
    there();
    for _ in 0..early {
        if let Some(file) = c.files.pop_front() {
            hand(file, text);
        }
    }
    c.stream.set_read_timeout(None).ok()?;
    while !gone {
        match c.next() {
            Some((SOURCE, 0, _)) => if let Some(file) = c.files.pop_front() {
                hand(file, text);
            },
            Some((SOURCE, 1, _)) | Some((1, 0, _)) | None => gone = true,
            _ => {}
        }
    }
    Some(())
}

/// Writes `text` to who pastes. One that doesn't read is left after a while
fn hand(to: OwnedFd, text: &str) {
    let mut file = File::from(to);
    unsafe {
        let flags = libc::fcntl(file.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let mut left = text.as_bytes();
    while !left.is_empty() {
        match file.write(left) {
            Ok(n) => left = &left[n..],
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let mut wait = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
                if unsafe { libc::poll(&mut wait, 1, 3000) } <= 0 {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::mpsc;

    /// A compositor that takes a selection and pastes it, on the other end of a socket
    #[test]
    fn copies_on_wayland() {
        let dir = std::env::temp_dir().join(format!("evi-wl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (manager, long) in [(Some(MANAGERS[1]), false), (Some(MANAGERS[0]), true), (None, false)] {
            let socket = dir.join("wl");
            let _ = std::fs::remove_file(&socket);
            let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            let (ready, rx) = mpsc::channel();
            let text = if long { "y".repeat(300_000) } else { "caf\u{e9}".into() };
            let copied = text.clone();
            let client = std::thread::spawn(move || keep_on_wayland(&socket, &copied, || ready.send(()).unwrap()));
            let mut c = Compositor { stream: listener.accept().unwrap().0, read: vec![], files: VecDeque::new() };
            let number = |n: u32| n.to_ne_bytes().to_vec();
            let (mut binds, mut kinds, mut selected) = (vec![], vec![], false);
            loop {
                let Some((object, what, args)) = c.next() else { break };
                match (object, what) {
                    (1, 1) => for (i, name) in ["wl_compositor", "wl_seat"].into_iter().chain(manager).enumerate() {
                        let mut a = number(10 + i as u32);
                        put(&mut a, name);
                        a.extend(number(1));
                        c.say(2, 0, &a).unwrap();
                    },
                    (1, 0) => {
                        c.say(word(&args, 0).unwrap(), 0, &number(0)).unwrap();
                        if selected {
                            break;
                        }
                    }
                    (2, 0) => {
                        let (name, at) = text_at(&args, 4).unwrap();
                        binds.push((word(&args, 0).unwrap(), name.to_string(), word(&args, at + 4).unwrap()));
                        if name == "wl_seat" {
                            // Its abilities, which nobody asked for
                            c.say(5, 0, &number(3)).unwrap();
                        }
                    }
                    (6, 0) => kinds.push(text_at(&args, 0).unwrap().0.to_string()),
                    (7, 0) => selected = word(&args, 0) == Some(6),
                    (4, _) => {}
                    other => panic!("{other:?}"),
                }
            }
            let Some(manager) = manager else {
                assert_eq!(client.join().unwrap(), None);
                continue;
            };
            assert_eq!(binds, [(12, manager.to_string(), 4), (11, "wl_seat".to_string(), 5)]);
            assert!(selected && kinds == KINDS);
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            // Pasted twice
            for _ in 0..2 {
                let (mut from, to) = std::io::pipe().unwrap();
                let mut a = Vec::new();
                put(&mut a, "text/plain");
                let mut m = number(6);
                m.extend((u32::try_from(8 + a.len()).unwrap() << 16).to_ne_bytes());
                m.extend(a);
                send_with(&c.stream, &m, to.as_raw_fd());
                drop(to);
                let mut got = String::new();
                from.read_to_string(&mut got).unwrap();
                assert!(got == text);
            }
            c.say(6, 1, &[]).unwrap();
            assert_eq!(client.join().unwrap(), Some(()));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn send_with(stream: &UnixStream, bytes: &[u8], file: i32) {
        let mut room = [0u64; 4];
        unsafe {
            let mut part = libc::iovec { iov_base: bytes.as_ptr().cast_mut().cast(), iov_len: bytes.len() };
            let mut m: libc::msghdr = std::mem::zeroed();
            (m.msg_iov, m.msg_iovlen) = (&mut part, 1);
            (m.msg_control, m.msg_controllen) = (room.as_mut_ptr().cast(), libc::CMSG_SPACE(4) as usize);
            let c = libc::CMSG_FIRSTHDR(&m);
            ((*c).cmsg_level, (*c).cmsg_type, (*c).cmsg_len) = (libc::SOL_SOCKET, libc::SCM_RIGHTS, libc::CMSG_LEN(4) as usize);
            libc::CMSG_DATA(c).cast::<i32>().write_unaligned(file);
            assert_eq!(libc::sendmsg(stream.as_raw_fd(), &m, 0), bytes.len() as isize);
        }
    }
}
