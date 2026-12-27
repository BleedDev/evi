//! Text laid out as DirectWrite does it: shaped, broken into lines, cut with an ellipsis, and asked
//! where its characters are. Places are counted in UTF-16 units, as Evi's fields count them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use swash::shape::{Direction, ShapeContext};
use swash::text::cluster::{Boundary, CharCluster, CharInfo, Emoji, Parser, Status, Token};
use swash::text::{Codepoint, Script};
use unicode_bidi::{BidiInfo, Level};

use super::fonts::Fonts;
use crate::paint::{rich, Colour, Font, Hit, Line, TextStyle};

/// What makes a picture of a digit in front of it
const KEYCAP: char = '\u{20e3}';

/// Layouts not asked for in this many frames are forgotten
const KEPT: u32 = 240;

/// What a text is laid out for
#[derive(Clone)]
struct Asked {
    text: Rc<str>,
    size: f32,
    weight: u16,
    font: Font,
    line: f32,
    max_w: f32,
    max_h: f32,
    wrap: bool,
    /// Where lines are in the width: 0 at its start, 0.5 in the middle, 1 at its end
    along: f32,
    /// How far down in a line the letters stand, for lines of a height of their own; None is centred
    baseline: Option<f32>,
    /// Digits are all as wide as each other
    tabular: bool,
    italic: bool,
    /// Parts that look different from the rest
    parts: Vec<(Range<u32>, Part)>,
    /// Discord's code font, whatever font was chosen
    code: bool,
    /// How wide a tab is
    tab: f32,
    weights: Vec<(Range<u32>, u16)>,
    /// What is added behind each character
    spacing: Vec<(Range<u32>, f32)>,
}

/// How a part of a text differs from the rest of it
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Part {
    pub weight: Option<u16>,
    pub size: Option<f32>,
    pub mono: bool,
    pub italic: bool,
}

/// What a letter is drawn as
#[derive(Clone, Copy, PartialEq)]
struct Look {
    font: Font,
    weight: u16,
    size: f32,
    slanted: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Glyphs,
    /// Can hang over the end of a line
    Space,
    Tab,
    Newline,
}

/// A part of the text that stays whole: a letter with its accents, an emoji
#[derive(Clone, Debug)]
struct Cluster {
    start: u32,
    length: u32,
    kind: Kind,
    /// A line can end before it
    breaks: bool,
    level: Level,
    face: usize,
    size: f32,
    slanted: bool,
    glyphs: Range<u32>,
    advance: f32,
    /// From the layout's left
    x: f32,
}

/// Where a glyph is, from its cluster's left and the baseline
#[derive(Clone, Copy, Debug)]
pub(super) struct Glyph {
    pub id: u16,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, Default)]
struct Row {
    clusters: Range<usize>,
    /// The clusters that are drawn: fewer when it ends in an ellipsis
    drawn: Range<usize>,
    start: u32,
    length: u32,
    newline: u32,
    /// With the spaces at its end, and without
    width: f32,
    ink: f32,
    left: f32,
    top: f32,
    height: f32,
    baseline: f32,
}

#[derive(Clone)]
struct Laid {
    asked: Asked,
    clusters: Vec<Cluster>,
    glyphs: Vec<Glyph>,
    rows: Vec<Row>,
    /// The ellipsis: (row, x, its face, its glyphs)
    sign: Option<(usize, f32, usize, Vec<Glyph>)>,
    /// How many units the text has
    end: u32,
    width: f32,
    height: f32,
    tints: Vec<(Range<u32>, Colour)>,
}

/// Glyphs to draw in one go
pub(super) struct Run<'a> {
    /// The unit of the text it begins with; None for the ellipsis
    pub start: Option<u32>,
    pub face: usize,
    pub size: f32,
    pub slanted: bool,
    pub glyphs: &'a [Glyph],
    pub x: f32,
    pub baseline: f32,
    pub tint: Option<Colour>,
}

pub(super) struct Engine {
    pub fonts: RefCell<Fonts>,
    shapes: RefCell<ShapeContext>,
    kept: RefCell<HashMap<u64, (Rc<Laid>, u32)>>,
    frame: Cell<u32>,
}

/// A text laid out. A clone keeps its own colours and weights
#[derive(Clone)]
pub struct Layout {
    laid: RefCell<Rc<Laid>>,
    engine: Rc<Engine>,
}

impl Engine {
    pub fn new(fonts: Fonts) -> Engine {
        Engine { fonts: RefCell::new(fonts), shapes: RefCell::new(ShapeContext::new()), kept: RefCell::default(), frame: Cell::new(0) }
    }

    pub fn forget(&self) {
        self.kept.borrow_mut().clear();
    }

    pub fn next_frame(&self) {
        let now = self.frame.get().wrapping_add(1);
        self.frame.set(now);
        if now.is_multiple_of(KEPT) {
            self.kept.borrow_mut().retain(|_, (_, used)| now.wrapping_sub(*used) < KEPT);
        }
    }

