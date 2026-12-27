//! What Evi asks the X server: whether Discord is in front, which keys are held. On Wayland no program
//! may ask either; there Phoenix's own window has to say (`discord_in_front`).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ChangeWindowAttributesAux, ConnectionExt, EventMask, KeyButMask};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

/// The window in front, when it's one of this process (0: another program's, or not known)
static FRONT: AtomicU32 = AtomicU32::new(0);

/// A connection of its own to the X server Phoenix is on, and the window behind all others
pub(super) fn connect() -> Option<(RustConnection, u32)> {
    let display = super::variable("DISPLAY")?;
    let (conn, screen) = RustConnection::connect(Some(&display)).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    Some((conn, root))
}

fn atom(conn: &RustConnection, name: &str) -> Option<u32> {
    Some(conn.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom)
}

/// The window in front, as services have it (0: another program's, or not known): Evi's own says when it
/// has the keyboard. With Phoenix's in front it's the same answer, that of `pages::MAIN`: plugins are
/// asked by someone who's in Discord then. Asks nobody and never waits
pub(crate) fn foreground() -> isize {
    match crate::render::foreground() {
        0 if front() != 0 => crate::pages::main_hwnd().unwrap_or(0),
        own => own,
    }
}

/// The X number of the window in front, when it's Discord's or Evi's
pub(super) fn front() -> u32 {
    watch_foreground();
    FRONT.load(Ordering::Acquire)
}

/// Whether a window of Discord's is in front, from who follows Phoenix's windows where the X server
/// doesn't know (Wayland)
pub(crate) fn discord_in_front(yes: bool) {
    // (no window has this number)
    FRONT.store(if yes { u32::MAX } else { 0 }, Ordering::Release);
}

/// Starts following the window in front (once; called again it does nothing)
pub(crate) fn watch_foreground() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        if !super::on_wayland() && !cfg!(test) {
            let _ = std::thread::Builder::new().name("evi front".into()).spawn(|| {
                if follow(|w| FRONT.store(w, Ordering::Release)).is_none() {
                    // Not known again, rather than the last one for good
                    FRONT.store(0, Ordering::Release);
                    crate::log("windows: the one in front can't be followed");
                }
            });
        }
    });
}

/// Tells `front` of each window of this process that comes to the front, 0 for others'. Ends with the
/// connection
fn follow(front: impl Fn(u32)) -> Option<()> {
    let (conn, root) = connect()?;
    let (active, pid) = (atom(&conn, "_NET_ACTIVE_WINDOW")?, atom(&conn, "_NET_WM_PID")?);
    conn.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE)).ok()?.check().ok()?;
    // (a window can be gone by the time it's asked: that's an answer too)
    let number = |of: u32, what: u32, kind: AtomEnum| -> Option<Option<u32>> {
        let reply = conn.get_property(false, of, what, kind, 0, 1).ok()?.reply();
        Some(reply.ok().and_then(|r| r.value32().and_then(|mut v| v.next())))
    };
    loop {
        let window = number(root, active, AtomEnum::WINDOW)?.unwrap_or(0);
        let ours = window != 0 && number(window, pid, AtomEnum::CARDINAL)? == Some(std::process::id());
        front(if ours { window } else { 0 });
        while !matches!(conn.wait_for_event().ok()?, Event::PropertyNotify(e) if e.atom == active) {}
    }
}

/// Whether Ctrl, Alt and Shift are held now. (Evi's window hears of them; over Phoenix's on Wayland
/// they aren't known)
pub(crate) fn held_modifiers() -> (bool, bool, bool) {
    if crate::render::foreground() != 0 || super::on_wayland() || cfg!(test) {
        return crate::render::held();
    }
    held().unwrap_or_default()
}

/// Asks through a thread: an X server that hangs doesn't hold up who asks
fn held() -> Option<(bool, bool, bool)> {
    type Held = (bool, bool, bool);
    static ASK: Mutex<Option<mpsc::Sender<mpsc::Sender<Held>>>> = Mutex::new(None);
    let mut ask = ASK.lock().ok()?;
    let (say, said) = mpsc::channel();
    let alive = ask.as_ref().is_some_and(|a| a.send(say.clone()).is_ok());
    if !alive {
        let (to, asked) = mpsc::channel::<mpsc::Sender<Held>>();
        std::thread::Builder::new().name("evi keys held".into()).spawn(move || {
            let (conn, root) = connect()?;
            for back in asked {
                let mask = conn.query_pointer(root).ok()?.reply().ok()?.mask;
                let on = |k: KeyButMask| mask.contains(k);
                let _ = back.send((on(KeyButMask::CONTROL), on(KeyButMask::MOD1), on(KeyButMask::SHIFT)));
            }
            Some(())
        }).ok()?;
        to.send(say).ok()?;
        *ask = Some(to);
    }
    drop(ask);
    said.recv_timeout(Duration::from_millis(150)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use x11rb::wrapper::ConnectionExt as _;

    #[test]
    #[ignore = "needs a DISPLAY made for it: tools/linux/desktop.sh"]
    fn follows_the_window_in_front() {
        use x11rb::protocol::xproto::{CreateWindowAux, PropMode, WindowClass};
        let (tell, told) = mpsc::channel();
        let (conn, root) = connect().unwrap();
        let (active, pid) = (atom(&conn, "_NET_ACTIVE_WINDOW").unwrap(), atom(&conn, "_NET_WM_PID").unwrap());
        let window = |of: u32| {
            let w = conn.generate_id().unwrap();
            conn.create_window(0, w, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).unwrap().check().unwrap();
            conn.change_property32(PropMode::REPLACE, w, pid, AtomEnum::CARDINAL, &[of]).unwrap().check().unwrap();
            w
        };
        let (ours, second, others) = (window(std::process::id()), window(std::process::id()), window(1));
        let set = |w: u32| conn.change_property32(PropMode::REPLACE, root, active, AtomEnum::WINDOW, &[w]).unwrap().check().unwrap();
        set(ours);
        std::thread::spawn(move || follow(move |w| tell.send(w).unwrap()));
        let next = || told.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(next(), ours);
        // (0x7: a window that isn't there)
        for (w, is) in [(others, 0), (second, second), (0, 0), (ours, ours), (0x7, 0)] {
            set(w);
            assert_eq!(next(), is);
        }
        assert_eq!(held(), Some((false, false, false)));
        assert_eq!(held(), Some((false, false, false)));
    }
}
