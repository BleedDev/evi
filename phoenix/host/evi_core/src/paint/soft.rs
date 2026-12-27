//! Drawing into memory, where there's no Direct2D: the same methods as d2d.rs, the same look.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno;

use super::{Colour, Gradient, Rect, TextStyle, Transform, IDENTITY};
use crate::scan::Image;
use crate::svgpath::Pen as _;
use fonts::Fonts;
use picture::Picture;
use shape::{between, over, pack, times, Area, Mask, Paint, Part, Pixels, Round, Shape};

mod emoji;
mod fonts;
mod picture;
pub mod rich;
mod shape;
mod text;

pub use text::Layout;

/// Glyphs and icons kept as they were drawn. When there are more, all are forgotten
const KEPT: usize = 12_000;

/// A picture to draw with. Clones are the same one
#[derive(Clone)]
pub struct Bitmap(Rc<Picture>);

impl Bitmap {
    pub fn size(&self) -> (f32, f32) {
        (self.0.w as f32, self.0.h as f32)
    }

    /// A blurred copy; `spread` is the blur's standard deviation in the picture's own pixels
    pub fn blurred(&self, spread: f32) -> Bitmap {
        let mut px = self.0.px.clone();
        picture::blur(&mut px, self.0.w, self.0.h, spread);
        Bitmap(Rc::new(Picture::from(self.0.w, self.0.h, px)))
    }
}

/// A glyph as drawn: in the text's colour, or with colours of its own
enum Drawn {
    Mask(Mask),
    Picture { left: i32, top: i32, w: u32, h: u32, px: Vec<u32> },
}

/// A glyph's face, number, size in pixels, part of a pixel (in quarters) and whether it's slanted
type GlyphKey = (usize, u16, u32, u8, bool);
/// A path, how it's filled, its scale and turn, and its part of a pixel (in sixteenths)
type PathKey = (u64, bool, [u32; 4], u8, u8);

/// A `push_layer` or `push_rounded` that wasn't popped yet
struct Layer {
    area: Area,
    /// What was there before
    before: Vec<u32>,
    how: How,
    /// How many clips there were
    clips: usize,
}

enum How {
    Opacity(u32),
    Shape(Shape),
    /// Where the mask is, at this opacity
    Cut(Mask, u32),
    /// Only a clip
    Plain,
}

pub struct Painter {
    /// A transform under everything drawn (the whole page following Phoenix's settings animation);
    /// widgets set theirs through `set_transform`, which keeps it
    pub base: Cell<Transform>,
    transform: Cell<Transform>,
    /// From CSS pixels to the target's
    device: Cell<Transform>,
    scale: Cell<f32>,
    target: RefCell<Pixels>,
    clips: RefCell<Vec<Area>>,
    layers: RefCell<Vec<Layer>>,
    /// Memory of layers that were popped
    spare: RefCell<Vec<Vec<u32>>>,
    text: Rc<text::Engine>,
    scaler: RefCell<ScaleContext>,
    glyphs: RefCell<HashMap<GlyphKey, Option<Rc<Drawn>>>>,
    paths: RefCell<HashMap<PathKey, Rc<Mask>>>,
    levels: RefCell<HashMap<u32, Rc<[u8; 256]>>>,
    shadows: RefCell<Vec<(rich::Cast, Rc<Mask>)>>,
    shapes: RefCell<HashMap<String, Option<Rc<rich::Shape>>>>,
}

/// A picture to draw onto in place of the window: there are none here
#[derive(Clone, Copy)]
pub enum Canvas {}

impl Painter {
    pub fn turn_to(&self, canvas: &Canvas, _x: f32, _y: f32) -> Canvas {
        *canvas
    }

    pub fn turn_back(&self, was: Canvas) {
        match was {}
    }

    pub fn new(img: &Image) -> Result<Painter, String> {
        let own = unsafe { super::theme::fonts(img) };
        crate::log(&format!("pages: {} of Discord's fonts loaded from Phoenix", own.len()));
        Ok(Painter::with(&own))
    }

