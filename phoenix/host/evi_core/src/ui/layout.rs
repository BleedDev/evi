//! Flexbox for plugins' windows: everything is measured, then placed. Sizes are border boxes in CSS px,
//! places are from the window's top left with nothing scrolled.
use super::Rect;
use evi_plugin::extensions::ui::{Align, Edges, Justify, Node, Scroll, Size, Style, Widget};

/// Text, icons and controls: what a box can't work out from its children
pub(super) trait Leaves {
    /// Width and height of what's in cell `i`, at most `max_w` wide if it can be
    fn measure(&mut self, i: usize, node: &Node, max_w: f32) -> (f32, f32);
    /// The narrowest it can get: its longest word
    fn min_width(&mut self, i: usize, node: &Node) -> f32;
}

struct Flow {
    horizontal: bool,
    gap: f32,
    line_gap: f32,
    align: Align,
    justify: Justify,
    wrap: bool,
    columns: Option<f32>,
    scroll: Scroll,
}

/// (own width, own height, room for its width) that a size was asked for with, and the size
type Asked = ([Option<f32>; 3], (f32, f32));

#[derive(Default)]
pub(super) struct Cell {
    /// The first cell after what's in it: cells are in the order of the tree
    pub end: usize,
    pub parent: usize,
    pub rect: Rect,
    /// What a scrolling box has in it, with its padding
    pub content: (f32, f32),
    width: Size,
    height: Size,
    min_w: Size,
    min_h: Size,
    max_w: Size,
    max_h: Size,
    grow: f32,
    rigid: bool,
    margin: Edges,
    /// Border and padding
    pub inset: Edges,
    border: Edges,
    align: Option<Align>,
    pin: Option<evi_plugin::extensions::ui::Pin>,
    /// Hides what doesn't fit, so it may get smaller than that
    cuts: bool,
    keeps_size: bool,
    /// Without a width of its own: as wide as its shape asks for at its height
    picture: bool,
    flow: Option<Flow>,
    asked: Vec<Asked>,
    longest: Option<f32>,
}

pub(super) struct Layout<'a> {
    nodes: Vec<&'a Node>,
    pub cells: Vec<Cell>,
}

/// Blink keeps lengths in 64ths of a px and drops the rest, which decides where halves round to
pub(super) fn blinks(v: f32) -> f32 {
    (v * 64.0).floor() / 64.0
}

fn sides(e: &Edges) -> (f32, f32) {
    (e.left + e.right, e.top + e.bottom)
}

/// What a widget without a style does in a row: pictures, icons, badges and buttons keep their size, the
/// others share what's left
fn unstyled(widget: &Widget) -> Cell {
    match widget {
        Widget::Image { .. } | Widget::Icon(_) | Widget::Button { .. } | Widget::Badge { .. } => Cell { rigid: true, max_w: Size::Part(1.0), ..Cell::default() },
        _ => Cell { grow: 1.0, min_w: Size::Px(40.0), ..Cell::default() },
    }
}

fn styled(s: &Style) -> Cell {
    let border = s.border.as_ref().map(|b| b.width).unwrap_or_default();
    let p = &s.padding;
    Cell {
        width: s.width,
        height: s.height,
        min_w: s.min_width,
        min_h: s.min_height,
        max_w: s.max_width,
        max_h: s.max_height,
        grow: s.grow,
        rigid: s.rigid,
        margin: s.margin,
        inset: Edges { top: border.top + p.top, right: border.right + p.right, bottom: border.bottom + p.bottom, left: border.left + p.left },
        border,
        align: s.align_self,
        pin: s.pin,
        cuts: s.clip || s.scroll != Scroll::No || s.font.lines > 0,
        ..Cell::default()
    }
}

impl<'a> Layout<'a> {
    pub fn new(root: &'a Node) -> Self {
        let mut layout = Self { nodes: Vec::new(), cells: Vec::new() };
        layout.add(root, 0);
        layout
    }

