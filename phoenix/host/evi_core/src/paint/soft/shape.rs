//! Pixels: where a shape covers them, what they're filled with, and what gets put over them. A pixel
//! is a u32: blue, green, red and alpha from its lowest byte, premultiplied.

/// A rectangle of whole pixels: left, top, right, bottom
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(super) struct Area {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl Area {
    pub fn cut(&self, o: &Area) -> Area {
        Area { l: self.l.max(o.l), t: self.t.max(o.t), r: self.r.min(o.r), b: self.b.min(o.b) }
    }
    pub fn empty(&self) -> bool {
        self.l >= self.r || self.t >= self.b
    }
    pub fn width(&self) -> usize {
        (self.r - self.l).max(0) as usize
    }
    pub fn height(&self) -> usize {
        (self.b - self.t).max(0) as usize
    }
}

/// `p` times `a` / 255
#[inline(always)]
pub(super) fn times(p: u32, a: u32) -> u32 {
    let one = |v: u32| {
        let v = v * a + 0x0080_0080;
        ((v + ((v >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
    };
    one(p & 0x00ff_00ff) | (one((p >> 8) & 0x00ff_00ff) << 8)
}

/// `s` over `d`
#[inline(always)]
pub(super) fn over(d: u32, s: u32) -> u32 {
    s.wrapping_add(times(d, 255 - (s >> 24)))
}

/// From `a` to `b`, `t` of 255
#[inline(always)]
pub(super) fn between(a: u32, b: u32, t: u32) -> u32 {
    times(a, 255 - t).wrapping_add(times(b, t))
}

/// From straight parts (red, green, blue, alpha from 0 to 1)
pub(super) fn pack([r, g, b, a]: [f32; 4]) -> u32 {
    let a = a.clamp(0.0, 1.0);
    let part = |v: f32| (v.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u32;
    part(b) | (part(g) << 8) | (part(r) << 16) | (((a * 255.0 + 0.5) as u32) << 24)
}

/// A rectangle with round corners, in pixels
#[derive(Clone, Copy, Debug)]
pub(super) struct Round {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub radius: f32,
}

impl Round {
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> Round {
        let most = ((x1 - x0).min(y1 - y0) / 2.0).max(0.0);
        Round { x0, y0, x1, y1, radius: radius.clamp(0.0, most) }
    }

    /// How much of the pixel (x, y) it covers, from 0 to 1
    fn covers(&self, x: i32, y: i32) -> f32 {
        let (x, y) = (x as f32, y as f32);
        let r = self.radius;
        if r > 0.0 {
            // From the middle of the corner the pixel is in
            let far = |at: f32, from: f32, to: f32| (from + r - at).max(at - (to - r));
            let (dx, dy) = (far(x + 0.5, self.x0, self.x1), far(y + 0.5, self.y0, self.y1));
            if dx > 0.0 && dy > 0.0 {
                return (r + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            }
        }
        let part = |at: f32, from: f32, to: f32| ((at + 1.0).min(to) - at.max(from)).clamp(0.0, 1.0);
        part(x, self.x0, self.x1) * part(y, self.y0, self.y1)
    }
}

/// A shape drawn: `outer` without `inner`
#[derive(Clone, Copy, Debug)]
pub(super) struct Shape {
    pub outer: Round,
    pub inner: Option<Round>,
}

impl Shape {
    fn covers(&self, x: i32, y: i32) -> u8 {
        let c = self.outer.covers(x, y) - self.inner.map_or(0.0, |i| i.covers(x, y));
        (c.max(0.0) * 255.0 + 0.5) as u8
    }

    pub fn area(&self) -> Area {
        let o = &self.outer;
        // (`as` keeps absurd numbers within an i32)
        Area { l: o.x0.floor() as i32, t: o.y0.floor() as i32, r: o.x1.ceil() as i32, b: o.y1.ceil() as i32 }
    }

    /// Each row within `clip`: `edge(y, x, how much each pixel from x on is covered)` and
    /// `middle(y, from, to, how much all of these are)`
    pub fn rows(&self, clip: &Area, mut each: impl FnMut(i32, Part)) {
        let whole = self.area();
        let a = whole.cut(clip);
        if a.empty() {
            return;
        }
        // Nothing changes along a row further in than this
        let deep = match self.inner {
            Some(i) => self.outer.radius.max(i.x0 - self.outer.x0 + i.radius),
            None => self.outer.radius,
        };
        let deep = (deep.ceil() as i32).saturating_add(1);
        let left = whole.l.saturating_add(deep).clamp(a.l, a.r);
        let right = whole.r.saturating_sub(deep).clamp(left, a.r);
        let (top, bottom) = (whole.t.saturating_add(deep), whole.b.saturating_sub(deep));
        let mut edges: Vec<u8> = vec![0; (left - a.l + a.r - right) as usize];
        let mut middle = 0;
        let mut same = false;
        for y in a.t..a.b {
            let inside = y >= top && y < bottom;
            if !(inside && same) {
                for (e, x) in edges.iter_mut().zip((a.l..left).chain(right..a.r)) {
                    *e = self.covers(x, y);
                }
                middle = if left < right { self.covers(left, y) } else { 0 };
                same = inside;
            }
            let (before, behind) = edges.split_at((left - a.l) as usize);
            each(y, Part::Edge(a.l, before));
            if left < right {
                each(y, Part::Middle(left, right, middle));
            }
            each(y, Part::Edge(right, behind));
        }
    }
}

pub(super) enum Part<'a> {
    /// From this x on, how much each pixel is covered
    Edge(i32, &'a [u8]),
    /// From x to x, how much all of them are
    Middle(i32, i32, u8),
}

/// What a shape is filled with
pub(super) enum Paint<'a> {
    Solid(u32),
    /// `(x, y, pixels)`: the pixels from (x, y) on
    Rows(&'a mut dyn FnMut(i32, i32, &mut [u32])),
}

#[derive(Default)]
pub(super) struct Pixels {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u32>,
}

impl Pixels {
    pub fn area(&self) -> Area {
        Area { l: 0, t: 0, r: self.w as i32, b: self.h as i32 }
    }

    /// A part of a row; `from` and `to` are inside the picture
    #[inline]
    pub fn row(&mut self, y: i32, from: i32, to: i32) -> &mut [u32] {
        let start = y as usize * self.w as usize;
        &mut self.px[start + from as usize..start + to as usize]
    }

    pub fn fill(&mut self, shape: &Shape, clip: &Area, paint: &mut Paint) {
        let clip = clip.cut(&self.area());
        let mut own = Vec::new();
        shape.rows(&clip, |y, part| match (part, &mut *paint) {
            (Part::Edge(x, cover), Paint::Solid(c)) => {
                for (d, &a) in self.row(y, x, x + cover.len() as i32).iter_mut().zip(cover) {
                    if a > 0 {
                        *d = over(*d, times(*c, a as u32));
                    }
                }
            }
            (Part::Middle(from, to, a), Paint::Solid(c)) => solid(self.row(y, from, to), times(*c, a as u32)),
            (Part::Edge(x, cover), Paint::Rows(f)) => {
                own.resize(cover.len(), 0);
                f(x, y, &mut own);
                for ((d, &a), &s) in self.row(y, x, x + cover.len() as i32).iter_mut().zip(cover).zip(&own) {
                    *d = over(*d, times(s, a as u32));
                }
            }
            (Part::Middle(from, to, a), Paint::Rows(f)) => {
                own.resize((to - from) as usize, 0);
                f(from, y, &mut own);
                for (d, &s) in self.row(y, from, to).iter_mut().zip(&own) {
                    *d = over(*d, times(s, a as u32));
                }
            }
        });
    }

    /// A mask (how much each pixel is covered) with its top left at (x, y), in one colour
    pub fn mask(&mut self, mask: &Mask, x: i32, y: i32, c: u32, clip: &Area, levels: Option<&[u8; 256]>) {
        let (x, y) = (x.saturating_add(mask.left), y.saturating_add(mask.top));
        let a = Area { l: x, t: y, r: x.saturating_add(mask.w as i32), b: y.saturating_add(mask.h as i32) }.cut(clip).cut(&self.area());
        if a.empty() {
            return;
        }
        for row in a.t..a.b {
            let from = (row - y) as usize * mask.w as usize + (a.l - x) as usize;
            let Some(cover) = mask.cover.get(from..from + a.width()) else { return };
            for (d, &m) in self.row(row, a.l, a.r).iter_mut().zip(cover) {
                if m > 0 {
                    let m = levels.map_or(m, |l| l[m as usize]);
                    *d = over(*d, times(c, m as u32));
                }
            }
        }
    }

    pub fn copy(&self, a: &Area, to: &mut Vec<u32>) {
        to.clear();
        for y in a.t..a.b {
            let start = y as usize * self.w as usize;
            to.extend_from_slice(&self.px[start + a.l as usize..start + a.r as usize]);
        }
    }
}

fn solid(row: &mut [u32], c: u32) {
    match c >> 24 {
        255 => row.fill(c),
        0 => {}
        _ => row.iter_mut().for_each(|d| *d = over(*d, c)),
    }
}

/// How much of each pixel something covers
#[derive(Default)]
pub(super) struct Mask {
    pub left: i32,
    pub top: i32,
    pub w: u32,
    pub h: u32,
    pub cover: Vec<u8>,
}

impl Mask {
    #[inline]
    pub fn at(&self, x: i32, y: i32) -> u8 {
        let (x, y) = (x - self.left, y - self.top);
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return 0;
        }
        self.cover.get(y as usize * self.w as usize + x as usize).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(w: u32, h: u32, shape: Shape) -> Vec<u8> {
        let mut p = Pixels { w, h, px: vec![0; (w * h) as usize] };
        let clip = p.area();
        p.fill(&shape, &clip, &mut Paint::Solid(0xffff_ffff));
        p.px.iter().map(|p| (p >> 24) as u8).collect()
    }

    #[test]
    fn a_part_covered_pixel_gets_its_part() {
        let r = drawn(4, 1, Shape { outer: Round::new(0.5, 0.0, 3.25, 1.0, 0.0), inner: None });
        assert_eq!(r, [128, 255, 255, 64]);
    }

    #[test]
    fn round_shapes_have_their_area() {
        let whole = |s| drawn(100, 100, s).iter().map(|&a| a as f32 / 255.0).sum::<f32>();
        let disc = Round::new(10.0, 10.0, 90.0, 90.0, 40.0);
        assert!((whole(Shape { outer: disc, inner: None }) - 40.0 * 40.0 * std::f32::consts::PI).abs() < 10.0);
        let hole = Round::new(12.0, 12.0, 88.0, 88.0, 38.0);
        assert!((whole(Shape { outer: disc, inner: Some(hole) }) - 156.0 * std::f32::consts::PI).abs() < 5.0);
        // Rows that are said to be alike are
        let card = Shape { outer: Round::new(3.3, 4.4, 80.7, 70.2, 8.0), inner: Some(Round::new(4.3, 5.4, 79.7, 69.2, 7.0)) };
        let by_row = drawn(100, 100, card);
        for y in 0..100 {
            for x in 0..100 {
                let one = card.covers(x, y);
                assert!(by_row[(y * 100 + x) as usize].abs_diff(one) <= 1, "{x} {y}");
            }
        }
    }

    #[test]
    fn colours_go_over_each_other() {
        assert_eq!(over(0xff00_0000, 0x8080_8080), 0xff80_8080);
        assert_eq!(over(0x1234_5678, 0xffaa_bbcc), 0xffaa_bbcc);
        assert_eq!(between(0xff00_0000, 0xffff_ffff, 255), 0xffff_ffff);
        assert_eq!(pack([1.0, 0.5, 0.0, 0.5]), 0x8080_4000);
    }
}
