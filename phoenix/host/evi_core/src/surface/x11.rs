//! The window on X11 (on Wayland desktops through XWayland). One thread has all of it: the connection to
//! the X server, the window, the page. The others leave it commands. It sleeps until there's one, an
//! event, or a frame to draw.

mod clipboard;
mod drop;
mod keys;
mod picture;
mod scroll;

use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::properties::{WmHints, WmSizeHints, WmSizeHintsSpecification};
use x11rb::protocol::sync::{self, ConnectionExt as _, Int64};
use x11rb::protocol::xinput::{self, ConnectionExt as _, PointerEventFlags, XIEventMask};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, Gcontext, Gravity, InputFocus, NotifyDetail, NotifyMode, PropMode, Screen, UnmapNotifyEvent, Visibility, Visualid, Window, WindowClass,
    UNMAP_NOTIFY_EVENT,
};
use x11rb::protocol::Event as X;
use x11rb::resource_manager::Database;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{atom_manager, CURRENT_TIME, NONE};

use super::size::{Size, LEAST};
use super::{lock, Cursor, Event, Page, MAKE, SHOWN};
use clipboard::Clipboard;
use drop::Dragged;
use keys::{Held, Keys};
use picture::Picture;
use scroll::{Scroll, NOTCH};

type Done<T> = Result<T, Box<dyn std::error::Error>>;

atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD, TARGETS, INCR, UTF8_STRING, TEXT, TEXT_PLAIN: b"text/plain", TEXT_UTF8: b"text/plain;charset=utf-8", URI_LIST: b"text/uri-list",
        EVI_SELECTION,
        WM_PROTOCOLS, WM_DELETE_WINDOW,
        _NET_WM_PING, _NET_WM_SYNC_REQUEST, _NET_WM_SYNC_REQUEST_COUNTER,
        _NET_WM_NAME, _NET_WM_ICON, _NET_WM_PID, _NET_WM_WINDOW_TYPE, _NET_WM_WINDOW_TYPE_NORMAL,
        _NET_WM_STATE, _NET_WM_STATE_HIDDEN, _NET_WM_STATE_MAXIMIZED_VERT, _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_ACTIVE_WINDOW, _NET_SUPPORTING_WM_CHECK, _GTK_THEME_VARIANT,
        XdndAware, XdndEnter, XdndPosition, XdndStatus, XdndLeave, XdndDrop, XdndFinished, XdndSelection, XdndTypeList, XdndActionCopy,
    }
}

/// Between two frames
const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);
/// A click within this long and this near (CSS pixels) of the last goes with it
const AGAIN: Duration = Duration::from_millis(400);
const NEAR: f32 = 5.0;
/// The size is kept once it didn't change for this long
const SETTLED: Duration = Duration::from_secs(1);
/// What a part of the window has that isn't drawn yet, as it's made larger
const EMPTY: u32 = 0x1e1f22;
const ICON: &[u8] = include_bytes!("../../../starter/evi.ico");

// ---- What other threads ask -------------------------------------------------------------------------

pub(super) enum Command {
    /// Shows the window, and says whether that worked
    Open(Option<SyncSender<Result<(), String>>>),
    Close,
    Copy(String),
}

/// What's asked of the thread, and whether there is one
static ASKED: Mutex<(Vec<Command>, bool)> = Mutex::new((Vec::new(), false));
/// The page wants to be drawn
static DIRTY: AtomicBool = AtomicBool::new(false);
/// Wakes the thread (an eventfd), once there was one
static BELL: OnceLock<OwnedFd> = OnceLock::new();

/// The X display (DISPLAY), as it was when first asked for: Phoenix can change its environment while it's
/// read, and C's library isn't made for that
pub(super) fn display() -> Option<&'static str> {
    static DISPLAY: OnceLock<Option<String>> = OnceLock::new();
    DISPLAY.get_or_init(|| std::env::var("DISPLAY").ok().filter(|d| !d.is_empty())).as_deref()
}

fn ring() {
    if let Some(bell) = BELL.get() {
        // (it never blocks: a bell that can't ring any more is ringing)
        unsafe { libc::write(bell.as_raw_fd(), (&raw const ONE).cast(), 8) };
    }
}
static ONE: u64 = 1;

pub(super) fn wake() {
    if !DIRTY.swap(true, Ordering::AcqRel) {
        ring();
    }
}

/// Leaves the thread `command`; it's started if there's none
pub(super) fn send(command: Command) {
    let mut asked = lock(&ASKED);
    asked.0.push(command);
    if !asked.1 {
        asked.1 = std::thread::Builder::new().name("evi-window".into()).spawn(thread).is_ok();
        if !asked.1 {
            answer_all(&mut asked.0, "no thread could be started for it");
        }
    }
    std::mem::drop(asked);
    ring();
}

/// Shows the window and waits until it's there, or for why it isn't
pub(super) fn open_now() -> Result<(), String> {
    let (tell, told) = sync_channel(1);
    send(Command::Open(Some(tell)));
    told.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| Err("it doesn't answer".into()))
}