    fn add(&mut self, node: &'a Node, parent: usize) {
        let i = self.cells.len();
        let style = super::boxes::style_of(node);
        let mut cell = style.map_or_else(|| unstyled(&node.widget), styled);
        cell.parent = parent;
        cell.keeps_size = matches!(node.widget.plain(), Widget::Image { .. } | Widget::Icon(_) | Widget::Button { .. } | Widget::Checkbox { .. } | Widget::Toggle { .. });
        cell.picture = matches!(node.widget.plain(), Widget::Image { .. }) && cell.width == Size::Auto;
        if let (Some(style), Widget::Stack { horizontal, gap, align, wrap }) = (style, node.widget.plain()) {
            let gap = style.gap.unwrap_or(f32::from(*gap));
            cell.flow = Some(Flow {
                horizontal: *horizontal,
                gap,
                line_gap: style.line_gap.unwrap_or(gap),
                align: style.align.unwrap_or(*align),
                justify: style.justify,
                wrap: style.wrap || *wrap,
                columns: style.columns,
                scroll: style.scroll,
            });
        }
        self.nodes.push(node);
        self.cells.push(cell);
        for child in super::boxes::inside(node) {
            self.add(child, i);
        }
        self.cells[i].end = self.cells.len();
    }

    /// Lays out the window: its root's own size, or what's in it, up to `room`. `fills`: without a width of
    /// its own it takes all of it.
    pub fn run(&mut self, room: (f32, f32), fills: bool, leaves: &mut impl Leaves) -> (f32, f32) {
        let w = if fills && self.cells[0].width == Size::Auto { self.clamp_w(0, room.0, Some(room.0)) } else { self.width_in(0, Some(room.0), room.0, leaves) }.min(room.0);
        let h = self.height_at(0, w, Some(room.1).filter(|h| h.is_finite()), leaves).min(room.1);
        self.place(0, Rect::new(0.0, 0.0, w, h), leaves);
        (w, h)
    }

    fn children(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let end = self.cells[i].end;
        let mut next = i + 1;
        std::iter::from_fn(move || {
            let at = (next < end).then_some(next)?;
            next = self.cells[at].end;
            Some(at)
        })
    }

    fn set(size: Size, of: Option<f32>) -> Option<f32> {
        match size {
            Size::Px(v) => Some(v),
            Size::Part(p) => of.map(|w| w * p),
            _ => None,
        }
    }

    fn clamp_w(&self, i: usize, w: f32, of: Option<f32>) -> f32 {
        let c = &self.cells[i];
        let w = Self::set(c.max_w, of).map_or(w, |max| w.min(max));
        Self::set(c.min_w, of).map_or(w, |min| w.max(min)).max(sides(&c.inset).0)
    }

    fn clamp_h(&self, i: usize, h: f32, of: Option<f32>) -> f32 {
        let c = &self.cells[i];
        let h = Self::set(c.max_h, of).map_or(h, |max| h.min(max));
        Self::set(c.min_h, of).map_or(h, |min| h.max(min)).max(sides(&c.inset).1)
    }

    /// Its set width or the one it takes by itself. `of` is what parts are of, `room` where text wraps.
    fn width_in(&mut self, i: usize, of: Option<f32>, room: f32, leaves: &mut impl Leaves) -> f32 {
        let mut w = Self::set(self.cells[i].width, of).unwrap_or_else(|| self.size(i, None, None, room, leaves).0);
        if self.cells[i].picture {
            let h = self.height_at(i, w, None, leaves);
            w = self.narrowed(i, w, h, leaves);
        }
        self.clamp_w(i, w, of)
    }

    /// A picture that's less high than its width asks for keeps its shape
    fn narrowed(&mut self, i: usize, w: f32, h: f32, leaves: &mut impl Leaves) -> f32 {
        let (dx, dy) = sides(&self.cells[i].inset);
        let whole = if self.cells[i].picture { self.size(i, Some(w), None, w, leaves).1 } else { 0.0 };
        if h + 0.01 >= whole || whole <= dy { w } else { (w - dx) * (h - dy).max(0.0) / (whole - dy) + dx }
    }

    fn height_at(&mut self, i: usize, w: f32, of: Option<f32>, leaves: &mut impl Leaves) -> f32 {
        let h = Self::set(self.cells[i].height, of).unwrap_or_else(|| self.size(i, Some(w), None, w, leaves).1);
        self.clamp_h(i, h, of)
    }

