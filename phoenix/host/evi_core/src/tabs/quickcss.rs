//! Themes > Quick CSS, drawn natively (see ui.rs for the widgets and how a frame works).
//!
//! Evi's QuickCssTab (src/renderer/ui/QuickCssTab.tsx): the Apply Quick CSS switch (settings
//! `quickCss`), then the editor for %APPDATA%\Evi\quick.css, saved 300 ms after the last change as
//! Evi's QuickCss.save does. Its colour variables apply to Phoenix as it saves (colours.rs).
//!
//! The editor (`quickcss_editor`) is a multi-line code editor in gg mono, like the textarea Evi
//! shows: caret, selection, arrows, Home/End, Page Up/Down, Enter, Tab, Backspace/Delete,
//! Ctrl+A/C/V/X/Z/Y, a click places the caret, a drag (or Shift) selects, a double click selects a
//! word, and it scrolls. Other tabs can use it with their own id; its text is
//! `self.tabs.quickcss.editors[id].text` and `quickcss_editor_set` replaces it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::DirectWrite::{IDWriteTextLayout, DWRITE_HIT_TEST_METRICS, DWRITE_LINE_METRICS};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::data;
use crate::paint::{Rect, TextStyle};
use crate::ui::{ts, Ui};

/// The editor's line: Evi's code font at 14px, line-height 1.5
const LINE: f32 = 21.0;
const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 8.0;
/// Evi's CodeArea: Discord's TextArea with 22 rows
const ROWS: f32 = 22.0;
const UNDO_MAX: usize = 100;

#[derive(Clone)]
struct Snap {
    text: String,
    caret: usize,
    anchor: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum EditKind {
    Type,
    Delete,
    Other,
}

/// One editor's text and where its caret is. Positions are byte offsets on char boundaries.
pub(crate) struct Editor {
    pub(crate) text: String,
    caret: usize,
    anchor: usize,
    /// (current, target) scroll in px
    scroll: (f32, f32),
    /// The x a run of Up/Down keeps to
    goal_x: Option<f32>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    last_edit: Option<(EditKind, Instant)>,
    rev: u64,
    /// (rev, wrap width, layout, text height)
    layout: Option<(u64, f32, IDWriteTextLayout, f32)>,
    dragging: bool,
    last_click: Option<(Instant, f32, f32)>,
}

impl Editor {
    pub(crate) fn new(text: &str) -> Editor {
        Editor {
            text: text.to_string(),
            caret: 0,
            anchor: 0,
            scroll: (0.0, 0.0),
            goal_x: None,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            rev: 0,
            layout: None,
            dragging: false,
            last_click: None,
        }
    }

    fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    fn snap(&self) -> Snap {
        Snap { text: self.text.clone(), caret: self.caret, anchor: self.anchor }
    }

