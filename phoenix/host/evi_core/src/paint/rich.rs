//! What plugins' own designs need beyond Evi's pages: paragraphs in parts with Chromium's line boxes,
//! blurred shadows, borders of single sides, rounded clips, and SVG icons as outlines. What each system
//! draws them with is in d2d/rich.rs and soft/rich.rs.

use super::{Colour, Rect};
use resvg::usvg;

#[cfg(windows)]
pub use super::d2d::rich::{Paragraph, Shape};
#[cfg(not(windows))]
pub use super::soft::rich::{Paragraph, Shape};

/// How many lines at the end Chromium breaks again for `text-wrap: pretty`
const PRETTY: usize = 4;
/// Chromium balances texts of up to this many lines
pub(super) const BALANCED: u32 = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Type {
    pub size: f32,
    pub weight: u16,
    pub line: f32,
    pub mono: bool,
    pub italic: bool,
    pub tabular: bool,
    pub spacing: f32,
    /// `text-wrap: balance`
    pub balance: bool,
    /// `text-wrap: pretty`
    pub pretty: bool,
}

#[derive(Default)]
pub struct Span<'a> {
    pub text: &'a str,
    pub weight: Option<u16>,
    pub italic: bool,
    pub mono: bool,
    pub underline: bool,
    pub size: Option<f32>,
}

/// Radii of the corners, from the top left on clockwise
pub type Round = [f32; 4];

/// As CSS shrinks them when two are longer than the side between them
pub(super) fn fitted(round: Round, r: Rect) -> Round {
    let [a, b, c, d] = round;
    let k = [(r.w, a + b), (r.h, b + c), (r.w, c + d), (r.h, d + a)].into_iter().filter(|(_, both)| *both > 0.0).map(|(side, both)| side.max(0.0) / both).fold(1.0, f32::min);
    round.map(|v| v * k)
}

pub(super) fn grown(round: Round, by: f32) -> Round {
    round.map(|v| if v + by <= 0.0 || v == 0.0 && by < 0.0 { 0.0 } else { v + by })
}

/// 0: start, 0.5: centred, 1: end
pub type Along = f32;

/// A letter, or letters that stay together, as they're laid out
pub(super) struct Cluster {
    pub width: f32,
    /// How many UTF-16 units it has
    pub length: usize,
    pub space: bool,
    /// A line can end behind it
    pub wraps: bool,
}

/// Puts line breaks into `text` where Chromium has them for `text-wrap: pretty`; whether there was a need.
/// `lines` are how many units each line has now.
pub(super) fn leave_no_word(lines: &[usize], clusters: impl Iterator<Item = Cluster>, text: &mut [u16], max_w: f32) -> bool {
    let last = &lines[lines.len().saturating_sub(PRETTY)..];
    let Some(&last_line) = last.last() else { return false };
    let from = text.len().saturating_sub(last.iter().sum::<usize>());
    // (left, right) of each word, and the space after it
    let (mut words, mut spaces, mut x, mut at, mut start) = (vec![], vec![], 0.0, 0, None);
    for c in clusters {
        let next = at + c.length;
        if at >= from {
            if !c.space {
                start.get_or_insert(x);
            } else if let Some(left) = start.filter(|_| c.wraps && text.get(at) == Some(&32)) {
                words.push((left, x));
                spaces.push(at);
                start = None;
            }
        }
        (x, at) = (x + c.width, next);
    }
    words.extend(start.map(|left| (left, x)));
    let first_of_last = text.len().saturating_sub(last_line);
    let alone = spaces.last().is_some_and(|at| at + 1 == first_of_last) && words.last().is_some_and(|(left, right)| right - left < max_w / 3.0);
    let Some(breaks) = alone.then(|| broken_again(&words, max_w, last.len())).flatten() else { return false };
    breaks.into_iter().for_each(|word| text[spaces[word - 1]] = 10);
    true
}

/// The first word of each line but the first, in as many lines and with two words or more on the last one,
/// with the least sum of squares of what's left empty on the others
fn broken_again(words: &[(f32, f32)], max_w: f32, lines: usize) -> Option<Vec<usize>> {
    let wide = |a: usize, b: usize| words[b - 1].1 - words[a].0;
    // For each number of lines so far and words in them: (cost, where the last of them starts)
    let mut best = vec![vec![(f32::INFINITY, 0); words.len() + 1]; lines];
    best[0][0].0 = 0.0;
    for line in 1..lines {
        for a in 0..words.len() {
            let so_far = best[line - 1][a].0;
            for b in (a + 1..=words.len()).take_while(|&b| so_far.is_finite() && wide(a, b) <= max_w) {
                let cost = so_far + (max_w - wide(a, b)).powi(2);
                if cost < best[line][b].0 {
                    best[line][b] = (cost, a);
                }
            }
        }
    }
    let end = words.len().checked_sub(2)?;
    let (mut at, least) = (1..=end).filter(|&a| wide(a, words.len()) <= max_w).map(|a| (a, best[lines - 1][a].0)).min_by(|a, b| a.1.total_cmp(&b.1))?;
    let mut breaks = vec![];
    for line in (1..lines).rev() {
        breaks.push(at);
        at = best[line][at].1;
    }
    breaks.reverse();
    least.is_finite().then_some(breaks)
}

