//! What keys mean in the user's layout. libxkbcommon knows (dead keys and Compose too); Phoenix needs it
//! itself, so it's there. It's opened by name, never linked to: without it the X server's own table is
//! used, which knows no dead keys.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr::null_mut;
use std::sync::OnceLock;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use super::super::Key;

type Ptr = *mut c_void;

/// The functions of a library, by name: `None` if one is missing
macro_rules! library {
    ($name:ident { $($f:ident: fn($($a:ty),*) $(-> $r:ty)?;)* }) => {
        struct $name { $($f: unsafe extern "C" fn($($a),*) $(-> $r)?,)* }
        // Only functions
        unsafe impl Send for $name {}
        unsafe impl Sync for $name {}
        impl $name {
            unsafe fn open(file: &CStr) -> Option<$name> {
                let l = libc::dlopen(file.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                if l.is_null() {
                    return None;
                }
                Some($name { $($f: {
                    let at = libc::dlsym(l, CString::new(stringify!($f)).ok()?.as_ptr());
                    if at.is_null() {
                        return None;
                    }
                    std::mem::transmute::<Ptr, unsafe extern "C" fn($($a),*) $(-> $r)?>(at)
                },)* })
            }
        }
    };
}

library!(Xkb {
    xkb_context_new: fn(c_int) -> Ptr;
    xkb_keymap_unref: fn(Ptr);
    xkb_keymap_key_get_syms_by_level: fn(Ptr, u32, u32, u32, *mut *const u32) -> c_int;
    xkb_keymap_num_layouts_for_key: fn(Ptr, u32) -> u32;
    xkb_state_new: fn(Ptr) -> Ptr;
    xkb_state_unref: fn(Ptr);
    xkb_state_update_mask: fn(Ptr, u32, u32, u32, u32, u32, u32) -> c_int;
    xkb_state_key_get_one_sym: fn(Ptr, u32) -> u32;
    xkb_state_key_get_layout: fn(Ptr, u32) -> u32;
    xkb_keysym_to_utf32: fn(u32) -> u32;
    xkb_compose_table_new_from_locale: fn(Ptr, *const c_char, c_int) -> Ptr;
    xkb_compose_state_new: fn(Ptr, c_int) -> Ptr;
    xkb_compose_state_feed: fn(Ptr, u32) -> c_int;
    xkb_compose_state_reset: fn(Ptr);
    xkb_compose_state_get_status: fn(Ptr) -> c_int;
    xkb_compose_state_get_utf8: fn(Ptr, *mut c_char, usize) -> c_int;
});

library!(XkbX11 {
    xkb_x11_setup_xkb_extension: fn(Ptr, u16, u16, c_int, *mut u16, *mut u16, *mut u8, *mut u8) -> c_int;
    xkb_x11_get_core_keyboard_device_id: fn(Ptr) -> i32;
    xkb_x11_keymap_new_from_device: fn(Ptr, Ptr, i32, c_int) -> Ptr;
});

library!(Xcb {
    xcb_connect: fn(*const c_char, *mut c_int) -> Ptr;
    xcb_connection_has_error: fn(Ptr) -> c_int;
    xcb_disconnect: fn(Ptr);
});

struct Libraries {
    xkb: Xkb,
    x11: XkbX11,
    xcb: Xcb,
}

fn libraries() -> Option<&'static Libraries> {
    static L: OnceLock<Option<Libraries>> = OnceLock::new();
    L.get_or_init(|| unsafe { Some(Libraries { xkb: Xkb::open(c"libxkbcommon.so.0")?, x11: XkbX11::open(c"libxkbcommon-x11.so.0")?, xcb: Xcb::open(c"libxcb.so.1")? }) }).as_ref()
}

/// A layout as libxkbcommon has it
struct Layout {
    xkb: &'static Xkb,
    keymap: Ptr,
    state: Ptr,
}

impl Drop for Layout {
    fn drop(&mut self) {
        unsafe {
            (self.xkb.xkb_state_unref)(self.state);
            (self.xkb.xkb_keymap_unref)(self.keymap);
        }
    }
}

