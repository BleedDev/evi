//! What opens under a date or a dropdown in a plugin's window: Discord's calendar and Evi's list of choices.
//! Each is a tree like the window itself, laid out and drawn by `boxes.rs`; its clicks stay here.
use super::boxes::{bezier, EASE_OUT};
use super::plugin_windows::{beside, POPOUT_MARGIN};
use super::{Rect, Ui};
use evi_plugin::extensions::ui::{Align, Change, Day, Image, Justify, Node, Paint, Pin, Shadow, TextAlign};
use evi_plugin::extensions::Input;
use std::sync::Arc;
use windows::core::{HSTRING, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK, LOCALE_SMONTHNAME1, LOCALE_SSHORTESTDAYNAME1};

const KEY: &str = "\u{1}drop";
const EARLIER: u32 = 1;
const LATER: u32 = 2;
/// Tags of the days or choices shown, first to last
const DAYS: u32 = 10;
const BACK: &str = "M14.7 5.3a1 1 0 0 1 0 1.4L9.42 12l5.3 5.3a1 1 0 0 1-1.42 1.4l-6-6a1 1 0 0 1 0-1.4l6-6a1 1 0 0 1 1.42 0Z";
const NEXT: &str = "M9.3 5.3a1 1 0 0 0 0 1.4l5.29 5.3-5.3 5.3a1 1 0 1 0 1.42 1.4l6-6a1 1 0 0 0 0-1.4l-6-6a1 1 0 0 0-1.42 0Z";

pub(super) struct Drop {
    /// The tree and node it belongs to
    pub owner: String,
    pub tag: u32,
    anchor: Rect,
    kind: Kind,
    root: Option<Arc<Node>>,
    at: Rect,
    age: f32,
}

enum Kind {
    Calendar(Box<Calendar>),
    Choices(Choices),
}

/// (what the plugin calls it, what it says)
struct Choices {
    options: Vec<(String, String)>,
    selected: Option<usize>,
    /// The one row that stands out: at first what's selected, then where the mouse or the keys have got to
    active: usize,
    mouse: Option<(f32, f32)>,
}

struct Calendar {
    chosen: Option<Day>,
    first: Option<Day>,
    last: Option<Day>,
    today: Day,
    /// (year, month)
    month: (i32, u8),
    /// Where the arrow keys have got to
    at_key: Option<Day>,
    words: Words,
}

struct Words {
    months: Vec<String>,
    days: Vec<String>,
    /// 0 is Sunday
    first: u32,
}

/// The names Windows has for Discord's language
fn words(language: &str) -> Words {
    let name = HSTRING::from(if language.is_empty() { "en-US" } else { language });
    let ask = |what: u32| {
        let mut text = [0u16; 80];
        let n = unsafe { GetLocaleInfoEx(PCWSTR(name.as_ptr()), what, Some(&mut text)) };
        (n > 1).then(|| String::from_utf16_lossy(&text[..n as usize - 1]))
    };
    let months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    // Windows counts its days from Monday
    let days = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
    let mut days: Vec<String> = days.iter().enumerate().map(|(n, or)| ask(LOCALE_SSHORTESTDAYNAME1 + n as u32).unwrap_or_else(|| or.to_string())).collect();
    days.rotate_right(1);
    Words {
        months: months.iter().enumerate().map(|(n, or)| ask(LOCALE_SMONTHNAME1 + n as u32).unwrap_or_else(|| or.to_string())).collect(),
        days,
        first: ask(LOCALE_IFIRSTDAYOFWEEK).and_then(|d| d.parse::<u32>().ok()).map_or(0, |d| (d + 1) % 7),
    }
}

fn today() -> Day {
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    Day { year: i32::from(now.wYear), month: now.wMonth as u8, day: now.wDay as u8 }
}

/// 0 is Sunday
fn weekday(d: Day) -> u32 {
    let (y, m) = if d.month < 3 { (d.year - 1, i32::from(d.month) + 12) } else { (d.year, i32::from(d.month)) };
    ((i32::from(d.day) + 13 * (m + 1) / 5 + y + y / 4 - y / 100 + y / 400 + 6) % 7) as u32
}