    /// A style's own line: (height, baseline)
    pub fn natural(&self, s: &TextStyle) -> (f32, f32) {
        let fonts = self.fonts.borrow();
        fonts.style(s.font, s.weight, false).and_then(|at| fonts.face(at)).map_or((s.size * 1.25, s.size), |f| ((f.ascent + f.descent + f.gap) * s.size, f.ascent * s.size))
    }

    pub fn layout(self: &Rc<Self>, text: &str, s: &TextStyle, max_w: f32, max_h: f32, wrap: bool) -> Layout {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (text, s.weight, s.font, wrap, [s.size, s.line, max_w, max_h].map(f32::to_bits)).hash(&mut h);
        let key = h.finish();
        let now = self.frame.get();
        if let Some((laid, used)) = self.kept.borrow_mut().get_mut(&key).filter(|(l, _)| *l.asked.text == *text) {
            *used = now;
            return Layout { laid: RefCell::new(laid.clone()), engine: self.clone() };
        }
        let asked = Asked {
            text: text.into(),
            size: s.size,
            weight: s.weight,
            font: s.font,
            line: s.line,
            max_w: max_w.max(1.0),
            max_h: max_h.max(1.0),
            wrap,
            along: 0.0,
            baseline: None,
            tabular: false,
            italic: false,
            parts: Vec::new(),
            code: false,
            tab: s.size * 4.0,
            weights: Vec::new(),
            spacing: Vec::new(),
        };
        let laid = Rc::new(self.lay(asked));
        self.kept.borrow_mut().insert(key, (laid.clone(), now));
        Layout { laid: RefCell::new(laid), engine: self.clone() }
    }

    /// A text of a plugin's design, which keeps its own layouts. Its letters stand `baseline` down in each line
    pub fn paragraph(self: &Rc<Self>, text: &str, t: &rich::Type, baseline: f32, parts: Vec<(Range<u32>, Part)>) -> Layout {
        let all = 0..u32::MAX;
        let asked = Asked {
            text: text.into(),
            size: t.size,
            weight: t.weight,
            font: if t.mono { Font::Mono } else { Font::Sans },
            line: t.line,
            max_w: f32::from(u16::MAX),
            max_h: f32::from(u16::MAX),
            wrap: false,
            along: 0.0,
            baseline: Some(baseline),
            tabular: t.tabular,
            italic: t.italic,
            parts,
            code: false,
            tab: t.size * 4.0,
            weights: Vec::new(),
            spacing: if t.spacing != 0.0 { vec![(all, t.spacing)] } else { Vec::new() },
        };
        Layout { laid: RefCell::new(Rc::new(self.lay(asked))), engine: self.clone() }
    }

    fn lay(&self, asked: Asked) -> Laid {
        let (clusters, glyphs, end) = self.shape(&asked);
        let mut laid = Laid { asked, clusters, glyphs, rows: Vec::new(), sign: None, end, width: 0.0, height: 0.0, tints: Vec::new() };
        self.place(&mut laid);
        laid
    }

