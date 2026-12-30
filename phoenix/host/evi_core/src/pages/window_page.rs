//! Evi's pages in Evi's own window (surface): what render.rs does in Phoenix's window, with a list of
//! the pages beside them, which on Windows are rows in Phoenix's settings. The rest of Evi knows this
//! file as `render` where there's no layer in Phoenix's window.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::log;
use crate::paint::{self, Painter, Rect};
use crate::scan::Image;
use crate::surface::{self, Cursor, Event, Key, Page};
use crate::ui::{ts, Dialog, Input, Ui};

/// (page, its name, its icon), as in Phoenix's settings on Windows. Developers is only for evi.rest's
/// admins
const ROWS: [(&str, &str, &str); 5] = [
    ("plugins", "Plugins", "row-plugins"),
    ("themes", "Themes", "row-themes"),
    ("general", "General", "row-general"),
    ("advanced", "Advanced", "row-advanced"),
    ("developers", "Developers", "row-developers"),
];
/// The list's width, and in a narrow window, where only its icons are left
const LIST: f32 = 232.0;
const LIST_NARROW: f32 = 64.0;
/// Under this the window is narrow
const NARROW: f32 = 760.0;

/// Evi's window as `pages::MAIN` and `sys::foreground` have it. Not a window number: nothing may ask the
/// screen about it
const OWN: isize = -1;
/// `OWN` while Evi's window has the keyboard
static FRONT: AtomicIsize = AtomicIsize::new(0);

pub(crate) fn foreground() -> isize {
    FRONT.load(Ordering::Acquire)
}

/// Ctrl, Alt and Shift as the window last heard of them
static HELD: Mutex<(bool, bool, bool)> = Mutex::new((false, false, false));

pub(crate) fn held() -> (bool, bool, bool) {
    HELD.try_lock().map_or((false, false, false), |h| *h)
}

/// Phoenix's program, which the pages read colours and fonts from
static IMAGE: OnceLock<Image> = OnceLock::new();

pub(crate) fn image() -> Option<&'static Image> {
    IMAGE.get()
}

/// How big the last picture was, in bytes
static PICTURE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn picture_bytes() -> u64 {
    PICTURE.load(Ordering::Relaxed)
}

static PENDING_DIALOG: Mutex<Option<String>> = Mutex::new(None);
static CLOSE_DIALOG: AtomicBool = AtomicBool::new(false);

/// The page is drawn again (any thread, never waits)
pub fn wake() {
    surface::wake();
}

/// A plugin asks something, or its settings are wanted from the chat
pub(crate) fn open_plugin_dialog(id: String) {
    CLOSE_DIALOG.store(false, Ordering::Release);
    if let Ok(mut pending) = PENDING_DIALOG.lock() {
        *pending = Some(id);
    }
    show();
}

pub(crate) fn consent_wanted() {
    show();
}

pub(crate) fn close_chat_dialog() {
    CLOSE_DIALOG.store(true, Ordering::Release);
    wake();
}

/// A plugin opened a dialog of its own: there's only Evi's window to show it in
pub(crate) fn dialog_opened() {
    show();
}

fn show() {
    if !cfg!(test) {
        surface::open(None);
        wake();
    }
}

/// Gets the window ready to be asked for, and does what plugins and the account shown need now and then
/// (pages/settings.rs does it on Windows)
pub fn start() {
    surface::start(make);
    surface::control::listen();
    let _ = std::thread::Builder::new().name("evi pages".into()).spawn(|| {
        let _ = super::WORKER.set(std::thread::current());
        #[cfg(target_os = "macos")]
        let mut tended = None;
        loop {
            // One round that panics (lib.rs says so in the log) mustn't end every round after it
            let round = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if super::ACCOUNT_CHANGED.swap(false, Ordering::AcqRel) {
                    crate::discord::refresh_panel();
                }
                crate::plugins::services::gestures::dispatch(None);
                crate::plugins::services::appearance::flush_phoenix();
                if crate::plugins::marks_due() {
                    crate::plugins::hand_over_marks(false);
                }
                // Nobody sees a pop-up in a closed window
                // (the Mac has no notices of Evi's yet: they wait for the window)
                #[cfg(target_os = "linux")]
                if !surface::shown() {
                    for (title, body) in crate::notices::unseen() {
                        crate::sys::notify(&title, &body);
                    }
                }
                #[cfg(target_os = "macos")]
                if tended.is_none_or(|t: Instant| t.elapsed() > Duration::from_secs(2)) {
                    tended = Some(Instant::now());
                    surface::cocoa::tend();
                }
            }));
            std::thread::park_timeout(if round.is_ok() { Duration::from_millis(150) } else { Duration::from_secs(5) });
        }
    });
}