fn month_after((y, m): (i32, u8), by: i32) -> (i32, u8) {
    let months = y * 12 + i32::from(m) - 1 + by;
    (months.div_euclid(12), months.rem_euclid(12) as u8 + 1)
}

fn day_after(d: Day, by: i32) -> Day {
    let (mut month, mut day) = ((d.year, d.month), i32::from(d.day) + by);
    while day < 1 {
        month = month_after(month, -1);
        day += i32::from(Day::days_in(month.0, month.1));
    }
    while day > i32::from(Day::days_in(month.0, month.1)) {
        day -= i32::from(Day::days_in(month.0, month.1));
        month = month_after(month, 1);
    }
    Day { year: month.0, month: month.1, day: day as u8 }
}

impl Drop {
    fn new(owner: &str, tag: u32, anchor: Rect, kind: Kind) -> Self {
        Self { owner: owner.into(), tag, anchor, kind, root: None, at: Rect::default(), age: 0.0 }
    }

    pub fn calendar(owner: &str, tag: u32, anchor: Rect, chosen: Option<Day>, first: Option<Day>, last: Option<Day>) -> Self {
        Self::new(owner, tag, anchor, Kind::Calendar(Box::new(Calendar::open(chosen, first, last))))
    }

    pub fn choices(owner: &str, tag: u32, anchor: Rect, options: Vec<(String, String)>, selected: Option<usize>) -> Self {
        Self::new(owner, tag, anchor, Kind::Choices(Choices { options, selected, active: selected.unwrap_or(0), mouse: None }))
    }

    fn tree(&self, light: bool) -> Node {
        match &self.kind {
            Kind::Calendar(c) => c.tree(light),
            Kind::Choices(c) => c.tree(self.anchor.w),
        }
    }

    /// A click on one of its nodes: what's picked by it
    fn click(&mut self, node: u32) -> Option<Input> {
        self.root = None;
        match &mut self.kind {
            Kind::Calendar(c) => match node {
                EARLIER => c.month = month_after(c.month, -1),
                LATER => c.month = month_after(c.month, 1),
                n => return Some(day_after(c.start(), (n.checked_sub(DAYS)?) as i32)).filter(|d| c.allows(*d)).map(Input::Day),
            },
            Kind::Choices(c) => return c.options.get(node.checked_sub(DAYS)? as usize).map(|(key, _)| Input::Selected(key.clone())),
        }
        None
    }

    fn key(&mut self, key: u32) -> Option<Input> {
        const ENTER: u32 = 0x0d;
        use super::field::{DOWN, LEFT, RIGHT, UP};
        match &mut self.kind {
            Kind::Calendar(c) => {
                let by = match key {
                    LEFT => -1,
                    UP => -7,
                    RIGHT => 1,
                    DOWN => 7,
                    ENTER => return c.at_key.map(Input::Day),
                    _ => return None,
                };
                let shown = c.chosen.filter(|d| (d.year, d.month) == c.month);
                let to = c.at_key.or(shown).map_or(Day { year: c.month.0, month: c.month.1, day: 1 }, |from| day_after(from, by));
                if c.allows(to) {
                    (c.at_key, c.month) = (Some(to), (to.year, to.month));
                    self.root = None;
                }
            }
            Kind::Choices(c) => {
                let last = c.options.len().checked_sub(1)?;
                c.active = match key {
                    UP => c.active.saturating_sub(1),
                    DOWN => (c.active + 1).min(last),
                    ENTER => return c.options.get(c.active).map(|(key, _)| Input::Selected(key.clone())),
                    _ => return None,
                };
                self.root = None;
            }
        }
        None
    }
}

impl Choices {
    /// Only a mouse that moves takes it from the keys. Whether another row stands out now.
    fn point(&mut self, mouse: Option<(f32, f32)>, row: Option<u32>) -> bool {
        let moved = std::mem::replace(&mut self.mouse, mouse) != mouse;
        let to = row.filter(|_| moved).and_then(|tag| tag.checked_sub(DAYS)).map_or(self.active, |n| n as usize);
        std::mem::replace(&mut self.active, to) != to
    }