pub(super) fn clipboard_set(text: &str) {
    if display().is_some() {
        // At once, for a `clipboard_get` right after
        clipboard::keep(Some(text.to_owned()));
        send(Command::Copy(text.to_owned()));
    }
}

pub(super) fn clipboard_get() -> Option<String> {
    clipboard::get(display()?)
}

fn answer_all(commands: &mut Vec<Command>, why: &str) {
    for c in commands.drain(..) {
        if let Command::Open(Some(tell)) = c {
            let _ = tell.send(Err(why.into()));
        }
    }
}

fn thread() {
    let why = match Surface::new() {
        Ok(mut s) => match s.run() {
            Ok(never) => match never {},
            Err(e) => format!("the connection to the X display ended: {e}"),
        },
        Err(e) => e,
    };
    crate::log(&format!("window: Evi's window is gone, or can't open: {why}"));
    SHOWN.store(false, Ordering::Release);
    clipboard::keep(None);
    // The next one who asks starts a new thread
    let mut asked = lock(&ASKED);
    asked.1 = false;
    answer_all(&mut asked.0, &why);
}

/// Sleeps until one of `fds` has something to read, or for this long
fn poll_on(fds: &[RawFd], most: Option<Duration>) {
    let mut fds: Vec<libc::pollfd> = fds.iter().map(|&fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
    // (rounded up: not awake a little early, again and again)
    let most = most.map_or(-1, |d| d.as_nanos().div_ceil(1_000_000).min(60_000) as i32);
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, most) };
}

// ---- Clicks -----------------------------------------------------------------------------------------

/// The last click, to tell a double one
#[derive(Default)]
struct Clicks {
    last: Option<(u8, f32, f32, Instant)>,
    count: u8,
}

impl Clicks {
    fn click(&mut self, button: u8, x: f32, y: f32, now: Instant) -> u8 {
        let again = self.last.is_some_and(|(b, lx, ly, t)| b == button && (x - lx).abs() <= NEAR && (y - ly).abs() <= NEAR && now.saturating_duration_since(t) <= AGAIN);
        self.count = if again && self.count < 3 { self.count + 1 } else { 1 };
        self.last = Some((button, x, y, now));
        self.count
    }
}

// ---- The window -------------------------------------------------------------------------------------

struct Surface {
    conn: RustConnection,
    atoms: Atoms,
    screen: Screen,
    bell: RawFd,
    /// (0 until it first opens; then kept, hidden when it's closed)
    window: Window,
    gc: Gcontext,
    page: Option<Box<dyn Page>>,
    picture: Picture,
    clipboard: Clipboard,
    keys: Keys,
    dragged: Dragged,
    /// Whether XInput 2 is there: pointers come from it then
    xinput: bool,
    scroll: Scroll,
    cursors: HashMap<Cursor, u32>,
    cursor: Cursor,

    scale: f32,
    /// In pixels
    width: u16,
    height: u16,
    /// As it's kept
    size: Size,
    save_at: Option<Instant>,

    mapped: bool,
    minimized: bool,
    covered: bool,
    maximized: bool,
    redraw: bool,
    next_frame: Instant,

    /// The pointer moved here, and the page wasn't told yet
    moved: Option<(f32, f32)>,
    clicks: Clicks,
    /// The buttons held, a bit each
    held: u32,
    /// What the page was told last: that the pointer is there, that it has the keyboard
    inside: bool,
    focused: bool,

    /// The window manager counts the frames it waits for as it resizes the window (_NET_WM_SYNC_REQUEST)
    counter: Option<sync::Counter>,
    sync_to: Option<Int64>,
    /// An event that came while waiting for an answer
    next: Option<X>,
    errors: u32,
}

/// An `f32` of XInput's
fn fixed(f: i32) -> f32 {
    f as f32 / 65536.0
}

impl Surface {
    fn new() -> Result<Surface, String> {
        if BELL.get().is_none() {
            let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let _ = BELL.set(unsafe { OwnedFd::from_raw_fd(fd) });
        }
        let display = display().ok_or("there's no X display (DISPLAY isn't set). On Wayland it needs XWayland")?;
        let (conn, screen) = RustConnection::connect(Some(display)).map_err(|e| format!("no connection to the X display {display}: {e}"))?;
        Surface::with(conn, screen, display).map_err(|e| format!("the X display {display} can't be used: {e}"))
    }