    fn size(&mut self, i: usize, w: Option<f32>, h: Option<f32>, room: f32, leaves: &mut impl Leaves) -> (f32, f32) {
        let question = [w, h, w.is_none().then_some(room)];
        if let Some((_, known)) = self.cells[i].asked.iter().find(|(q, _)| *q == question) {
            return *known;
        }
        let (dx, dy) = sides(&self.cells[i].inset);
        let inside = (w.unwrap_or(room) - dx).max(0.0);
        let (cw, ch) = if self.cells[i].flow.is_some() {
            self.flow(i, w.map(|_| inside), h.map(|h| (h - dy).max(0.0)), inside, None, leaves)
        } else {
            leaves.measure(i, self.nodes[i], inside)
        };
        let size = (w.unwrap_or(cw + dx), h.unwrap_or(ch + dy));
        self.cells[i].asked.push((question, size));
        size
    }

    /// `min-width: auto`
    fn longest(&mut self, i: usize, leaves: &mut impl Leaves) -> f32 {
        if self.cells[i].cuts {
            return 0.0;
        }
        if let Some(w) = self.cells[i].longest {
            return w;
        }
        let inset = sides(&self.cells[i].inset).0;
        let w = match self.cells[i].flow.as_ref().map(|f| (f.horizontal && !f.wrap && f.columns.is_none(), f.gap)) {
            None => leaves.min_width(i, self.nodes[i]),
            Some((in_a_row, gap)) => {
                let kids: Vec<usize> = self.children(i).filter(|&k| self.cells[k].pin.is_none()).collect();
                let each: Vec<f32> = kids.iter().map(|&k| self.takes(k, leaves) + sides(&self.cells[k].margin).0).collect();
                if in_a_row { each.iter().sum::<f32>() + gap * each.len().saturating_sub(1) as f32 } else { each.into_iter().fold(0.0, f32::max) }
            }
        } + inset;
        self.cells[i].longest = Some(w);
        w
    }

    /// The least a child adds to the width of the box it's in
    fn takes(&mut self, i: usize, leaves: &mut impl Leaves) -> f32 {
        let w = match Self::set(self.cells[i].width, None) {
            Some(own) => own,
            None if self.cells[i].rigid => self.size(i, None, None, f32::INFINITY, leaves).0,
            None => self.at_least(i, leaves),
        };
        self.clamp_w(i, w, None)
    }

    fn at_least(&mut self, i: usize, leaves: &mut impl Leaves) -> f32 {
        let c = &self.cells[i];
        if let Size::Px(v) = c.min_w {
            return v;
        }
        let own = Self::set(c.width, None);
        let word = self.longest(i, leaves);
        own.map_or(word, |w| w.min(word))
    }