    /// The text as clusters in order, with their glyphs
    fn shape(&self, asked: &Asked) -> (Vec<Cluster>, Vec<Glyph>, u32) {
        let text = &*asked.text;
        let mut out: Vec<Cluster> = Vec::with_capacity(text.len());
        let mut glyphs: Vec<Glyph> = Vec::with_capacity(text.len());
        let mut at = 0;
        let chars: Vec<Token> = swash::text::analyze(text.chars())
            .zip(text.chars())
            .enumerate()
            .map(|(i, ((props, boundary), ch))| {
                let len = ch.len_utf16() as u8;
                at += len as u32;
                Token { ch, offset: at - len as u32, len, info: CharInfo::new(props, boundary), data: i as u32 }
            })
            .collect();
        // Most texts run one way
        let levels = chars.iter().any(|t| backwards(t.ch)).then(|| {
            let info = BidiInfo::new(text, Some(Level::ltr()));
            text.char_indices().map(|(i, _)| info.levels.get(i).copied().unwrap_or(Level::ltr())).collect::<Vec<_>>()
        });
        let level = |i: usize| levels.as_ref().and_then(|l| l.get(i).copied()).unwrap_or(Level::ltr());
        let look = |t: &Token| {
            let part = asked.parts.iter().find(|(r, _)| r.contains(&t.offset)).map_or(Part::default(), |p| p.1);
            Look {
                font: if part.mono { Font::Mono } else { asked.font },
                weight: asked.weights.iter().rev().find(|(r, _)| r.contains(&t.offset)).map(|w| w.1).or(part.weight).unwrap_or(asked.weight),
                size: part.size.unwrap_or(asked.size),
                slanted: asked.italic || part.italic,
            }
        };
        let fonts = self.fonts.borrow();
        let mut shapes = self.shapes.borrow_mut();
        let mut i = 0;
        while let Some(&first) = chars.get(i) {
            let kind = kind(first.ch);
            if matches!(kind, Kind::Tab | Kind::Newline) {
                let two = first.ch == '\r' && chars.get(i + 1).is_some_and(|t| t.ch == '\n');
                let breaks = first.info.boundary() >= Boundary::Line;
                out.push(Cluster { start: first.offset, length: 1 + two as u32, kind, breaks, level: Level::ltr(), face: 0, size: asked.size, slanted: false, glyphs: 0..0, advance: 0.0, x: 0.0 });
                i += 1 + two as usize;
                continue;
            }
            // As far as it's one script, one direction and one look
            let (way, its_look) = (level(i), look(&first));
            let bold = its_look.weight;
            let mut script = Script::Common;
            let mut n = 0;
            for t in &chars[i..] {
                let its = t.ch.script();
                let any = matches!(its, Script::Common | Script::Inherited | Script::Unknown);
                if n > 0 && (matches!(self::kind(t.ch), Kind::Tab | Kind::Newline) || level(i + n) != way || look(t) != its_look || !any && script != Script::Common && its != script) {
                    break;
                }
                if !any {
                    script = its;
                }
                n += 1;
            }
            let run = &chars[i..i + n];
            i += n;
            let Some(style) = fonts.style(its_look.font, bold, asked.code) else { continue };
            let from = out.len();
            // A digit in a keycap has a sign in between that fonts join them without
            let keycap = |&(i, t): &(usize, &Token)| t.ch == '\u{fe0f}' && run.get(i + 1).is_some_and(|n| n.ch == KEYCAP);
            let mut parser = Parser::new(script, run.iter().enumerate().filter(|t| !keycap(t)).map(|t| *t.1));
            let mut cluster = CharCluster::new();
            let mut more = parser.next(&mut cluster);
            // (a cluster is only given a face once: its glyphs are that face's)
            let mut its = pick(&fonts, &mut cluster, style, bold);
            while more {
                let at = its;
                let Some(face) = fonts.face(at) else { break };
                let way = if way.is_rtl() { Direction::RightToLeft } else { Direction::LeftToRight };
                let mut shaper = shapes.builder(face.font).script(script).direction(way).size(its_look.size).variations(face.settings()).features(asked.tabular.then_some(("tnum", 1))).build();
                loop {
                    shaper.add_cluster(&cluster);
                    more = parser.next(&mut cluster);
                    if more {
                        its = pick(&fonts, &mut cluster, style, bold);
                    }
                    if !more || its != at {
                        break;
                    }
                }
                shaper.shape_with(|c| {
                    let first = glyphs.len() as u32;
                    let mut pen = 0.0;
                    for g in c.glyphs {
                        glyphs.push(Glyph { id: g.id, x: pen + g.x, y: -g.y });
                        pen += g.advance;
                    }
                    let token = chars.get(c.data as usize);
                    let parts = c.components.len().max(1);
                    for k in 0..parts {
                        // Letters drawn as one (fi) still are two to the caret
                        let source = c.components.get(k).copied().unwrap_or(c.source);
                        out.push(Cluster {
                            start: source.start,
                            length: source.end.saturating_sub(source.start).max(1),
                            kind: token.map_or(Kind::Glyphs, |t| self::kind(t.ch)),
                            breaks: k == 0 && token.is_some_and(|t| t.info.boundary() >= Boundary::Line),
                            level: level(c.data as usize),
                            face: at,
                            size: its_look.size,
                            slanted: its_look.slanted,
                            glyphs: if k == 0 { first..glyphs.len() as u32 } else { 0..0 },
                            advance: pen / parts as f32,
                            x: 0.0,
                        });
                    }
                });
            }
            // Text running to the left is given back from its end
            out[from..].sort_by_key(|c| c.start);
            // In some scripts the parts it was given back in overlap: each goes to where the next begins,
            // so that lines and carets count every unit once
            let mut next = chars.get(i).map_or(at, |t| t.offset);
            for c in out[from..].iter_mut().rev() {
                c.length = next.saturating_sub(c.start);
                next = c.start;
            }
        }
        for c in &mut out {
            if let Some((_, more)) = asked.spacing.iter().rev().find(|(r, _)| r.contains(&c.start)) {
                c.advance += if c.kind == Kind::Newline { 0.0 } else { *more };
            }
        }
        (out, glyphs, at)
    }

