//! The window Evi's pages are shown in where they aren't drawn in Phoenix's own: Evi's own window, on a
//! thread of its own, with a connection of its own to the screen. Nothing here waits for Phoenix, and
//! nothing of it runs until the window is first asked for.
//!
//! The page (`Page`) lives on the window's thread: it's made there when the window first opens, and
//! told and drawn only there. The window keeps it when it's closed.

#[cfg(target_os = "macos")]
pub(crate) mod cocoa;
pub mod control;
#[cfg(any(target_os = "macos", test))]
mod mac_keys;
mod size;
#[cfg(target_os = "linux")]
mod x11;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// What happened in the window. Places and distances are CSS pixels (what the window's scale turns into
/// the screen's), from the page's top left corner.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Also while a button is held and the pointer is outside the window
    Move { x: f32, y: f32 },
    /// `button`: 1 left, 2 middle, 3 right, 8 back, 9 forward. `clicks`: 1, 2 for a double click, 3 for
    /// a triple one, then 1 again
    Down { x: f32, y: f32, button: u8, clicks: u8 },
    Up { x: f32, y: f32, button: u8 },
    /// As in browsers: `dy` over 0 scrolls down, `dx` over 0 to the right. A wheel's notch is 100
    Wheel { x: f32, y: f32, dx: f32, dy: f32 },
    /// Comes again and again while a key is held. What a key writes comes as `Text`, after its `Key`
    Key { key: Key, ctrl: bool, shift: bool, alt: bool, down: bool },
    /// Written with the keyboard, in the user's layout. Never with Ctrl or Alt, and never a line break or
    /// a tab (those are `Key`)
    Text(String),
    /// The pointer left the window
    Leave,
    /// Whether the window has the keyboard
    Focus(bool),
    /// Dropped on the window, where the last `Move` was
    Files(Vec<PathBuf>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Escape,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    /// What the key writes without Shift, in small letters; the space too. In layouts without Latin
    /// letters it's what the key writes in one that has them, so Ctrl+C is Ctrl+C everywhere
    Letter(char),
    F(u8),
}

/// The pointer's look
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Cursor {
    #[default]
    Arrow,
    Hand,
    Text,
    Wait,
    Crosshair,
    NotAllowed,
    Grab,
    Grabbing,
    ResizeH,
    ResizeV,
}

/// What the window shows
pub trait Page: Send {
    /// Draws the page, `w` x `h` CSS pixels at `scale`, and gives `show` the picture: blue, green, red,
    /// alpha (premultiplied; the window is opaque, so all of it should be), row by row without gaps, and
    /// its width and height in pixels. `show` may be left out when nothing changed. True while something
    /// moves: it's drawn again for the next frame.
    fn draw(&mut self, w: f32, h: f32, scale: f32, show: &mut dyn FnMut(&[u8], u32, u32)) -> bool;
    /// The page is drawn again after each
    fn event(&mut self, e: Event);
    /// Asked for after events and drawing
    fn cursor(&self) -> Cursor;
}

type Make = fn() -> Result<Box<dyn Page>, String>;
static MAKE: OnceLock<Make> = OnceLock::new();
/// Whether the window is open (minimized counts)
static SHOWN: AtomicBool = AtomicBool::new(false);
/// The tab the window was last asked for, until the page takes it
static TAB: Mutex<Option<String>> = Mutex::new(None);

/// A lock whose holder can't have left it half done
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Says how the page is made (on the window's thread, when it first opens). Opens nothing
pub fn start(make: Make) {
    let _ = MAKE.set(make);
    #[cfg(target_os = "linux")]
    x11::display();
}

/// Shows the window, in front if it's open already. `tab`: the page takes it with `asked_tab`. Never
/// waits; why it can't open is in the log
pub fn open(tab: Option<&str>) {
    ask_for(tab);
    #[cfg(target_os = "linux")]
    x11::send(x11::Command::Open(None));
    #[cfg(target_os = "macos")]
    cocoa::open();
}

/// `open` that waits until the window is there, or for why it isn't: not for Phoenix's threads
pub fn open_now(tab: Option<&str>) -> Result<(), String> {
    ask_for(tab);
    #[cfg(target_os = "linux")]
    return x11::open_now();
    #[cfg(target_os = "macos")]
    cocoa::open_now()
}

fn ask_for(tab: Option<&str>) {
    if let Some(tab) = tab {
        *lock(&TAB) = Some(tab.to_owned());
    }
}

/// The tab `open` was given last, once: for the page, as it draws
pub fn asked_tab() -> Option<String> {
    lock(&TAB).take()
}

/// Whether the window is open (minimized counts)
pub fn shown() -> bool {
    SHOWN.load(Ordering::Acquire)
}

/// Hides the window, as its close button does
pub fn close() {
    if shown() {
        #[cfg(target_os = "linux")]
        x11::send(x11::Command::Close);
        #[cfg(target_os = "macos")]
        cocoa::close();
    }
}

/// The page is drawn again (any thread, never waits)
pub fn wake() {
    #[cfg(target_os = "linux")]
    x11::wake();
    #[cfg(target_os = "macos")]
    cocoa::wake();
}

/// Puts `text` on the clipboard
#[cfg(target_os = "linux")]
pub fn clipboard_set(text: &str) {
    x11::clipboard_set(text);
}

/// The clipboard's text. Waits for the program that has it, a second at most (ten for a very long text):
/// not for Phoenix's threads
#[cfg(target_os = "linux")]
pub fn clipboard_get() -> Option<String> {
    x11::clipboard_get()
}
