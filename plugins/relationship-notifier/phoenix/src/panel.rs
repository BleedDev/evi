//! The history in its settings, and the words for one entry of it.

use evi_plugin::extensions::intl::{Format, Width};
use evi_plugin::extensions::ui::*;
use evi_plugin::Evi;

use crate::history::{Entry, Kind};
use crate::strings::{t, tv};

/// What's pressed or typed in, by its tag. The filters come after `FILTERS`: everything, then
/// `Kind::ALL`.
pub const CLEAR: u32 = 1;
pub const SEARCH: u32 = 2;
pub const PREVIOUS: u32 = 3;
pub const NEXT: u32 = 4;
pub const FILTERS: u32 = 10;

pub const PAGE_SIZE: usize = 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub time: String,
    pub text: String,
    /// "While you were offline · Friends since Mar 3, 2024"
    pub details: String,
}

pub struct Shown {
    /// How many there are, and of each kind
    pub count: usize,
    pub of: [usize; 6],
    pub kept: bool,
    pub armed: bool,
    pub filter: Option<Kind>,
    pub query: String,
    /// This page of what the filter and the search leave
    pub lines: Vec<Line>,
    pub page: usize,
    pub pages: usize,
}

/// One page of the entries that match, the page moved to one there is: (entries, page, pages)
pub fn page<'a>(all: &'a [Entry], filter: Option<Kind>, query: &str, page: usize) -> (Vec<&'a Entry>, usize, usize) {
    let found: Vec<&Entry> = all.iter().filter(|e| e.matches(filter, query)).collect();
    let pages = found.len().div_ceil(PAGE_SIZE).max(1);
    let page = page.min(pages - 1);
    (found.into_iter().skip(page * PAGE_SIZE).take(PAGE_SIZE).collect(), page, pages)
}

/// How entries read, their dates by Windows' region: the time, with the date if that isn't today
pub fn lines(evi: Evi, entries: &[Entry], now: u64) -> Vec<Line> {
    let minutes = |ms: u64| (ms / 60_000) as i64 + i64::from(evi.utc_offset());
    let today = minutes(now).div_euclid(1440);
    let mut formats = Vec::new();
    for e in entries {
        formats.push(match minutes(e.at).div_euclid(1440) == today {
            true => Format::Fields { at_ms: e.at as i64, skeleton: "jmm".into() },
            false => Format::date(e.at as i64, Width::Short).time(Width::Short),
        });
        formats.extend(e.since.map(|since| Format::date(since as i64, Width::Medium)));
    }
    let asked = formats.len();
    // Without Windows' own dates they're in English
    let mut texts = evi.format(None, formats).ok().filter(|t| t.len() == asked).map(Vec::into_iter);
    let mut next = |ms: u64, english: &dyn Fn(i64) -> String| texts.as_mut().and_then(Iterator::next).unwrap_or_else(|| english(minutes(ms)));
    entries.iter().map(|e| {
        let time = next(e.at, &|m| Evi::clock(m.rem_euclid(1440) as i32));
        let since = e.since.map(|since| next(since, &|m| Evi::long_date(m)));
        let offline = e.offline_since.map(|_| t("log.offline").to_string());
        let friends = since.map(|date| tv("log.friendsSince", &[("date", &date)]));
        Line { time, text: e.text(), details: offline.into_iter().chain(friends).collect::<Vec<_>>().join(" · ") }
    }).collect()
}

fn strong() -> Paint { Paint::token("text-strong", 0xfff2f3f5) }

fn hint(text: impl Into<String>) -> Node {
    Node::text(0, text).font(14.0, 400, 18.0).colour(Paint::token("text-subtle", 0xffb5bac1))
}

/// Discord's small button, in its red or its own colour
fn button(tag: u32, text: &str, red: bool, off: bool) -> Node {
    let kind = if red { "critical-primary" } else { "primary" };
    let [rest, hover, down] = if red { [0xffda373c, 0xffa12828, 0xff8f2426] } else { [0xff5865f2, 0xff4752c4, 0xff3c45a5] };
    let fill = |state: &str, or: u32| Paint::token(format!("control-{kind}-background-{state}"), or);
    Node::row(tag).height(32.0).min_width(60.0).pad((0.0, 16.0)).radius(8.0).center().rigid().align_self(Align::Center)
        .background(fill("default", rest)).press().hover(Change::fill(fill("hover", hover))).down(Change::fill(fill("active", down))).ease(150)
        .disabled(off)
        .child(Node::text(0, text).font(14.0, 500, 18.0).colour(Paint::token("white", 0xffffffff)).lines(1))
}

fn chip(tag: u32, label: &str, count: usize, on: bool) -> Node {
    let (text, edge) = match on {
        true => (strong(), strong()),
        false => (Paint::token("text-default", 0xffdbdee1), Paint::token("border-normal", 0x3397979f)),
    };
    let fill = if on { Paint::token("interactive-background-selected", 0x3397979f) } else { Paint::token("background-mod-normal", 0x2997979f) };
    Node::row(tag).gap(6.0).align(Align::Center).height(30.0).pad((0.0, 12.0)).radius(15.0).rigid()
        .border(edge).background(fill).press().hover(Change::fill(Paint::token("interactive-background-hover", 0x1f97979f)))
        .font(14.0, 500, 18.0).colour(text)
        .child(Node::text(0, label).lines(1))
        .child(Node::text(0, count.to_string()).colour(Paint::token("text-muted", 0xff949ba4)))
}

pub fn view(s: &Shown) -> Node {
    let none = s.count == 0;
    let count = if none { t("log.empty").to_string() } else { tv("log.count", &[("count", &s.count.to_string())]) };
    let kept = t(if s.kept { "log.kept" } else { "log.memory" });
    let head = Node::column(0)
        .child(Node::text(0, t("log.title")).font(16.0, 500, 20.0).colour(strong()))
        .child(hint(format!("{count} {kept}")).pretty())
        .child(button(CLEAR, t(if s.armed { "log.confirm" } else { "log.clear" }), true, none).align_self(Align::Start));
    if none {
        return head;
    }
    let kinds = Kind::ALL.into_iter().zip(s.of).enumerate().filter(|(_, (kind, n))| *n > 0 || s.filter == Some(*kind));
    let chips = std::iter::once(chip(FILTERS, t("filter.all"), s.count, s.filter.is_none()))
        .chain(kinds.map(|(i, (kind, n))| chip(FILTERS + 1 + i as u32, kind.label(), n, s.filter == Some(kind))));
    let nothing = s.lines.is_empty().then(|| hint(t("log.noMatch")));
    let lines = s.lines.iter().map(|l| {
        let text = if l.details.is_empty() { l.text.clone() } else { format!("{} · {}", l.text, l.details) };
        Node::row(0).gap(8.0).pad((2.0, 0.0)).child(hint(&l.time).tabular().rigid()).child(hint(text).grow())
    });
    let pages = (s.pages > 1).then(|| {
        let at = tv("log.page", &[("page", &(s.page + 1).to_string()), ("pages", &s.pages.to_string())]);
        Node::row(0).gap(8.0).align(Align::Center).margin((8.0, 0.0, 0.0))
            .child(button(PREVIOUS, t("log.previous"), false, s.page == 0))
            .child(hint(at).tabular())
            .child(button(NEXT, t("log.next"), false, s.page + 1 >= s.pages))
    });
    head
        .child(Node::field(SEARCH, &s.query, t("log.search")))
        .child(Node::row(0).gap(8.0).wrap(8.0).margin((8.0, 0.0)).children(chips))
        .children(nothing)
        .children(lines)
        .children(pages)
}