    /// Remembers the text before an edit; a run of typing (or deleting) is one undo step
    fn checkpoint(&mut self, kind: EditKind) {
        let now = Instant::now();
        let same_run = kind != EditKind::Other && self.last_edit.is_some_and(|(k, t)| k == kind && now.duration_since(t) < Duration::from_millis(1000));
        if !same_run {
            self.undo.push(self.snap());
            if self.undo.len() > UNDO_MAX {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_edit = Some((kind, now));
    }

    /// Replaces the selection with `s`
    fn insert(&mut self, s: &str, kind: EditKind) {
        self.checkpoint(kind);
        let (a, b) = self.selection();
        self.text.replace_range(a..b, s);
        self.caret = a + s.len();
        self.anchor = self.caret;
        self.rev += 1;
    }

    fn delete_range(&mut self, a: usize, b: usize) {
        if a == b {
            return;
        }
        self.checkpoint(EditKind::Delete);
        self.text.replace_range(a..b, "");
        self.caret = a;
        self.anchor = a;
        self.rev += 1;
    }

    fn restore(&mut self, s: Snap) {
        self.text = s.text;
        self.caret = s.caret.min(self.text.len());
        self.anchor = s.anchor.min(self.text.len());
        self.last_edit = None;
        self.rev += 1;
    }

    fn prev(&self, i: usize) -> usize {
        self.text[..i].char_indices().next_back().map_or(0, |(k, _)| k)
    }

    fn next(&self, i: usize) -> usize {
        self.text[i..].chars().next().map_or(i, |c| i + c.len_utf8())
    }

    fn class(c: char) -> u8 {
        if c.is_whitespace() {
            0
        } else if c.is_alphanumeric() || c == '_' || c == '-' {
            1
        } else {
            2
        }
    }

    /// Ctrl+Left: back over spaces, then over one run of the same kind of character
    fn word_left(&self, mut i: usize) -> usize {
        while i > 0 && self.text[..i].chars().next_back().is_some_and(|c| c.is_whitespace() && c != '\n') {
            i = self.prev(i);
        }
        if let Some(c) = self.text[..i].chars().next_back() {
            if c == '\n' {
                return self.prev(i);
            }
            let k = Self::class(c);
            while i > 0 && self.text[..i].chars().next_back().is_some_and(|c| Self::class(c) == k && c != '\n') {
                i = self.prev(i);
            }
        }
        i
    }

    fn word_right(&self, mut i: usize) -> usize {
        if let Some(c) = self.text[i..].chars().next() {
            if c == '\n' {
                return self.next(i);
            }
            let k = Self::class(c);
            while i < self.text.len() && self.text[i..].chars().next().is_some_and(|c| Self::class(c) == k && c != '\n') {
                i = self.next(i);
            }
        }
        while i < self.text.len() && self.text[i..].chars().next().is_some_and(|c| c.is_whitespace() && c != '\n') {
            i = self.next(i);
        }
        i
    }

    /// The word (or run of spaces or symbols) around `i`, for a double click
    fn word_at(&self, i: usize) -> (usize, usize) {
        let Some(c) = self.text[i..].chars().next().filter(|c| *c != '\n').or_else(|| self.text[..i].chars().next_back()) else { return (i, i) };
        let k = Self::class(c);
        let mut a = i;
        while a > 0 && self.text[..a].chars().next_back().is_some_and(|c| Self::class(c) == k && c != '\n') {
            a = self.prev(a);
        }
        let mut b = i;
        while b < self.text.len() && self.text[b..].chars().next().is_some_and(|c| Self::class(c) == k && c != '\n') {
            b = self.next(b);
        }
        (a, b)
    }

    fn u16_at(&self, byte: usize) -> u32 {
        self.text[..byte].encode_utf16().count() as u32
    }

    fn byte_at(&self, pos: u32) -> usize {
        let mut n = 0u32;
        for (i, c) in self.text.char_indices() {
            if n >= pos {
                return i;
            }
            n += c.len_utf16() as u32;
        }
        self.text.len()
    }
}

#[derive(Default)]
pub struct State {
    pub(crate) editors: HashMap<String, Editor>,
    last_frame: Option<Instant>,
    /// The page's scroll as this tab left it, so a wheel the editor used doesn't also scroll the page
    page_scroll: Option<(f32, f32)>,
    error: Option<String>,
}

/// Quick CSS writes, debounced: only the newest one, 300 ms after the last change
static SAVE_GEN: AtomicU64 = AtomicU64::new(0);
static SAVE_PENDING: Mutex<Option<String>> = Mutex::new(None);
static SAVE_ERROR: Mutex<Option<String>> = Mutex::new(None);

fn quickcss_path() -> std::path::PathBuf {
    data::dir().join("quick.css")
}

fn quickcss_save_later(css: String) {
    let gen = SAVE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    *SAVE_PENDING.lock().unwrap() = Some(css);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        if SAVE_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        if let Some(css) = SAVE_PENDING.lock().unwrap().take() {
            let r = std::fs::write(quickcss_path(), css);
            *SAVE_ERROR.lock().unwrap() = r.err().map(|e| format!("Couldn't save Quick CSS: {e}"));
            crate::colours::refresh();
            crate::render::wake();
        }
    });
}

fn key_down(vk: i32) -> bool {
    unsafe { GetAsyncKeyState(vk) < 0 }
}

/// The clipboard's text, all of it, with Windows line ends made "\n"
fn quickcss_clipboard_get() -> String {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    unsafe {
        if OpenClipboard(None).is_err() {
            return String::new();
        }
        let mut out = String::new();
        if let Ok(h) = GetClipboardData(13) {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if !p.is_null() {
                let max = GlobalSize(g) / 2;
                let mut n = 0;
                while n < max && *p.add(n) != 0 {
                    n += 1;
                }
                out = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                let _ = GlobalUnlock(g);
            }
        }
        let _ = CloseClipboard();
        out.replace("\r\n", "\n").replace('\r', "\n")
    }
}

/// Puts `s` on the clipboard (Ctrl+C, Ctrl+X)
fn quickcss_clipboard_set(s: &str) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::Foundation::GlobalFree;
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let wide: Vec<u16> = s.replace('\n', "\r\n").encode_utf16().chain(Some(0)).collect();
    unsafe {
        // The clipboard needs an owner window for SetClipboardData: the window the keys came from
        if OpenClipboard(GetForegroundWindow()).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(h);
                if SetClipboardData(13, HANDLE(h.0)).is_err() {
                    let _ = GlobalFree(h);
                }
            }
        }
        let _ = CloseClipboard();
    }
}