    /// Where the children of a box go in `w` by `h` (None: as much as they take), `room` its width at
    /// most. Fills `spots` with places from the box's inside; gives the size they take.
    fn flow(&mut self, i: usize, w: Option<f32>, h: Option<f32>, room: f32, mut spots: Option<&mut Vec<(usize, Rect)>>, leaves: &mut impl Leaves) -> (f32, f32) {
        let kids: Vec<usize> = self.children(i).filter(|&k| self.cells[k].pin.is_none()).collect();
        let Some(f) = &self.cells[i].flow else { return (0.0, 0.0) };
        let (horizontal, gap, line_gap, align, justify, wrap, scroll) = (f.horizontal, f.gap, f.line_gap, f.align, f.justify, f.wrap, f.scroll);
        if kids.is_empty() {
            return (0.0, 0.0);
        }
        if let Some(at_least) = f.columns {
            return self.columns(&kids, w.unwrap_or(room), at_least, (gap, line_gap), align, spots, leaves);
        }
        let mut put = |k: usize, r: Rect| {
            if let Some(spots) = &mut spots {
                spots.push((k, r));
            }
        };

        if !horizontal {
            let inner = w.unwrap_or_else(|| {
                kids.iter().map(|&k| self.width_in(k, None, room - sides(&self.cells[k].margin).0, leaves) + sides(&self.cells[k].margin).0).fold(0.0, f32::max).min(room)
            });
            let mut parts = Vec::with_capacity(kids.len());
            for &k in &kids {
                let (mx, my) = sides(&self.cells[k].margin);
                let free = (inner - mx).max(0.0);
                let kw = match Self::set(self.cells[k].width, Some(inner)) {
                    Some(own) => self.clamp_w(k, own, Some(inner)),
                    None if self.stretches(k, align) => self.clamp_w(k, free, Some(inner)),
                    None => self.width_in(k, Some(inner), free, leaves).min(free),
                };
                let set = Self::set(self.cells[k].height, h).is_some();
                let natural = self.height_at(k, kw, h, leaves);
                let from_nothing = self.cells[k].grow > 0.0 && !set && h.is_some();
                let low = match Self::set(self.cells[k].min_h, h) {
                    Some(min) => min,
                    None if self.cells[k].cuts => 0.0,
                    None => natural,
                };
                let high = Self::set(self.cells[k].max_h, h).unwrap_or(f32::INFINITY);
                let rigid = self.cells[k].rigid || scroll == Scroll::Down;
                parts.push((k, kw, Part { base: if from_nothing { 0.0 } else { natural }, low, high, grow: self.cells[k].grow, rigid, around: my }));
            }
            let mut sizes: Vec<Part> = parts.iter().map(|p| p.2.clone()).collect();
            let taken = share(&mut sizes, h, gap);
            let (mut y, between) = spread(justify, h.map_or(0.0, |h| h - taken), kids.len(), gap);
            for ((k, kw, _), part) in parts.iter().zip(&sizes) {
                let m = self.cells[*k].margin;
                let kw = &self.narrowed(*k, *kw, part.base, leaves);
                let x = m.left + across(self.cells[*k].align.unwrap_or(align), inner - kw - m.left - m.right);
                put(*k, Rect::new(x, y + m.top, *kw, part.base));
                y += part.base + part.around + between;
            }
            return (inner, taken);
        }

        let mut lines: Vec<Vec<(usize, Part)>> = vec![vec![]];
        let mut used = 0.0;
        for &k in &kids {
            let own = Self::set(self.cells[k].width, w);
            let from_nothing = own.is_none() && self.cells[k].grow > 0.0 && w.is_some();
            let base = match own {
                Some(own) => own,
                None if from_nothing => 0.0,
                None if self.cells[k].picture => self.width_in(k, w, f32::INFINITY, leaves),
                None => self.size(k, None, None, f32::INFINITY, leaves).0,
            };
            let low = match Self::set(self.cells[k].min_w, w) {
                Some(min) => min,
                None if scroll == Scroll::Across => 0.0,
                None => self.at_least(k, leaves),
            };
            let high = Self::set(self.cells[k].max_w, w).unwrap_or(f32::INFINITY);
            let around = sides(&self.cells[k].margin).0;
            let part = Part { base, low, high, grow: self.cells[k].grow, rigid: self.cells[k].rigid || scroll == Scroll::Across, around };
            let takes = part.wanted() + around;
            let line = lines.last_mut().expect("a line");
            if wrap && !line.is_empty() && used + gap + takes > room + 0.01 {
                used = takes;
                lines.push(vec![(k, part)]);
            } else {
                used += takes + if line.is_empty() { 0.0 } else { gap };
                line.push((k, part));
            }
        }
        let one = lines.len() == 1;
        let (mut y, mut widest) = (0.0, 0.0f32);
        for line in &lines {
            let mut sizes: Vec<Part> = line.iter().map(|(_, p)| p.clone()).collect();
            let wanted = sizes.iter().map(|p| p.wanted() + p.around).sum::<f32>() + gap * (line.len() - 1) as f32;
            let taken = share(&mut sizes, w.or((wanted > room).then_some(room)), gap);
            let heights: Vec<f32> = line.iter().zip(&sizes).map(|((k, _), part)| self.height_at(*k, part.base, h, leaves)).collect();
            let tallest = line.iter().zip(&heights).map(|((k, _), kh)| kh + sides(&self.cells[*k].margin).1).fold(0.0, f32::max);
            let line_h = h.filter(|_| one).unwrap_or(tallest);
            let (mut x, between) = spread(justify, w.map_or(0.0, |w| w - taken), line.len(), gap);
            for (((k, _), part), kh) in line.iter().zip(&sizes).zip(heights) {
                let m = self.cells[*k].margin;
                let free = line_h - m.top - m.bottom;
                let kh = if self.cells[*k].height == Size::Auto && self.stretches(*k, align) { self.clamp_h(*k, free.max(0.0), h) } else { kh };
                let dy = across(self.cells[*k].align.unwrap_or(align), free - kh);
                put(*k, Rect::new(x + m.left, y + m.top + dy, part.base, kh));
                x += part.base + part.around + between;
            }
            widest = widest.max(taken);
            y += line_h + line_gap;
        }
        (widest, y - line_gap)
    }