// ---- Frames nobody asked for ------------------------------------------------------------------------

/// When the next frame is due without anything happening: the caret's blink, a moving picture, a pop-up
/// running out
struct Clock {
    due: Mutex<Option<Instant>>,
    changed: Condvar,
}

static CLOCK: Clock = Clock { due: Mutex::new(None), changed: Condvar::new() };

impl Clock {
    fn set(&'static self, wait: Option<Duration>) {
        static STARTED: AtomicBool = AtomicBool::new(false);
        // (an hour stands for never: a sticky pop-up's clock)
        let due = wait.filter(|w| *w < Duration::from_secs(3600)).map(|w| Instant::now() + w);
        *self.due.lock().unwrap_or_else(|e| e.into_inner()) = due;
        if due.is_none() {
            return;
        }
        if !STARTED.swap(true, Ordering::AcqRel) {
            let _ = std::thread::Builder::new().name("evi clock".into()).spawn(|| self.run());
        }
        self.changed.notify_one();
    }

    fn run(&self) {
        let mut due = self.due.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            due = match *due {
                None => self.changed.wait(due).unwrap_or_else(|e| e.into_inner()),
                Some(at) => {
                    let left = at.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        *due = None;
                        drop(due);
                        wake();
                        self.due.lock().unwrap_or_else(|e| e.into_inner())
                    } else {
                        self.changed.wait_timeout(due, left).unwrap_or_else(|e| e.into_inner()).0
                    }
                }
            };
        }
    }
}

// ---- What the window hears, as the pages read it ------------------------------------------------------

/// What Windows' window procedure would have given for a key held down: characters as WM_CHAR has them,
/// and the key's number there, which is what the pages know
fn key_input(key: Key, ctrl: bool, alt: bool) -> (Option<char>, Option<u32>) {
    match key {
        Key::Enter => (Some('\r'), Some(13)),
        Key::Escape => (Some('\u{1b}'), Some(27)),
        Key::Backspace => (Some(if ctrl { '\u{7f}' } else { '\u{8}' }), Some(8)),
        Key::Delete => (None, Some(46)),
        Key::Tab => (Some('\t'), Some(9)),
        Key::Left => (None, Some(37)),
        Key::Up => (None, Some(38)),
        Key::Right => (None, Some(39)),
        Key::Down => (None, Some(40)),
        Key::Home => (None, Some(36)),
        Key::End => (None, Some(35)),
        Key::PageUp => (None, Some(33)),
        Key::PageDown => (None, Some(34)),
        // Ctrl+A is character 1, and so on
        Key::Letter(c) if c.is_ascii_alphabetic() => {
            let c = c.to_ascii_uppercase();
            ((ctrl && !alt).then_some((c as u8 - b'A' + 1) as char), Some(c as u32))
        }
        Key::Letter(c) => (None, Some(c as u32).filter(|c| (48..=57).contains(c) || *c == 32)),
        Key::F(n) => (None, (1..=24).contains(&n).then(|| 111 + n as u32)),
    }
}

/// A tab as `surface::open` is asked for one: "store", "themes", "themes/editor", in any case
fn find_tab(asked: &str) -> Option<(&'static str, Option<usize>)> {
    let asked = asked.trim().to_lowercase();
    let (page, tab) = asked.split_once('/').map_or((asked.as_str(), None), |(p, t)| (p, Some(t)));
    let within = |page: &str, tab: &str| crate::ui::tabs_of(page).iter().position(|t| t.0 == tab || t.1.to_lowercase() == tab);
    if let Some(&(page, ..)) = ROWS.iter().find(|r| r.0 == page) {
        return Some((page, tab.and_then(|t| within(page, t))));
    }
    // A tab's own name: the first page that has it
    ROWS.iter().find_map(|r| Some((r.0, Some(within(r.0, page)?))))
}

// ---- The page -----------------------------------------------------------------------------------------

/// Made, drawn and told things only on the window's thread
struct Window {
    img: &'static Image,
    ui: Ui,
    page: &'static str,
    /// In window CSS px; what happened since the last frame
    input: Input,
    front: bool,
    cursor: Cursor,
    last: Instant,
    /// A plugin's settings or question, opened from the chat: it closes with what asked for it
    asked: bool,
    /// Where the pop-ups were
    on_notice: Vec<Rect>,
    /// Whether it follows the theme Phoenix has
    themed: bool,
}