impl Ui {
    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_quickcss(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let now = Instant::now();
        let stale = self.tabs.quickcss.last_frame.map_or(true, |t| now.duration_since(t) > Duration::from_millis(1500));
        self.tabs.quickcss.last_frame = Some(now);
        // Opened again: quick.css as it is now (Evi on Discord, or another editor, may have changed it)
        let focused = self.focus.as_deref() == Some("code:quickcss");
        if (stale || !self.tabs.quickcss.editors.contains_key("quickcss")) && !focused && SAVE_PENDING.lock().unwrap().is_none() {
            let css = std::fs::read_to_string(quickcss_path()).unwrap_or_default();
            match self.tabs.quickcss.editors.get(&"quickcss".to_string()) {
                Some(e) if e.text == css => {}
                Some(_) => self.quickcss_editor_set("quickcss", &css),
                None => {
                    self.tabs.quickcss.editors.insert("quickcss".into(), Editor::new(&css));
                }
            }
        }
        if let Some(e) = SAVE_ERROR.lock().unwrap().clone() {
            self.tabs.quickcss.error = Some(e);
        }

        let mut y = y;
        let on = self.data.flag("quickCss", true);
        let (h, clicked) = self.themes_switch_row(
            "qc-apply",
            "Apply Quick CSS",
            "Colour variables (--background-base-low and the like) apply to Phoenix as you type. Other styles are for Discord\u{2019}s web pages, and do nothing here.",
            on,
            x,
            y,
            w,
        );
        if clicked {
            self.data.set_flag("quickCss", !on);
            self.data.save();
        }
        y += h + 24.0;

        let (h, open) = self.themes_section_head("Editor", "Anything here goes on top of Discord and your themes.", Some(("qc-open", "Open in your editor", "pencil", false)), x, y, w);
        if open {
            let p = quickcss_path();
            if !p.exists() && !self.data.read_only {
                let _ = std::fs::write(&p, "");
            }
            data::open_path(&p);
        }
        y += h + 20.0;

        let eh = ROWS * LINE + 2.0 * PAD_Y + 2.0;
        if self.quickcss_editor("quickcss", Rect::new(x, y, w, eh), "/* Anything here is applied on top of Discord */") && !self.data.read_only {
            let css = self.tabs.quickcss.editors["quickcss"].text.clone();
            quickcss_save_later(css);
        }
        y += eh;
        if let Some(e) = self.tabs.quickcss.error.clone() {
            y += 8.0;
            self.themes_status(super::themes::Tone::Danger, &e, x, y, w);
            y += 16.0;
        }
        self.tabs.quickcss.page_scroll = self.scroll.get("themes/quickcss").copied();
        y
    }

    /// Replaces an editor's text (a file read again): the caret stays where it can, undo starts over
    pub(crate) fn quickcss_editor_set(&mut self, id: &str, text: &str) {
        let e = self.tabs.quickcss.editors.entry(id.to_string()).or_insert_with(|| Editor::new(""));
        let caret = e.caret.min(text.len());
        let caret = (0..=caret).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
        e.text = text.to_string();
        e.caret = caret;
        e.anchor = caret;
        e.undo.clear();
        e.redo.clear();
        e.last_edit = None;
        e.rev += 1;
    }