    /// Whether a box is as large across as the line it's in
    fn stretches(&self, i: usize, align: Align) -> bool {
        let c = &self.cells[i];
        !c.keeps_size && c.align.unwrap_or(align) == Align::Stretch
    }

    #[allow(clippy::too_many_arguments)]
    fn columns(&mut self, kids: &[usize], w: f32, at_least: f32, (gap, line_gap): (f32, f32), align: Align, mut spots: Option<&mut Vec<(usize, Rect)>>, leaves: &mut impl Leaves) -> (f32, f32) {
        let count = if w.is_finite() { (((w + gap) / (at_least + gap)).floor() as usize).max(1) } else { kids.len() };
        let each = if w.is_finite() { ((w - gap * (count - 1) as f32) / count as f32).max(0.0) } else { at_least };
        let mut lines: Vec<Vec<(usize, usize, usize)>> = vec![vec![]];
        let mut column = 0;
        for &k in kids {
            let wants = Self::set(self.cells[k].min_w, None).unwrap_or(0.0);
            let takes = (((wants + gap) / (each + gap)).ceil() as usize).clamp(1, count);
            if column + takes > count {
                lines.push(vec![]);
                column = 0;
            }
            lines.last_mut().expect("a line").push((k, column, takes));
            column += takes;
        }
        let mut y = 0.0;
        for line in lines {
            let width = |takes: usize| each * takes as f32 + gap * (takes - 1) as f32;
            let heights: Vec<f32> = line.iter().map(|&(k, _, takes)| self.height_at(k, width(takes), None, leaves)).collect();
            let tallest = heights.iter().copied().fold(0.0, f32::max);
            for (&(k, column, takes), kh) in line.iter().zip(heights) {
                let kh = if self.cells[k].height == Size::Auto && self.stretches(k, align) { tallest } else { kh };
                let dy = across(self.cells[k].align.unwrap_or(align), tallest - kh);
                if let Some(spots) = &mut spots {
                    spots.push((k, Rect::new(column as f32 * (each + gap), y + dy, width(takes), kh)));
                }
            }
            y += tallest + line_gap;
        }
        (if w.is_finite() { w } else { each * count as f32 + gap * (count - 1) as f32 }, y - line_gap)
    }

    fn place(&mut self, i: usize, rect: Rect, leaves: &mut impl Leaves) {
        self.cells[i].rect = rect;
        if self.cells[i].flow.is_none() {
            return;
        }
        let (inset, border) = (self.cells[i].inset, self.cells[i].border);
        let (dx, dy) = sides(&inset);
        let (w, h) = ((rect.w - dx).max(0.0), (rect.h - dy).max(0.0));
        let mut spots = Vec::new();
        let taken = self.flow(i, Some(w), Some(h), w, Some(&mut spots), leaves);
        self.cells[i].content = (taken.0 + dx, taken.1 + dy);
        for (k, r) in spots {
            self.place(k, Rect::new(rect.x + inset.left + r.x, rect.y + inset.top + r.y, r.w, r.h), leaves);
        }
        let over = Rect::new(rect.x + border.left, rect.y + border.top, rect.w - border.left - border.right, rect.h - border.top - border.bottom);
        let pinned: Vec<usize> = self.children(i).filter(|&k| self.cells[k].pin.is_some()).collect();
        for k in pinned {
            let Some(pin) = self.cells[k].pin else { continue };
            let kw = match (Self::set(self.cells[k].width, Some(over.w)), pin.left, pin.right) {
                (None, Some(left), Some(right)) => self.clamp_w(k, over.w - left - right, Some(over.w)),
                _ => self.width_in(k, Some(over.w), over.w, leaves),
            };
            let kh = match (Self::set(self.cells[k].height, Some(over.h)), pin.top, pin.bottom) {
                (None, Some(top), Some(bottom)) => self.clamp_h(k, over.h - top - bottom, Some(over.h)),
                _ => self.height_at(k, kw, Some(over.h), leaves),
            };
            let x = pin.left.map_or_else(|| pin.right.map_or(over.x, |r| over.right() - r - kw), |l| over.x + l);
            let y = pin.top.map_or_else(|| pin.bottom.map_or(over.y, |b| over.bottom() - b - kh), |t| over.y + t);
            self.place(k, Rect::new(x, y, kw, kh), leaves);
        }
    }
}

