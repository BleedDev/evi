//! Typing in a plugin's text field: a caret, a selection, the mouse and the clipboard.
use super::{Rect, Ui};
use crate::paint::rich::Paragraph;
use evi_plugin::extensions::Input;
use std::time::Instant;
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

/// `Ui::typing_input` leaves the text of fields that start with "code:" to them
pub(super) const PREFIX: &str = "code:win:";
pub(super) const SHIFT: i32 = 0x10;
const CTRL: i32 = 0x11;
pub(super) const END: u32 = 0x23;
pub(super) const HOME: u32 = 0x24;
pub(super) const LEFT: u32 = 0x25;
pub(super) const UP: u32 = 0x26;
pub(super) const RIGHT: u32 = 0x27;
pub(super) const DOWN: u32 = 0x28;
const DELETE: u32 = 0x2e;
const MAX: usize = 16 * 1024;

pub(super) fn id(window: &str, tag: u32) -> String {
    format!("{PREFIX}{window}:{tag}")
}

/// Whether the field with this id is in that tree
pub(super) fn is_in(id: &str, window: &str) -> bool {
    id.strip_prefix(PREFIX).and_then(|rest| rest.rsplit_once(':')).is_some_and(|(at, _)| at == window)
}

pub(super) fn held(key: i32) -> bool {
    unsafe { GetAsyncKeyState(key) < 0 }
}

/// Byte places in the text
#[derive(Default)]
pub(super) struct Edit {
    caret: usize,
    anchor: usize,
    scroll: (f32, f32),
    clicked: Option<(Instant, usize)>,
    /// Entered and not changed since, with what the plugin had it as then
    entered: Option<String>,
    /// `Style::limit`
    pub(super) limit: u16,
}

fn wide(text: &str, at: usize) -> u32 {
    text.get(..at).map_or(0, |t| t.encode_utf16().count() as u32)
}

fn narrow(text: &str, at: u32) -> usize {
    let mut left = at as usize;
    text.char_indices().find(|(_, c)| if left == 0 { true } else { left = left.saturating_sub(c.len_utf16()); false }).map_or(text.len(), |(i, _)| i)
}

/// The start of `text` that's no longer than `room`
fn fitting(text: &str, room: u32) -> &str {
    let mut left = room as usize;
    let end = text.char_indices().find(|(_, c)| left.checked_sub(c.len_utf16()).map(|rest| left = rest).is_none());
    &text[..end.map_or(text.len(), |(i, _)| i)]
}

fn step(text: &str, at: usize, back: bool, word: bool) -> usize {
    let one = |at: usize| if back { text[..at].char_indices().next_back().map_or(0, |(i, _)| i) } else { text[at..].chars().next().map_or(at, |c| at + c.len_utf8()) };
    if !word {
        return one(at);
    }
    let of_word = |at: usize| if back { text[..at].chars().next_back() } else { text[at..].chars().next() }.map(|c| c.is_alphanumeric());
    let mut at = at;
    while of_word(at) == Some(false) {
        at = one(at);
    }
    while of_word(at) == Some(true) {
        at = one(at);
    }
    at
}

impl Edit {
    pub fn all_of(text: &str) -> Self {
        Self { caret: text.len(), ..Self::default() }
    }

    /// A plugin that empties the field after Enter, to take the next one: what's typed goes too
    pub fn emptied(&mut self, value: &str) -> bool {
        let gone = value.is_empty() && self.entered.as_ref().is_some_and(|had| !had.is_empty());
        if gone {
            *self = Self::default();
        }
        gone
    }

    /// After a frame of typing: whether Enter was pressed, or the text changed
    pub fn note(&mut self, entered: bool, changed: bool, value: &str) {
        if entered {
            self.entered = Some(value.to_string());
        } else if changed {
            self.entered = None;
        }
    }

    fn range(&self) -> std::ops::Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    /// Both ends between two letters of `text`, which may not be the text they were set in
    fn fit(&mut self, text: &str) {
        let between = |at: usize| (0..=at.min(text.len())).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
        (self.caret, self.anchor) = (between(self.caret), between(self.anchor));
    }