    /// The text style the editor draws in
    fn quickcss_style(&self) -> TextStyle {
        ts(14.0, 400, self.c.strong, LINE).mono()
    }

    /// A multi-line code editor in `r` (Evi's CodeArea). Its focus id is `code:<id>`. Returns true
    /// when the text changed this frame.
    pub(crate) fn quickcss_editor(&mut self, id: &str, r: Rect, placeholder: &str) -> bool {
        let focus_id = format!("code:{id}");
        let mut e = self.tabs.quickcss.editors.remove(id).unwrap_or_else(|| Editor::new(""));
        let inner = r.inset(1.0, 1.0);
        let wrap_w = (inner.w - 2.0 * PAD_X - 6.0).max(40.0);
        let style = self.quickcss_style();
        self.quickcss_layout(&mut e, wrap_w, &style);
        let text_h = e.layout.as_ref().map_or(LINE, |l| l.3);
        let content_h = text_h + 2.0 * PAD_Y;
        let max_scroll = (content_h - inner.h).max(0.0);
        // Where text position (0,0) is drawn this frame
        let origin = |e: &Editor| (inner.x + PAD_X, inner.y + PAD_Y - e.scroll.0);
        let start_rev = e.rev;
        let mut moved = false;

        // ---- mouse
        let hover = self.mouse.is_some_and(|(mx, my)| r.contains(mx, my));
        if self.pressed && r.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some() {
            if self.focus.as_deref() != Some(focus_id.as_str()) {
                self.focus = Some(focus_id.clone());
            }
            self.caret_t = 0.0;
            let (ox, oy) = origin(&e);
            let pos = Self::quickcss_hit(&e, self.press_at.0 - ox, self.press_at.1 - oy);
            let now = Instant::now();
            let double = e.last_click.is_some_and(|(t, px, py)| now.duration_since(t) < Duration::from_millis(500) && (px - self.press_at.0).abs() < 4.0 && (py - self.press_at.1).abs() < 4.0);
            if double {
                let (a, b) = e.word_at(pos);
                e.anchor = a;
                e.caret = b;
                e.last_click = None;
            } else {
                e.caret = pos;
                if !key_down(0x10) {
                    e.anchor = pos;
                }
                e.dragging = true;
                e.last_click = Some((now, self.press_at.0, self.press_at.1));
            }
            e.goal_x = None;
        }
        if e.dragging && self.down {
            if let Some((mx, my)) = self.mouse {
                // Past the top or bottom, it scrolls along
                if my < inner.y {
                    e.scroll.1 = (e.scroll.1 - (inner.y - my).min(40.0) * 0.5).max(0.0);
                    self.animating = true;
                } else if my > inner.bottom() {
                    e.scroll.1 = (e.scroll.1 + (my - inner.bottom()).min(40.0) * 0.5).min(max_scroll);
                    self.animating = true;
                }
                let (ox, oy) = origin(&e);
                e.caret = Self::quickcss_hit(&e, mx - ox, my.clamp(inner.y, inner.bottom() - 1.0) - oy);
                self.caret_t = 0.0;
            }
        }
        if self.released && (e.dragging || r.contains(self.press_at.0, self.press_at.1)) {
            e.dragging = false;
            // Keeps the editor focused: the click was ours
            self.clicked_any = true;
        }
        if !self.down && !self.released {
            e.dragging = false;
        }
        // The wheel scrolls the editor while it can, and only then the page
        let wheel = self.input.wheel;
        if hover && wheel != 0.0 {
            let can = if wheel > 0.0 { e.scroll.1 > 0.0 } else { e.scroll.1 < max_scroll };
            if can {
                e.scroll.1 = (e.scroll.1 - wheel / 120.0 * 100.0).clamp(0.0, max_scroll);
                if let (Some(prev), Some(s)) = (self.tabs.quickcss.page_scroll, self.scroll.get_mut("themes/quickcss")) {
                    *s = prev;
                }
            }
        }
        if hover {
            self.hand = false;
        }

        // ---- keyboard
        let focused = self.focus.as_deref() == Some(focus_id.as_str());
        if focused {
            let ctrl = key_down(0x11);
            let shift = key_down(0x10);
            let keys = self.input.keys.clone();
            for vk in keys {
                let before = e.caret;
                let (a, b) = e.selection();
                let has_sel = a != b;
                let mut vertical = false;
                match vk {
                    37 => e.caret = if has_sel && !shift { a } else if ctrl { e.word_left(e.caret) } else { e.prev(e.caret) },
                    39 => e.caret = if has_sel && !shift { b } else if ctrl { e.word_right(e.caret) } else { e.next(e.caret) },
                    38 | 40 | 33 | 34 => {
                        let lines = if vk == 33 || vk == 34 { ((inner.h - 2.0 * PAD_Y) / LINE).floor().max(1.0) } else { 1.0 };
                        let dir = if vk == 38 || vk == 33 { -1.0 } else { 1.0 };
                        e.caret = Self::quickcss_vertical(&mut e, dir * lines);
                        vertical = true;
                        if vk == 33 || vk == 34 {
                            e.scroll.1 = (e.scroll.1 + dir * lines * LINE).clamp(0.0, max_scroll);
                        }
                    }
                    36 => e.caret = if ctrl { 0 } else { Self::quickcss_line_edge(&e, false) },
                    35 => e.caret = if ctrl { e.text.len() } else { Self::quickcss_line_edge(&e, true) },
                    46 => {
                        if has_sel {
                            e.delete_range(a, b);
                        } else {
                            let to = if ctrl { e.word_right(e.caret) } else { e.next(e.caret) };
                            e.delete_range(e.caret, to);
                        }
                    }
                    _ => continue,
                }
                if !vertical {
                    e.goal_x = None;
                }
                if matches!(vk, 33..=40) && !shift {
                    e.anchor = e.caret;
                }
                if e.caret != before || vk == 46 {
                    moved = true;
                }
            }
            let chars = self.input.chars.clone();
            for ch in chars {
                let (a, b) = e.selection();
                match ch {
                    '\u{8}' => {
                        if a != b {
                            e.delete_range(a, b);
                        } else {
                            let from = e.prev(e.caret);
                            e.delete_range(from, e.caret);
                        }
                    }
                    '\u{7f}' => {
                        if a != b {
                            e.delete_range(a, b);
                        } else {
                            let from = e.word_left(e.caret);
                            e.delete_range(from, e.caret);
                        }
                    }
                    '\r' => e.insert("\n", EditKind::Other),
                    '\t' => e.insert("    ", EditKind::Type),
                    '\u{1b}' => {
                        self.focus = None;
                        break;
                    }
                    '\u{1}' => {
                        e.anchor = 0;
                        e.caret = e.text.len();
                    }
                    '\u{3}' => {
                        if a != b {
                            quickcss_clipboard_set(&e.text[a..b]);
                        }
                    }
                    '\u{18}' => {
                        if a != b {
                            quickcss_clipboard_set(&e.text[a..b]);
                            e.delete_range(a, b);
                        }
                    }
                    '\u{16}' => {
                        let clip = quickcss_clipboard_get();
                        if !clip.is_empty() {
                            e.insert(&clip, EditKind::Other);
                        }
                    }
                    '\u{1a}' | '\u{19}' => {
                        let redo = ch == '\u{19}' || key_down(0x10);
                        let (from, to) = if redo { (&mut e.redo, &mut e.undo) } else { (&mut e.undo, &mut e.redo) };
                        if let Some(s) = from.pop() {
                            to.push(Snap { text: e.text.clone(), caret: e.caret, anchor: e.anchor });
                            e.restore(s);
                        }
                    }
                    c if !c.is_control() => {
                        let mut buf = [0u8; 4];
                        e.insert(c.encode_utf8(&mut buf), EditKind::Type);
                    }
                    _ => continue,
                }
                e.goal_x = None;
                moved = true;
            }
        }
        let changed = e.rev != start_rev;
        if changed {
            self.quickcss_layout(&mut e, wrap_w, &style);
        }
        let text_h = e.layout.as_ref().map_or(LINE, |l| l.3);
        let max_scroll = (text_h + 2.0 * PAD_Y - inner.h).max(0.0);
        if moved {
            self.caret_t = 0.0;
            // The caret stays in sight, right away like a textarea
            let (_, cy) = Self::quickcss_caret_xy(&e, e.caret);
            let top = cy + PAD_Y;
            let target = if top - PAD_Y < e.scroll.1 {
                top - PAD_Y
            } else if top + LINE + PAD_Y > e.scroll.1 + inner.h {
                top + LINE + PAD_Y - inner.h
            } else {
                e.scroll.1
            };
            e.scroll = (target.clamp(0.0, max_scroll), target.clamp(0.0, max_scroll));
        }
        e.scroll.1 = e.scroll.1.clamp(0.0, max_scroll);
        e.scroll.0 = self.approach(e.scroll.0, e.scroll.1, 0.12).clamp(0.0, max_scroll);

        // ---- draw
        let focused = self.focus.as_deref() == Some(focus_id.as_str());
        let fh = self.ease(&format!("{focus_id}:f"), focused as u8 as f32, 0.15);
        self.p.fill(r, 8.0, self.c.input);
        self.p.stroke(r, 8.0, 1.0, self.c.focus.mix(self.c.control, fh));
        self.p.clip(inner);
        let (ox, oy) = origin(&e);
        let (a, b) = e.selection();
        if a != b {
            let sel = if focused { self.c.brand.alpha(0.4) } else { self.c.strong.alpha(0.14) };
            for m in Self::quickcss_ranges(&e, a, b) {
                // Selected line ends show a sliver, like a textarea
                let w = if m.width < 1.0 { 7.0 } else { m.width };
                self.p.fill(Rect::new(ox + m.left, oy + m.top, w, LINE), 0.0, sel);
            }
        }
        if e.text.is_empty() {
            let (l, _, _) = self.themes_mono_layout(placeholder, &ts(14.0, 400, self.c.muted, LINE).mono(), wrap_w, 1000.0, true);
            self.p.draw_layout(&l, ox, oy, self.c.muted);
        } else if let Some((_, _, layout, _)) = e.layout.as_ref() {
            self.p.draw_layout(layout, ox, oy, self.c.strong);
        }
        if focused && (self.caret_t % 1.06) < 0.53 {
            let (cx, cy) = Self::quickcss_caret_xy(&e, e.caret);
            self.p.fill(Rect::new((ox + cx).round().min(inner.right() - 2.0), oy + cy, 1.0, LINE), 0.0, self.c.strong);
        }
        // Discord's thin scrollbar while there's more to see
        if max_scroll > 0.5 {
            let track = inner.inset(0.0, 4.0);
            let th = (track.h * inner.h / (text_h + 2.0 * PAD_Y)).max(24.0);
            let ty = track.y + (track.h - th) * (e.scroll.0 / max_scroll);
            self.p.fill(Rect::new(inner.right() - 4.0 - 2.0, ty, 4.0, th), 2.0, self.c.thumb);
        }
        self.p.unclip();
        self.tabs.quickcss.editors.insert(id.to_string(), e);
        changed
    }