    /// Evi's own dropdown list, which its desktop plugins use
    fn tree(&self, w: f32) -> Node {
        let strong = || Paint::token("text-strong", 0xfffb_fbfb);
        let hover = || Paint::token("interactive-background-hover", 0x1f97_979f);
        let row = |(n, (_, label)): (usize, &(String, String))| {
            let (selected, active) = (self.selected == Some(n), self.active == n);
            let row = Node::row(DAYS + n as u32).align(Align::Center).gap(8.0).min_height(36.0).rigid().pad((6.0, 10.0)).radius(6.0).press()
                .font(15.0, if selected { 500 } else { 400 }, 15.0).colour(if selected || active { strong() } else { Paint::token("text-default", 0xffef_eff1) })
                .child(Node::text(0, label).lines(1).grow())
                .children(selected.then(|| Node::icon(0, Image::Named("circleCheck".into())).size(18.0, 18.0).colour(Paint::token("brand-500", 0xff58_65f2))));
            if active { row.background(hover()) } else if selected { row.background(Paint::token("interactive-background-selected", 0x3397_979f)) } else { row }
        };
        Node::column(0).width(w).max_height(320.0).pad(6.0).radius(8.0).background(Paint::token("background-surface-higher", 0xff11_1214)).border(Paint::token("border-subtle", 0x1f97_979f)).shadow(Shadow::High)
            .child(Node::column(1).scroll().grow().children(self.options.iter().enumerate().map(row)))
    }
}

impl Calendar {
    fn open(chosen: Option<Day>, first: Option<Day>, last: Option<Day>) -> Self {
        let today = today();
        let start = chosen.unwrap_or_else(|| last.map_or(today, |l| today.min(l)).max(first.unwrap_or(today.min(last.unwrap_or(today)))));
        let words = words(&crate::stores::language().unwrap_or_default());
        Self { chosen, first, last, today, month: (start.year, start.month), at_key: None, words }
    }

    /// The first of the six weeks shown
    fn start(&self) -> Day {
        let first = Day { year: self.month.0, month: self.month.1, day: 1 };
        day_after(first, -(((weekday(first) + 7 - self.words.first) % 7) as i32))
    }

    fn allows(&self, d: Day) -> bool {
        d.year >= 1970 && d.year <= 9999 && self.first.is_none_or(|f| d >= f) && self.last.is_none_or(|l| d <= l)
    }

