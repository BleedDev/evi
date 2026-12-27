//! Drawing for Evi's pages: shapes, and text in gg sans (read straight from Phoenix's image, where
//! Discord embeds it), in Phoenix's own colours. Coordinates are CSS pixels: the target's scale
//! carries Phoenix's display scale and zoom.
//!
//! Windows draws with Direct2D and DirectWrite (d2d.rs), other systems into memory (soft.rs). Both
//! `Painter`s, their `Layout`s and `Bitmap`s have the same methods.

use std::collections::HashMap;

#[cfg(windows)]
mod d2d;
#[cfg(not(windows))]
mod soft;
mod theme;
#[cfg(all(test, windows))]
pub(crate) use d2d::tests;
#[cfg(windows)]
pub use d2d::{Bitmap, Canvas, Layout, Painter};
#[cfg(not(windows))]
pub use soft::{Bitmap, Canvas, Layout, Painter};
pub use theme::{appearance, drawn_theme, recolour, stale, theme_drawn, tokens};

pub mod rich;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
}

/// Straight (non-premultiplied) RGBA, 0..1
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colour(pub [f32; 4]);

impl Colour {
    pub const TRANSPARENT: Colour = Colour([0.0; 4]);
    pub fn hex(s: &str) -> Colour {
        let s = s.trim_start_matches('#');
        let v = |i: usize| u8::from_str_radix(s.get(i..i + 2).unwrap_or("ff"), 16).unwrap_or(255) as f32 / 255.0;
        Colour([v(0), v(2), v(4), if s.len() >= 8 { v(6) } else { 1.0 }])
    }
    pub fn alpha(self, a: f32) -> Colour {
        Colour([self.0[0], self.0[1], self.0[2], self.0[3] * a])
    }
    /// `self` blended over `other` at `t` (0 = other, 1 = self)
    pub fn mix(self, other: Colour, t: f32) -> Colour {
        let m = |i: usize| other.0[i] + (self.0[i] - other.0[i]) * t;
        Colour([m(0), m(1), m(2), m(3)])
    }
}

/// Phoenix's colour tokens (Discord's CSS variable names) for the theme in use.
#[derive(Clone, Default)]
pub struct Tokens(HashMap<String, Colour>);

impl Tokens {
    pub fn get(&self, name: &str) -> Colour {
        self.0.get(name).copied().unwrap_or(Colour([1.0, 0.0, 1.0, 1.0]))
    }
    pub fn maybe(&self, name: &str) -> Option<Colour> {
        self.0.get(name).copied()
    }

    pub fn or(&self, name: &str, fallback: &str) -> Colour {
        self.0.get(name).copied().unwrap_or_else(|| self.get(fallback))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Font {
    Sans,
    Mono,
}

pub struct TextStyle {
    pub size: f32,
    pub weight: u16,
    pub font: Font,
    pub colour: Colour,
    /// Line height in px (0: the font's own)
    pub line: f32,
}

impl TextStyle {
    pub fn new(size: f32, weight: u16, colour: Colour) -> TextStyle {
        TextStyle { size, weight, font: Font::Sans, colour, line: 0.0 }
    }
    pub fn mono(mut self) -> TextStyle {
        self.font = Font::Mono;
        self
    }
    pub fn line(mut self, line: f32) -> TextStyle {
        self.line = line;
        self
    }
}

/// (x, y) goes to (x * 0 + y * 2 + 4, x * 1 + y * 3 + 5)
pub type Transform = [f32; 6];

pub const IDENTITY: Transform = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `s` times as big, (cx, cy) staying where it is
pub fn scaled(s: f32, cx: f32, cy: f32) -> Transform {
    [s, 0.0, 0.0, s, cx - s * cx, cy - s * cy]
}

/// (x, y) further
pub const fn moved(x: f32, y: f32) -> Transform {
    [1.0, 0.0, 0.0, 1.0, x, y]
}

/// Turned clockwise about (cx, cy)
pub fn turned(degrees: f32, cx: f32, cy: f32) -> Transform {
    let (sin, cos) = degrees.to_radians().sin_cos();
    [cos, sin, -sin, cos, cx - cx * cos + cy * sin, cy - cx * sin - cy * cos]
}

/// `a`, then `b`
pub fn then(a: &Transform, b: &Transform) -> Transform {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// Where a gradient's stops 0 and 1 are
#[derive(Clone, Copy, Debug)]
pub enum Gradient {
    /// From (x0, y0) to (x1, y1)
    Linear(f32, f32, f32, f32),
    /// From the middle (cx, cy) out to an ellipse with these radii
    Radial(f32, f32, f32, f32),
}

/// Where a part of a laid out text is, from the layout's top left. Texts are counted in UTF-16 units
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hit {
    pub start: u32,
    pub length: u32,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// A line of a laid out text, `newline` of its UTF-16 units being the line break at its end
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Line {
    pub length: u32,
    pub newline: u32,
}

#[cfg(test)]
mod transform_tests {
    use super::*;

    fn at(t: &Transform, x: f32, y: f32) -> (f32, f32) {
        ((x * t[0] + y * t[2] + t[4]).round(), (x * t[1] + y * t[3] + t[5]).round())
    }

    #[test]
    fn evis_page_and_menus_are_never_see_through() {
        let glass = Colour([0.1, 0.2, 0.3, 0.4]);
        let of = |names: &[&str]| crate::ui::Dl::new(&Tokens(names.iter().map(|n| (n.to_string(), glass)).collect()));
        let c = of(&["background-base-low", "background-surface-higher"]);
        assert_eq!([c.pane, c.popout].map(|c| c.0), [[0.1, 0.2, 0.3, 1.0]; 2]);
        assert_eq!(of(&["background-surface-high"]).popout.0, [0.1, 0.2, 0.3, 1.0]);
    }

    #[test]
    fn transforms_keep_their_middle_and_follow_each_other() {
        assert_eq!(at(&scaled(2.0, 10.0, 20.0), 10.0, 20.0), (10.0, 20.0));
        assert_eq!(at(&scaled(2.0, 10.0, 20.0), 11.0, 21.0), (12.0, 22.0));
        // A quarter turn clockwise (y goes down): right of the middle goes below it
        assert_eq!(at(&turned(90.0, 10.0, 20.0), 15.0, 20.0), (10.0, 25.0));
        let both = then(&turned(90.0, 0.0, 0.0), &scaled(3.0, 0.0, 0.0));
        assert_eq!(at(&both, 1.0, 0.0), (0.0, 3.0));
    }
}