    /// Breaks the clusters into rows and gives everything its place
    fn place(&self, laid: &mut Laid) {
        let Laid { asked, clusters, rows, sign, end, .. } = laid;
        let mut found: Vec<Range<usize>> = Vec::new();
        let (mut from, mut x, mut chance, mut i) = (0, 0.0f32, 0, 0);
        while i < clusters.len() {
            let c = &mut clusters[i];
            if c.kind == Kind::Newline {
                i += 1;
                found.push(from..i);
                (from, x) = (i, 0.0);
                continue;
            }
            if c.kind == Kind::Tab {
                c.advance = if asked.tab > 0.0 { ((x / asked.tab + 0.001).floor() + 1.0) * asked.tab - x } else { 0.0 };
            }
            if c.breaks {
                chance = i;
            }
            if asked.wrap && i > from && c.kind != Kind::Space && x + c.advance > asked.max_w + 0.01 {
                // At the last chance on this row, or in the middle of a word longer than the row
                let at = if chance > from { chance } else { i };
                found.push(from..at);
                (from, x, i) = (at, 0.0, at);
                continue;
            }
            x += c.advance;
            i += 1;
        }
        // (After a line break at the end there's another, empty line)
        found.push(from..clusters.len());

        let fonts = self.fonts.borrow();
        let own = fonts.style(asked.font, asked.weight, asked.code).and_then(|at| fonts.face(at));
        let measures = |face: Option<super::fonts::Face>| face.map_or((asked.size, asked.size * 0.25), |f| (f.ascent * asked.size, (f.descent + f.gap) * asked.size));
        let mut top = 0.0;
        let mut seen = usize::MAX;
        for r in found {
            let (mut up, mut down) = measures(own);
            if asked.line > 0.0 {
                let height = up + down;
                up = asked.baseline.unwrap_or(up + (asked.line - height) / 2.0);
                down = asked.line - up;
            } else {
                for c in clusters[r.clone()].iter().filter(|c| c.kind != Kind::Newline && c.kind != Kind::Tab) {
                    if c.face != seen {
                        seen = c.face;
                        let (u, d) = measures(fonts.face(c.face));
                        (up, down) = (up.max(u), down.max(d));
                    }
                }
                seen = usize::MAX;
            }
            let row = &clusters[r.clone()];
            let start = row.first().map_or(*end, |c| c.start);
            let last = row.last();
            rows.push(Row {
                start,
                length: last.map_or(0, |c| c.start + c.length - start),
                newline: last.filter(|c| c.kind == Kind::Newline).map_or(0, |c| c.length),
                width: row.iter().map(|c| c.advance).sum(),
                ink: row[..inked(row)].iter().map(|c| c.advance).sum(),
                left: 0.0,
                top,
                height: up + down,
                baseline: up,
                drawn: r.clone(),
                clusters: r,
            });
            top += up + down;
        }
        drop(fonts);

        // What doesn't fit below is left out, and an ellipsis says so
        let fits = rows.iter().take_while(|r| r.top + r.height <= asked.max_h + 0.01).count().max(1);
        let cut_short = fits < rows.len();
        rows.truncate(fits);
        let wide = rows.iter().position(|r| r.ink > asked.max_w + 0.01);
        if let Some(at) = if cut_short { Some(fits - 1) } else { wide } {
            let dots = Asked { text: "\u{2026}".into(), weights: Vec::new(), spacing: Vec::new(), parts: Vec::new(), ..asked.clone() };
            let (dot, its_glyphs, _) = self.shape(&dots);
            let width: f32 = dot.iter().map(|c| c.advance).sum();
            // Every row that's too wide ends in one, but only one of them is drawn: texts that don't
            // wrap have one line
            let row = &mut rows[at];
            let mut to = row.clusters.start + inked(&clusters[row.clusters.clone()]);
            let mut x: f32 = clusters[row.clusters.start..to].iter().map(|c| c.advance).sum();
            while to > row.clusters.start && x + width > asked.max_w + 0.01 {
                to -= 1;
                x -= clusters[to].advance;
            }
            row.drawn = row.clusters.start..to;
            (row.width, row.ink) = (x + width, x + width);
            if let Some(d) = dot.first() {
                *sign = Some((at, x, d.face, its_glyphs));
            }
        }

        for (n, row) in rows.iter_mut().enumerate() {
            if asked.along > 0.0 {
                row.left = ((asked.max_w - row.ink) * asked.along).max(0.0);
            }
            let mut x = row.left;
            let run = &mut clusters[row.drawn.clone()];
            if run.iter().any(|c| c.level.is_rtl()) {
                // Spaces at the end of a line stay at its end
                let ink = inked(run);
                let levels: Vec<Level> = run.iter().enumerate().map(|(i, c)| if i < ink { c.level } else { Level::ltr() }).collect();
                for i in BidiInfo::reorder_visual(&levels) {
                    run[i].x = x;
                    x += run[i].advance;
                }
            } else {
                for c in run {
                    c.x = x;
                    x += c.advance;
                }
            }
            for c in &mut clusters[row.drawn.end..row.clusters.end] {
                c.x = x;
            }
            if let Some(s) = sign.as_mut().filter(|s| s.0 == n) {
                s.1 = x;
            }
        }
        laid.width = laid.rows.iter().map(|r| r.width).fold(0.0, f32::max);
        laid.height = laid.rows.last().map_or(0.0, |r| r.top + r.height);
    }
}

