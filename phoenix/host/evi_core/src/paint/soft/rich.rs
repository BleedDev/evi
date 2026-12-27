//! Plugins' own designs in memory (see ../rich.rs).

use super::super::rich::{fitted, grown, leave_no_word, over_letters, traced, Along, Round, Span, Type, BALANCED};
use super::text::Part;
use super::*;
use crate::paint::{then, Font};
use zeno::Command;

/// How many shadows are kept
const SHADOWS: usize = 16;

/// A shadow's size, blur, distance and corners in pixels, and the box's part of a pixel (in sixteenths)
pub(super) type Cast = ([u32; 8], [u8; 2]);

#[derive(Clone)]
pub struct Paragraph {
    pub(crate) layout: Layout,
    pub w: f32,
    pub h: f32,
    /// As wide as it would be on one line
    pub natural: f32,
    /// How far down in a line its letters start, and how tall they are
    pub letters: (f32, f32),
    /// The width its lines are set in: less than `w` for a balanced text
    pub set: f32,
    /// How far down in a line the letters stand
    baseline: f32,
    /// Its spans, and which are underlined
    ranges: Vec<(Range<u32>, bool)>,
    /// Where a line under the text goes, from where the letters stand, and how thick it is
    under: (f32, f32),
}

/// One outline of an icon, in its own coordinates; no colour means the text's
struct Outline {
    path: Vec<Command>,
    even_odd: bool,
    stroke: Option<zeno::Stroke<'static>>,
    colour: Option<Colour>,
    opacity: f32,
}

pub struct Shape {
    outlines: Vec<Outline>,
    w: f32,
    h: f32,
}

/// A box with an ellipse at each corner, (across, down)
fn cornered(r: Rect, [tl, tr, br, bl]: [(f32, f32); 4]) -> Vec<Command> {
    use Command::*;
    // How far a curve's handles are from the box's corner to look like a quarter of an ellipse
    const K: f32 = 0.4477;
    let p = |x: f32, y: f32| zeno::Vector::new(x, y);
    let (l, t, right, b) = (r.x, r.y, r.right(), r.bottom());
    vec![
        MoveTo(p(l + tl.0, t)),
        LineTo(p(right - tr.0, t)),
        CurveTo(p(right - tr.0 * K, t), p(right, t + tr.1 * K), p(right, t + tr.1)),
        LineTo(p(right, b - br.1)),
        CurveTo(p(right, b - br.1 * K), p(right - br.0 * K, b), p(right - br.0, b)),
        LineTo(p(l + bl.0, b)),
        CurveTo(p(l + bl.0 * K, b), p(l, b - bl.1 * K), p(l, b - bl.1)),
        LineTo(p(l, t + tl.1)),
        CurveTo(p(l, t + tl.1 * K), p(l + tl.0 * K, t), p(l + tl.0, t)),
        Close,
    ]
}

fn rounded(r: Rect, round: Round) -> Vec<Command> {
    cornered(r, fitted(round, r).map(|v| (v, v)))
}

fn even(round: &Round) -> bool {
    round.iter().all(|v| *v == round[0])
}

impl Painter {
    /// Device pixels in a CSS px, as far as this frame is concerned
    pub fn scale(&self) -> f32 {
        self.scale.get()
    }

    /// The face most of a text is in
    fn face(&self, t: &Type) -> Option<fonts::Face> {
        let fonts = self.text.fonts.borrow();
        fonts.style(if t.mono { Font::Mono } else { Font::Sans }, t.weight, false).and_then(|at| fonts.face(at))
    }

    /// (top, height, baseline) of the letters in a line: Chromium rounds the font's ascent and descent to
    /// device pixels and puts the odd one of the rest below the text
    fn letters(&self, t: &Type) -> (f32, f32, f32) {
        let (up, down) = self.face(t).map_or((1.0, 0.25), |f| (f.ascent, f.descent));
        let k = self.scale();
        let (up, down) = ((up * t.size * k).round(), (down * t.size * k).round());
        let top = over_letters(t.line * k, up + down);
        (top / k, (up + down) / k, (top + up) / k)
    }

    /// How tall the letters of a line are, which can be more than the line
    pub fn tall(&self, t: &Type) -> f32 {
        self.letters(t).1
    }