    /// The editor's text laid out (wrapped at `wrap_w`), rebuilt only when the text or width changes
    fn quickcss_layout(&self, e: &mut Editor, wrap_w: f32, style: &TextStyle) {
        if e.layout.as_ref().is_some_and(|l| l.0 == e.rev && (l.1 - wrap_w).abs() < 0.5) {
            return;
        }
        let (layout, _, _) = self.themes_mono_layout(&e.text, style, wrap_w, 1.0e7, true);
        let mut n = 0u32;
        unsafe {
            // Tabs in a file are 4 columns wide (tab-size: 4)
            let _ = layout.SetIncrementalTabStop(4.0 * self.quickcss_column());
            let _ = layout.GetLineMetrics(None, &mut n);
        }
        let h = (n.max(1) as f32) * LINE;
        e.layout = Some((e.rev, wrap_w, layout, h));
    }

    /// One column of the code font
    fn quickcss_column(&self) -> f32 {
        self.themes_mono_layout("0000000000", &self.quickcss_style(), 10_000.0, 100.0, false).1 / 10.0
    }

    /// The text position under (x, y), in the layout's coordinates
    fn quickcss_hit(e: &Editor, x: f32, y: f32) -> usize {
        let Some((_, _, layout, _)) = e.layout.as_ref() else { return 0 };
        if y < 0.0 {
            return 0;
        }
        let mut trailing = BOOL(0);
        let mut inside = BOOL(0);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            if layout.HitTestPoint(x, y, &mut trailing, &mut inside, &mut m).is_err() {
                return e.caret;
            }
        }
        let pos = m.textPosition + if trailing.as_bool() { m.length } else { 0 };
        let mut b = e.byte_at(pos);
        // A click past a line's end lands before its newline, not after it
        if trailing.as_bool() && b > 0 && e.text[..b].ends_with('\n') && !inside.as_bool() {
            b -= 1;
        }
        b
    }

    /// Where the caret for `byte` is drawn: (x, line top)
    fn quickcss_caret_xy(e: &Editor, byte: usize) -> (f32, f32) {
        let Some((_, _, layout, _)) = e.layout.as_ref() else { return (0.0, 0.0) };
        let pos = e.u16_at(byte);
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = layout.HitTestTextPosition(pos, BOOL(0), &mut x, &mut y, &mut m);
        }
        // After a final newline the caret is on the empty line below it
        if byte == e.text.len() && e.text.ends_with('\n') && m.top + LINE <= y + 0.5 {
            return (0.0, m.top + LINE);
        }
        (x, m.top)
    }

    /// The selection's rectangles, one per line it touches
    fn quickcss_ranges(e: &Editor, a: usize, b: usize) -> Vec<DWRITE_HIT_TEST_METRICS> {
        let Some((_, _, layout, _)) = e.layout.as_ref() else { return Vec::new() };
        let (pa, pb) = (e.u16_at(a), e.u16_at(b));
        let mut n = 0u32;
        unsafe {
            let _ = layout.HitTestTextRange(pa, pb - pa, 0.0, 0.0, None, &mut n);
            let mut out = vec![DWRITE_HIT_TEST_METRICS::default(); n as usize];
            if n == 0 || layout.HitTestTextRange(pa, pb - pa, 0.0, 0.0, Some(&mut out), &mut n).is_err() {
                return Vec::new();
            }
            out.truncate(n as usize);
            out
        }
    }

    /// The caret `lines` visual lines up (negative) or down, keeping to its x
    fn quickcss_vertical(e: &mut Editor, lines: f32) -> usize {
        let (cx, cy) = Self::quickcss_caret_xy(e, e.caret);
        let gx = *e.goal_x.get_or_insert(cx);
        let ty = cy + lines * LINE + LINE / 2.0;
        let text_h = e.layout.as_ref().map_or(LINE, |l| l.3);
        if ty < 0.0 {
            return 0;
        }
        if ty >= text_h {
            return e.text.len();
        }
        Self::quickcss_hit(e, gx, ty)
    }

    /// Home and End: the start or end of the visual line the caret is on
    fn quickcss_line_edge(e: &Editor, end: bool) -> usize {
        let Some((_, _, layout, _)) = e.layout.as_ref() else { return e.caret };
        let mut n = 0u32;
        let lines = unsafe {
            let _ = layout.GetLineMetrics(None, &mut n);
            let mut v = vec![DWRITE_LINE_METRICS::default(); n as usize];
            if layout.GetLineMetrics(Some(&mut v), &mut n).is_err() {
                return e.caret;
            }
            v
        };
        let pos = e.u16_at(e.caret);
        let mut start = 0u32;
        for (i, l) in lines.iter().enumerate() {
            let next = start + l.length;
            let last = i + 1 == lines.len();
            if pos < next || last || (pos == next && l.newlineLength == 0 && pos == start + l.length && i + 1 == lines.len()) {
                let p = if end { next - l.newlineLength } else { start };
                return e.byte_at(p);
            }
            start = next;
        }
        e.caret
    }
}