/// The X server's own table
#[derive(Default)]
struct Table {
    first: u8,
    /// Keysyms for each key
    each: usize,
    syms: Vec<u32>,
}

pub(super) struct Keys {
    display: Option<CString>,
    /// libxkbcommon's context (null without it), kept for good
    context: Ptr,
    layout: Option<Layout>,
    table: Table,
    /// Dead keys and Compose (null without them), kept for good
    compose: Ptr,
    /// The layout has to be read again before the next key
    pub(super) stale: bool,
}

/// What a key did
#[derive(Debug, Default, PartialEq)]
pub(super) struct Pressed {
    pub(super) key: Option<Key>,
    pub(super) text: Option<String>,
}

impl Keys {
    pub(super) fn new(display: &str) -> Keys {
        let mut keys = Keys { display: CString::new(display).ok(), context: null_mut(), layout: None, table: Table::default(), compose: null_mut(), stale: true };
        let Some(l) = libraries() else {
            crate::log("window: no libxkbcommon: dead keys don't work in Evi's window");
            return keys;
        };
        unsafe {
            keys.context = (l.xkb.xkb_context_new)(0);
            if !keys.context.is_null() {
                let locale = ["LC_ALL", "LC_CTYPE", "LANG"].iter().filter_map(|v| std::env::var(v).ok()).find(|v| !v.is_empty());
                // (many systems have the rules only under this name, and "C" has none of its own)
                for locale in [locale, Some("en_US.UTF-8".into())].into_iter().flatten().filter_map(|l| CString::new(l).ok()) {
                    let table = (l.xkb.xkb_compose_table_new_from_locale)(keys.context, locale.as_ptr(), 0);
                    if !table.is_null() {
                        keys.compose = (l.xkb.xkb_compose_state_new)(table, 0);
                        break;
                    }
                }
            }
        }
        keys
    }

    /// Reads the user's layout. libxkbcommon does it through a connection made with C's library, only for
    /// this: the window's own has none to give
    fn read(&mut self, conn: &RustConnection) {
        self.stale = false;
        self.layout = unsafe { self.read_layout() };
        if self.layout.is_some() {
            return;
        }
        let s = conn.setup();
        let (first, last) = (s.min_keycode, s.max_keycode);
        if let Some(r) = conn.get_keyboard_mapping(first, last.saturating_sub(first).saturating_add(1)).ok().and_then(|c| c.reply().ok()) {
            self.table = Table { first, each: r.keysyms_per_keycode.into(), syms: r.keysyms };
        }
    }

    unsafe fn read_layout(&self) -> Option<Layout> {
        let l = libraries().filter(|_| !self.context.is_null())?;
        let c = (l.xcb.xcb_connect)(self.display.as_ref()?.as_ptr(), null_mut());
        let mut keymap = null_mut();
        if (l.xcb.xcb_connection_has_error)(c) == 0 && (l.x11.xkb_x11_setup_xkb_extension)(c, 1, 0, 0, null_mut(), null_mut(), null_mut(), null_mut()) == 1 {
            let device = (l.x11.xkb_x11_get_core_keyboard_device_id)(c);
            if device >= 0 {
                keymap = (l.x11.xkb_x11_keymap_new_from_device)(self.context, c, device, 0);
            }
        }
        (l.xcb.xcb_disconnect)(c);
        if keymap.is_null() {
            return None;
        }
        let state = (l.xkb.xkb_state_new)(keymap);
        if state.is_null() {
            (l.xkb.xkb_keymap_unref)(keymap);
            return None;
        }
        Some(Layout { xkb: &l.xkb, keymap, state })
    }