    fn tree(&self, light: bool) -> Node {
        let strong = || Paint::token("text-strong", 0xfffb_fbfb);
        let line = || Paint::token("border-subtle", 0x1f97_979f);
        // Discord's stylesheet has these colours for its calendar only
        let (edge, title_line, faint, off) = if light { (0xffe4_e4e6, 0x33e4_e4e6, 0x4d4f_505a, 0x0a00_0000) } else { (0xff12_1214, 0x4d12_1214, 0x4dfb_fbfb, 0xff2c_2d32) };
        let names = if light { 0x994f_505a } else { 0x99fb_fbfb };
        let surface = || Paint::token("background-surface-higher", 0xff11_1214);
        let arrow = |tag, icon, pin: Pin, shows: bool| {
            shows.then(|| Node::row(tag).size(18.0, 18.0).pin(pin).center().border(edge).radius(2.0).colour(strong()).press().child(Node::icon(0, Image::paths([icon])).size(14.0, 14.0)))
        };
        let (before, after) = (month_after(self.month, -1), month_after(self.month, 1));
        let earlier = self.first.is_none_or(|f| before >= (f.year, f.month)) && before.0 >= 1970;
        let later = self.last.is_none_or(|l| after <= (l.year, l.month)) && after.0 <= 9999;

        let title = format!("{} {}", self.words.months[usize::from(self.month.1) - 1], self.month.0).to_uppercase();
        let head = Node::column(0).height(82.8)
            .child(Node::text(0, title).font(13.0, 600, 20.0).colour(strong()).text_align(TextAlign::Center).pad((0.0, 0.0, 20.0, 0.0)).border_sides((0.0, 0.0, 1.0, 0.0), title_line).margin((0.0, 0.0, 10.0, 0.0)))
            .child(Node::row(0).children((0..7).map(|n| {
                let name = &self.words.days[((self.words.first + n) % 7) as usize];
                Node::text(0, name.to_uppercase()).width(40.0).font(13.0, 500, 13.0).colour(names).text_align(TextAlign::Center)
            })));
        let start = self.start();
        let day = |n: u32| {
            let d = day_after(start, n as i32);
            let (inside, allowed) = ((d.year, d.month) == self.month, self.allows(d));
            let corner = |at: u32| if n == at { 3.0 } else { 0.0 };
            let weight = if !inside || !allowed { 500 } else if d == self.today { 700 } else { 400 };
            let cell = Node::row(DAYS + n).size(40.0, 40.0).justify(Justify::Center).align(Align::Start).border_sides((1.0, 0.0, 0.0, 1.0), line()).radius((corner(0), corner(6), corner(41), corner(35)))
                .font(12.8, weight, 40.0).colour(if inside && allowed { strong() } else { faint.into() })
                .child(Node::text(0, d.day.to_string()));
            let cell = if n % 7 == 6 { cell.pad((0.0, 1.0, 0.0, 0.0)).child(Node::row(0).width(1.0).background(edge).pin((Some(-1.0), Some(0.0), Some(0.0), None))) } else { cell };
            let cell = if n >= 35 { cell.child(Node::row(0).height(1.0).background(edge).pin((None, Some(0.0), Some(0.0), Some(-1.0)))) } else { cell };
            let cell = if self.chosen == Some(d) { cell.child(Node::row(0).height(3.0).background(Paint::token("brand-500", 0xff58_65f2)).pin((None, Some(0.0), Some(0.0), Some(0.0)))) } else { cell };
            let cell = if self.at_key == Some(d) { cell.border(0xff52_99ef) } else { cell };
            if allowed { cell.press().hover(Change::fill(Paint::token("brand-500", 0xff58_65f2)).colour(0xffff_ffff)) } else { cell.background(off) }
        };
        let weeks = (0..6).map(|w| Node::row(0).children((0..7).map(|d| day(w * 7 + d))));
        let inner = Node::column(0).size(322.0, 364.8).border(line()).radius(4.8).pad(20.0).background(surface())
            .child(head).children(weeks)
            .children(arrow(EARLIER, BACK, Pin { top: Some(20.0), left: Some(20.0), ..Pin::default() }, earlier))
            .children(arrow(LATER, NEXT, Pin::top_right(20.0, 20.0), later));
        Node::column(0).width(340.0).height(385.8).align(Align::Start).pad(8.0).radius(12.0).background(surface()).border(line()).shadow(Shadow::High).child(inner)
    }
}

impl Ui {
    pub(super) fn on_drop(&self, at: Option<(f32, f32)>) -> bool {
        at.is_some_and(|(x, y)| self.boxes.as_ref().and_then(|b| b.drop.as_ref()).is_some_and(|d| d.at.contains(x, y)))
    }

    /// A press beside it closes it and goes on to what it's on, but for what it belongs to
    pub(super) fn leave_drop(&mut self) {
        if !self.pressed || self.on_drop(Some(self.press_at)) {
            return;
        }
        if let Some(boxes) = &mut self.boxes {
            boxes.shut = boxes.drop.take().map(|d| d.tag);
        }
    }