    pub(crate) fn with(own: &[&'static [u8]]) -> Painter {
        Painter {
            base: Cell::new(IDENTITY),
            transform: Cell::new(IDENTITY),
            device: Cell::new(IDENTITY),
            scale: Cell::new(1.0),
            target: RefCell::default(),
            clips: RefCell::default(),
            layers: RefCell::default(),
            spare: RefCell::default(),
            text: Rc::new(text::Engine::new(Fonts::new(own))),
            scaler: RefCell::new(ScaleContext::new()),
            glyphs: RefCell::default(),
            paths: RefCell::default(),
            levels: RefCell::default(),
            shadows: RefCell::default(),
            shapes: RefCell::default(),
        }
    }

    /// Starts a frame of `width` x `height` pixels, empty (see-through); `scale` of them are a CSS pixel
    pub fn begin(&self, width: u32, height: u32, scale: f32) {
        // (Nothing has a window larger than this; more would only end in no memory)
        let (width, height) = (width.min(16_384), height.min(16_384));
        let mut t = self.target.borrow_mut();
        (t.w, t.h) = (width, height);
        t.px.clear();
        t.px.resize(width as usize * height as usize, 0);
        // (all of it to begin with: `visible` is asked while the target is being drawn on)
        *self.clips.borrow_mut() = vec![t.area()];
        self.layers.borrow_mut().clear();
        self.scale.set(scale);
        self.text.next_frame();
        let (mut glyphs, mut paths) = (self.glyphs.borrow_mut(), self.paths.borrow_mut());
        if glyphs.len() > KEPT || paths.len() > KEPT {
            glyphs.clear();
            paths.clear();
        }
        drop((glyphs, paths));
        self.set_transform(&IDENTITY);
    }

    pub fn end(&self) {
        while !self.layers.borrow().is_empty() {
            self.pop_layer();
        }
    }

    /// The finished frame: rows of BGRA (premultiplied) without gaps, width, height
    pub fn pixels(&self, f: &mut dyn FnMut(&[u8], u32, u32)) {
        let t = self.target.borrow();
        // A u32 on x64 and arm64 has its lowest byte first: blue
        let bytes = unsafe { std::slice::from_raw_parts(t.px.as_ptr() as *const u8, t.px.len() * 4) };
        f(bytes, t.w, t.h);
    }

    pub(crate) fn set_families(&mut self, families: Option<[String; 2]>) {
        if self.text.fonts.borrow_mut().choose(families) {
            self.text.forget();
        }
    }

    /// Lays out `text` in a `max_w` x `max_h` box. With a line height, lines are spaced as CSS
    /// spaces them (the glyphs centred in each line box). Text that doesn't fit ends in an ellipsis.
    pub fn layout_box(&self, text: &str, s: &TextStyle, max_w: f32, max_h: f32, wrap: bool) -> (Layout, f32, f32) {
        let layout = self.text.layout(text, s, max_w, max_h, wrap);
        let (w, h) = layout.size();
        (layout, w.min(max_w), h.min(max_h))
    }

    pub fn layout(&self, text: &str, s: &TextStyle, max_w: f32, wrap: bool) -> (Layout, f32, f32) {
        self.layout_box(text, s, max_w, 10_000.0, wrap)
    }

    pub fn measure(&self, text: &str, s: &TextStyle) -> f32 {
        self.layout(text, s, 10_000.0, false).1
    }

    /// Draws text with its top-left at (x, y); returns (width, height).
    pub fn text(&self, text: &str, x: f32, y: f32, max_w: f32, s: &TextStyle, wrap: bool) -> (f32, f32) {
        self.text_box(text, x, y, max_w, 10_000.0, s, wrap)
    }

    /// At most `lines` lines, the last cut with an ellipsis (CSS line-clamp)
    pub fn text_lines(&self, text: &str, x: f32, y: f32, max_w: f32, s: &TextStyle, lines: usize) -> (f32, f32) {
        let line = if s.line > 0.0 { s.line } else { self.text.natural(s).0 };
        self.text_box(text, x, y, max_w, line * lines as f32 + 0.5, s, true)
    }

    pub fn text_box(&self, text: &str, x: f32, y: f32, max_w: f32, max_h: f32, s: &TextStyle, wrap: bool) -> (f32, f32) {
        let (layout, w, h) = self.layout_box(text, s, max_w, max_h, wrap);
        self.draw_layout(&layout, x, y, s.colour);
        (w, h)
    }

    pub fn draw_layout(&self, layout: &Layout, x: f32, y: f32, c: Colour) {
        let (w, h) = layout.room();
        self.draw_within(layout, x, y, c, &[], &self.visible().cut(&self.device_area(&Rect::new(x, y, w, h))));
    }

    /// `parts` are drawn in colours of their own
    fn draw_within(&self, layout: &Layout, x: f32, y: f32, c: Colour, parts: &[(Range<u32>, Colour)], clip: &Area) {
        let (m, clip) = (self.device.get(), *clip);
        if clip.empty() {
            return;
        }
        // Text is only ever moved and scaled, not turned
        let (sx, sy) = (m[0].hypot(m[1]), m[2].hypot(m[3]));
        let fonts = self.text.fonts.borrow();
        let mut target = self.target.borrow_mut();
        let own = (pack([c.0[0], c.0[1], c.0[2], c.0[3]]), self.levels(c));
        let y_of = |v: f32| m[5] + (y + v) * sy;
        let size = layout.size_of_font() * sy;
        if !(0.5..2000.0).contains(&size) {
            return;
        }
        layout.runs(
            // (Accents reach out of their line)
            |top, bottom| y_of(top) - size < clip.b as f32 && y_of(bottom) + size > clip.t as f32,
            |run| {
                let own_colour = run.start.and_then(|at| parts.iter().find(|(r, _)| r.contains(&at))).map(|p| p.1);
                let tint = own_colour.or(run.tint).map(|c| (pack(c.0), self.levels(c)));
                let (colour, levels) = tint.as_ref().unwrap_or(&own);
                let baseline = y_of(run.baseline).round();
                for g in run.glyphs {
                    let gx = m[4] + (x + run.x + g.x) * sx;
                    if gx > clip.r as f32 + size || gx < clip.l as f32 - 3.0 * size {
                        continue;
                    }
                    let quarter = (gx * 4.0).round() as i64;
                    let (px, part) = (quarter.div_euclid(4) as i32, quarter.rem_euclid(4) as u8);
                    let py = (baseline + g.y * sy).round() as i32;
                    let Some(glyph) = self.glyph(&fonts, run.face, g.id, run.size * sy, part, run.slanted) else { continue };
                    match &*glyph {
                        Drawn::Mask(mask) => target.mask(mask, px, py, *colour, &clip, Some(levels)),
                        Drawn::Picture { left, top, w, h, px: own } => {
                            let (l, t) = (px + left, py + top);
                            let a = Area { l, t, r: l + *w as i32, b: t + *h as i32 }.cut(&clip);
                            if a.empty() {
                                continue;
                            }
                            let opacity = c.0[3];
                            for y in a.t..a.b {
                                let from = (y - t) as usize * *w as usize + (a.l - l) as usize;
                                for (d, s) in target.row(y, a.l, a.r).iter_mut().zip(&own[from..]) {
                                    *d = over(*d, picture::faded(*s, opacity));
                                }
                            }
                        }
                    }
                }
            },
        );
    }

    /// A glyph as it's drawn at `size` pixels, `part` quarters of a pixel to the right
    fn glyph(&self, fonts: &Fonts, face: usize, id: u16, size: f32, part: u8, slanted: bool) -> Option<Rc<Drawn>> {
        let key = (face, id, size.to_bits(), part, slanted);
        if let Some(g) = self.glyphs.borrow().get(&key) {
            return g.clone();
        }
        let drawn = || {
            let f = fonts.face(face)?;
            let mut context = self.scaler.borrow_mut();
            if let Some((left, top, w, h, px)) = emoji::draw(&mut context, f.font, id, size, part as f32 / 4.0) {
                return Some(Rc::new(Drawn::Picture { left, top, w, h, px }));
            }
            let mut scaler = context.builder(f.font).size(size).hint(true).variations(f.settings()).build();
            let mut render = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline]);
            render.offset(zeno::Vector::new(part as f32 / 4.0, 0.0));
            if slanted {
                // As far as DirectWrite leans a font that has no italic
                render.transform(Some(zeno::Transform::skew(zeno::Angle::from_degrees(20.0), zeno::Angle::ZERO)));
            }
            if f.bolder {
                render.embolden(size / 48.0);
            }
            let img = render.render(&mut scaler, id)?;
            let p = img.placement;
            let (left, top) = (p.left, -p.top);
            Some(Rc::new(match img.content {
                Content::Mask => Drawn::Mask(Mask { left, top, w: p.width, h: p.height, cover: img.data }),
                // Its own colours, red first; at the font's own size when it only has pictures of them
                _ => {
                    let px: Vec<u32> = img.data.chunks_exact(4).map(|c| pack([c[0], c[1], c[2], c[3]].map(|v| v as f32 / 255.0))).collect();
                    if px.len() < p.width as usize * p.height as usize {
                        return None;
                    }
                    Drawn::Picture { left, top, w: p.width, h: p.height, px }
                }
            }))
        };
        let g = drawn();
        self.glyphs.borrow_mut().insert(key, g.clone());
        g
    }

    /// How DirectWrite makes text of this colour a bit stronger or lighter, so it reads the same on
    /// dark and light: for each amount covered, the amount drawn
    fn levels(&self, c: Colour) -> Rc<[u8; 256]> {
        let [r, g, b, _] = c.0.map(|v| v.clamp(0.0, 1.0));
        let key = pack([r, g, b, 1.0]);
        if let Some(l) = self.levels.borrow().get(&key) {
            return l.clone();
        }
        // Gamma 1.8 and an enhanced contrast of 1, as Windows sets them for text without ClearType
        let contrast = ((0.30 * r + 0.59 * g + 0.11 * b) * -4.0 + 3.0).clamp(0.0, 1.0);
        const N13: f32 = 65536.0 / (255.0 * 255.0);
        const N24: f32 = 256.0 / 255.0;
        let [p, q, s, t] = [0.1469 * N13, -0.8911 * N24, 1.4644 * N13, -0.3234 * N24];
        let light = 0.25 * r + 0.5 * g + 0.25 * b;
        let levels = Rc::new(std::array::from_fn(|i| {
            let a = i as f32 / 255.0;
            let a = a * (contrast + 1.0) / (a * contrast + 1.0);
            let a = a + a * (1.0 - a) * ((p * light + q) * a + (s * light + t));
            (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        }));
        let mut kept = self.levels.borrow_mut();
        if kept.len() > 500 {
            kept.clear();
        }
        kept.insert(key, levels.clone());
        levels
    }

    /// A part of the text in a colour of its own
    pub fn tint(&self, layout: &Layout, c: Colour, start: u32, length: u32) {
        layout.tint(c, start, length);
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Colour) {
        self.paint(r, radius, &mut Paint::Solid(pack(c.0)));
    }

    /// `r` with round corners, filled
    fn paint(&self, r: Rect, radius: f32, paint: &mut Paint) {
        let clip = self.visible();
        if let Some(outer) = self.round(&r, radius) {
            self.target.borrow_mut().fill(&Shape { outer, inner: None }, &clip, paint);
        } else {
            // Turned
            let p = outline(&r, radius);
            let mask = self.drawn_path(&p[..], zeno::Fill::NonZero, &self.device.get());
            self.through(&mask, &clip, paint);
        }
    }

    /// Fills where a mask is
    fn through(&self, mask: &Mask, clip: &Area, paint: &mut Paint) {
        let mut target = self.target.borrow_mut();
        let f = match paint {
            Paint::Solid(c) => return target.mask(mask, 0, 0, *c, clip, None),
            Paint::Rows(f) => f,
        };
        let (l, t) = (mask.left, mask.top);
        let a = Area { l, t, r: l + mask.w as i32, b: t + mask.h as i32 }.cut(clip);
        if a.empty() {
            return;
        }
        let mut own = vec![0; a.width()];
        for y in a.t..a.b {
            f(a.l, y, &mut own);
            let from = (y - t) as usize * mask.w as usize + (a.l - l) as usize;
            for ((d, s), m) in target.row(y, a.l, a.r).iter_mut().zip(&own).zip(&mask.cover[from..]) {
                *d = over(*d, times(*s, *m as u32));
            }
        }
    }

    pub fn stroke(&self, r: Rect, radius: f32, width: f32, c: Colour) {
        // Half of the line is on each side of its middle, which is what has the radius
        let half = width / 2.0;
        let bend = if radius > 0.0 { radius.min((r.w - width) / 2.0).min((r.h - width) / 2.0).max(0.0) } else { 0.0 };
        let hole = r.inset(width, width);
        let outer = self.round(&r, if bend > 0.0 { bend + half } else { 0.0 });
        let inner = if hole.w > 0.0 && hole.h > 0.0 { self.round(&hole, (bend - half).max(0.0)) } else { None };
        let Some(outer) = outer else {
            let mut both = outline(&r, bend + half);
            both.extend(outline(&hole, (bend - half).max(0.0)));
            let mask = self.drawn_path(&both[..], zeno::Fill::EvenOdd, &self.device.get());
            return self.put(&mask, 0, 0, c);
        };
        let clip = self.visible();
        self.target.borrow_mut().fill(&Shape { outer, inner }, &clip, &mut Paint::Solid(pack(c.0)));
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: Colour) {
        self.fill(Rect::new(cx - r, cy - r, 2.0 * r, 2.0 * r), r, c);
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: Colour) {
        let long = (x1 - x0).hypot(y1 - y0);
        if long <= 0.0 {
            return;
        }
        if x0 == x1 {
            return self.fill(Rect::new(x0 - width / 2.0, y0.min(y1), width, long), 0.0, c);
        }
        if y0 == y1 {
            return self.fill(Rect::new(x0.min(x1), y0 - width / 2.0, long, width), 0.0, c);
        }
        let (nx, ny) = (-(y1 - y0) / long * width / 2.0, (x1 - x0) / long * width / 2.0);
        use zeno::Command::*;
        let p = [MoveTo([x0 + nx, y0 + ny].into()), LineTo([x1 + nx, y1 + ny].into()), LineTo([x1 - nx, y1 - ny].into()), LineTo([x0 - nx, y0 - ny].into()), Close];
        let mask = self.drawn_path(&p[..], zeno::Fill::NonZero, &self.device.get());
        self.put(&mask, 0, 0, c);
    }

    /// One of Evi's icons (icons.rs, 24x24 SVG paths) scaled to `size` at (x, y).
    pub fn icon(&self, name: &str, x: f32, y: f32, size: f32, c: Colour) {
        let Some((even_odd, paths)) = crate::icons::get(name) else { return };
        for path in paths {
            self.path(path, even_odd, x, y, size, c);
        }
    }

    pub fn path(&self, path: &str, even_odd: bool, x: f32, y: f32, size: f32, c: Colour) {
        let k = size / 24.0;
        let m = super::then(&[k, 0.0, 0.0, k, x, y], &self.device.get());
        // Kept for each sixteenth of a pixel it's at
        let place = |v: f32| {
            let v = (v * 16.0).round() as i64;
            (v.div_euclid(16) as i32, v.rem_euclid(16) as u8)
        };
        let ((px, fx), (py, fy)) = (place(m[4]), place(m[5]));
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        let key = (h.finish(), even_odd, [m[0], m[1], m[2], m[3]].map(f32::to_bits), fx, fy);
        let known = self.paths.borrow().get(&key).cloned();
        let mask = known.unwrap_or_else(|| {
            let at = [m[0], m[1], m[2], m[3], fx as f32 / 16.0, fy as f32 / 16.0];
            let mut parts = Pen::default();
            crate::svgpath::build(path, &mut parts);
            let mask = Rc::new(self.drawn_path(&parts.0[..], if even_odd { zeno::Fill::EvenOdd } else { zeno::Fill::NonZero }, &at));
            self.paths.borrow_mut().insert(key, mask.clone());
            mask
        });
        self.put(&mask, px, py, c);
    }

    fn put(&self, mask: &Mask, x: i32, y: i32, c: Colour) {
        let clip = self.visible();
        self.target.borrow_mut().mask(mask, x, y, pack(c.0), &clip, None);
    }

    /// A path as a mask
    fn drawn_path<'a>(&self, path: impl zeno::PathData, style: impl Into<zeno::Style<'a>>, m: &Transform) -> Mask {
        let style = style.into();
        let at = zeno::Transform::new(m[0], m[1], m[2], m[3], m[4], m[5]);
        let area = zeno::bounds(&path, style, Some(at));
        // Nothing of a path is worth more memory than a large screen
        if !(area.width() * area.height() < 64_000_000.0) || !area.min.x.is_finite() {
            return Mask::default();
        }
        let (cover, p) = zeno::Mask::new(&path).style(style).transform(Some(at)).render();
        Mask { left: p.left, top: p.top, w: p.width, h: p.height, cover }
    }

    pub fn clip(&self, r: Rect) {
        let a = self.visible().cut(&self.device_area(&r));
        self.clips.borrow_mut().push(a);
    }

    pub fn unclip(&self) {
        self.clips.borrow_mut().pop();
    }

    /// What isn't clipped away
    fn visible(&self) -> Area {
        self.clips.borrow().last().copied().unwrap_or_else(|| self.target.borrow().area())
    }

    /// The target's pixels whose middles are in `r`
    fn device_area(&self, r: &Rect) -> Area {
        let m = self.device.get();
        let corners = [(r.x, r.y), (r.right(), r.y), (r.x, r.bottom()), (r.right(), r.bottom())].map(|(x, y)| (x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5]));
        let of = |f: fn(f32, f32) -> f32, pick: fn(&(f32, f32)) -> f32| corners.iter().map(pick).reduce(f).unwrap_or(0.0).round() as i32;
        Area { l: of(f32::min, |c| c.0), t: of(f32::min, |c| c.1), r: of(f32::max, |c| c.0), b: of(f32::max, |c| c.1) }
    }

    /// `r` in the target's pixels, unless it's turned
    fn round(&self, r: &Rect, radius: f32) -> Option<Round> {
        let m = self.device.get();
        let straight = m[1].abs() < 1e-5 && m[2].abs() < 1e-5 && m[0] > 0.0 && m[3] > 0.0;
        straight.then(|| Round::new(r.x * m[0] + m[4], r.y * m[3] + m[5], r.right() * m[0] + m[4], r.bottom() * m[3] + m[5], radius * (m[0] + m[3]) / 2.0))
    }

    /// A widget's own transform (`IDENTITY` to undo it), on top of `base`
    pub fn set_transform(&self, m: &Transform) {
        self.transform.set(*m);
        let s = self.scale.get();
        self.device.set(super::then(&super::then(m, &self.base.get()), &[s, 0.0, 0.0, s, 0.0, 0.0]));
    }

    /// The widget's own transform, as `set_transform` left it
    pub fn transform(&self) -> Transform {
        self.transform.get()
    }

    /// Everything until `pop_layer` is drawn at this opacity as one picture, as far as `r` goes
    pub fn push_layer(&self, r: Rect, opacity: f32) {
        let opacity = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let a = self.visible().cut(&self.device_area(&r));
        self.push(a, if opacity == 255 { How::Plain } else { How::Opacity(opacity) });
    }

    /// Everything until `pop_layer` stays inside `r` with these round corners
    pub fn push_rounded(&self, r: Rect, radius: f32) {
        let how = self.round(&r, radius).map_or(How::Plain, |outer| How::Shape(Shape { outer, inner: None }));
        let area = match &how {
            How::Shape(s) => s.area(),
            _ => self.device_area(&r),
        };
        self.push(self.visible().cut(&area), how);
    }

    fn push(&self, area: Area, how: How) {
        let mut before = Vec::new();
        if !matches!(how, How::Plain) && !area.empty() {
            before = self.spare.borrow_mut().pop().unwrap_or_default();
            self.target.borrow().copy(&area, &mut before);
        }
        let mut clips = self.clips.borrow_mut();
        self.layers.borrow_mut().push(Layer { area, before, how, clips: clips.len() });
        clips.push(area);
    }

    /// What was drawn since is brought back towards what was there before. That gives the same colours
    /// as drawing it on its own and laying it over
    pub fn pop_layer(&self) {
        let Some(l) = self.layers.borrow_mut().pop() else { return };
        self.clips.borrow_mut().truncate(l.clips);
        if l.area.empty() {
            return;
        }
        let mut t = self.target.borrow_mut();
        let wide = l.area.width();
        let old = |y: i32| &l.before[(y - l.area.t) as usize * wide..][..wide];
        match l.how {
            How::Plain => {}
            How::Opacity(o) => {
                for y in l.area.t..l.area.b {
                    for (d, b) in t.row(y, l.area.l, l.area.r).iter_mut().zip(old(y)) {
                        *d = between(*b, *d, o);
                    }
                }
            }
            How::Cut(mask, o) => {
                for y in l.area.t..l.area.b {
                    for ((x, d), b) in (l.area.l..).zip(t.row(y, l.area.l, l.area.r)).zip(old(y)) {
                        *d = between(*b, *d, (mask.at(x, y) as u32 * o + 127) / 255);
                    }
                }
            }
            How::Shape(s) => s.rows(&l.area, |y, part| {
                let mut back = |from: i32, to: i32, cover: &mut dyn Iterator<Item = u8>| {
                    let before = &old(y)[(from - l.area.l) as usize..];
                    for ((d, b), a) in t.row(y, from, to).iter_mut().zip(before).zip(cover) {
                        *d = between(*b, *d, a as u32);
                    }
                };
                match part {
                    Part::Edge(x, cover) => back(x, x + cover.len() as i32, &mut cover.iter().copied()),
                    Part::Middle(_, _, 255) => {}
                    Part::Middle(from, to, a) => back(from, to, &mut std::iter::repeat(a)),
                }
            }),
        }
        let mut spare = self.spare.borrow_mut();
        if spare.len() < 4 {
            spare.push(l.before);
        }
    }

    /// Fills `r` with a gradient through `stops` (where from 0 to 1, colour)
    pub fn gradient(&self, r: Rect, radius: f32, stops: &[(f32, Colour)], along: Gradient) {
        let (Some(first), Some(last)) = (stops.first(), stops.last()) else { return };
        let Some(back) = inverse(&self.device.get()) else { return };
        let colours: Vec<u32> = (0..=STEPS)
            .map(|i| {
                let t = i as f32 / STEPS as f32;
                let c = match stops.iter().position(|s| s.0 > t) {
                    Some(0) => first.1,
                    None => last.1,
                    Some(n) => {
                        let (a, b) = (stops[n - 1], stops[n]);
                        b.1.mix(a.1, (t - a.0) / (b.0 - a.0).max(1e-6))
                    }
                };
                pack(c.0)
            })
            .collect();
        let pick = |t: f32| colours[(t.clamp(0.0, 1.0) * STEPS as f32 + 0.5) as usize];
        let mut rows = |x: i32, y: i32, out: &mut [u32]| {
            let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
            let (ux, uy) = (x * back[0] + y * back[2] + back[4], x * back[1] + y * back[3] + back[5]);
            match along {
                Gradient::Linear(x0, y0, x1, y1) => {
                    let (dx, dy) = (x1 - x0, y1 - y0);
                    let long = (dx * dx + dy * dy).max(1e-6);
                    let t = ((ux - x0) * dx + (uy - y0) * dy) / long;
                    let step = (back[0] * dx + back[1] * dy) / long;
                    if step.abs() < 1e-9 {
                        return out.fill(pick(t));
                    }
                    out.iter_mut().enumerate().for_each(|(i, o)| *o = pick(t + i as f32 * step));
                }
                Gradient::Radial(cx, cy, rx, ry) => {
                    let (rx, ry) = (rx.max(1e-3), ry.max(1e-3));
                    for (i, o) in out.iter_mut().enumerate() {
                        let i = i as f32;
                        *o = pick(((ux + i * back[0] - cx) / rx).hypot((uy + i * back[1] - cy) / ry));
                    }
                }
            }
        };
        self.paint(r, radius, &mut Paint::Rows(&mut rows));
    }

    /// A picture to draw with, from rows of BGRA (premultiplied) without gaps
    pub fn bitmap(&self, w: u32, h: u32, bgra: &[u8]) -> Option<Bitmap> {
        Picture::new(w, h, bgra, false).map(|p| Bitmap(Rc::new(p)))
    }

    /// The same from RGBA
    pub fn bitmap_rgba(&self, w: u32, h: u32, rgba: &[u8]) -> Option<Bitmap> {
        Picture::new(w, h, rgba, true).map(|p| Bitmap(Rc::new(p)))
    }

    /// The whole picture, stretched over `r`
    pub fn draw_bitmap(&self, b: &Bitmap, r: Rect) {
        self.fill_bitmap(r, 0.0, b, r);
    }

    /// What is inside `r` (round corners) of the picture stretched over `over`; past its edges, their colour goes on
    pub fn fill_bitmap(&self, r: Rect, radius: f32, b: &Bitmap, over: Rect) {
        let p = &*b.0;
        if self.visible().cut(&self.device_area(&r)).empty() || !(over.w > 0.0 && over.h > 0.0) {
            return;
        }
        if let Some(o) = self.round(&over, 0.0) {
            // A copy of the size it's drawn at, on whole pixels
            let (l, t) = (o.x0.round(), o.y0.round());
            let (w, h) = ((o.x1.round() - l).max(1.0), (o.y1.round() - t).max(1.0));
            if let Some(px) = p.sized(w as u32, h as u32) {
                let (l, t, w, h) = (l as i64, t as i64, w as i64, h as i64);
                let mut rows = |x: i32, y: i32, out: &mut [u32]| {
                    let from = (y as i64 - t).clamp(0, h - 1) * w;
                    let row = &px[from as usize..(from + w) as usize];
                    let x = x as i64 - l;
                    if x >= 0 && x + out.len() as i64 <= w {
                        return out.copy_from_slice(&row[x as usize..x as usize + out.len()]);
                    }
                    out.iter_mut().enumerate().for_each(|(i, o)| *o = row[(x + i as i64).clamp(0, w - 1) as usize]);
                };
                // A picture's own edges are on whole pixels too
                let r = if r == over { self.on_pixels(&r) } else { r };
                return self.paint(r, radius, &mut Paint::Rows(&mut rows));
            }
        }
        // Turned, or too large for a copy
        let place = super::then(&[over.w / p.w as f32, 0.0, 0.0, over.h / p.h as f32, over.x, over.y], &self.device.get());
        let Some(back) = inverse(&place) else { return };
        let mut rows = |x: i32, y: i32, out: &mut [u32]| {
            let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
            let (ux, uy) = (x * back[0] + y * back[2] + back[4], x * back[1] + y * back[3] + back[5]);
            out.iter_mut().enumerate().for_each(|(i, o)| *o = p.at(ux + i as f32 * back[0], uy + i as f32 * back[1]));
        };
        self.paint(r, radius, &mut Paint::Rows(&mut rows));
    }

    /// `r` moved so that its edges are between two pixels
    fn on_pixels(&self, r: &Rect) -> Rect {
        let (m, Some(o)) = (self.device.get(), self.round(r, 0.0)) else { return *r };
        let (x, y) = ((o.x0.round() - m[4]) / m[0], (o.y0.round() - m[5]) / m[3]);
        Rect::new(x, y, (o.x1.round() - o.x0.round()).max(1.0) / m[0], (o.y1.round() - o.y0.round()).max(1.0) / m[3])
    }
}

