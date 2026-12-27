//! A key asked of the whole system: of the X server, or on Wayland of the desktop's portal, which asks
//! the user itself and lets them pick another key.

use std::net::Shutdown;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use evi_plugin::extensions::Error;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, GrabMode, ModMask};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use super::dbus::{Bus, Failed, Kind, Value};
use super::dialogs::request;
use super::x11::connect;

/// F1's number, as Windows numbers keys. Evi keeps shortcuts by these numbers
const F1: u16 = 0x70;
/// F1's number on X11
const XK_F1: u32 = 0xffbe;

/// Ctrl+Shift+`vk` (F1 to F24), for as long as this is kept
pub(crate) struct Hotkey {
    stop: Arc<AtomicBool>,
    line: Line,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// What the thread waits on. Shut, its wait ends
enum Line {
    X(Arc<RustConnection>),
    Bus(UnixStream),
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        match &self.line {
            Line::X(conn) => {
                let socket: RawFd = conn.stream().as_raw_fd();
                unsafe { libc::shutdown(socket, libc::SHUT_RDWR) };
            }
            Line::Bus(socket) => {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
        // Let go of from the key itself, the thread can't wait for its own end
        if let Some(t) = self.thread.take().filter(|t| t.thread().id() != std::thread::current().id()) {
            let _ = t.join();
        }
    }
}

impl Hotkey {
    pub(crate) fn register(vk: u16, pressed: impl Fn() + Send + 'static) -> Result<Hotkey, Error> {
        let f = vk.checked_sub(F1).filter(|n| *n < 24).ok_or(Error::Unsupported)?;
        // (no room in it: an answer that comes too late isn't kept, or the key would stay grabbed for nobody)
        let (ready, rx) = mpsc::sync_channel(0);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let wayland = super::on_wayland();
        let thread = std::thread::Builder::new().name("evi shortcut".into()).spawn(move || {
            if wayland {
                portal(|| Bus::session(Duration::from_secs(1)), f, &ready, &stopped, pressed);
            } else {
                grab(f, &ready, pressed);
            }
        }).map_err(|_| Error::Refused)?;
        // (too late, it finds nobody to give the line to, and ends)
        let line = rx.recv_timeout(Duration::from_secs(2)).map_err(|_| Error::Refused)??;
        Ok(Hotkey { stop, line, thread: Some(thread) })
    }
}

type Ready = mpsc::SyncSender<Result<Line, Error>>;

fn grab(f: u16, ready: &Ready, pressed: impl Fn()) {
    let grabbed = (|| {
        let (conn, root) = connect().ok_or(Error::Unsupported)?;
        let key = keycode(&conn, XK_F1 + u32::from(f)).ok_or(Error::Unsupported)?;
        // Caps Lock and Num Lock count as held keys here: the shortcut is there with and without them
        for locks in [ModMask::from(0u16), ModMask::LOCK, ModMask::M2, ModMask::LOCK | ModMask::M2] {
            let grab = conn.grab_key(false, root, ModMask::CONTROL | ModMask::SHIFT | locks, key, GrabMode::ASYNC, GrabMode::ASYNC).map_err(|_| Error::Refused)?;
            // (another program's: what was grabbed goes with the connection)
            grab.check().map_err(|_| Error::Taken)?;
        }
        Ok(Arc::new(conn))
    })();
    let conn = match grabbed {
        Ok(conn) => conn,
        Err(e) => return ready.send(Err(e)).unwrap_or(()),
    };
    if ready.send(Ok(Line::X(conn.clone()))).is_err() {
        return;
    }
    // A key that's held comes as pressed again and again, each time let go of at the same moment
    let mut let_go = None;
    while let Ok(event) = conn.wait_for_event() {
        match event {
            Event::KeyRelease(e) => let_go = Some(e.time),
            Event::KeyPress(e) if let_go != Some(e.time) => pressed(),
            _ => {}
        }
    }
}

fn keycode(conn: &RustConnection, key: u32) -> Option<u8> {
    let (first, last) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let map = conn.get_keyboard_mapping(first, last.checked_sub(first)?.checked_add(1)?).ok()?.reply().ok()?;
    let at = map.keysyms.chunks(usize::from(map.keysyms_per_keycode).max(1)).position(|keys| keys.contains(&key))?;
    first.checked_add(u8::try_from(at).ok()?)
}

const SHORTCUTS: &str = "GlobalShortcuts";

/// The portal's way: a session, a shortcut in it that the user allows, then a signal each time
fn portal(bus: impl FnOnce() -> Result<Bus, Failed>, f: u16, ready: &Ready, stop: &AtomicBool, pressed: impl Fn()) {
    let opened = bus().and_then(|mut bus| {
        // Programs outside a sandbox say who they are; portals without this know another way
        let _ = bus.call("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.host.portal.Registry", "Register", vec![Value::str("discord"), Value::options(vec![])], Duration::from_millis(500));
        let options = vec![("session_handle_token", Value::str("evi"))];
        let (code, results) = request(&mut bus, SHORTCUTS, "CreateSession", |o| vec![o], options, Duration::from_millis(1500))?;
        let session = results.get("session_handle").and_then(Value::text).map(String::from);
        let session = session.filter(|_| code == 0).ok_or_else(|| Failed::Lost("no session".into()))?;
        bus.listen("type='signal',interface='org.freedesktop.portal.GlobalShortcuts',member='Activated'", Duration::from_secs(1))?;
        let line = bus.socket().ok_or_else(|| Failed::Lost("no socket".into()))?;
        Ok((bus, session, line))
    });
    let (mut bus, session, line) = match opened {
        Ok(all) => all,
        Err(Failed::Said(e) | Failed::Lost(e)) => {
            crate::log(&format!("shortcuts: this desktop gives none ({e})"));
            return ready.send(Err(Error::Unsupported)).unwrap_or(());
        }
    };
    if ready.send(Ok(Line::Bus(line))).is_err() {
        return;
    }
    let shortcut = Value::Struct(vec![Value::str("evi"), Value::options(vec![
        ("description", Value::str("A plugin's shortcut (Evi)")),
        ("preferred_trigger", Value::str(&format!("CTRL+SHIFT+F{}", f + 1))),
    ])]);
    // The desktop asks the user now, for as long as they take
    let bound = request(&mut bus, SHORTCUTS, "BindShortcuts", |o| vec![Value::path(&session), Value::Array("(sa{sv})".into(), vec![shortcut]), Value::str(""), o], vec![], Duration::from_secs(10 * 60));
    if !matches!(bound, Ok((0, _))) {
        return crate::log("shortcuts: not allowed on this desktop");
    }
    while let Ok(m) = bus.wait(None, |m| m.kind == Kind::Signal && m.member == "Activated") {
        if !stop.load(Ordering::Acquire) && m.body.first().and_then(Value::text) == Some(&session) {
            pressed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::dbus::service::Private;
    use super::*;

    #[test]
    fn asks_the_portal_on_wayland() {
        let Some(private) = Private::new() else { return eprintln!("no dbus-daemon here") };
        private.serve("org.freedesktop.portal.Desktop", |m| {
            const BASE: &str = "/org/freedesktop/portal/desktop";
            let options = match &*m.member { "CreateSession" => &m.body[0], "BindShortcuts" => &m.body[3], _ => return (Err("org.freedesktop.DBus.Error.UnknownMethod".into()), vec![]) };
            let handle = format!("{BASE}/request/1/{}", options.get("handle_token").and_then(Value::text).unwrap());
            let done = |results| (handle.clone(), "org.freedesktop.portal.Request".to_string(), "Response".to_string(), vec![Value::U32(0), results]);
            let signals = if m.member == "CreateSession" {
                vec![done(Value::options(vec![("session_handle", Value::str("/s/evi"))]))]
            } else {
                assert_eq!(m.body[0].text(), Some("/s/evi"));
                let shortcut = m.body[1].items()[0].items();
                assert_eq!(shortcut[1].get("preferred_trigger").and_then(Value::text), Some("CTRL+SHIFT+F7"));
                let press = |session: &str| (BASE.to_string(), "org.freedesktop.portal.GlobalShortcuts".to_string(), "Activated".to_string(), vec![Value::path(session), Value::str("evi"), Value::U64(5), Value::options(vec![])]);
                vec![done(Value::options(vec![])), press("/s/other"), press("/s/evi"), press("/s/evi")]
            };
            (Ok(vec![Value::path(&handle)]), signals)
        });
        let bus = private.join();
        let ((ready, rx), (press, presses)) = (mpsc::sync_channel(1), mpsc::channel());
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || portal(move || Ok(bus), 6, &ready, &stopped, move || press.send(()).unwrap()));
        let line = rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        let key = Hotkey { stop, line, thread: Some(thread) };
        for _ in 0..2 {
            presses.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        assert!(presses.recv_timeout(Duration::from_millis(100)).is_err());
        // Joins its thread: letting go has an end
        drop(key);
        assert!(presses.recv_timeout(Duration::from_secs(1)).is_err());
    }

    #[test]
    fn only_function_keys() {
        assert!(matches!(Hotkey::register(65, || {}), Err(Error::Unsupported)));
        assert!(matches!(Hotkey::register(F1 + 24, || {}), Err(Error::Unsupported)));
    }

    #[test]
    #[ignore = "needs a DISPLAY made for it: tools/linux/desktop.sh"]
    fn grabs_a_key_on_x11() {
        use x11rb::protocol::xtest::ConnectionExt as _;
        let (press, presses) = mpsc::channel();
        let key = Hotkey::register(F1 + 6, move || press.send(()).unwrap()).unwrap();
        // One program at a time
        assert!(matches!(Hotkey::register(F1 + 6, || {}), Err(Error::Taken)));
        let (conn, root) = connect().unwrap();
        let code = |k| keycode(&conn, k).unwrap();
        let (ctrl, shift, caps, f7) = (code(0xffe3), code(0xffe1), code(0xffe5), code(XK_F1 + 6));
        let act = |down: bool, k: u8| {
            conn.xtest_fake_input(if down { 2 } else { 3 }, k, 0, root, 0, 0, 0).unwrap().check().unwrap();
        };
        let count = || std::iter::from_fn(|| presses.recv_timeout(Duration::from_millis(300)).ok()).count();
        let both = |down: bool| [ctrl, shift].into_iter().for_each(|k| act(down, k));
        let tap = |k| [true, false].into_iter().for_each(|d| act(d, k));
        tap(f7);
        assert_eq!(count(), 0);
        both(true);
        tap(f7);
        assert_eq!(count(), 1);
        // Held for longer than keys start to repeat after
        act(true, f7);
        std::thread::sleep(Duration::from_millis(1200));
        act(false, f7);
        assert_eq!(count(), 1);
        tap(caps);
        tap(f7);
        assert_eq!(count(), 1);
        tap(caps);
        let t = std::time::Instant::now();
        drop(key);
        assert!(t.elapsed() < Duration::from_secs(1));
        tap(f7);
        assert_eq!(count(), 0);
        both(false);
        drop(Hotkey::register(F1 + 6, || {}).unwrap());
    }
}