    /// Draws it over the windows; what was picked, for the node with this tag
    pub(super) fn draw_drop(&mut self, window: Rect) -> Option<(u32, Input)> {
        let (light, still) = self.boxes.as_ref().map(|b| (b.light(), b.still))?;
        let mut drop = self.boxes.as_mut()?.drop.take()?;
        if drop.age == 0.0 {
            self.boxes.iter_mut().for_each(|b| b.forget_view(KEY));
        }
        drop.age += self.dt;
        let mut picked = std::mem::take(&mut self.input.keys).into_iter().find_map(|key| drop.key(key));
        let row = self.mouse.and_then(|at| self.boxes.as_ref()?.pressable_at(KEY, at));
        if let Kind::Choices(c) = &mut drop.kind {
            if c.point(self.mouse, row) {
                drop.root = None;
            }
        }
        let root = drop.root.take().unwrap_or_else(|| Arc::new(drop.tree(light)));
        let size = self.lay_boxes(KEY, &root, (window.w - 2.0 * POPOUT_MARGIN, window.h - 2.0 * POPOUT_MARGIN), drop.age);
        let (x, y, over) = beside(window, drop.anchor, size, false);
        drop.at = Rect::new(x, y, size.0, size.1);
        let t = if still { 1.0 } else { (drop.age / 0.2).min(1.0) };
        self.animating |= t < 1.0;
        if t < 1.0 {
            self.p.layer(window, None, bezier(EASE_OUT, t * 2.0));
        }
        let away = 10.0 * (1.0 - bezier(EASE_OUT, t)) * if over { -1.0 } else { 1.0 };
        let (said, _) = self.draw_boxes("", KEY, (x, y), true, drop.age, Matrix3x2::translation(0.0, away), window);
        if t < 1.0 {
            self.p.unlayer();
        }
        self.p.set_transform(&Matrix3x2::identity());
        drop.root = Some(root);
        for (node, _, _) in said {
            picked = picked.or(drop.click(node));
        }
        if picked.is_none() {
            self.boxes.as_mut()?.drop = Some(drop);
            return None;
        }
        picked.map(|input| (drop.tag, input))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i32, month: u8, day: u8) -> Day {
        Day::new(year, month, day).unwrap()
    }

    #[test]
    fn one_row_of_a_list_stands_out() {
        let mut c = Choices { options: ["a", "b", "c"].map(|v| (v.into(), v.into())).to_vec(), selected: Some(1), active: 1, mouse: None };
        let looks = |c: &Choices| c.tree(180.0).children[0].children.iter().map(|row| row.widget.style().unwrap().background.clone()).collect::<Vec<_>>();
        let (active, selected) = (Some(Paint::token("interactive-background-hover", 0x1f97_979f)), Some(Paint::token("interactive-background-selected", 0x3397_979f)));
        assert_eq!(looks(&c), [None, active.clone(), None], "what's selected, when it opens");
        assert!(c.point(Some((1.0, 1.0)), Some(DAYS + 2)));
        assert_eq!(looks(&c), [None, selected, active]);
        c.active = 0;
        assert!(!c.point(Some((1.0, 1.0)), Some(DAYS + 2)) && c.active == 0, "a mouse that rests leaves it to the keys");
        assert!(!c.point(Some((2.0, 1.0)), None) && c.active == 0, "beside the rows it stays");
    }

    #[test]
    fn weeks_start_where_the_language_has_them() {
        assert_eq!([day(2026, 12, 25), day(2026, 11, 1), day(2024, 2, 29), day(2000, 1, 1)].map(weekday), [5, 0, 4, 6]);
        assert_eq!((day_after(day(2026, 12, 25), 7), day_after(day(2024, 3, 1), -1), day_after(day(2026, 1, 1), -40)), (day(2027, 1, 1), day(2024, 2, 29), day(2025, 11, 22)));
        let mut c = Calendar::open(Some(day(2026, 11, 20)), Some(day(2026, 10, 5)), Some(day(2026, 11, 28)));
        c.words = words("en-US");
        assert_eq!((c.start(), c.words.months[10].as_str(), c.words.days[0].as_str()), (day(2026, 11, 1), "November", "Su"));
        c.words = words("de");
        assert_eq!((c.start(), c.words.days[1].as_str()), (day(2026, 10, 26), "Mo"));
        assert!(c.allows(day(2026, 10, 5)) && !c.allows(day(2026, 10, 4)) && !c.allows(day(2026, 11, 29)));
        let tree = c.tree(false);
        tree.validate().unwrap();
        let tags = |n: &Node, out: &mut Vec<u32>| {
            fn go(n: &Node, out: &mut Vec<u32>) {
                if n.widget.style().is_some_and(|s| s.press) { out.push(n.tag) }
                n.children.iter().for_each(|c| go(c, out));
            }
            go(n, out);
        };
        let mut found = vec![];
        tags(&tree, &mut found);
        assert!(found.contains(&EARLIER) && !found.contains(&LATER), "nothing after November");
        assert!(found.contains(&(DAYS + 33)) && !found.contains(&(DAYS + 34)), "the 28th is the last that can be picked");
    }
}