/// How many of a row's clusters are left without the spaces and the line break at its end
fn inked(row: &[Cluster]) -> usize {
    row.iter().rposition(|c| !matches!(c.kind, Kind::Space | Kind::Newline)).map_or(0, |i| i + 1)
}

fn kind(c: char) -> Kind {
    match c {
        '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => Kind::Newline,
        '\t' => Kind::Tab,
        ' ' | '\u{1680}' | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200a}' | '\u{205f}' | '\u{3000}' => Kind::Space,
        _ => Kind::Glyphs,
    }
}

/// Whether a character can make a text run to the left
fn backwards(c: char) -> bool {
    matches!(c as u32, 0x590..=0x8ff | 0x200f | 0x202b | 0x202e | 0x2067 | 0xfb1d..=0xfdff | 0xfe70..=0xfeff | 0x10800..=0x10fff | 0x1e800..=0x1efff)
}

/// The face to draw a cluster with, whose glyphs it then has: the style's own if it has all of it. Emoji
/// are pictures even if it has them in black and white
fn pick(fonts: &Fonts, cluster: &mut CharCluster, style: usize, weight: u16) -> usize {
    // From the start each time: a cluster keeps the best face's glyphs, and the first one's of two as good
    let clean = *cluster;
    let has = |cluster: &mut CharCluster, at: usize| {
        *cluster = clean;
        fonts.face(at).map(|f| f.font.charmap()).is_some_and(|m| cluster.map(|c| m.map(c)) == Status::Complete)
    };
    let first = cluster.chars().first().map_or(' ', |c| c.ch);
    let keycap = cluster.chars().iter().any(|c| c.ch == KEYCAP);
    let c = if keycap { KEYCAP } else { first };
    let picture = keycap || cluster.info().emoji() == Emoji::Color && !c.is_ascii();
    if !picture && has(cluster, style) {
        return style;
    }
    let other = fonts.other(c, weight);
    if let Some(at) = other.filter(|&at| has(cluster, at)) {
        return at;
    }
    if picture && has(cluster, style) {
        return style;
    }
    // Not all of it, but its letter
    let at = other.unwrap_or(style);
    has(cluster, at);
    at
}

impl Laid {
    /// The row a unit of the text is on
    fn row_of(&self, at: u32) -> usize {
        self.rows.partition_point(|r| r.start <= at).max(1) - 1
    }

    fn hit(&self, c: &Cluster, row: &Row) -> Hit {
        Hit { start: c.start, length: c.length, left: c.x, top: row.top, width: if c.kind == Kind::Newline { 0.0 } else { c.advance }, height: row.height }
    }

    /// Behind all of the text
    fn behind(&self) -> Hit {
        let row = self.rows.last().cloned().unwrap_or_default();
        Hit { start: self.end, length: 0, left: row.left + row.width, top: row.top, width: 0.0, height: row.height }
    }

    /// The glyphs of the rows for which `shown(top, bottom)` holds
    pub fn runs(&self, shown: impl Fn(f32, f32) -> bool, mut each: impl FnMut(Run)) {
        for (n, row) in self.rows.iter().enumerate().filter(|(_, r)| shown(r.top, r.top + r.height)) {
            let baseline = row.top + row.baseline;
            for c in &self.clusters[row.drawn.clone()] {
                let glyphs = &self.glyphs[c.glyphs.start as usize..c.glyphs.end as usize];
                if !glyphs.is_empty() && c.kind == Kind::Glyphs {
                    let tint = self.tints.iter().rev().find(|(r, _)| r.contains(&c.start)).map(|t| t.1);
                    each(Run { start: Some(c.start), face: c.face, size: c.size, slanted: c.slanted, glyphs, x: c.x, baseline, tint });
                }
            }
            if let Some((_, x, face, glyphs)) = self.sign.as_ref().filter(|s| s.0 == n) {
                each(Run { start: None, face: *face, size: self.asked.size, slanted: self.asked.italic, glyphs, x: *x, baseline, tint: None });
            }
        }
    }
}

impl Layout {
    fn laid(&self) -> Rc<Laid> {
        self.laid.borrow().clone()
    }

    /// Lays it out again for something else
    fn change(&self, change: impl FnOnce(&mut Asked)) {
        let old = self.laid();
        let mut asked = old.asked.clone();
        change(&mut asked);
        let mut laid = self.engine.lay(asked);
        laid.tints = old.tints.clone();
        *self.laid.borrow_mut() = Rc::new(laid);
    }

    pub(super) fn runs(&self, shown: impl Fn(f32, f32) -> bool, each: impl FnMut(Run)) {
        self.laid().runs(shown, each);
    }

    /// The size of its largest letters
    pub(super) fn size_of_font(&self) -> f32 {
        let laid = self.laid.borrow();
        laid.asked.parts.iter().filter_map(|p| p.1.size).fold(laid.asked.size, f32::max)
    }