    fn with(conn: RustConnection, screen: usize, display: &str) -> Done<Surface> {
        for extension in [x11rb::protocol::shm::X11_EXTENSION_NAME, xinput::X11_EXTENSION_NAME, sync::X11_EXTENSION_NAME, xkb::X11_EXTENSION_NAME] {
            conn.prefetch_extension_information(extension)?;
        }
        let atoms = Atoms::new(&conn)?.reply()?;
        let number = screen;
        let screen = conn.setup().roots.get(screen).ok_or("no screen")?.clone();
        // Changes of the scale come from there
        conn.change_window_attributes(screen.root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE))?;
        let xinput = conn.extension_information(xinput::X11_EXTENSION_NAME)?.is_some() && conn.xinput_xi_query_version(2, 2)?.reply().is_ok_and(|v| (v.major_version, v.minor_version) >= (2, 1));
        if conn.extension_information(xkb::X11_EXTENSION_NAME)?.is_some() && conn.xkb_use_extension(1, 0)?.reply().is_ok_and(|r| r.supported) {
            // A key that's held comes again and again without being let go in between
            let flag = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
            let core = u16::from(xkb::ID::USE_CORE_KBD);
            let none = xkb::BoolCtrl::from(0u8);
            let _ = conn.xkb_per_client_flags(core, flag, flag, none, none, none)?.reply();
            // Another layout
            let events = xkb::EventType::NEW_KEYBOARD_NOTIFY | xkb::EventType::MAP_NOTIFY;
            let parts = xkb::MapPart::KEY_TYPES | xkb::MapPart::KEY_SYMS | xkb::MapPart::MODIFIER_MAP;
            conn.xkb_select_events(core, xkb::EventType::from(0u8), events, parts, parts, &xkb::SelectEventsAux::new())?;
        }
        let mut s = Surface {
            bell: BELL.get().ok_or("no bell")?.as_raw_fd(),
            picture: Picture::new(&conn),
            clipboard: Clipboard::new(&conn, screen.root)?,
            keys: Keys::new(display),
            scale: 1.0,
            conn,
            atoms,
            screen,
            window: NONE,
            gc: NONE,
            page: None,
            dragged: Dragged::default(),
            xinput,
            scroll: Scroll::default(),
            cursors: HashMap::new(),
            cursor: Cursor::Arrow,
            width: 1,
            height: 1,
            size: Size::read(),
            save_at: None,
            mapped: false,
            minimized: false,
            covered: false,
            maximized: false,
            redraw: false,
            next_frame: Instant::now(),
            moved: None,
            clicks: Clicks::default(),
            held: 0,
            inside: false,
            focused: false,
            counter: None,
            sync_to: None,
            next: None,
            errors: 0,
        };
        let resources = s.resources()?;
        s.scale = scale(&resources);
        s.load_cursors(number, &resources)?;
        Ok(s)
    }

    fn resources(&self) -> Done<Database> {
        Ok(x11rb::resource_manager::new_from_resource_manager(&self.conn)?.unwrap_or_default())
    }

    fn load_cursors(&mut self, screen: usize, resources: &Database) -> Done<()> {
        let handle = x11rb::cursor::Handle::new(&self.conn, screen, resources)?.reply()?;
        for (cursor, names) in CURSORS {
            let found = names.iter().find_map(|n| handle.load_cursor(&self.conn, n).ok().filter(|&c| c != NONE));
            if let Some(c) = found {
                self.cursors.insert(cursor, c);
            }
        }
        Ok(())
    }

    // ---- What it does, again and again

    /// Goes on until the X server is gone
    fn run(&mut self) -> Done<std::convert::Infallible> {
        loop {
            let commands = std::mem::take(&mut lock(&ASKED).0);
            for c in commands {
                let done = self.command(c);
                self.unless_gone(done)?;
            }
            while let Some(e) = self.next.take().map_or_else(|| self.conn.poll_for_event(), |e| Ok(Some(e)))? {
                let done = self.event(e);
                self.unless_gone(done)?;
            }
            self.tell_moved();
            // (while it's hidden the mark stays, and nobody rings again for it)
            if self.visible() && DIRTY.swap(false, Ordering::AcqRel) {
                self.redraw = true;
            }
            if self.wants_frame() && !self.picture.busy() && Instant::now() >= self.next_frame {
                let done = self.draw();
                self.unless_gone(done)?;
            }
            if self.save_at.is_some_and(|t| Instant::now() >= t) {
                self.save();
            }
            let done = self.set_cursor();
            self.unless_gone(done)?;
            self.conn.flush()?;
            // One may have come while an answer was waited for, and then there's nothing left to wake for
            self.next = self.conn.poll_for_event()?;
            if self.next.is_none() {
                self.sleep();
            }
        }
    }

    /// Goes on after something the server refused; without a server there's nothing to go on with
    fn unless_gone(&mut self, done: Done<()>) -> Done<()> {
        if let Err(e) = done {
            self.conn.sync()?;
            self.note(&e.to_string());
        }
        Ok(())
    }

    fn note(&mut self, error: &str) {
        self.errors += 1;
        if self.errors <= 10 {
            crate::log(&format!("window: the X server refused something: {error}"));
        }
    }

    fn sleep(&self) {
        let now = Instant::now();
        let frame = self.wants_frame().then(|| {
            // (the server says when it has read the last picture; the second is for one that doesn't)
            if self.picture.busy() { now + Duration::from_secs(1) } else { self.next_frame }
        });
        let until = [frame, self.save_at].into_iter().flatten().min();
        poll_on(&[self.conn.stream().as_raw_fd(), self.bell], until.map(|t| t.saturating_duration_since(now)));
        let mut rung = 0u64;
        unsafe { libc::read(self.bell, (&raw mut rung).cast(), 8) };
    }

    fn visible(&self) -> bool {
        self.mapped && !self.minimized && !self.covered
    }

    fn wants_frame(&self) -> bool {
        self.redraw && self.visible()
    }

    fn command(&mut self, c: Command) -> Done<()> {
        match c {
            Command::Open(tell) => {
                let opened = self.open().map_err(|e| e.to_string());
                if let Err(e) = &opened {
                    crate::log(&format!("window: Evi's window can't open: {e}"));
                }
                self.conn.flush()?;
                if let Some(tell) = tell {
                    let _ = tell.send(opened);
                }
                Ok(())
            }
            Command::Close => self.close(),
            Command::Copy(text) => self.clipboard.copy(&self.conn, &self.atoms, text),
        }
    }

    // ---- Opening and closing

    fn open(&mut self) -> Done<()> {
        if self.page.is_none() {
            let make = MAKE.get().ok_or("this Evi has no pages for it")?;
            self.page = Some(make()?);
        }
        if self.window == NONE {
            self.create()?;
        }
        if !SHOWN.load(Ordering::Acquire) {
            // (window managers take this off a window that's hidden)
            let state: &[Atom] = if self.size.maximized { &[self.atoms._NET_WM_STATE_MAXIMIZED_VERT, self.atoms._NET_WM_STATE_MAXIMIZED_HORZ] } else { &[] };
            self.conn.change_property32(PropMode::REPLACE, self.window, self.atoms._NET_WM_STATE, AtomEnum::ATOM, state)?;
        }
        // Brings one back that's minimized, too
        self.conn.map_window(self.window)?;
        // In front of the others, with the keyboard (2: the user asked for it, though not in this window)
        let front = ClientMessageEvent::new(32, self.window, self.atoms._NET_ACTIVE_WINDOW, [2, CURRENT_TIME, 0, 0, 0]);
        self.conn.send_event(false, self.screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, front)?;
        SHOWN.store(true, Ordering::Release);
        self.redraw = true;
        Ok(())
    }

    fn close(&mut self) -> Done<()> {
        if self.window == NONE || !SHOWN.load(Ordering::Acquire) {
            return Ok(());
        }
        self.save();
        self.conn.unmap_window(self.window)?;
        // So that the window manager lets go of one it had minimized (ICCCM 4.1.4)
        let gone = UnmapNotifyEvent { response_type: UNMAP_NOTIFY_EVENT, sequence: 0, event: self.screen.root, window: self.window, from_configure: false };
        self.conn.send_event(false, self.screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, gone)?;
        self.moved = None;
        self.held = 0;
        self.out();
        self.focus(false);
        self.picture.forget(&self.conn);
        SHOWN.store(false, Ordering::Release);
        Ok(())
    }

    fn create(&mut self) -> Done<()> {
        let (conn, a, root) = (&self.conn, &self.atoms, self.screen.root);
        let visual = bgr_visual(&self.screen).ok_or("its colours aren't 8 bits each")?;
        let (w, h) = self.size.pixels(self.scale, (self.screen.width_in_pixels, self.screen.height_in_pixels));
        let mut events = EventMask::KEY_PRESS | EventMask::KEY_RELEASE | EventMask::STRUCTURE_NOTIFY | EventMask::EXPOSURE | EventMask::FOCUS_CHANGE | EventMask::PROPERTY_CHANGE | EventMask::VISIBILITY_CHANGE;
        if !self.xinput {
            events = events | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::LEAVE_WINDOW;
        }
        let mut look = CreateWindowAux::new().background_pixel(EMPTY).border_pixel(0).bit_gravity(Gravity::NORTH_WEST).event_mask(events);
        if visual != self.screen.root_visual {
            let colormap = conn.generate_id()?;
            conn.create_colormap(ColormapAlloc::NONE, colormap, root, visual)?;
            look = look.colormap(colormap);
        }
        let window = conn.generate_id()?;
        // In the middle, where no window manager puts it elsewhere
        let (x, y) = ((self.screen.width_in_pixels.saturating_sub(w) / 2) as i16, (self.screen.height_in_pixels.saturating_sub(h) / 2) as i16);
        conn.create_window(24, window, root, x, y, w, h, 0, WindowClass::INPUT_OUTPUT, visual, &look)?.check()?;
        if self.xinput {
            let mask = XIEventMask::MOTION | XIEventMask::BUTTON_PRESS | XIEventMask::BUTTON_RELEASE | XIEventMask::ENTER | XIEventMask::LEAVE | XIEventMask::DEVICE_CHANGED;
            conn.xinput_xi_select_events(window, &[xinput::EventMask { deviceid: xinput::Device::ALL_MASTER.into(), mask: vec![mask] }])?;
        }
        let gc = conn.generate_id()?;
        conn.create_gc(gc, window, &CreateGCAux::new().graphics_exposures(0))?;

        let text = |property: Atom, kind: Atom, text: &[u8]| conn.change_property8(PropMode::REPLACE, window, property, kind, text);
        text(AtomEnum::WM_NAME.into(), AtomEnum::STRING.into(), b"Evi")?;
        text(a._NET_WM_NAME, a.UTF8_STRING, b"Evi")?;
        text(AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into(), b"evi\0Evi\0")?;
        text(a._GTK_THEME_VARIANT, a.UTF8_STRING, b"dark")?;
        if let Ok(host) = std::fs::read("/proc/sys/kernel/hostname") {
            text(AtomEnum::WM_CLIENT_MACHINE.into(), AtomEnum::STRING.into(), host.trim_ascii_end())?;
            conn.change_property32(PropMode::REPLACE, window, a._NET_WM_PID, AtomEnum::CARDINAL, &[std::process::id()])?;
        }
        conn.change_property32(PropMode::REPLACE, window, a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[a._NET_WM_WINDOW_TYPE_NORMAL])?;
        conn.change_property32(PropMode::REPLACE, window, a.XdndAware, AtomEnum::ATOM, &[5])?;
        let icon = icon(ICON);
        if !icon.is_empty() && icon.len() * 4 + 64 < conn.maximum_request_bytes() {
            conn.change_property32(PropMode::REPLACE, window, a._NET_WM_ICON, AtomEnum::CARDINAL, &icon)?;
        }
        WmHints { input: Some(true), ..WmHints::new() }.set(conn, window)?;
        let mut protocols = vec![a.WM_DELETE_WINDOW, a._NET_WM_PING];
        if conn.extension_information(sync::X11_EXTENSION_NAME)?.is_some() && conn.sync_initialize(3, 1)?.reply().is_ok() {
            let counter = conn.generate_id()?;
            conn.sync_create_counter(counter, Int64 { hi: 0, lo: 0 })?;
            conn.change_property32(PropMode::REPLACE, window, a._NET_WM_SYNC_REQUEST_COUNTER, AtomEnum::CARDINAL, &[counter])?;
            protocols.push(a._NET_WM_SYNC_REQUEST);
            self.counter = Some(counter);
        }
        conn.change_property32(PropMode::REPLACE, window, a.WM_PROTOCOLS, AtomEnum::ATOM, &protocols)?;
        (self.window, self.gc, self.width, self.height) = (window, gc, w, h);
        self.set_limits()?;
        if let Some(&c) = self.cursors.get(&self.cursor) {
            self.conn.change_window_attributes(window, &ChangeWindowAttributesAux::new().cursor(c))?;
        }
        Ok(())
    }

    fn set_limits(&self) -> Done<()> {
        let least = Size { width: 0.0, height: 0.0, maximized: false }.pixels(self.scale, (self.screen.width_in_pixels, self.screen.height_in_pixels));
        let size = Some((WmSizeHintsSpecification::ProgramSpecified, self.width.into(), self.height.into()));
        WmSizeHints { size, min_size: Some((least.0.into(), least.1.into())), ..WmSizeHints::new() }.set_normal_hints(&self.conn, self.window)?;
        Ok(())
    }

    fn save(&mut self) {
        self.save_at = None;
        let mut now = Size { maximized: self.maximized, ..self.size };
        if !self.maximized {
            (now.width, now.height) = (f32::from(self.width) / self.scale, f32::from(self.height) / self.scale);
        }
        if now != self.size {
            self.size = now;
            now.write();
        }
    }

    // ---- Drawing

    fn draw(&mut self) -> Done<()> {
        let Some(page) = &mut self.page else { return Ok(()) };
        self.redraw = false;
        let now = Instant::now();
        // From when it was due, so that frames come evenly; not from long ago
        self.next_frame = (self.next_frame + FRAME).max(now + FRAME / 2);
        let (w, h) = (f32::from(self.width) / self.scale, f32::from(self.height) / self.scale);
        let (conn, picture, window, gc) = (&self.conn, &mut self.picture, self.window, self.gc);
        let mut shown = Ok(());
        let moving = page.draw(w, h, self.scale, &mut |pixels, w, h| shown = picture.show(conn, window, gc, pixels, w, h));
        self.redraw |= moving;
        if let (Some(to), Some(counter)) = (self.sync_to.take(), self.counter) {
            self.conn.sync_set_counter(counter, to)?;
        }
        if self.picture.lost {
            // (nothing changed for the page, so it showed nothing)
            self.picture.again(&self.conn, self.window, self.gc)?;
        }
        shown
    }

    fn set_cursor(&mut self) -> Done<()> {
        let wanted = self.page.as_ref().map_or(Cursor::Arrow, |p| p.cursor());
        if wanted != self.cursor && self.window != NONE {
            self.cursor = wanted;
            let c = self.cursors.get(&wanted).or_else(|| self.cursors.get(&Cursor::Arrow)).copied().unwrap_or(NONE);
            self.conn.change_window_attributes(self.window, &ChangeWindowAttributesAux::new().cursor(c))?;
        }
        Ok(())
    }

    // ---- What happens to it

    fn tell(&mut self, e: Event) {
        self.tell_moved();
        if let Some(p) = &mut self.page {
            p.event(e);
            self.redraw = true;
        }
    }

    /// Many moves come between two frames: the page gets the last before anything else
    fn tell_moved(&mut self) {
        if let (Some((x, y)), Some(p)) = (self.moved.take(), &mut self.page) {
            self.inside = true;
            p.event(Event::Move { x, y });
            self.redraw = true;
        }
    }

    fn event(&mut self, e: X) -> Done<()> {
        match e {
            X::Error(e) => self.note(&format!("{:?} for {}", e.error_kind, e.request_name.unwrap_or("?"))),
            X::ShmCompletion(_) => self.picture.read(),
            X::MapNotify(e) if e.window == self.window => {
                self.mapped = true;
                self.redraw = true;
                // Nobody gives it the keyboard without a window manager
                if self.conn.get_property(false, self.screen.root, self.atoms._NET_SUPPORTING_WM_CHECK, AtomEnum::ANY, 0, 1)?.reply()?.value_len == 0 {
                    self.conn.set_input_focus(InputFocus::PARENT, self.window, CURRENT_TIME)?;
                }
            }
            X::UnmapNotify(e) if e.window == self.window => self.mapped = false,
            X::VisibilityNotify(e) => self.covered = e.state == Visibility::FULLY_OBSCURED,
            X::Expose(e) if e.count == 0 => {
                if self.redraw {
                    self.picture.lost = true;
                } else {
                    self.picture.again(&self.conn, self.window, self.gc)?;
                }
            }
            X::ConfigureNotify(e) if e.window == self.window && (e.width, e.height) != (self.width, self.height) => {
                (self.width, self.height) = (e.width.max(1), e.height.max(1));
                self.redraw = true;
                self.save_at = Some(Instant::now() + SETTLED);
            }
            X::PropertyNotify(e) if e.window == self.window && e.atom == self.atoms._NET_WM_STATE => self.read_state()?,
            X::PropertyNotify(e) if e.window == self.screen.root => {
                if e.atom == u32::from(AtomEnum::RESOURCE_MANAGER) {
                    self.scale_changed()?;
                }
            }
            X::PropertyNotify(e) => self.clipboard.taken(&self.conn, &e)?,
            X::ClientMessage(e) if e.window == self.window && e.format == 32 => self.message(e)?,
            X::FocusIn(e) if e.mode != NotifyMode::GRAB && e.mode != NotifyMode::UNGRAB && e.detail != NotifyDetail::POINTER => self.focus(true),
            X::FocusOut(e) if e.mode != NotifyMode::GRAB && e.mode != NotifyMode::UNGRAB && e.detail != NotifyDetail::POINTER => {
                self.keys.reset();
                self.focus(false);
            }

            X::KeyPress(e) => self.key(e.detail, e.state.into(), true),
            X::KeyRelease(e) => self.key(e.detail, e.state.into(), false),
            X::MappingNotify(_) | X::XkbMapNotify(_) | X::XkbNewKeyboardNotify(_) => self.keys.stale = true,

            X::XinputMotion(e) => {
                let (x, y) = self.css(fixed(e.event_x), fixed(e.event_y));
                self.moved = Some((x, y));
                if let Some((dx, dy)) = self.scroll.by(e.sourceid, &e.valuator_mask, &e.axisvalues) {
                    self.tell(Event::Wheel { x, y, dx, dy });
                }
            }
            X::XinputButtonPress(e) => {
                // (what's made of smooth scrolling for programs that don't know of it)
                let twice = u32::from(e.flags) & u32::from(PointerEventFlags::POINTER_EMULATED) != 0 && self.scroll.has(e.sourceid);
                if !twice {
                    self.button(e.detail, fixed(e.event_x), fixed(e.event_y), true);
                }
            }
            X::XinputButtonRelease(e) => self.button(e.detail, fixed(e.event_x), fixed(e.event_y), false),
            X::XinputEnter(_) | X::XinputDeviceChanged(_) => self.scroll.read(&self.conn),
            X::XinputLeave(_) => self.left(),
            X::MotionNotify(e) => self.moved = Some(self.css(e.event_x.into(), e.event_y.into())),
            X::ButtonPress(e) => self.button(e.detail.into(), e.event_x.into(), e.event_y.into(), true),
            X::ButtonRelease(e) => self.button(e.detail.into(), e.event_x.into(), e.event_y.into(), false),
            X::LeaveNotify(_) => self.left(),

            X::SelectionRequest(e) => self.clipboard.asked(&self.conn, &self.atoms, &e)?,
            X::SelectionClear(e) if e.owner == self.clipboard.window => clipboard::keep(None),
            X::SelectionNotify(e) if e.requestor == self.window && e.selection == self.atoms.XdndSelection => {
                let files = self.dragged.names(&self.conn, &self.atoms, self.window, e.property)?;
                if !files.is_empty() {
                    self.tell(Event::Files(files));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn message(&mut self, e: ClientMessageEvent) -> Done<()> {
        let (a, data) = (self.atoms, e.data.as_data32());
        if e.type_ == a.WM_PROTOCOLS {
            if data[0] == a.WM_DELETE_WINDOW {
                self.close()?;
            } else if data[0] == a._NET_WM_PING {
                let alive = ClientMessageEvent { window: self.screen.root, ..e };
                self.conn.send_event(false, self.screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, alive)?;
            } else if data[0] == a._NET_WM_SYNC_REQUEST {
                self.sync_to = Some(Int64 { hi: data[3] as i32, lo: data[2] });
                // (the size it asks for may be the one it has: it waits for a frame all the same)
                self.redraw = true;
            }
        } else if e.type_ == a.XdndEnter {
            self.dragged.enter(&self.conn, &a, data)?;
        } else if e.type_ == a.XdndPosition {
            if let Some((x, y)) = self.dragged.position(&self.conn, &a, self.screen.root, self.window, data)? {
                self.moved = Some(self.css(x.into(), y.into()));
            }
        } else if e.type_ == a.XdndDrop {
            self.dragged.dropped(&self.conn, &a, self.window, data)?;
        } else if e.type_ == a.XdndLeave {
            self.dragged = Dragged::default();
            self.out();
        }
        Ok(())
    }

    fn read_state(&mut self) -> Done<()> {
        let a = self.atoms;
        let state: Vec<Atom> = self.conn.get_property(false, self.window, a._NET_WM_STATE, AtomEnum::ATOM, 0, 64)?.reply()?.value32().map(Iterator::collect).unwrap_or_default();
        self.minimized = state.contains(&a._NET_WM_STATE_HIDDEN);
        let maximized = state.contains(&a._NET_WM_STATE_MAXIMIZED_VERT) && state.contains(&a._NET_WM_STATE_MAXIMIZED_HORZ);
        // (one that's hidden isn't maximized any more, but opens so again)
        if maximized != self.maximized && SHOWN.load(Ordering::Acquire) {
            self.maximized = maximized;
            self.save_at = Some(Instant::now() + SETTLED);
        }
        Ok(())
    }

    fn scale_changed(&mut self) -> Done<()> {
        let new = scale(&self.resources()?);
        if new == self.scale {
            return Ok(());
        }
        let grows = new / self.scale;
        self.scale = new;
        if self.window != NONE {
            self.redraw = true;
            self.set_limits()?;
            if !self.maximized {
                let (w, h) = (f32::from(self.width) * grows, f32::from(self.height) * grows);
                let (w, h) = (w.min(self.screen.width_in_pixels.into()).max(1.0), h.min(self.screen.height_in_pixels.into()).max(1.0));
                self.conn.configure_window(self.window, &ConfigureWindowAux::new().width(w as u32).height(h as u32))?;
            }
        }
        Ok(())
    }

    // ---- Keys and the pointer

    fn key(&mut self, code: u8, state: u16, down: bool) {
        let pressed = self.keys.press(&self.conn, code, state, down);
        let Held { ctrl, shift, alt, .. } = Held::of(state);
        if let Some(key) = pressed.key {
            self.tell(Event::Key { key, ctrl, shift, alt, down });
        }
        if let Some(text) = pressed.text {
            self.tell(Event::Text(text));
        }
    }

    fn css(&self, x: f32, y: f32) -> (f32, f32) {
        (x / self.scale, y / self.scale)
    }

    /// X's buttons 4 to 7 are a wheel's notches up, down, left and right
    fn button(&mut self, button: u32, x: f32, y: f32, down: bool) {
        let (x, y) = self.css(x, y);
        let bit = 1u32.checked_shl(button).unwrap_or(0);
        match button {
            4..=7 => {
                if down {
                    let (dx, dy) = [(0.0, -NOTCH), (0.0, NOTCH), (-NOTCH, 0.0), (NOTCH, 0.0)][button as usize - 4];
                    self.tell(Event::Wheel { x, y, dx, dy });
                }
            }
            1..=3 | 8 | 9 if down => {
                self.held |= bit;
                let clicks = self.clicks.click(button as u8, x, y, Instant::now());
                self.tell(Event::Down { x, y, button: button as u8, clicks });
            }
            1..=3 | 8 | 9 if self.held & bit != 0 => {
                self.held &= !bit;
                self.tell(Event::Up { x, y, button: button as u8 });
                let (w, h) = self.css(self.width.into(), self.height.into());
                if self.held == 0 && !(0.0..w).contains(&x) | !(0.0..h).contains(&y) {
                    self.out();
                }
            }
            _ => {}
        }
    }

    /// The pointer left. While a button is held the window still gets its moves, so it counts as left once
    /// it's let go
    fn left(&mut self) {
        if self.held == 0 {
            self.out();
        }
    }

    fn out(&mut self) {
        self.tell_moved();
        if std::mem::take(&mut self.inside) {
            self.tell(Event::Leave);
        }
    }

    fn focus(&mut self, has: bool) {
        if self.focused != has {
            self.focused = has;
            self.tell(Event::Focus(has));
        }
    }
}

/// How large things are: what the desktop says in Xft.dpi, 96 being 1
fn scale(resources: &Database) -> f32 {
    let dpi = resources.get_string("Xft.dpi", "").and_then(|d| d.trim().parse::<f32>().ok()).filter(|d| d.is_finite() && *d > 0.0).unwrap_or(96.0);
    (dpi / 96.0).clamp(0.5, 4.0)
}

/// How each looks in the user's theme: names of today, then those old themes have
const CURSORS: [(Cursor, &[&str]); 10] = [
    (Cursor::Arrow, &["default", "left_ptr"]),
    (Cursor::Hand, &["pointer", "hand2", "hand1"]),
    (Cursor::Text, &["text", "xterm"]),
    (Cursor::Wait, &["wait", "watch"]),
    (Cursor::Crosshair, &["crosshair"]),
    (Cursor::NotAllowed, &["not-allowed", "crossed_circle"]),
    (Cursor::Grab, &["grab", "openhand", "fleur"]),
    (Cursor::Grabbing, &["grabbing", "closedhand", "fleur"]),
    (Cursor::ResizeH, &["ew-resize", "sb_h_double_arrow"]),
    (Cursor::ResizeV, &["ns-resize", "sb_v_double_arrow"]),
];

/// Colours as pages draw them, 8 bits each: the screen's own visual nearly always
fn bgr_visual(screen: &Screen) -> Option<Visualid> {
    let mut fit = screen.allowed_depths.iter().filter(|d| d.depth == 24).flat_map(|d| &d.visuals).filter(|v| (v.red_mask, v.green_mask, v.blue_mask) == (0xff0000, 0xff00, 0xff)).map(|v| v.visual_id);
    let first = fit.clone().next()?;
    Some(fit.find(|&v| v == screen.root_visual).unwrap_or(first))
}

/// An .ico of PNGs as _NET_WM_ICON has icons: each its width and height, then its pixels
fn icon(ico: &[u8]) -> Vec<u32> {
    let number = |at: usize| ico.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let count = ico.get(4..6).map_or(0, |b| usize::from(b[0]));
    let mut out = Vec::new();
    for entry in (0..count).map(|i| 6 + i * 16) {
        let (Some(len), Some(at)) = (number(entry + 8), number(entry + 12)) else { break };
        let Some(picture) = at.checked_add(len).and_then(|end| ico.get(at..end)).and_then(|png| resvg::tiny_skia::Pixmap::decode_png(png).ok()) else { continue };
        out.extend([picture.width(), picture.height()]);
        out.extend(picture.pixels().iter().map(|p| {
            let c = p.demultiply();
            u32::from_be_bytes([c.alpha(), c.red(), c.green(), c.blue()])
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_clicks() {
        let (mut c, t) = (Clicks::default(), Instant::now());
        let ms = |n| t + Duration::from_millis(n);
        let got = [c.click(1, 10.0, 10.0, t), c.click(1, 12.0, 9.0, ms(200)), c.click(1, 12.0, 9.0, ms(500)), c.click(1, 12.0, 9.0, ms(600)), c.click(3, 12.0, 9.0, ms(700)), c.click(3, 40.0, 9.0, ms(800)), c.click(3, 40.0, 9.0, ms(1300))];
        assert_eq!(got, [1, 2, 3, 1, 1, 1, 1]);
    }

    #[test]
    fn reads_the_scale() {
        let of = |s: &str| scale(&Database::new_from_data(s.as_bytes()));
        assert_eq!((of("Xft.dpi:\t144\n"), of("Xft.dpi: x\n"), of(""), of("Xft.dpi: 0\n"), of("Xft.dpi: 1e9\n")), (1.5, 1.0, 1.0, 1.0, 4.0));
    }

    #[test]
    fn the_icon_is_whole() {
        let icon = icon(ICON);
        let (mut at, mut sizes) = (0, Vec::new());
        while at < icon.len() {
            sizes.push(icon[at]);
            at += 2 + (icon[at] * icon[at + 1]) as usize;
        }
        assert_eq!((at, sizes), (icon.len(), vec![32, 16, 24, 48, 64, 256]));
        assert!(super::icon(b"\0\0\x01\0\x05\0abc").is_empty());
    }
}