    /// Key `code` with what X says is held (`state`: modifiers, and which layout is on)
    pub(super) fn press(&mut self, conn: &RustConnection, code: u8, state: u16, down: bool) -> Pressed {
        if self.stale {
            self.read(conn);
        }
        let held = Held::of(state);
        let sym = self.sym(code, state);
        if down && !self.compose.is_null() {
            if let Some(l) = libraries() {
                match unsafe { self.composed(&l.xkb, sym) } {
                    Composed::No => {}
                    Composed::Part => return Pressed::default(),
                    Composed::Done(text) => return Pressed { key: None, text: Some(text) },
                }
            }
        }
        let key = named(sym).or_else(|| self.letter(code, state).map(Key::Letter));
        let text = self.written(sym).filter(|c| down && !held.ctrl && !held.alt && !held.logo && !c.is_control()).map(String::from);
        Pressed { key, text }
    }

    /// Forgets a dead key that was pressed (the window lost the keyboard)
    pub(super) fn reset(&mut self) {
        if let Some(l) = libraries().filter(|_| !self.compose.is_null()) {
            unsafe { (l.xkb.xkb_compose_state_reset)(self.compose) };
        }
    }

    fn sym(&self, code: u8, state: u16) -> u32 {
        let group = u32::from(state >> 13 & 3);
        match &self.layout {
            Some(l) => unsafe {
                (l.xkb.xkb_state_update_mask)(l.state, u32::from(state & 0xff), 0, 0, 0, 0, group);
                (l.xkb.xkb_state_key_get_one_sym)(l.state, code.into())
            },
            None => self.table.sym(code, state),
        }
    }

    fn written(&self, sym: u32) -> Option<char> {
        match &self.layout {
            Some(l) => char::from_u32(unsafe { (l.xkb.xkb_keysym_to_utf32)(sym) }).filter(|&c| c != '\0'),
            None => unicode(sym),
        }
    }

    /// `Key::Letter`'s letter
    fn letter(&self, code: u8, state: u16) -> Option<char> {
        let plain = |layout: u32| -> Option<char> {
            let Some(l) = &self.layout else { return self.table.at(code, layout as usize * 2).and_then(unicode) };
            let mut syms = std::ptr::null();
            let n = unsafe { (l.xkb.xkb_keymap_key_get_syms_by_level)(l.keymap, code.into(), layout, 0, &mut syms) };
            if n < 1 || syms.is_null() {
                return None;
            }
            self.written(unsafe { *syms })
        };
        let (on, layouts) = match &self.layout {
            Some(l) => unsafe { ((l.xkb.xkb_state_key_get_layout)(l.state, code.into()), (l.xkb.xkb_keymap_num_layouts_for_key)(l.keymap, code.into())) },
            None => (u32::from(state >> 13 & 3), 2),
        };
        let own = plain(on).filter(|c| !c.is_control())?;
        let c = if !own.is_alphabetic() || (own as u32) < 0x250 {
            own
        } else {
            // Not Latin: what the key writes in another of the user's layouts, or on a US keyboard
            (0..layouts.min(4)).filter_map(plain).find(char::is_ascii_alphabetic).or_else(|| us_letter(code)).unwrap_or(own)
        };
        c.to_lowercase().next()
    }

    unsafe fn composed(&self, xkb: &Xkb, sym: u32) -> Composed {
        // (0: the key was left out, as Shift is)
        if (xkb.xkb_compose_state_feed)(self.compose, sym) == 0 {
            return Composed::No;
        }
        match (xkb.xkb_compose_state_get_status)(self.compose) {
            1 => Composed::Part,
            2 => {
                let mut text = [0u8; 64];
                let n = (xkb.xkb_compose_state_get_utf8)(self.compose, text.as_mut_ptr().cast(), text.len());
                (xkb.xkb_compose_state_reset)(self.compose);
                let n = usize::try_from(n).unwrap_or(0).min(text.len() - 1);
                Composed::Done(String::from_utf8_lossy(&text[..n]).into_owned())
            }
            // Those keys make nothing together
            3 => {
                (xkb.xkb_compose_state_reset)(self.compose);
                Composed::Part
            }
            _ => Composed::No,
        }
    }
}

enum Composed {
    No,
    Part,
    Done(String),
}