    /// Breaks it into lines again, in another room: the letters stay as they are
    pub(super) fn fit(&self, max_w: f32, max_h: f32, wrap: bool, along: f32) {
        let mut laid = self.laid.borrow_mut();
        let laid = Rc::make_mut(&mut laid);
        (laid.asked.max_w, laid.asked.max_h, laid.asked.wrap, laid.asked.along) = (max_w, max_h, wrap, along);
        laid.rows.clear();
        laid.sign = None;
        self.engine.place(laid);
    }

    /// How many lines it has, and the width of the widest without the spaces at its end
    pub(super) fn shown(&self) -> (usize, f32) {
        let laid = self.laid.borrow();
        (laid.rows.len(), laid.rows.iter().map(|r| r.ink).fold(0.0, f32::max))
    }

    /// The width of its longest word: what stays together when lines break
    pub(super) fn longest_word(&self) -> f32 {
        let laid = self.laid.borrow();
        let (mut longest, mut x, mut ink) = (0.0f32, 0.0, 0.0);
        for c in &laid.clusters {
            if c.breaks || c.kind == Kind::Newline {
                longest = longest.max(ink);
                (x, ink) = (0.0, 0.0);
            }
            x += c.advance;
            if !matches!(c.kind, Kind::Space | Kind::Newline) {
                ink = x;
            }
        }
        longest.max(ink)
    }

    pub(super) fn clusters(&self) -> Vec<rich::Cluster> {
        let laid = self.laid.borrow();
        let next = laid.clusters.iter().skip(1).map(|c| c.breaks).chain([true]);
        laid.clusters.iter().zip(next).map(|(c, wraps)| rich::Cluster { width: c.advance, length: c.length as usize, space: matches!(c.kind, Kind::Space | Kind::Newline), wraps }).collect()
    }

    /// (max width, max height)
    pub(super) fn room(&self) -> (f32, f32) {
        let laid = self.laid.borrow();
        (laid.asked.max_w, laid.asked.max_h)
    }

    pub(super) fn tint(&self, c: Colour, start: u32, length: u32) {
        Rc::make_mut(&mut self.laid.borrow_mut()).tints.push((start..start.saturating_add(length), c));
    }

    /// (width with the spaces at line ends, height)
    pub fn size(&self) -> (f32, f32) {
        let laid = self.laid.borrow();
        (laid.width, laid.height)
    }

    /// Where the caret is before (`after`: behind) the character at `at`, and that character
    pub fn caret(&self, at: u32, after: bool) -> (f32, f32, Hit) {
        let laid = self.laid();
        let i = laid.clusters.partition_point(|c| c.start <= at);
        let Some(c) = i.checked_sub(1).and_then(|i| laid.clusters.get(i)).filter(|_| at < laid.end) else {
            let hit = laid.behind();
            return (hit.left, hit.top, hit);
        };
        let row = &laid.rows[laid.row_of(c.start)];
        let hit = laid.hit(c, row);
        let part = ((at - c.start + after as u32) as f32 / c.length.max(1) as f32).min(1.0);
        let x = hit.left + hit.width * if c.level.is_rtl() { 1.0 - part } else { part };
        (x, hit.top, hit)
    }

    /// The character at or nearest to (x, y), whether the point is on its second half, and whether it's
    /// on the text at all
    pub fn at(&self, x: f32, y: f32) -> (Hit, bool, bool) {
        let laid = self.laid();
        let Some(row) = laid.rows.get(laid.rows.partition_point(|r| r.top <= y).max(1) - 1) else { return (Hit::default(), false, false) };
        let on_row = y >= row.top && y < row.top + row.height;
        let here = &laid.clusters[row.clusters.clone()];
        let on = |c: &&Cluster| c.kind != Kind::Newline && x >= c.x && x < c.x + c.advance;
        if let Some(c) = here.iter().find(on) {
            let second = x >= c.x + c.advance / 2.0;
            return (laid.hit(c, row), second != c.level.is_rtl(), on_row);
        }
        // Beside the row: its first or last character on that side
        let seen = here.iter().filter(|c| c.kind != Kind::Newline);
        let side = if x < row.left { seen.min_by(|a, b| a.x.total_cmp(&b.x)) } else { seen.max_by(|a, b| a.x.total_cmp(&b.x)) };
        match side.or(here.first()) {
            Some(c) => (laid.hit(c, row), c.kind != Kind::Newline && (x >= row.left) != c.level.is_rtl(), false),
            None => (laid.behind(), false, false),
        }
    }