// Ui keeps pictures and layouts that only one thread may use. The window's thread makes this, keeps it
// and is the only one to call it (surface/mod.rs), so it never goes to another
unsafe impl Send for Window {}

/// For `surface::start`
pub(crate) fn make() -> Result<Box<dyn Page>, String> {
    let img = unsafe { Image::current() }?;
    let theme = paint::appearance().0;
    let mut w = Window::new(img, &theme)?;
    log(&format!("pages: Evi's window draws them, theme {theme}"));
    crate::plugins::services::appearance::changed();
    crate::notices::start();
    *super::MAIN.lock().unwrap_or_else(|e| e.into_inner()) = Some(OWN);
    // Told now so the tab's list has it once it's known (evi.rest is asked off this thread)
    let _ = crate::tabs::developer::is_admin();
    w.ui.warm_advanced();
    Ok(Box::new(w))
}

impl Window {
    fn new(img: Image, theme: &str) -> Result<Window, String> {
        let img = IMAGE.get_or_init(|| img);
        let painter = Painter::new(img)?;
        let tokens = paint::tokens(img, theme);
        crate::plugins::people::set_theme(&tokens);
        let ui = Ui::new(painter, tokens);
        Ok(Window { img, ui, page: ROWS[0].0, input: Input::new(), front: false, cursor: Cursor::Arrow, last: Instant::now(), asked: false, on_notice: Vec::new(), themed: true })
    }

    fn go(&mut self, page: &'static str, tab: Option<usize>) {
        self.page = page;
        if let Some(i) = tab {
            self.ui.tab.insert(page, i);
        }
        self.ui.focus = None;
        self.ui.menu = None;
    }

    /// The dialogs plugins open, as render.rs has them while a page is open
    fn dialogs(&mut self) {
        let open = crate::ui::dialogs::is_open();
        if CLOSE_DIALOG.swap(false, Ordering::AcqRel) && self.asked {
            self.ui.close_dialog();
        }
        if let Some(id) = PENDING_DIALOG.lock().ok().and_then(|mut p| p.take()) {
            if open {
                crate::ui::dialogs::close_from_ui();
            }
            self.ui.open_dialog(Dialog::Settings(id));
            self.asked = true;
        } else if open && self.ui.dialog != Some(Dialog::Plugin) {
            self.ui.open_dialog(Dialog::Plugin);
        } else if !open && self.ui.dialog == Some(Dialog::Plugin) {
            self.ui.dialog = None;
            self.ui.dialog_open = false;
        }
        if self.asked && !self.ui.modal() {
            self.asked = false;
            crate::plugins::services::review::cancel_confirms();
        }
    }

    /// The list of pages, left of them. Its look is Phoenix's settings'
    fn list(&mut self, r: Rect, input: &Input) -> bool {
        let ui = &mut self.ui;
        let narrow = r.w < LIST;
        ui.p.fill(r, 0.0, ui.c.sidebar);
        ui.p.fill(Rect::new(r.right() - 1.0, r.y, 1.0, r.h), 0.0, ui.c.border_group);
        // (a dialog has the mouse)
        let mouse = input.mouse.filter(|m| !ui.modal() && ui.menu_mouse.is_none() && r.contains(m.0, m.1));
        let (x, w) = (r.x + 12.0, r.w - 25.0);
        let mut y = r.y + 28.0;
        if !narrow {
            ui.p.text("Evi", x + 8.0, y, w, &ts(20.0, 600, ui.c.strong, 24.0), false);
            y += 24.0 + 16.0;
        }
        let mut hand = false;
        let mut picked = None;
        for (page, name, icon) in ROWS {
            if page == "developers" && !crate::tabs::developer::is_admin() {
                continue;
            }
            let row = Rect::new(x, y, w, 40.0);
            let over = mouse.is_some_and(|m| row.contains(m.0, m.1));
            let on = page == self.page;
            hand |= over && !on;
            if over && input.released && row.contains(input.press_at.0, input.press_at.1) && !on {
                picked = Some(page);
            }
            let lit = ui.ease(&format!("list:{page}"), (over && !on) as u8 as f32, 0.12);
            if on {
                ui.p.fill(row, 8.0, ui.c.selected);
            } else if lit > 0.0 {
                ui.p.fill(row, 8.0, ui.c.hover.alpha(lit));
            }
            let colour = if on { ui.c.interactive_active } else { ui.c.interactive_hover.mix(ui.c.interactive, lit) };
            let ix = if narrow { row.x + (row.w - 20.0) / 2.0 } else { row.x + 10.0 };
            ui.p.icon(icon, ix, y + 10.0, 20.0, colour);
            if !narrow {
                ui.p.text(name, x + 40.0, y + 10.0, w - 48.0, &ts(16.0, 500, colour, 20.0), false);
            }
            y += 42.0;
        }
        if !narrow {
            let s = ts(12.0, 400, ui.c.muted, 16.0);
            ui.p.text(&format!("Evi {}", env!("CARGO_PKG_VERSION")), x + 8.0, r.bottom() - 16.0 - 16.0, w, &s, false);
        }
        if let Some(page) = picked {
            self.go(page, None);
            // The page it left is still on this frame
            wake();
        }
        hand
    }