/// One child's share along the row or column
#[derive(Clone)]
struct Part {
    base: f32,
    low: f32,
    high: f32,
    grow: f32,
    rigid: bool,
    /// Its margins
    around: f32,
}

impl Part {
    fn wanted(&self) -> f32 {
        self.base.min(self.high).max(self.low)
    }
}

/// CSS's "resolve the flexible lengths": leaves the final sizes in `base`, gives what all of it takes
fn share(parts: &mut [Part], room: Option<f32>, gap: f32) -> f32 {
    let fixed = gap * parts.len().saturating_sub(1) as f32 + parts.iter().map(|p| p.around).sum::<f32>();
    let wanted: f32 = parts.iter().map(Part::wanted).sum();
    let Some(room) = room else {
        parts.iter_mut().for_each(|p| p.base = p.wanted());
        return wanted + fixed;
    };
    let growing = wanted + fixed < room;
    let weight = |p: &Part| if growing { p.grow } else if p.rigid { 0.0 } else { p.base };
    let mut open: Vec<bool> = parts.iter().map(|p| weight(p) > 0.0 && if growing { p.base <= p.wanted() } else { p.base >= p.wanted() }).collect();
    let mut sizes: Vec<f32> = parts.iter().map(Part::wanted).collect();
    while open.contains(&true) {
        let taken: f32 = parts.iter().zip(&sizes).zip(&open).map(|((p, size), open)| if *open { p.base } else { *size }).sum();
        let weights: f32 = parts.iter().zip(&open).filter(|(_, open)| **open).map(|(p, _)| weight(p)).sum();
        let free = (room - fixed - taken) * if growing { weights.min(1.0) } else { 1.0 };
        let free = if growing { free.max(0.0) } else { free.min(0.0) };
        let mut off = 0.0;
        for (n, p) in parts.iter().enumerate().filter(|(n, _)| open[*n]) {
            let size = p.base + free * weight(p) / weights;
            sizes[n] = size.min(p.high).max(p.low).max(0.0);
            off += sizes[n] - size;
        }
        for (n, p) in parts.iter().enumerate() {
            let size = p.base + free * weight(p) / weights;
            if open[n] && (off.abs() < 0.001 || (off > 0.0) == (sizes[n] > size) && sizes[n] != size) {
                open[n] = false;
            }
        }
    }
    parts.iter_mut().zip(&sizes).for_each(|(p, size)| p.base = *size);
    sizes.iter().sum::<f32>() + fixed
}

/// (where the first child starts, how far one ends from the next)
fn spread(justify: Justify, free: f32, count: usize, gap: f32) -> (f32, f32) {
    let free = free.max(0.0);
    match justify {
        Justify::Center => (free / 2.0, gap),
        Justify::End => (free, gap),
        Justify::Between if count > 1 => (0.0, gap + free / (count - 1) as f32),
        _ => (0.0, gap),
    }
}