    /// What a part of the text covers, in one piece or more for each line
    pub fn range(&self, start: u32, length: u32) -> Vec<Hit> {
        let laid = self.laid();
        let end = start.saturating_add(length);
        let mut out: Vec<Hit> = Vec::new();
        for row in laid.rows.iter().skip(laid.row_of(start)).take_while(|r| r.start < end) {
            let mut parts: Vec<Hit> = Vec::new();
            for c in laid.clusters[row.clusters.clone()].iter().filter(|c| c.start < end && c.start + c.length > start) {
                let mut hit = laid.hit(c, row);
                // Only a part of an emoji or the like
                let (a, b) = (start.max(c.start) - c.start, end.min(c.start + c.length) - c.start);
                let one = hit.width / c.length.max(1) as f32;
                hit.left += one * if c.level.is_rtl() { c.length - b } else { a } as f32;
                hit.width = one * (b - a) as f32;
                (hit.start, hit.length) = (c.start + a, b - a);
                parts.push(hit);
            }
            parts.sort_by(|a, b| a.left.total_cmp(&b.left));
            let mut joined: Vec<Hit> = Vec::new();
            for hit in parts {
                match joined.last_mut() {
                    Some(last) if (last.left + last.width - hit.left).abs() < 0.01 => {
                        last.width += hit.width;
                        last.start = last.start.min(hit.start);
                        last.length += hit.length;
                    }
                    _ => joined.push(hit),
                }
            }
            out.extend(joined);
        }
        out
    }

    pub fn lines(&self) -> Vec<Line> {
        self.laid.borrow().rows.iter().map(|r| Line { length: r.length, newline: r.newline }).collect()
    }

    /// Lines are centred in the layout's width
    pub fn centre(&self) {
        self.change(|a| a.along = 0.5);
    }

    /// How wide a tab is
    pub fn tabs(&self, width: f32) {
        self.change(|a| a.tab = width);
    }

    pub fn weight(&self, weight: u16, start: u32, length: u32) {
        self.change(|a| a.weights.push((start..start.saturating_add(length), weight)));
    }

    /// Discord's own code font for all of it, whatever font was chosen
    pub fn code_font(&self) {
        let code = { let l = self.laid.borrow(); l.asked.code && l.asked.font == Font::Mono };
        if !code {
            self.change(|a| (a.code, a.font) = (true, Font::Mono));
        }
    }