/// What's held with a key
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Held {
    pub(super) ctrl: bool,
    pub(super) shift: bool,
    pub(super) alt: bool,
    logo: bool,
}

impl Held {
    pub(super) fn of(state: u16) -> Held {
        Held { shift: state & 1 != 0, ctrl: state & 4 != 0, alt: state & 8 != 0, logo: state & 0x40 != 0 }
    }
}

impl Table {
    fn at(&self, code: u8, column: usize) -> Option<u32> {
        let row = usize::from(code.checked_sub(self.first)?) * self.each;
        self.syms.get(row + Some(column).filter(|&c| c < self.each)?).copied().filter(|&s| s != 0)
    }

    fn sym(&self, code: u8, state: u16) -> u32 {
        let group = usize::from(state >> 13 & 1) * 2;
        let shift = state & 1 != 0;
        let plain = self.at(code, group).or_else(|| self.at(code, 0)).unwrap_or(0);
        let other = self.at(code, group + 1).unwrap_or(plain);
        // Caps Lock (2) only does letters
        let letter = unicode(plain).is_some_and(char::is_alphabetic);
        if shift != (letter && state & 2 != 0) { other } else { plain }
    }
}

/// The letter at this key on a US keyboard
fn us_letter(code: u8) -> Option<char> {
    [(24, "qwertyuiop"), (38, "asdfghjkl"), (52, "zxcvbnm")].iter().find_map(|&(first, row)| row.chars().nth(code.checked_sub(first)?.into()))
}

/// The character a keysym stands for, as far as that can be told without libxkbcommon
fn unicode(sym: u32) -> Option<char> {
    match sym {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym),
        0x0100_0000..=0x0110_ffff => char::from_u32(sym - 0x0100_0000),
        // The number pad
        0xffaa..=0xffb9 => char::from_u32(sym - 0xff80),
        _ => None,
    }
}

/// Keys that have a name, those of the number pad too
fn named(sym: u32) -> Option<Key> {
    Some(match sym {
        0xff0d | 0xff8d => Key::Enter,
        0xff1b => Key::Escape,
        0xff08 => Key::Backspace,
        0xffff | 0xff9f => Key::Delete,
        // (0xfe20: Tab with Shift)
        0xff09 | 0xfe20 | 0xff89 => Key::Tab,
        0xff51 | 0xff96 => Key::Left,
        0xff52 | 0xff97 => Key::Up,
        0xff53 | 0xff98 => Key::Right,
        0xff54 | 0xff99 => Key::Down,
        0xff50 | 0xff95 => Key::Home,
        0xff57 | 0xff9c => Key::End,
        0xff55 | 0xff9a => Key::PageUp,
        0xff56 | 0xff9b => Key::PageDown,
        0xffbe..=0xffd5 => Key::F((sym - 0xffbd) as u8),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_names() {
        assert_eq!((named(0xffbe), named(0xffc9), named(0xfe20), named(0x61)), (Some(Key::F(1)), Some(Key::F(12)), Some(Key::Tab), None));
        assert_eq!((us_letter(24), us_letter(54), us_letter(61), us_letter(3)), (Some('q'), Some('c'), None, None));
    }

    #[test]
    fn the_servers_table_knows_shift_and_caps_lock() {
        // Key 8: nothing; 9: a A; 10: 1 !, and the Czech letter in the second layout
        let t = Table { first: 8, each: 4, syms: vec![0, 0, 0, 0, 0x61, 0x41, 0, 0, 0x31, 0x21, 0x0100_010d, 0x31] };
        let got: Vec<_> = [(9, 0), (9, 1), (9, 2), (9, 3), (10, 0), (10, 1), (10, 2), (10, 0x2000), (8, 0), (200, 0), (2, 1)].iter().map(|&(c, s)| unicode(t.sym(c, s))).collect();
        assert_eq!(got, [Some('a'), Some('A'), Some('A'), Some('a'), Some('1'), Some('!'), Some('1'), Some('\u{10d}'), None, None, None]);
    }
}