fn across(align: Align, free: f32) -> f32 {
    match align {
        Align::Center => free / 2.0,
        Align::End => free,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::ui::{Image, Pin};

    /// Letters are 10 wide and 20 high, and lines break between words
    struct Letters;
    impl Leaves for Letters {
        fn measure(&mut self, _: usize, node: &Node, max_w: f32) -> (f32, f32) {
            if let Widget::Image { width, height, .. } = node.widget.plain() {
                let k = (max_w / *width as f32).min(1.0);
                return (*width as f32 * k, *height as f32 * k);
            }
            let Widget::Text { value, .. } = node.widget.plain() else { return (20.0, 20.0) };
            let natural = value.len() as f32 * 10.0;
            if natural <= max_w || node.widget.style().is_some_and(|s| s.font.lines == 1) {
                return (natural.min(max_w), 20.0);
            }
            let (mut lines, mut used) = (1.0, 0.0);
            for word in value.split(' ').map(|w| w.len() as f32 * 10.0) {
                if used > 0.0 && used + 10.0 + word > max_w {
                    lines += 1.0;
                    used = 0.0;
                }
                used += word + if used > 0.0 { 10.0 } else { 0.0 };
            }
            (max_w, lines * 20.0)
        }
        fn min_width(&mut self, _: usize, node: &Node) -> f32 {
            let Widget::Text { value, .. } = node.widget.plain() else { return 20.0 };
            value.split(' ').map(|w| w.len() as f32 * 10.0).fold(0.0, f32::max)
        }
    }

    /// The places of all nodes, in the order of the tree
    fn lay(root: Node, w: f32, h: f32) -> Vec<[f32; 4]> {
        let mut layout = Layout::new(&root);
        layout.run((w, h), false, &mut Letters);
        layout.cells.iter().map(|c| [c.rect.x, c.rect.y, c.rect.w, c.rect.h]).collect()
    }
    fn text(value: &str) -> Node { Node::text(0, value).with(|_| ()) }
    fn b(w: f32, h: f32) -> Node { Node::row(0).size(w, h) }

    #[test]
    fn a_window_with_head_list_and_foot_fills_its_size() {
        let root = Node::column(0).size(600.0, 700.0)
            .child(Node::row(0).justify(Justify::Between).pad((20.0, 20.0, 12.0)).child(text("Title")).child(b(32.0, 32.0).margin((-4.0, -4.0, 0.0, 0.0))))
            .child(Node::column(0).grow().scroll().margin((0.0, 20.0)).child(b(10.0, 2000.0)))
            .child(Node::row(0).height(52.0).justify(Justify::End).gap(8.0).child(b(80.0, 32.0)).child(b(90.0, 32.0)));
        let got = lay(root.clone(), 1400.0, 800.0);
        assert_eq!(got[0], [0.0, 0.0, 600.0, 700.0]);
        assert_eq!(got[1], [0.0, 0.0, 600.0, 60.0], "the button's margins pull it out of the padding");
        assert_eq!(got[3], [552.0, 16.0, 32.0, 32.0]);
        assert_eq!(got[4], [20.0, 60.0, 560.0, 588.0]);
        assert_eq!(got[5], [20.0, 60.0, 10.0, 2000.0], "what scrolls keeps its size");
        assert_eq!((got[7][0], got[8][0]), (422.0, 510.0));
        assert_eq!(lay(root, 500.0, 400.0)[4], [20.0, 60.0, 460.0, 288.0], "in a small window the list gives way");
    }

    #[test]
    fn lengths_are_64ths() {
        assert_eq!([14.0 * 1.2857, 18.0, 277.02, -0.01].map(blinks), [17.984375, 18.0, 277.015625, -0.015625]);
    }

    #[test]
    fn a_picture_keeps_its_shape_when_it_gets_less_high() {
        let picture = || Node::picture(0, Image::Named("x".into()), 400, 800);
        let viewer = Node::column(0).align(Align::Center).gap(8.0).child(picture().max_height(600.0).min_height(0.0)).child(b(100.0, 40.0).rigid());
        assert_eq!(lay(viewer.clone(), 1000.0, 1000.0)[1], [0.0, 0.0, 300.0, 600.0]);
        assert_eq!(lay(viewer, 1000.0, 448.0)[1], [50.0, 0.0, 200.0, 400.0], "a small window makes it smaller still");
        let row = Node::row(0).align(Align::Start).child(picture().max_height(200.0)).child(b(10.0, 10.0));
        assert_eq!((lay(row.clone(), 1000.0, 1000.0)[1], lay(row, 1000.0, 1000.0)[2][0]), ([0.0, 0.0, 100.0, 200.0], 100.0));
    }

    #[test]
    fn what_is_too_long_gives_way_down_to_its_longest_word() {
        let row = |a: Node, b: Node| lay(Node::row(0).width(200.0).gap(10.0).child(a).child(b), 1000.0, 1000.0);
        let got = row(text("a long line of text").lines(1), b(50.0, 20.0));
        assert_eq!((got[1][2], got[2][0]), (140.0, 150.0), "cut to what's left of the fixed one");
        let got = row(text("aaaaaaaaaaaa bb").min_width(0.0), text("cccccccc dd"));
        assert!((got[1][2] + got[2][2] - 190.0).abs() < 0.01 && got[1][2] > got[2][2], "{got:?}");
        let got = row(text("aaaaaaaaaaaa aaaaaaaaaaaaaaaa"), text("cccccccc dd"));
        assert_eq!((got[1][2], got[2][2]), (160.0, 80.0), "neither below its longest word, so they stick out");
        assert_eq!(got[1][3], 40.0);
        let got = row(text("a long title that breaks"), Node::row(0).gap(4.0).child(b(32.0, 32.0)).child(b(32.0, 32.0)));
        assert_eq!((got[1][2], got[2][2]), (122.0, 68.0), "buttons in a row of their own keep their size");
        let got = lay(Node::row(0).width(300.0).gap(10.0).child(text("a").grow()).child(text("bbbbbb").grow()).child(b(80.0, 5.0)), 999.0, 999.0);
        assert_eq!([got[1], got[2]], [[0.0, 0.0, 100.0, 20.0], [110.0, 0.0, 100.0, 20.0]], "growing boxes come out equal");
    }

    #[test]
    fn a_box_is_as_large_as_what_is_in_it() {
        let chip = || Node::row(0).align(Align::Center).gap(6.0).height(30.0).pad((0.0, 12.0)).border(0u32).child(text("All")).child(text("42"));
        let got = lay(chip(), 999.0, 999.0);
        assert_eq!(got[0], [0.0, 0.0, 26.0 + 50.0 + 6.0, 30.0]);
        assert_eq!((got[1], got[2]), ([13.0, 5.0, 30.0, 20.0], [49.0, 5.0, 20.0, 20.0]));
        let got = lay(Node::column(0).width(200.0).child(Node::row(0).wrap(4.0).gap(8.0).child(chip()).child(chip()).child(chip())), 999.0, 999.0);
        assert_eq!((got[2][0], got[5][0], got[8][0], got[8][1]), (0.0, 90.0, 0.0, 34.0));
        assert_eq!(got[0][3], 64.0);
        let popout = Node::column(0).width(300.0).gap(8.0).pad(16.0).child(text("one two three four five six seven eight nine")).child(b(10.0, 32.0).align_self(Align::End));
        assert_eq!(lay(popout, 999.0, 999.0)[..3], [[0.0, 0.0, 300.0, 112.0], [16.0, 16.0, 268.0, 40.0], [274.0, 64.0, 10.0, 32.0]]);
    }

    #[test]
    fn pins_lie_over_the_box_and_columns_are_equal() {
        let thumb = b(48.0, 48.0).border(0u32).child(b(20.0, 20.0).pin(Pin::bottom_right(-4.0, -4.0))).child(Node::row(0).pin(Pin::all(0.0))).child(Node::row(0).height(3.0).pin(Pin::bottom(0.0)));
        assert_eq!(lay(thumb, 999.0, 999.0)[1..], [[31.0, 31.0, 20.0, 20.0], [1.0, 1.0, 46.0, 46.0], [1.0, 44.0, 46.0, 3.0]]);
        let cells = Node::row(0).width(350.0).columns(110.0).gap(10.0).wrap(20.0).child(text("a")).child(text("b").min_width(150.0)).child(text("one two three four")).child(b(5.0, 5.0));
        let got = lay(cells, 999.0, 999.0);
        assert_eq!((got[1], got[2]), ([0.0, 0.0, 110.0, 20.0], [120.0, 0.0, 230.0, 20.0]), "one that needs more takes two");
        assert_eq!((got[3], got[4][0]), ([0.0, 40.0, 110.0, 40.0], 120.0));
    }

    #[test]
    fn widgets_without_a_style_are_one_piece() {
        let old = Node { children: vec![Node::text(0, "a"), Node::text(0, "b")], ..Node::new(0, Widget::Stack { horizontal: true, gap: 8, align: Align::Center, wrap: false }) };
        let picture = Node::new(0, Widget::Image { image: evi_plugin::extensions::ui::Image::Named("Clock".into()), width: 20, height: 20 });
        let got = lay(Node::row(0).width(400.0).gap(10.0).child(picture).child(old), 999.0, 999.0);
        assert_eq!(got.iter().map(|r| r[2]).collect::<Vec<_>>(), [400.0, 20.0, 370.0], "what's in it isn't laid out here");
    }
}