    /// `lines` 0 is as many as it takes
    pub fn paragraph(&self, spans: &[Span], t: &Type, max_w: f32, lines: u16, along: Along) -> Result<Paragraph, String> {
        const MUCH: f32 = u16::MAX as f32;
        // Laid out in exactly its own width, rounding would break it
        const SLACK: f32 = 0.02;
        let (mut text, mut at) = (String::new(), 0);
        let (mut ranges, mut parts) = (Vec::with_capacity(spans.len()), Vec::new());
        for span in spans {
            let start = at;
            for c in span.text.chars() {
                let c = if lines == 1 && matches!(c, '\n' | '\r') { ' ' } else { c };
                text.push(c);
                at += c.len_utf16() as u32;
            }
            ranges.push((start..at, span.underline));
            let part = Part { weight: span.weight, size: span.size, mono: span.mono && !t.mono, italic: span.italic };
            if part != Part::default() {
                parts.push((start..at, part));
            }
        }
        let (top, tall, baseline) = self.letters(t);
        let under = self.face(t).map_or((t.size * 0.1, t.size * 0.05), |f| {
            let m = f.font.metrics(&[]);
            let em = f32::from(m.units_per_em.max(1));
            (-m.underline_offset / em * t.size, m.stroke_size / em * t.size)
        });
        let layout = self.text.paragraph(&text, t, baseline, parts.clone());
        let (rows, natural) = layout.shown();
        let wraps = natural > max_w + SLACK;
        let w = if wraps { max_w } else { natural };
        let height = if lines > 0 { f32::from(lines) * t.line + 0.5 } else { MUCH };
        layout.fit(w.max(0.0) + SLACK, if wraps && lines != 1 { height } else { MUCH }, wraps && lines != 1, along);
        let mut p = Paragraph { layout, w, h: rows.max(1) as f32 * t.line, natural, letters: (top, tall), set: natural, baseline, ranges, under };
        if wraps && lines != 1 {
            p.set = max_w;
            // (counted without a limit: lines past it are left out)
            p.layout.fit(max_w + SLACK, MUCH, true, along);
            let count = p.layout.shown().0;
            let whole = lines == 0 || count <= usize::from(lines);
            if t.balance && whole && count <= BALANCED as usize {
                p.set = narrowest(&p.layout, max_w, count, along);
            } else if t.pretty && whole {
                let rows = p.layout.lines();
                let mut units: Vec<u16> = text.encode_utf16().collect();
                let lengths: Vec<usize> = rows.iter().map(|l| l.length as usize).collect();
                if rows.iter().all(|l| l.newline == 0) && leave_no_word(&lengths, p.layout.clusters().into_iter(), &mut units, max_w) {
                    p.layout = self.text.paragraph(&String::from_utf16_lossy(&units), t, baseline, parts);
                    p.layout.fit(max_w + SLACK, MUCH, true, along);
                }
            } else if !whole {
                p.layout.fit(max_w + SLACK, height, true, along);
            }
            p.h = if lines > 0 { count.min(usize::from(lines)) } else { count } as f32 * t.line;
        }
        Ok(p)
    }

    /// Its longest word
    pub fn longest_word(&self, p: &Paragraph) -> f32 {
        p.layout.longest_word().min(p.natural)
    }

    /// `parts` are the colours of its spans that have one of their own
    pub fn draw_paragraph(&self, p: &Paragraph, x: f32, y: f32, colour: Colour, parts: &[Option<Colour>], underline: bool) {
        let own: Vec<(Range<u32>, Colour)> = p.ranges.iter().zip(parts).filter_map(|((range, _), c)| Some((range.clone(), c.as_ref()?.alpha(colour.0[3])))).collect();
        self.draw_within(&p.layout, x, y, colour, &own, &self.visible());
        let k = self.scale();
        let thick = (p.under.1 * k).round().max(1.0) / k;
        for (range, _) in p.ranges.iter().filter(|(_, on)| *on || underline) {
            let c = own.iter().find(|(r, _)| r == range).map_or(colour, |o| o.1);
            for hit in p.layout.range(range.start, range.end - range.start) {
                self.fill(Rect::new(x + hit.left, ((y + hit.top + p.baseline + p.under.0) * k).round() / k, hit.width, thick), 0.0, c);
            }
        }
    }