/// What a line has over its letters, in whole px. Halved in whole 64ths as Blink does it: a line 1/64 less
/// high than its letters has nothing to share out.
pub(crate) fn over_letters(line: f32, letters: f32) -> f32 {
    (((line - letters) * 64.0) as i32 / 2).div_euclid(64) as f32
}

/// A path of an SVG with what it's drawn with; no colour means the text's
pub(super) struct Traced<'t> {
    pub path: &'t usvg::Path,
    /// None: filled
    pub stroke: Option<&'t usvg::Stroke>,
    pub even_odd: bool,
    pub colour: Option<Colour>,
    pub opacity: f32,
}

/// All that's in an SVG, in order. None when a colour in it isn't a flat one
pub(super) fn traced(tree: &usvg::Tree) -> Option<Vec<Traced<'_>>> {
    fn paths<'t>(group: &'t usvg::Group, opacity: f32, out: &mut Vec<(&'t usvg::Path, f32)>) {
        let opacity = opacity * group.opacity().get();
        for node in group.children() {
            match node {
                usvg::Node::Group(g) => paths(g, opacity, out),
                usvg::Node::Path(p) if p.is_visible() => out.push((p, opacity)),
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    paths(tree.root(), 1.0, &mut found);
    let colour = |paint: &usvg::Paint| match paint {
        usvg::Paint::Color(c) if (c.red, c.green, c.blue) == (0, 0, 0) => Some(None),
        usvg::Paint::Color(c) => Some(Some(Colour([c.red as f32 / 255.0, c.green as f32 / 255.0, c.blue as f32 / 255.0, 1.0]))),
        _ => None,
    };
    let mut out = Vec::new();
    for (path, opacity) in found {
        if let Some(fill) = path.fill() {
            out.push(Traced { path, stroke: None, even_odd: fill.rule() == usvg::FillRule::EvenOdd, colour: colour(fill.paint())?, opacity: opacity * fill.opacity().get() });
        }
        if let Some(stroke) = path.stroke() {
            out.push(Traced { path, stroke: Some(stroke), even_odd: false, colour: colour(stroke.paint())?, opacity: opacity * stroke.opacity().get() });
        }
    }
    (!out.is_empty()).then_some(out)
}

impl Traced<'_> {
    /// How wide its line is in the SVG's own measure
    pub fn width(&self) -> f32 {
        let t = self.path.abs_transform();
        self.stroke.map_or(0.0, |s| s.width().get()) * (t.sx * t.sy - t.kx * t.ky).abs().sqrt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_share_what_they_have_over_as_in_chromium() {
        let shared = [(20.0, 18.0), (20.0, 19.0), (17.984375, 18.0), (16.0, 18.0), (16.0, 21.0)].map(|(line, letters)| over_letters(line, letters));
        assert_eq!(shared, [1.0, 0.0, 0.0, -1.0, -3.0]);
    }

    /// Word places in gg sans at 14 px, and where Chromium 159 breaks them
    #[test]
    fn a_last_word_gets_company_as_in_chromium() {
        let german = [(0.0, 19.5), (22.6, 96.2), (99.3, 143.4), (146.4, 161.0), (164.1, 235.8), (238.8, 288.8)];
        assert_eq!(broken_again(&german, 237.0, 2), Some(vec![4]));
        let short = [(0.0, 57.8), (60.9, 102.5), (105.6, 120.5), (123.5, 174.1), (177.2, 214.8), (217.9, 261.2), (264.3, 282.9)];
        assert_eq!(broken_again(&short, 105.0, 4), Some(vec![1, 3, 5]));
        let long = [(0.0, 36.5), (39.6, 122.0), (125.1, 139.1), (142.2, 190.5), (193.6, 233.1), (236.2, 253.5), (256.5, 271.7), (274.8, 294.0), (297.1, 319.3), (322.4, 358.1), (361.2, 410.3), (413.4, 435.9), (439.0, 454.1), (457.2, 497.2), (500.2, 552.7), (555.7, 611.2)];
        assert_eq!(broken_again(&long, 204.0, 4), Some(vec![3, 9, 14]));
        assert_eq!(broken_again(&german[4..], 80.0, 2), None, "two words don't fit on one line");
    }
}