/// An SVG path as commands
#[derive(Default)]
struct Pen(Vec<zeno::Command>, (f32, f32));

impl Pen {
    fn put(&mut self, c: zeno::Command, x: f32, y: f32) {
        self.0.push(c);
        self.1 = (x, y);
    }
}

impl crate::svgpath::Pen for Pen {
    fn begin(&mut self, x: f32, y: f32) {
        self.put(zeno::Command::MoveTo([x, y].into()), x, y);
    }
    fn line(&mut self, x: f32, y: f32) {
        self.put(zeno::Command::LineTo([x, y].into()), x, y);
    }
    fn quad(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.put(zeno::Command::QuadTo([x1, y1].into(), [x, y].into()), x, y);
    }
    fn cubic(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.put(zeno::Command::CurveTo([x1, y1].into(), [x2, y2].into(), [x, y].into()), x, y);
    }

    /// As SVG's notes on elliptical arcs work it out, in curves of a quarter turn or less
    fn arc(&mut self, radii: (f32, f32), turned: f32, large: bool, clockwise: bool, x: f32, y: f32) {
        let (from_x, from_y) = self.1;
        let (mut rx, mut ry) = (radii.0.abs(), radii.1.abs());
        if (from_x, from_y) == (x, y) {
            return;
        }
        if !(rx > 0.0 && ry > 0.0) {
            return self.line(x, y);
        }
        let (sin, cos) = turned.to_radians().sin_cos();
        let (hx, hy) = ((from_x - x) / 2.0, (from_y - y) / 2.0);
        // Half of the way, where the ellipse isn't turned
        let (ax, ay) = (cos * hx + sin * hy, cos * hy - sin * hx);
        let far = (ax / rx).powi(2) + (ay / ry).powi(2);
        if far > 1.0 {
            // Too small to reach: just large enough
            (rx, ry) = (rx * far.sqrt(), ry * far.sqrt());
        }
        let below = (rx * ay).powi(2) + (ry * ax).powi(2);
        let k = ((rx * ry).powi(2) / below - 1.0).max(0.0).sqrt() * if large == clockwise { -1.0 } else { 1.0 };
        let (mx, my) = (k * rx * ay / ry, -k * ry * ax / rx);
        let (cx, cy) = (cos * mx - sin * my + (from_x + x) / 2.0, sin * mx + cos * my + (from_y + y) / 2.0);
        let start = ((ay - my) / ry).atan2((ax - mx) / rx);
        let end = ((-ay - my) / ry).atan2((-ax - mx) / rx);
        let whole = std::f32::consts::TAU;
        let mut sweep = end - start;
        if clockwise && sweep < 0.0 {
            sweep += whole;
        } else if !clockwise && sweep > 0.0 {
            sweep -= whole;
        }
        let n = (sweep.abs() / (whole / 4.0) - 1e-3).ceil().clamp(1.0, 4.0);
        let step = sweep / n;
        let handle = 4.0 / 3.0 * (step / 4.0).tan();
        let on = |c: f32, s: f32| (cx + cos * rx * c - sin * ry * s, cy + sin * rx * c + cos * ry * s);
        for i in 0..n as u32 {
            let ((s0, c0), (s1, c1)) = ((start + step * i as f32).sin_cos(), (start + step * (i + 1) as f32).sin_cos());
            let (a, b) = (on(c0 - handle * s0, s0 + handle * c0), on(c1 + handle * s1, s1 - handle * c1));
            let to = if i + 1 == n as u32 { (x, y) } else { on(c1, s1) };
            self.cubic(a.0, a.1, b.0, b.1, to.0, to.1);
        }
    }