    /// `after` more behind each character
    pub fn spacing(&self, after: f32, start: u32, length: u32) {
        self.change(|a| a.spacing.push((start..start.saturating_add(length), after)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Rc<Engine> {
        Rc::new(Engine::new(Fonts::new(&[])))
    }

    fn style() -> TextStyle {
        TextStyle::new(16.0, 400, Colour([1.0; 4])).line(20.0)
    }

    /// Each line's text
    fn rows(l: &Layout, text: &str) -> Vec<String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut at = 0;
        l.lines()
            .iter()
            .map(|r| {
                let row = String::from_utf16_lossy(&units[at..at + r.length as usize]);
                at += r.length as usize;
                row
            })
            .collect()
    }

    #[test]
    fn lines_break_between_words_and_at_line_breaks() {
        let e = engine();
        if e.fonts.borrow().style(Font::Sans, 400, false).is_none() {
            return;
        }
        let text = "one two three\nfour\r\n";
        let width = |t: &str| e.layout(t, &style(), 10_000.0, 10_000.0, false).size().0;
        let l = e.layout(text, &style(), width("one two") + 1.0, 10_000.0, true);
        // The space hangs over the end; the last line break begins an empty line
        assert_eq!(rows(&l, text), ["one two ", "three\n", "four\r\n", ""]);
        assert_eq!(l.size().1, 80.0);
        assert_eq!(l.lines()[2].newline, 2);
        // A word longer than a line is broken anywhere
        let long = e.layout("wwwwwwwwww", &style(), width("wwww") + 1.0, 10_000.0, true);
        assert_eq!(rows(&long, "wwwwwwwwww"), ["wwww", "wwww", "ww"]);
        assert_eq!(e.layout("", &style(), 100.0, 100.0, true).size(), (0.0, 20.0));
    }

    #[test]
    fn text_that_does_not_fit_ends_in_an_ellipsis() {
        let e = engine();
        if e.fonts.borrow().style(Font::Sans, 400, false).is_none() {
            return;
        }
        let signs = |l: &Layout| {
            let laid = l.laid();
            (laid.sign.is_some(), laid.rows.len())
        };
        assert_eq!(signs(&e.layout("short", &style(), 500.0, 100.0, false)), (false, 1));
        let cut = e.layout("a text that is far too long", &style(), 80.0, 100.0, false);
        assert!(signs(&cut).0 && cut.size().0 <= 80.0);
        // The second of two lines, when there would be more
        let two = e.layout("a text that is far too long for this", &style(), 80.0, 40.5, true);
        assert_eq!((signs(&two), two.size().1), ((true, 2), 40.0));
    }

    #[test]
    fn carets_and_clicks_agree() {
        let e = engine();
        if e.fonts.borrow().style(Font::Sans, 400, false).is_none() {
            return;
        }
        let text = "ab\u{1f600}c def";
        let l = e.layout(text, &style(), 10_000.0, 10_000.0, true);
        let n = text.encode_utf16().count() as u32;
        let mut last = -1.0;
        for at in [0, 1, 2, 4, 5, 6, 7, 8] {
            let (x, y, hit) = l.caret(at, false);
            assert!(x > last && y == 0.0, "{at}");
            assert_eq!(hit.start, at);
            let (found, second, inside) = l.at(x + hit.width * 0.75, 10.0);
            assert_eq!((found.start, second, inside), (at, true, true));
            last = x;
        }
        // The emoji is two units
        assert_eq!(l.caret(2, false).2.length, 2);
        // Behind it all, and clicks past both ends
        assert!((l.caret(n, false).0 - l.size().0).abs() < 0.01);
        let (end, second, inside) = l.at(5000.0, 10.0);
        assert_eq!((end.start + end.length, second, inside), (n, true, false));
        assert_eq!(l.at(-5.0, 10.0).0.start, 0);
        // A part across the emoji is one piece
        let part = l.range(1, 4);
        assert_eq!(part.len(), 1);
        assert!((part[0].width - (l.caret(5, false).0 - l.caret(1, false).0)).abs() < 0.01);
    }

    /// Every character has the glyph its own face has for it, also right behind one from another face
    #[test]
    fn glyphs_are_their_faces() {
        let e = engine();
        if e.fonts.borrow().style(Font::Sans, 400, false).is_none() {
            return;
        }
        let text = "a\u{1f600}b\u{5d0}c\u{4e2d}d\u{ac00}e";
        let laid = e.layout(text, &style(), 10_000.0, 10_000.0, false).laid();
        let fonts = e.fonts.borrow();
        for (cluster, c) in laid.clusters.iter().zip(text.chars()) {
            let own = fonts.face(cluster.face).unwrap().font.charmap().map(c);
            assert!(laid.glyphs[cluster.glyphs.start as usize..cluster.glyphs.end as usize].iter().any(|g| g.id == own), "{c:?}");
        }
    }

    /// Names and messages can be anything, and a panic here ends Discord
    #[test]
    fn any_text_can_be_laid_out() {
        let e = engine();
        if e.fonts.borrow().style(Font::Sans, 400, false).is_none() {
            return;
        }
        let odd = [0x300u32, 0x36f, 0x200d, 0xfe0f, 0x1f3fd, 0x1f468, 0x1f1e8, 0x20e3, 0x202e, 0x2067, 0x2069, 0xa, 0xd, 0x9, 0x20, 0x2028, 0xad, 0x5d0, 0x627, 0x64b, 0x915, 0x94d, 0x93f, 0xe33, 0x1000, 0x1031, 0x1039, 0x1100, 0x1161, 0x11a8, 0xfffd, 0x10ffff, 0xe0067, 0xe007f, 0x61, 0x66, 0x69];
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let many = |c: char| c.to_string().repeat(300);
        let mut texts: Vec<String> = odd.iter().filter_map(|&c| char::from_u32(c)).flat_map(|c| [many(c), format!("a{}", many(c))]).collect();
        for _ in 0..3000 {
            let n = next(90);
            texts.push((0..n).filter_map(|_| char::from_u32(if next(3) == 0 { next(0x11_0000) as u32 } else { odd[next(odd.len() as u64) as usize] })).collect());
        }
        for text in texts {
            let units = text.encode_utf16().count() as u32;
            let l = e.layout(&text, &style(), 20.0 + next(200) as f32, 20.0 + next(80) as f32, next(2) == 0);
            l.runs(|_, _| true, |_| {});
            for at in [0, units / 2, units, units + 1] {
                l.caret(at, next(2) == 0);
                l.range(at, 3);
            }
            l.at(next(300) as f32 - 20.0, next(100) as f32 - 20.0);
            l.centre();
        }
    }

    #[test]
    fn hebrew_runs_to_the_left() {
        let e = engine();
        let has = e.fonts.borrow().other('\u{5d0}', 400).is_some();
        if !has {
            return;
        }
        let l = e.layout("ab \u{5d0}\u{5d1}\u{5d2}", &style(), 10_000.0, 10_000.0, false);
        let x = |at| l.caret(at, false).0;
        assert!(x(0) < x(1) && x(3) > x(4) && x(4) > x(5));
    }

    #[test]
    fn weights_spacing_tabs_and_centring() {
        let e = engine();
        if e.fonts.borrow().style(Font::Sans, 400, false).is_none() {
            return;
        }
        let l = e.layout("a\tb", &style(), 300.0, 100.0, false);
        l.tabs(40.0);
        assert!((l.caret(2, false).0 - 40.0).abs() < 0.01);
        let word = e.layout("word", &style(), 300.0, 100.0, false);
        let was = word.size().0;
        word.spacing(2.0, 0, 4);
        assert!((word.size().0 - was - 8.0).abs() < 0.01);
        word.centre();
        assert!((word.caret(0, false).0 - (300.0 - word.size().0) / 2.0).abs() < 0.01);
        // The kept one wasn't changed
        assert!((e.layout("word", &style(), 300.0, 100.0, false).size().0 - was).abs() < 0.01);
    }
}
