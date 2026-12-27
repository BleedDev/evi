//! Pictures: stretched to the size they're drawn at, and blurred.

use std::cell::RefCell;
use std::rc::Rc;

use super::shape::times;

/// Sizes kept for one picture
const KEPT: usize = 3;
/// A stretched copy larger than this isn't made
const MOST: u64 = 40_000_000;

pub(super) struct Picture {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u32>,
    stretched: RefCell<Vec<(u32, u32, Rc<Vec<u32>>)>>,
}

impl Picture {
    /// From rows of four bytes a pixel, `red_first` or blue first
    pub fn new(w: u32, h: u32, bytes: &[u8], red_first: bool) -> Option<Picture> {
        let n = (w as usize).checked_mul(h as usize)?;
        let bytes = bytes.get(..n.checked_mul(4)?).filter(|_| n > 0)?;
        let px = bytes.chunks_exact(4).map(|p| if red_first { u32::from_le_bytes([p[2], p[1], p[0], p[3]]) } else { u32::from_le_bytes([p[0], p[1], p[2], p[3]]) }).collect();
        Some(Picture::from(w, h, px))
    }

    pub fn from(w: u32, h: u32, px: Vec<u32>) -> Picture {
        Picture { w, h, px, stretched: RefCell::default() }
    }

    /// The picture `w` x `h` pixels large
    pub fn sized(&self, w: u32, h: u32) -> Option<Rc<Vec<u32>>> {
        let mut kept = self.stretched.borrow_mut();
        if let Some(i) = kept.iter().position(|k| (k.0, k.1) == (w, h)) {
            let k = kept.remove(i);
            let px = k.2.clone();
            kept.push(k);
            return Some(px);
        }
        if w == 0 || h == 0 || w as u64 * h as u64 > MOST {
            return None;
        }
        let px = Rc::new(if (w, h) == (self.w, self.h) { self.px.clone() } else { stretch(&self.px, self.w, self.h, w, h) });
        if kept.len() >= KEPT {
            kept.remove(0);
        }
        kept.push((w, h, px.clone()));
        Some(px)
    }

    /// The colour at (x, y) in its own pixels, between the four around it; past its edges, theirs
    pub fn at(&self, x: f32, y: f32) -> u32 {
        let (x, y) = (x.clamp(0.0, self.w as f32) - 0.5, y.clamp(0.0, self.h as f32) - 0.5);
        let (left, top) = (x.floor(), y.floor());
        let (tx, ty) = (((x - left) * 255.0) as u32, ((y - top) * 255.0) as u32);
        let get = |x: f32, y: f32| {
            let (x, y) = ((x.max(0.0) as u32).min(self.w - 1), (y.max(0.0) as u32).min(self.h - 1));
            self.px[y as usize * self.w as usize + x as usize]
        };
        let row = |y: f32| super::shape::between(get(left, y), get(left + 1.0, y), tx);
        super::shape::between(row(top), row(top + 1.0), ty)
    }
}

/// For each of `to` pixels, the first of the `from` ones it's made of, and how much of each
fn weights(from: u32, to: u32) -> Vec<(usize, Vec<f32>)> {
    let step = from as f32 / to as f32;
    // Made smaller, each pixel is of all those that go into it
    let wide = step.max(1.0);
    let cubic = |x: f32| {
        let x = x.abs();
        if x < 1.0 {
            (1.5 * x - 2.5) * x * x + 1.0
        } else if x < 2.0 {
            ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
        } else {
            0.0
        }
    };
    (0..to)
        .map(|i| {
            let middle = (i as f32 + 0.5) * step - 0.5;
            let first = (middle - 2.0 * wide).ceil() as i64;
            let last = (middle + 2.0 * wide).floor() as i64;
            let start = first.clamp(0, from as i64 - 1);
            let mut w = vec![0.0; (last.clamp(0, from as i64 - 1) - start + 1) as usize];
            let mut sum = 0.0;
            for at in first..=last {
                let v = cubic((at as f32 - middle) / wide);
                // Past the edge, the edge goes on
                w[(at.clamp(0, from as i64 - 1) - start) as usize] += v;
                sum += v;
            }
            w.iter_mut().for_each(|v| *v /= sum);
            (start as usize, w)
        })
        .collect()
}