    fn end(&mut self, closed: bool) {
        if closed {
            self.0.push(zeno::Command::Close);
        }
    }
}

/// Colours in a gradient
const STEPS: usize = 512;

fn inverse(m: &Transform) -> Option<Transform> {
    let d = m[0] * m[3] - m[1] * m[2];
    if !(d.abs() > 1e-9) {
        return None;
    }
    let (a, b, c, e) = (m[3] / d, -m[1] / d, -m[2] / d, m[0] / d);
    Some([a, b, c, e, -(m[4] * a + m[5] * c), -(m[4] * b + m[5] * e)])
}

/// A rectangle with round corners as a path
fn outline(r: &Rect, radius: f32) -> Vec<zeno::Command> {
    use zeno::Command::*;
    let q = radius.clamp(0.0, (r.w.min(r.h) / 2.0).max(0.0));
    let (l, t, right, b) = (r.x, r.y, r.right(), r.bottom());
    // How far a curve's handles are from its ends to look like a quarter of a circle
    let k = q * 0.4477;
    let p = |x: f32, y: f32| zeno::Vector::new(x, y);
    vec![
        MoveTo(p(l + q, t)),
        LineTo(p(right - q, t)),
        CurveTo(p(right - k, t), p(right, t + k), p(right, t + q)),
        LineTo(p(right, b - q)),
        CurveTo(p(right, b - k), p(right - k, b), p(right - q, b)),
        LineTo(p(l + q, b)),
        CurveTo(p(l + k, b), p(l, b - k), p(l, b - q)),
        LineTo(p(l, t + q)),
        CurveTo(p(l, t + k), p(l + k, t), p(l + q, t)),
        Close,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::Font;

    const WHITE: Colour = Colour([1.0; 4]);

    fn painter(w: u32, h: u32, scale: f32) -> Painter {
        let p = Painter::with(&[]);
        p.begin(w, h, scale);
        p
    }

    fn pixel(p: &Painter, x: usize, y: usize) -> u32 {
        let t = p.target.borrow();
        t.px[y * t.w as usize + x]
    }

    /// How much of a 24 x 24 picture a path covers
    fn area(path: &str) -> f32 {
        let p = painter(240, 240, 10.0);
        p.path(path, true, 0.0, 0.0, 24.0, WHITE);
        let sum: u32 = p.target.borrow().px.iter().map(|c| c >> 24).sum();
        sum as f32 / 25500.0
    }

    #[test]
    fn arcs_make_circles_and_ellipses() {
        let pi = std::f32::consts::PI;
        assert!((area("M12 23a11 11 0 1 0 0-22 11 11 0 0 0 0 22Z") - 121.0 * pi).abs() < 0.5);
        assert!((area("M12 1A11 11 0 0 1 23 12L12 12Z") - 121.0 * pi / 4.0).abs() < 0.3);
        assert!((area("M12 1A11 11 0 1 0 23 12L12 12Z") - 121.0 * pi * 3.0 / 4.0).abs() < 0.3);
        assert!((area("M4 12a8 4 0 1 1 16 0a8 4 0 1 1-16 0Z") - 32.0 * pi).abs() < 0.3);
        // Radii that are too small grow
        assert!((area("M4 12a1 1 0 0 1 16 0Z") - 32.0 * pi).abs() < 0.3);
        assert_eq!(area("M12 1A"), 0.0);
        assert_eq!(area("Magnifying a1 1 0 1"), 0.0);
    }

    #[test]
    fn every_icon_can_be_drawn() {
        for (name, ..) in crate::icons::ICONS {
            let p = painter(24, 24, 1.0);
            p.icon(name, 0.0, 0.0, 24.0, WHITE);
            assert!(p.target.borrow().px.iter().any(|&c| c == 0xffff_ffff), "{name}");
        }
    }

    #[test]
    fn layers_are_drawn_as_one() {
        let p = painter(20, 20, 1.0);
        let all = Rect::new(0.0, 0.0, 20.0, 20.0);
        p.fill(all, 0.0, Colour([0.0, 0.0, 0.0, 1.0]));
        p.push_layer(all, 0.5);
        p.fill(all, 0.0, WHITE);
        p.fill(all, 0.0, WHITE);
        p.pop_layer();
        assert_eq!(pixel(&p, 5, 5), 0xff80_8080);
        // Round corners keep what was there
        p.push_rounded(all, 10.0);
        p.fill(all, 0.0, WHITE);
        p.pop_layer();
        assert_eq!((pixel(&p, 0, 0), pixel(&p, 10, 10)), (0xff80_8080, 0xffff_ffff));
    }

    #[test]
    fn clips_transforms_and_the_scale_go_together() {
        let p = painter(40, 40, 2.0);
        p.clip(Rect::new(5.0, 0.0, 5.0, 20.0));
        p.set_transform(&[1.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
        p.fill(Rect::new(0.0, 0.0, 20.0, 1.0), 0.0, WHITE);
        p.set_transform(&IDENTITY);
        p.unclip();
        let row = |y| (0..40).map(|x| pixel(&p, x, y) != 0).collect::<Vec<_>>();
        let lit: Vec<usize> = row(6).iter().enumerate().filter(|(_, l)| **l).map(|(i, _)| i).collect();
        assert_eq!(lit, (10..20).collect::<Vec<_>>());
        assert!(row(5).iter().chain(&row(8)).all(|l| !l));
        // Turned by a quarter, a line that goes across goes down
        p.set_transform(&crate::paint::turned(90.0, 10.0, 10.0));
        p.fill(Rect::new(2.0, 9.0, 16.0, 2.0), 0.0, WHITE);
        assert_eq!((pixel(&p, 20, 6), pixel(&p, 6, 20)), (0xffff_ffff, 0));
    }

    #[test]
    fn pictures_and_gradients_go_where_they_should() {
        let p = painter(30, 30, 1.0);
        let b = p.bitmap_rgba(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
        p.draw_bitmap(&b, Rect::new(4.0, 4.0, 2.0, 1.0));
        assert_eq!((pixel(&p, 3, 4), pixel(&p, 4, 4), pixel(&p, 5, 4), pixel(&p, 6, 4)), (0, 0xffff_0000, 0xff00_00ff, 0));
        // Past its edges, their colour goes on
        p.fill_bitmap(Rect::new(10.0, 10.0, 10.0, 1.0), 0.0, &b, Rect::new(14.0, 10.0, 2.0, 1.0));
        assert_eq!((pixel(&p, 10, 10), pixel(&p, 19, 10)), (0xffff_0000, 0xff00_00ff));
        let stops = [(0.0, Colour([0.0, 0.0, 0.0, 1.0])), (1.0, WHITE)];
        p.gradient(Rect::new(0.0, 20.0, 30.0, 1.0), 0.0, &stops, Gradient::Linear(0.0, 0.0, 30.0, 0.0));
        let shade = |x| pixel(&p, x, 20) & 255;
        assert!(shade(0) < 10 && shade(15).abs_diff(131) < 3 && shade(29) > 245);
        p.gradient(Rect::new(0.0, 21.0, 30.0, 1.0), 0.0, &stops, Gradient::Radial(15.0, 21.5, 5.0, 5.0));
        assert!(pixel(&p, 15, 21) & 255 < 30 && pixel(&p, 25, 21) == 0xffff_ffff);
    }

    #[test]
    fn glyphs_are_forgotten_when_there_are_too_many() {
        let p = painter(10, 10, 1.0);
        p.glyphs.borrow_mut().extend((0..=KEPT).map(|i| ((i, 0, 0, 0, false), None)));
        p.icon("heart", 0.0, 0.0, 10.0, WHITE);
        p.begin(10, 10, 1.0);
        assert!(p.glyphs.borrow().is_empty() && p.paths.borrow().is_empty());
    }

    #[test]
    fn nonsense_draws_nothing() {
        let p = painter(10, 10, 1.0);
        for v in [f32::NAN, f32::INFINITY, -1e30, 1e30] {
            p.fill(Rect::new(v, 0.0, 5.0, v), v, WHITE);
            p.stroke(Rect::new(0.0, v, v, 5.0), 3.0, v, WHITE);
            p.circle(v, 5.0, v, WHITE);
            p.line(0.0, v, 5.0, 5.0, 1.0, WHITE);
            p.icon("heart", v, 0.0, v, WHITE);
            p.text("text", v, v, v, &TextStyle::new(v, 400, WHITE), true);
            p.clip(Rect::new(v, v, v, v));
            p.push_rounded(Rect::new(v, 0.0, 5.0, v), v);
            p.set_transform(&[v, 0.0, v, 1.0, v, 0.0]);
            p.fill(Rect::new(0.0, 0.0, 5.0, 5.0), 2.0, WHITE);
        }
        p.unclip();
        p.unclip();
        p.pop_layer();
        p.end();
        // Without a frame at all
        Painter::with(&[]).fill(Rect::new(0.0, 0.0, 5.0, 5.0), 2.0, WHITE);
    }

    /// Names and descriptions come from anyone, and the fonts are whatever the PC has: a panic here
    /// would close Discord. EVI_ODD_TEXTS=n: n of them (XDG_DATA_DIRS chooses the fonts)
    #[test]
    fn odd_texts_draw_and_answer() {
        const FROM: [(u32, u32); 24] = [
            (0x20, 0x7e), (0x20, 0x20), (0, 0x1f), (0x80, 0x24f), (0x300, 0x36f), (0x370, 0x52f), (0x590, 0x5ff), (0x600, 0x6ff),
            (0x700, 0x8ff), (0x900, 0xdff), (0xe00, 0xeff), (0xf00, 0x109f), (0x1100, 0x11ff), (0x1780, 0x17ff), (0x2000, 0x206f), (0x2600, 0x27bf),
            (0x3000, 0x30ff), (0x4e00, 0x9fff), (0xac00, 0xd7a3), (0xe000, 0xf8ff), (0xfe00, 0xfe0f), (0x1f1e6, 0x1f1ff), (0x1f300, 0x1faff), (0, 0x10ffff),
        ];
        let n = std::env::var("EVI_ODD_TEXTS").ok().and_then(|n| n.parse().ok()).unwrap_or(300);
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut some = |of: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as u32 % of
        };
        let p = painter(400, 300, 1.0);
        let any = p.text.fonts.borrow().style(Font::Sans, 400, false).is_some();
        for i in 0..n {
            let mut text = String::new();
            for _ in 0..some(6) {
                let (from, to) = FROM[some(24) as usize];
                for _ in 0..some(40) {
                    text.extend(char::from_u32(from + some(to - from + 1)));
                    if some(8) == 0 {
                        text.push(['\u{200d}', '\u{fe0f}', '\u{1f3fd}', '\u{20e3}', '\u{202e}', '\r'][some(6) as usize]);
                    }
                }
            }
            if i % 100 == 0 {
                p.begin(400, 300, [1.0, 1.25, 2.0][some(3) as usize]);
            }
            let s = TextStyle::new([0.0, 1.0, 12.0, 16.0, 40.0][some(5) as usize], [100, 400, 700][some(3) as usize], WHITE).line([0.0, 20.0][some(2) as usize]);
            let high = [10.0, 60.0, 1e6][some(3) as usize];
            let (l, ..) = p.layout_box(&text, &if some(4) == 0 { s.mono() } else { s }, [0.0, 7.0, 90.0, 380.0][some(4) as usize], high, some(3) > 0);
            let units = text.encode_utf16().count() as u32;
            match some(5) {
                0 => l.spacing(3.0, some(units + 1), some(9)),
                1 => l.weight(700, some(units + 1), some(9)),
                2 => l.centre(),
                3 => l.code_font(),
                _ => p.tint(&l, WHITE, some(units + 1), some(9)),
            }
            p.draw_layout(&l, 5.0, 5.0, WHITE);
            for at in [0, some(units + 1), units, units + 1, u32::MAX] {
                let (x, y, _) = l.caret(at, some(2) == 0);
                l.at(x, y);
                for hit in l.range(at, some(20)) {
                    assert!(hit.start + hit.length <= units, "{text:?}");
                }
            }
            l.at(some(400) as f32, some(300) as f32);
            let counted: u32 = l.lines().iter().map(|r| r.length).sum();
            assert!(counted == units || high < 1e6 && counted < units || !any, "{counted} of {units}: {text:?}");
        }
    }
}