    /// CSS's `box-shadow: 0 down blur colour` of a rounded box, which it isn't drawn under
    pub fn shadow(&self, r: Rect, radius: Round, down: f32, blur: f32, colour: Colour) {
        // (nothing turned has one)
        let Some(o) = self.round(&r, 0.0) else { return };
        let k = (o.x1 - o.x0) / r.w.max(1e-3);
        if !(r.w > 0.0 && r.h > 0.0) || !k.is_finite() {
            return;
        }
        let (left, top) = (o.x0.floor(), o.y0.floor());
        let part = |v: f32| ((v - v.floor()) * 16.0) as u8;
        let [a, b, c, d] = fitted(radius, r);
        let key: Cast = ([r.w, r.h, blur, down, a, b, c, d].map(|v| (v * k).to_bits()), [part(o.x0), part(o.y0)]);
        let known = self.shadows.borrow().iter().find(|(kept, _)| *kept == key).map(|(_, mask)| mask.clone());
        let mask = known.unwrap_or_else(|| {
            let out = ((blur * 1.5 + down.abs()) * k + 1.0).ceil();
            let (w, h) = (((r.w * k + 2.0 * out).ceil() + 1.0) as u32, ((r.h * k + 2.0 * out).ceil() + 1.0) as u32);
            if w > 16_384 || h > 16_384 {
                return Rc::default();
            }
            let box_at = |more: f32| {
                let path = rounded(Rect::new(0.0, 0.0, r.w, r.h), [a, b, c, d]);
                self.drawn_path(&path[..], zeno::Fill::NonZero, &[k, 0.0, 0.0, k, out + part(o.x0) as f32 / 16.0, out + part(o.y0) as f32 / 16.0 + more])
            };
            let every = || (0..h as i32).flat_map(|y| (0..w as i32).map(move |x| (x, y)));
            let cast = box_at(down * k);
            let mut px: Vec<u32> = every().map(|(x, y)| cast.at(x, y) as u32 * 0x0101_0101).collect();
            picture::blur(&mut px, w, h, blur / 2.0 * k);
            // Chromium leaves the box itself out, which shows where the box lets things through
            let own = box_at(0.0);
            let cover = every().zip(px).map(|((x, y), v)| ((v >> 24) * (255 - own.at(x, y) as u32) / 255) as u8).collect();
            let mask = Rc::new(Mask { left: -out as i32, top: -out as i32, w, h, cover });
            let mut kept = self.shadows.borrow_mut();
            if kept.len() >= SHADOWS {
                kept.remove(0);
            }
            kept.push((key, mask.clone()));
            mask
        });
        self.put(&mask, left as i32, top as i32, colour);
    }

    pub fn fill_round(&self, r: Rect, round: Round, c: Colour) {
        let round = fitted(round, r);
        if even(&round) {
            return self.fill(r, round[0], c);
        }
        self.fill_path(&rounded(r, round), zeno::Fill::NonZero, c);
    }

    fn fill_path(&self, path: &[Command], fill: zeno::Fill, c: Colour) {
        let mask = self.drawn_path(path, fill, &self.device.get());
        self.put(&mask, 0, 0, c);
    }

    /// Fills it with what is there of the picture stretched over `over`; past its edges, their colour goes on
    pub fn cover(&self, r: Rect, round: Round, b: &Bitmap, over: Rect) {
        let round = fitted(round, r);
        if even(&round) {
            return self.fill_bitmap(r, round[0], b, over);
        }
        self.layer(r, Some((r, round)), 1.0);
        self.fill_bitmap(r, 0.0, b, over);
        self.unlayer();
    }