    /// One frame into the painter. How soon the next one is due (None: when something happens)
    fn frame(&mut self, w: f32, h: f32, dt: f32) -> Option<Duration> {
        if self.themed && paint::stale() {
            let theme = paint::appearance().0;
            let tokens = paint::tokens(self.img, &theme);
            crate::plugins::people::set_theme(&tokens);
            self.ui.set_tokens(&tokens);
            log(&format!("pages: Phoenix's colours read again, theme {theme}"));
        }
        crate::plugins::services::appearance::flush(&mut self.ui.p);
        crate::plugins::services::flush(&mut self.ui.data);
        self.ui.notices_sync();
        if let Some(asked) = surface::asked_tab() {
            match find_tab(&asked) {
                Some((page, tab)) => self.go(page, tab),
                None => log(&format!("pages: no tab {asked:?}")),
            }
        }
        self.dialogs();

        let input = std::mem::take(&mut self.input);
        self.input.mouse = input.mouse;
        self.input.down = input.down;
        self.input.press_at = input.press_at;

        let window = Rect::new(0.0, 0.0, w, h);
        let list = Rect::new(0.0, 0.0, if w < NARROW { LIST_NARROW } else { LIST }, h);
        let pane = Rect::new(list.w, 0.0, (w - list.w).max(1.0), h);
        self.ui.dt = dt;
        self.ui.animating = false;
        let mut hand = self.list(list, &input);
        let list_moves = self.ui.animating;

        // Pop-ups are over the page: what's under one isn't pointed at
        let on_notice = self.on_notice.iter().any(|r| input.mouse.is_some_and(|m| r.contains(m.0, m.1)));
        let mut page_input = input.clone();
        page_input.mouse = input.mouse.filter(|_| !on_notice).map(|(x, y)| (x - pane.x, y - pane.y));
        page_input.press_at = (input.press_at.0 - pane.x, input.press_at.1 - pane.y);
        self.ui.frame(self.page, pane, window, &page_input, dt);
        hand |= self.ui.hand();
        let beam = self.ui.beam && !on_notice;

        let mut notice_input = input;
        notice_input.mouse = notice_input.mouse.filter(|_| on_notice);
        self.on_notice = self.ui.notices(window, &notice_input, self.front);
        hand |= on_notice && self.ui.hand();
        self.cursor = if beam { Cursor::Text } else if hand { Cursor::Hand } else { Cursor::Arrow };
        self.ui.animating |= list_moves;
        if let Some((page, tab)) = self.ui.go.take() {
            self.go(page, tab);
            wake();
        }
        [self.ui.next_frame(), self.ui.image_wait(), self.ui.notices_wait()].into_iter().flatten().min()
    }
}

impl Page for Window {
    fn draw(&mut self, w: f32, h: f32, scale: f32, show: &mut dyn FnMut(&[u8], u32, u32)) -> bool {
        let now = Instant::now();
        // An animation starting after a quiet spell moves one frame's worth, not the whole quiet time
        let dt = if self.ui.animating { (now - self.last).as_secs_f32().min(0.05) } else { 1.0 / 60.0 };
        self.last = now;
        let (pw, ph) = ((w * scale).round().clamp(1.0, 16384.0) as u32, (h * scale).round().clamp(1.0, 16384.0) as u32);
        PICTURE.store(u64::from(pw) * u64::from(ph) * 4, Ordering::Relaxed);
        self.ui.painter().begin(pw, ph, scale);
        let next = self.frame(w, h, dt);
        self.ui.painter().end();
        self.ui.painter().pixels(show);
        let soon = next.is_some_and(|n| n < Duration::from_millis(16));
        CLOCK.set(next.filter(|_| !soon));
        soon
    }