fn stretch(px: &[u32], w: u32, h: u32, to_w: u32, to_h: u32) -> Vec<u32> {
    let parts = |p: u32| p.to_le_bytes().map(|b| b as f32);
    let (across, down) = (weights(w, to_w), weights(h, to_h));
    let (w, to_w) = (w as usize, to_w as usize);
    // Only the rows that are used
    let mut wide: Vec<[f32; 4]> = Vec::with_capacity(to_w * h as usize);
    for row in px.chunks_exact(w) {
        let row: Vec<[f32; 4]> = row.iter().map(|&p| parts(p)).collect();
        for (start, ws) in &across {
            let mut sum = [0.0; 4];
            for (p, k) in row[*start..].iter().zip(ws) {
                for c in 0..4 {
                    sum[c] += p[c] * k;
                }
            }
            wide.push(sum);
        }
    }
    let mut out = Vec::with_capacity(to_w * to_h as usize);
    let mut sums = vec![[0.0f32; 4]; to_w];
    for (start, ws) in &down {
        sums.fill([0.0; 4]);
        for (row, k) in wide[start * to_w..].chunks_exact(to_w).zip(ws) {
            for (s, p) in sums.iter_mut().zip(row) {
                for c in 0..4 {
                    s[c] += p[c] * k;
                }
            }
        }
        out.extend(sums.iter().map(|s| {
            // Sharpening can go over: no part is more than the alpha
            let a = (s[3] + 0.5).clamp(0.0, 255.0);
            let part = |v: f32| (v + 0.5).clamp(0.0, a) as u8;
            u32::from_le_bytes([part(s[0]), part(s[1]), part(s[2]), a as u8])
        }));
    }
    out
}

/// Blurs a picture; `spread` is the standard deviation in its pixels
pub(super) fn blur(px: &mut Vec<u32>, w: u32, h: u32, spread: f32) {
    if spread < 0.3 || w == 0 || h == 0 {
        return;
    }
    // Three averages after each other come close to a Gaussian
    let ideal = (12.0 * spread * spread / 3.0 + 1.0).sqrt();
    let mut low = ideal as i32;
    if low % 2 == 0 {
        low -= 1;
    }
    let lows = ((12.0 * spread * spread - (3 * low * low + 12 * low + 9) as f32) / (-4 * low - 4) as f32).round() as i32;
    let mut other = vec![0u32; px.len()];
    // Turned over after each go, so both ways run along the rows
    for (len, count) in [(w as usize, h as usize), (h as usize, w as usize)] {
        for i in 0..3 {
            let half = ((if i < lows { low } else { low + 2 }) / 2).max(0) as usize;
            for (row, out) in px.chunks_exact(len).zip(other.chunks_exact_mut(len)) {
                average(row, out, half);
            }
            std::mem::swap(px, &mut other);
        }
        for y in 0..count {
            for x in 0..len {
                other[x * count + y] = px[y * len + x];
            }
        }
        std::mem::swap(px, &mut other);
    }
}

fn average(row: &[u32], out: &mut [u32], half: usize) {
    let n = row.len();
    let parts = |p: u32| p.to_le_bytes().map(|b| b as u32);
    let at = |i: isize| parts(row[i.clamp(0, n as isize - 1) as usize]);
    let mut sum = [0u32; 4];
    let half = half as isize;
    for i in -half..=half {
        for (s, p) in sum.iter_mut().zip(at(i)) {
            *s += p;
        }
    }
    let size = (2 * half + 1) as f32;
    let scale = 1.0 / size;
    for (i, o) in out.iter_mut().enumerate() {
        *o = u32::from_le_bytes(sum.map(|s| (s as f32 * scale + 0.5) as u8));
        let (new, old) = (at(i as isize + half + 1), at(i as isize - half));
        for c in 0..4 {
            sum[c] = sum[c] + new[c] - old[c];
        }
    }
}

/// Every pixel at this much of its opacity
pub(super) fn faded(px: u32, opacity: f32) -> u32 {
    times(px, (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretching_and_blurring_keep_a_plain_picture() {
        let px = vec![0xff40_80c0u32; 20 * 10];
        for (w, h) in [(5, 3), (47, 31), (20, 10)] {
            let p = Picture::from(20, 10, px.clone()).sized(w, h).unwrap();
            assert_eq!(p.len(), (w * h) as usize);
            assert!(p.iter().all(|&c| c == 0xff40_80c0));
        }
        let mut p = px.clone();
        blur(&mut p, 20, 10, 4.0);
        assert_eq!(p, px);
    }

    #[test]
    fn a_blurred_dot_is_as_wide_as_asked() {
        let mut px = vec![0u32; 101 * 101];
        for y in 48..53 {
            for x in 48..53 {
                px[y * 101 + x] = 0xffff_ffff;
            }
        }
        blur(&mut px, 101, 101, 6.0);
        let along: Vec<f32> = (0..101).map(|x| (px[50 * 101 + x] & 255) as f32).collect();
        let sum: f32 = along.iter().sum();
        let spread = (along.iter().enumerate().map(|(x, v)| (x as f32 - 50.0).powi(2) * v).sum::<f32>() / sum).sqrt();
        assert!((spread - 6.0).abs() < 1.0, "{spread}");
    }

    #[test]
    fn halves_of_a_picture_stay_where_they_are() {
        let px: Vec<u32> = (0..64 * 4).map(|i| if i % 64 < 32 { 0xff00_0000 } else { 0xffff_ffff }).collect();
        let p = Picture::from(64, 4, px);
        let small = p.sized(16, 1).unwrap();
        assert_eq!((small[2], small[13]), (0xff00_0000, 0xffff_ffff));
        assert_eq!((p.at(-5.0, 1.0), p.at(100.0, 1.0)), (0xff00_0000, 0xffff_ffff));
        assert!(Picture::new(4, 4, &[0; 63], false).is_none());
    }
}