    fn put(&mut self, text: &mut String, new: &str) {
        let range = self.range();
        // What doesn't fit any more is left out, as in Chromium
        let new = match self.limit {
            0 => new,
            limit => fitting(new, u32::from(limit).saturating_sub(wide(text, range.start) + wide(&text[range.end..], text.len() - range.end))),
        };
        if text.len() - range.len() + new.len() > MAX {
            return;
        }
        let at = range.start + new.len();
        text.replace_range(range, new);
        (self.caret, self.anchor) = (at, at);
    }

    fn to(&mut self, at: usize, select: bool) {
        self.caret = at;
        if !select {
            self.anchor = at;
        }
    }

    /// The keys that move; the lines of a taller field need the text as it's drawn
    fn key(&mut self, text: &mut String, key: u32, shift: bool, ctrl: bool, p: Option<&Paragraph>) {
        let range = self.range();
        match key {
            LEFT | RIGHT if !range.is_empty() && !shift => self.to(if key == LEFT { range.start } else { range.end }, false),
            LEFT | RIGHT => self.to(step(text, self.caret, key == LEFT, ctrl), shift),
            HOME => self.to(if ctrl { 0 } else { text[..self.caret].rfind('\n').map_or(0, |i| i + 1) }, shift),
            END => self.to(if ctrl { text.len() } else { text[self.caret..].find('\n').map_or(text.len(), |i| self.caret + i) }, shift),
            UP | DOWN => {
                let Some(p) = p else { return };
                let at = self.caret_at(p, text);
                let y = at.y + if key == UP { -at.h / 2.0 } else { at.h * 1.5 };
                let to = if y < 0.0 { 0 } else if y > p.h { text.len() } else { place(p, text, at.x, y) };
                self.to(to, shift);
            }
            DELETE => {
                if range.is_empty() {
                    self.anchor = step(text, self.caret, false, ctrl);
                }
                self.put(text, "");
            }
            _ => {}
        }
    }

    /// Where the caret is in the text as drawn
    pub fn caret_at(&self, p: &Paragraph, text: &str) -> Rect {
        let (x, top) = spot(p, wide(text, self.caret));
        Rect::new(x, top - spot(p, 0).1 + p.letters.0, 1.0, p.letters.1)
    }

    pub fn selected(&self, p: &Paragraph, text: &str) -> Vec<Rect> {
        let range = self.range();
        if range.is_empty() {
            return vec![];
        }
        let (from, to) = (wide(text, range.start), wide(text, range.end));
        let mut found = vec![DWRITE_HIT_TEST_METRICS::default(); 64];
        let mut n = 0;
        let _ = unsafe { p.layout.HitTestTextRange(from, to - from, 0.0, 0.0, Some(&mut found), &mut n) };
        let first = spot(p, 0).1;
        found.into_iter().take(n as usize).map(|m| Rect::new(m.left, m.top - first + p.letters.0, m.width, p.letters.1)).collect()
    }

    /// How far the text is scrolled so the caret shows. `around` is the space over and under the lines of a taller
    /// field, which scrolls with them.
    pub fn show_caret(&mut self, p: &Paragraph, text: &str, r: Rect, around: Option<(f32, f32)>) -> (f32, f32) {
        self.fit(text);
        let at = self.caret_at(p, text);
        self.scroll = match around {
            Some((over, under)) => (0.0, reveal(self.scroll.1, (over + at.y, over + at.bottom()), over + r.h + under, over + p.h + under)),
            None => (reveal(self.scroll.0, (at.x, at.x + 1.0), r.w, p.natural + 1.0), 0.0),
        };
        self.scroll
    }
}

/// How far along a letter starts, and DirectWrite's top of its line: the font's own ascent over the baseline, so
/// even the first line's isn't 0
fn spot(p: &Paragraph, at: u32) -> (f32, f32) {
    let (mut x, mut y, mut m) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
    let _ = unsafe { p.layout.HitTestTextPosition(at, false, &mut x, &mut y, &mut m) };
    (x, m.top)
}

/// The least scrolling that shows a stretch in `room`, of `all` there is
fn reveal(scroll: f32, (from, to): (f32, f32), room: f32, all: f32) -> f32 {
    scroll.max(to - room).min(from).clamp(0.0, (all - room).max(0.0))
}