    /// Until `unlayer`: everything at this opacity, and cut to a rounded box if there is one
    pub fn layer(&self, bounds: Rect, cut: Option<(Rect, Round)>, opacity: f32) {
        let Some((r, round)) = cut else { return self.push_layer(bounds, opacity) };
        let round = fitted(round, r);
        if opacity >= 1.0 && even(&round) && self.round(&r, 0.0).is_some() {
            return self.push_rounded(r, round[0]);
        }
        let mask = self.drawn_path(&rounded(r, round)[..], zeno::Fill::NonZero, &self.device.get());
        let area = Area { l: mask.left, t: mask.top, r: mask.left + mask.w as i32, b: mask.top + mask.h as i32 };
        let area = self.visible().cut(&self.device_area(&bounds)).cut(&area);
        self.push(area, How::Cut(mask, (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32));
    }

    pub fn unlayer(&self) {
        self.pop_layer();
    }

    /// A border as CSS draws it: inside `r`, its inner corners rounder by its width. `widths` are top,
    /// right, bottom, left.
    pub fn border(&self, r: Rect, radius: Round, widths: [f32; 4], c: Colour, dashed: bool) {
        let radius = fitted(radius, r);
        let [top, right, bottom, left] = widths;
        let same = top == right && top == bottom && top == left;
        if dashed && same {
            return self.dashes(r, radius, top, c);
        }
        if same && even(&radius) {
            return self.stroke(r, grown(radius, -top / 2.0)[0], top, c);
        }
        // Sides of their own follow the corners, so they're the box less its inside
        let inner = Rect::new(r.x + left, r.y + top, r.w - left - right, r.h - top - bottom);
        let corner = |v: f32, x: f32, y: f32| ((v - x).max(0.0), (v - y).max(0.0));
        let mut path = rounded(r, radius);
        if inner.w > 0.0 && inner.h > 0.0 {
            path.extend(cornered(inner, [corner(radius[0], left, top), corner(radius[1], right, top), corner(radius[2], right, bottom), corner(radius[3], left, bottom)]));
        }
        self.fill_path(&path, zeno::Fill::EvenOdd, c);
    }

    /// Chromium's dashes are two or three widths long, the gaps near that, so a side ends on a dash
    fn dashes(&self, r: Rect, radius: Round, width: f32, c: Colour) {
        if width <= 0.0 {
            return;
        }
        let path = rounded(r.inset(width / 2.0, width / 2.0), grown(radius, -width / 2.0));
        let length = zeno::length(&path[..], None) / width;
        let dash = if width >= 3.0 { 2.0 } else { 3.0 };
        let gap = length / (length / (2.0 * dash)).round().max(1.0) - dash;
        let dashes = [dash * width, gap * width];
        let line = zeno::Stroke { width, dashes: &dashes, ..Default::default() };
        let mask = self.drawn_path(&path[..], line, &self.device.get());
        self.put(&mask, 0, 0, c);
    }

    /// Read once for each SVG; black in it is the text's colour
    pub fn shape(&self, svg: &str) -> Option<Rc<Shape>> {
        if let Some(known) = self.shapes.borrow().get(svg) {
            return known.clone();
        }
        let read = crate::plugins::people::svg_tree(svg).and_then(|tree| outlines(&tree)).map(Rc::new);
        let mut kept = self.shapes.borrow_mut();
        if kept.len() >= 512 {
            kept.clear();
        }
        kept.insert(svg.to_string(), read.clone());
        read
    }

    /// As large as fits in `r`, in its middle. `at` is the transform `r` is in.
    pub fn draw_shape(&self, shape: &Shape, r: Rect, ink: Colour, at: &Transform) {
        let k = (r.w / shape.w).min(r.h / shape.h);
        let (x, y) = (r.x + (r.w - shape.w * k) / 2.0, r.y + (r.h - shape.h * k) / 2.0);
        self.set_transform(&then(&[k, 0.0, 0.0, k, x, y], at));
        for o in &shape.outlines {
            let colour = o.colour.map_or(ink, |c| c.alpha(ink.0[3])).alpha(o.opacity);
            match o.stroke {
                Some(line) => self.put(&self.drawn_path(&o.path[..], line, &self.device.get()), 0, 0, colour),
                None => self.fill_path(&o.path, if o.even_odd { zeno::Fill::EvenOdd } else { zeno::Fill::NonZero }, colour),
            }
        }
        self.set_transform(at);
    }
}

/// Leaves the layout at the least width that takes no more lines
fn narrowest(layout: &Layout, max_w: f32, lines: usize, along: Along) -> f32 {
    let (mut low, mut high) = (layout.longest_word().min(max_w), max_w);
    while high - low > 0.5 {
        let middle = (low + high) / 2.0;
        layout.fit(middle, f32::MAX, true, along);
        if layout.shown().0 > lines { low = middle } else { high = middle }
    }
    layout.fit(high, f32::MAX, true, along);
    high
}

fn outlines(tree: &resvg::usvg::Tree) -> Option<Shape> {
    use resvg::{tiny_skia::{PathSegment, Point}, usvg};
    let outlines = traced(tree)?
        .iter()
        .map(|part| {
            let t = part.path.abs_transform();
            let at = |p: Point| zeno::Vector::new(p.x * t.sx + p.y * t.kx + t.tx, p.x * t.ky + p.y * t.sy + t.ty);
            let path = part.path.data().segments().map(|s| match s {
                PathSegment::MoveTo(p) => Command::MoveTo(at(p)),
                PathSegment::LineTo(p) => Command::LineTo(at(p)),
                PathSegment::QuadTo(a, p) => Command::QuadTo(at(a), at(p)),
                PathSegment::CubicTo(a, b, p) => Command::CurveTo(at(a), at(b), at(p)),
                PathSegment::Close => Command::Close,
            });
            let stroke = part.stroke.map(|s| {
                let cap = match s.linecap() {
                    usvg::LineCap::Butt => zeno::Cap::Butt,
                    usvg::LineCap::Round => zeno::Cap::Round,
                    usvg::LineCap::Square => zeno::Cap::Square,
                };
                let join = match s.linejoin() {
                    usvg::LineJoin::Round => zeno::Join::Round,
                    usvg::LineJoin::Bevel => zeno::Join::Bevel,
                    _ => zeno::Join::Miter,
                };
                zeno::Stroke { width: part.width(), join, miter_limit: s.miterlimit().get(), start_cap: cap, end_cap: cap, ..Default::default() }
            });
            Outline { path: path.collect(), even_odd: part.even_odd, stroke, colour: part.colour, opacity: part.opacity }
        })
        .collect();
    Some(Shape { outlines, w: tree.size().width(), h: tree.size().height() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Colour = Colour([1.0; 4]);

    fn painter() -> Painter {
        let p = Painter::with(&[]);
        p.begin(200, 200, 1.0);
        p
    }

    fn kind() -> Type {
        Type { size: 16.0, weight: 400, line: 20.0, mono: false, italic: false, tabular: false, spacing: 0.0, balance: false, pretty: false }
    }

    fn at(p: &Painter, x: usize, y: usize) -> u32 {
        p.target.borrow().px[y * 200 + x]
    }

    fn inked(p: &Painter) -> usize {
        p.target.borrow().px.iter().filter(|px| **px != 0).count()
    }

    #[test]
    fn paragraphs_break_balance_and_end() {
        let p = painter();
        let text = [Span { text: "Words that take more than one line where there is this little room", ..Span::default() }];
        let set = |t: Type, w, lines| p.paragraph(&text, &t, w, lines, 0.0).unwrap();
        let one = set(kind(), 1e4, 0);
        assert_eq!((one.h, one.w, one.set), (20.0, one.natural, one.natural));
        let many = set(kind(), 150.0, 0);
        assert!(many.h >= 60.0 && many.w == 150.0 && many.natural == one.natural);
        let cut = set(kind(), 150.0, 2);
        assert_eq!((cut.h, cut.layout.lines().len()), (40.0, 2));
        assert_eq!(set(kind(), 150.0, 1).h, 20.0);
        let balanced = set(Type { balance: true, ..kind() }, one.natural * 0.75, 0);
        assert!(balanced.h == 40.0 && balanced.set < one.natural * 0.65, "{} of {}", balanced.set, one.natural);
        assert!(p.longest_word(&one) < 60.0 && p.longest_word(&one) > 20.0);
    }

    #[test]
    fn a_last_word_isnt_left_alone() {
        let p = painter();
        let text = [Span { text: "Some words are here and it", ..Span::default() }];
        let whole = p.paragraph(&text, &kind(), 1e4, 0, 0.0).unwrap();
        let last = |t: Type| p.paragraph(&text, &t, whole.natural - 2.0, 0, 0.0).unwrap().layout.lines().last().unwrap().length;
        assert_eq!((last(kind()), last(Type { pretty: true, ..kind() })), (2, 6));
    }

    #[test]
    fn parts_have_their_own_look_and_colour() {
        let p = painter();
        let spans = |weight, size, italic| [Span { text: "one ", ..Span::default() }, Span { text: "two", weight, size, italic, ..Span::default() }];
        let set = |spans: &[Span]| p.paragraph(spans, &kind(), 1e4, 0, 0.0).unwrap();
        let plain = set(&spans(None, None, false));
        assert!(set(&spans(None, Some(24.0), false)).natural > plain.natural + 5.0);
        let red = Colour([1.0, 0.0, 0.0, 1.0]);
        p.draw_paragraph(&plain, 10.0, 10.0, WHITE, &[None, Some(red)], false);
        let reds = p.target.borrow().px.iter().filter(|px| **px != 0 && **px & 0xffff == 0).count();
        assert!(reds > 10 && inked(&p) > reds + 10);
        p.begin(200, 200, 1.0);
        p.draw_paragraph(&plain, 10.0, 10.0, WHITE, &[], false);
        let before = inked(&p);
        p.draw_paragraph(&plain, 10.0, 10.0, WHITE, &[], true);
        assert!(inked(&p) > before + 20, "a line under it");
    }

    #[test]
    fn a_shadow_is_around_its_box_only() {
        let p = painter();
        let r = Rect::new(60.0, 60.0, 80.0, 40.0);
        p.shadow(r, [8.0; 4], 4.0, 16.0, Colour([0.0, 0.0, 0.0, 1.0]));
        assert_eq!((at(&p, 100, 80), at(&p, 10, 10)), (0, 0));
        assert!(at(&p, 100, 102) >> 24 > at(&p, 100, 57) >> 24, "further down");
        assert!(at(&p, 100, 57) >> 24 > 20);
        assert_eq!(p.shadows.borrow().len(), 1);
        p.shadow(r, [8.0; 4], 4.0, 16.0, WHITE);
        assert_eq!(p.shadows.borrow().len(), 1);
    }

    #[test]
    fn borders_have_sides_and_corners_of_their_own() {
        let p = painter();
        let r = Rect::new(20.0, 20.0, 100.0, 60.0);
        p.border(r, [0.0; 4], [0.0, 0.0, 2.0, 0.0], WHITE, false);
        assert_eq!([at(&p, 60, 79), at(&p, 60, 20), at(&p, 20, 50)], [0xffff_ffff, 0, 0]);
        p.begin(200, 200, 1.0);
        p.border(r, [20.0, 0.0, 0.0, 0.0], [2.0; 4], WHITE, false);
        assert_eq!([at(&p, 21, 21), at(&p, 118, 21), at(&p, 60, 50)], [0, 0xffff_ffff, 0]);
        p.begin(200, 200, 1.0);
        p.border(r, [0.0; 4], [2.0; 4], WHITE, true);
        let top: Vec<bool> = (30..110).map(|x| at(&p, x, 21) != 0).collect();
        assert!(top.contains(&true) && top.contains(&false));
    }

    #[test]
    fn a_layer_cuts_and_fades() {
        let p = painter();
        let r = Rect::new(20.0, 20.0, 100.0, 60.0);
        p.layer(r, Some((r, [30.0, 0.0, 0.0, 0.0])), 0.5);
        p.fill(Rect::new(0.0, 0.0, 200.0, 200.0), 0.0, WHITE);
        p.unlayer();
        assert_eq!([at(&p, 21, 21), at(&p, 150, 50)], [0, 0]);
        assert_eq!((at(&p, 118, 21) >> 24, at(&p, 60, 50) >> 24), (128, 128));
        assert!(p.layers.borrow().is_empty());
    }

    #[test]
    fn icons_are_drawn_from_their_outlines() {
        let p = painter();
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4 4h16v16H4z"/><path d="M0 12h24" stroke="#f00" stroke-width="4" fill="none"/></svg>"##;
        let shape = p.shape(svg).unwrap();
        p.draw_shape(&shape, Rect::new(10.0, 10.0, 48.0, 48.0), WHITE, &IDENTITY);
        assert_eq!([at(&p, 34, 22), at(&p, 34, 34), at(&p, 11, 34), at(&p, 11, 20)], [0xffff_ffff, 0xffff_0000, 0xffff_0000, 0]);
    }
}