    fn event(&mut self, e: Event) {
        let i = &mut self.input;
        match e {
            Event::Move { x, y } => i.mouse = Some((x, y)),
            Event::Down { x, y, button: 1, .. } => {
                (i.mouse, i.press_at) = (Some((x, y)), (x, y));
                (i.down, i.pressed) = (true, true);
            }
            Event::Up { x, y, button: 1 } => {
                i.mouse = Some((x, y));
                (i.down, i.released) = (false, true);
            }
            Event::Down { .. } | Event::Up { .. } | Event::Files(_) => {}
            // A notch is 100 here and 120 there, and down is the other way
            Event::Wheel { x, y, dy, .. } => {
                i.mouse = Some((x, y));
                i.wheel -= dy * 1.2;
            }
            Event::Key { key, ctrl, shift, alt, down } => {
                *HELD.lock().unwrap_or_else(|e| e.into_inner()) = (ctrl, alt, shift);
                if down {
                    // Only a text field or a dialog hears keys, as in Phoenix's window
                    if self.ui.typing() {
                        let (c, k) = key_input(key, ctrl, alt);
                        i.chars.extend(c);
                        i.keys.extend(k);
                    }
                }
            }
            Event::Text(t) => {
                if self.ui.typing() {
                    i.chars.extend(t.chars().filter(|c| !c.is_control()));
                }
            }
            Event::Leave => i.mouse = None,
            Event::Focus(on) => {
                self.front = on;
                FRONT.store(if on { OWN } else { 0 }, Ordering::Release);
                if !on {
                    *HELD.lock().unwrap_or_else(|e| e.into_inner()) = (false, false, false);
                }
            }
        }
    }

    fn cursor(&self) -> Cursor {
        self.cursor
    }
}

/// For the preview program (bin/preview.rs): the window's page without a window, with this Phoenix's
/// fonts and colours
pub struct Offscreen(Window);

impl Offscreen {
    pub fn new(img: Image, theme: &str) -> Result<Offscreen, String> {
        let mut w = Window::new(img, theme)?;
        w.themed = false;
        crate::plugins::services::appearance::changed();
        w.ui.warm_advanced();
        Ok(Offscreen(w))
    }

    /// Goes to a tab as `evi settings <tab>` does
    pub fn go(&mut self, tab: &str) -> bool {
        let Some((page, tab)) = find_tab(tab) else { return false };
        self.0.go(page, tab);
        true
    }

    pub fn page(&mut self) -> &mut dyn Page {
        &mut self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_what_windows_gives() {
        assert_eq!(key_input(Key::Letter('v'), true, false), (Some('\u{16}'), Some(86)));
        assert_eq!(key_input(Key::Letter('a'), true, false), (Some('\u{1}'), Some(65)));
        // What a key writes comes as text; AltGr is Ctrl and Alt
        assert_eq!(key_input(Key::Letter('v'), false, false), (None, Some(86)));
        assert_eq!(key_input(Key::Letter('q'), true, true), (None, Some(81)));
        assert_eq!(key_input(Key::Letter('é'), true, false), (None, None));
        assert_eq!(key_input(Key::Letter('5'), false, false), (None, Some(53)));
        assert_eq!(key_input(Key::Backspace, true, false), (Some('\u{7f}'), Some(8)));
        assert_eq!(key_input(Key::Up, false, false), (None, Some(38)));
        assert_eq!(key_input(Key::F(5), false, false), (None, Some(116)));
        assert_eq!(key_input(Key::F(99), false, false), (None, None));
    }

    #[test]
    fn tabs_are_found_by_name() {
        assert_eq!(find_tab("Themes"), Some(("themes", None)));
        assert_eq!(find_tab("themes/Editor"), Some(("themes", Some(2))));
        assert_eq!(find_tab("store"), Some(("plugins", Some(2))));
        assert_eq!(find_tab("Quick CSS"), Some(("themes", Some(4))));
        assert_eq!(find_tab("themes/none"), Some(("themes", None)));
        assert_eq!(find_tab("none"), None);
        for (page, ..) in ROWS {
            assert!(!crate::ui::tabs_of(page).is_empty(), "{page}");
        }
    }
}