fn place(p: &Paragraph, text: &str, x: f32, y: f32) -> usize {
    let (mut after, mut inside, mut m) = (BOOL(0), BOOL(0), DWRITE_HIT_TEST_METRICS::default());
    let _ = unsafe { p.layout.HitTestPoint(x, y, &mut after, &mut inside, &mut m) };
    narrow(text, m.textPosition + if after.as_bool() { m.length } else { 0 })
}

impl Ui {
    /// This frame's mouse, keys and characters. `started`: this press is on the field.
    pub(super) fn edit_field(&mut self, edit: &mut Edit, text: &mut String, p: Option<&Paragraph>, r: Rect, multiline: bool, started: bool) -> Option<Input> {
        edit.fit(text);
        let pressed_here = self.press_at.0 >= r.x - 40.0 && self.press_at.0 < r.right() + 40.0 && self.press_at.1 >= r.y - 20.0 && self.press_at.1 < r.bottom() + 20.0;
        if let (Some(p), Some((x, y))) = (p, self.mouse.filter(|_| started || self.down && pressed_here)) {
            let top = if multiline { r.y } else { r.y + (r.h - p.h) / 2.0 };
            let at = place(p, text, x - r.x + edit.scroll.0, y - top + edit.scroll.1);
            if started {
                let twice = edit.clicked.is_some_and(|(when, was)| was == at && when.elapsed().as_millis() < 500);
                edit.clicked = Some((Instant::now(), at));
                edit.to(at, held(SHIFT));
                if twice {
                    (edit.anchor, edit.caret) = (step(text, at, true, true), step(text, at, false, true));
                }
                self.caret_t = 0.0;
            } else if edit.clicked.is_some_and(|(_, was)| was != at) {
                edit.to(at, true);
            }
        }
        let (shift, ctrl) = (held(SHIFT), held(CTRL));
        for key in std::mem::take(&mut self.input.keys) {
            edit.key(text, key, shift, ctrl, p);
            self.caret_t = 0.0;
        }
        let mut sent = None;
        for c in self.input.chars.clone() {
            match c {
                '\u{8}' | '\u{7f}' => {
                    if edit.range().is_empty() {
                        edit.anchor = step(text, edit.caret, true, c == '\u{7f}');
                    }
                    edit.put(text, "");
                }
                '\u{1}' => (edit.anchor, edit.caret) = (0, text.len()),
                '\u{3}' | '\u{18}' if !edit.range().is_empty() => {
                    crate::tabs::advanced::set_clipboard(&text[edit.range()]);
                    if c == '\u{18}' {
                        edit.put(text, "");
                    }
                }
                '\u{16}' => {
                    let pasted = super::clipboard().replace("\r\n", "\n");
                    edit.put(text, &if multiline { pasted } else { pasted.replace(['\r', '\n'], " ") });
                }
                '\r' if multiline => edit.put(text, "\n"),
                '\r' => sent = Some(Input::Submit(text.clone())),
                c if !c.is_control() => edit.put(text, c.encode_utf8(&mut [0; 4])),
                _ => {}
            }
        }
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::rich::{Span, Type};

    #[test]
    fn a_selection_from_another_field_doesnt_start_inside_a_letter() {
        let mut edit = Edit { caret: 1, anchor: 1, ..Edit::default() };
        let mut text = "\u{1f600}b".to_string();
        edit.fit(&text);
        edit.to(text.len(), true);
        edit.put(&mut text, "c");
        assert_eq!((text.as_str(), edit.caret, edit.anchor), ("c", 1, 1));
        let mut long = Edit { caret: 9, anchor: 2, ..Edit::default() };
        long.fit("a\u{e9}");
        assert_eq!((long.caret, long.anchor), (3, 1));
    }

    #[test]
    fn a_plugin_empties_its_field_only_after_enter() {
        let mut e = Edit { caret: 3, anchor: 3, ..Edit::default() };
        e.note(false, true, "");
        assert!(!e.emptied(""), "it hasn't heard yet what's typed");
        e.note(true, false, "123");
        e.note(false, false, "123");
        assert!(!e.emptied("123") && e.emptied("") && e.caret == 0);
        assert!(!e.emptied(""), "once");
        e.note(true, false, "123");
        e.note(false, true, "123");
        assert!(!e.emptied(""), "typed on");
    }

    #[test]
    fn a_full_field_takes_no_more() {
        let mut edit = Edit { limit: 4, ..Edit::all_of("abc") };
        let mut text = String::from("abc");
        edit.put(&mut text, "wxyz\u{1f600}");
        assert_eq!(text, "wxyz", "over what was selected");
        edit.to(1, false);
        edit.put(&mut text, "-");
        assert_eq!((text.as_str(), edit.caret), ("wxyz", 1));
        edit.to(4, true);
        edit.put(&mut text, "ab\u{1f600}");
        assert_eq!(text, "wab", "half a letter doesn't fit");
    }

    #[test]
    fn keys_move_and_edit_by_letters_and_words() {
        let mut text = String::from("Größe 42, ok");
        let mut e = Edit::all_of(&text);
        assert_eq!(e.range(), 0..text.len(), "a field reached with Tab is selected");
        let mut press = |e: &mut Edit, text: &mut String, key, shift, ctrl| e.key(text, key, shift, ctrl, None);
        press(&mut e, &mut text, 0x25, false, false);
        assert_eq!((e.caret, e.anchor), (0, 0), "to the start of what was selected");
        press(&mut e, &mut text, 0x27, false, true);
        assert_eq!(e.caret, "Größe".len());
        press(&mut e, &mut text, 0x27, true, true);
        assert_eq!(&text[e.range()], " 42");
        press(&mut e, &mut text, 0x2e, false, false);
        assert_eq!(text, "Größe, ok");
        press(&mut e, &mut text, 0x25, false, false);
        press(&mut e, &mut text, 0x25, false, false);
        e.put(&mut text, "\u{1f600}");
        assert_eq!(text, "Grö\u{1f600}ße, ok");
        assert_eq!((wide(&text, e.caret), narrow(&text, 5)), (5, e.caret));
        press(&mut e, &mut text, 0x24, true, false);
        e.put(&mut text, "x");
        assert_eq!(text, "xße, ok");
        press(&mut e, &mut text, 0x23, false, false);
        press(&mut e, &mut text, 0x2e, false, false);
        assert_eq!((text.as_str(), e.caret), ("xße, ok", text.len()));
        e.put(&mut text, &"a".repeat(MAX));
        assert_eq!(text, "xße, ok", "too long");
    }

    /// A field 82 px high with a border of 1 and a padding of 10, lines of 20 and letters of 21: where Chromium 159
    /// scrolls it to as eight lines are typed, then up through them
    #[test]
    fn a_taller_field_scrolls_as_in_chromium() {
        let Some((_canvas, ui)) = (unsafe { crate::ui::window_tests::bare() }) else { return };
        let kind = Type { size: 16.0, weight: 400, line: 20.0, mono: false, italic: false, tabular: false, spacing: 0.0, balance: false, pretty: false };
        let drawn = |text: &str| ui.p.paragraph(&[Span { text, ..Span::default() }], &kind, 200.0, 0, 0.0).unwrap();
        assert_eq!(drawn("x").letters, (-1.0, 21.0));
        let show = |e: &mut Edit, text: &str| e.show_caret(&drawn(text), text, Rect::new(0.0, 0.0, 200.0, 60.0), Some((10.0, 10.0))).1;
        let (mut e, mut text) = (Edit::default(), String::new());
        let typed: Vec<f32> = (0..8).map(|n| { e.put(&mut text, if n == 0 { "x" } else { "\nx" }); show(&mut e, &text) }).collect();
        assert_eq!(typed, [0.0, 0.0, 0.0, 10.0, 30.0, 50.0, 70.0, 90.0]);
        let p = drawn(&text);
        let up: Vec<f32> = (0..8).map(|_| { e.key(&mut text, UP, false, false, Some(&p)); show(&mut e, &text) }).collect();
        assert_eq!(up, [90.0, 90.0, 89.0, 69.0, 49.0, 29.0, 9.0, 9.0]);
    }
}
