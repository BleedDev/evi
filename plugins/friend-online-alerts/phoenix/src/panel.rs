//! What its settings show under the switches: who's watched, and the latest alerts.

use evi_plugin::extensions::intl::{Format, Width};
use evi_plugin::extensions::ui::*;
use evi_plugin::Evi;

use crate::strings::{t, tc};

/// What's pressed or typed in, by its tag. The buttons of the people come after `PEOPLE`.
pub const FIELD: u32 = 1;
pub const ADD: u32 = 2;
pub const CLEAR: u32 = 3;
pub const PEOPLE: u32 = 10;

/// As much of a list as a view can hold
const MOST: usize = 500;

pub struct Row {
    pub tag: u32,
    pub id: u64,
    pub name: String,
    pub avatar: Option<String>,
}

pub struct Shown {
    pub people: Vec<Row>,
    pub all_friends: bool,
    pub typed: String,
    pub can_add: bool,
    /// (when, what), newest first
    pub log: Vec<(String, String)>,
}

fn white() -> Paint { Paint::token("white", 0xffffffff) }

fn label(text: &str) -> Node {
    Node::text(0, text).font(16.0, 500, 20.0).colour(Paint::token("text-strong", 0xfff2f3f5))
}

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
        .child(Node::text(0, text).font(14.0, 500, 18.0).colour(white()).lines(1))
}

fn person(row: &Row) -> Node {
    let id = row.id.to_string();
    let face = match &row.avatar {
        Some(url) => Node::picture(0, Image::Url(url.clone()), 24, 24).cover(),
        None => Node::row(0).background(Paint::token("background-modifier-accent", 0x804e5058)),
    };
    let name = if row.name == id { id } else { format!("{} ({id})", row.name) };
    Node::row(0).gap(8.0).align(Align::Center).pad((4.0, 0.0))
        .child(face.size(24.0, 24.0).radius(12.0))
        .child(hint(name).lines(1).grow())
        .child(button(row.tag, t("panel.remove"), true, false))
}

pub fn view(s: &Shown) -> Node {
    let count = s.people.len() as u64;
    let who = match (count, s.all_friends) {
        (0, true) => t("panel.allFriends").to_string(),
        (0, false) => t("panel.nobody").to_string(),
        (n, true) => tc("panel.countAll", n),
        (n, false) => tc("panel.count", n),
    };
    let people = (count > 0).then(|| Node::column(0).margin((8.0, 0.0, 0.0)).children(s.people.iter().take(MOST).map(person)));
    let log = s.log.iter().map(|(at, text)| {
        Node::row(0).gap(8.0).pad((2.0, 0.0)).child(hint(at).tabular().rigid()).child(hint(text).grow())
    });
    Node::column(0)
        .child(label(t("panel.watched")))
        .child(hint(who).pretty())
        .children(people)
        .child(Node::row(0).gap(8.0).align(Align::Center).margin((8.0, 0.0))
            .child(Node::field(FIELD, &s.typed, t("panel.userIdPlaceholder")).grow())
            .child(button(ADD, t("panel.add"), false, !s.can_add)))
        .child(label(t("panel.recent")))
        .child(hint(t(if s.log.is_empty() { "panel.recent.none" } else { "panel.recent.some" })).pretty())
        .child(button(CLEAR, t("panel.clear"), true, s.log.is_empty()).align_self(Align::Start))
        .children(log)
}

/// When something was, by Windows' region: the time, with the date if that isn't today
pub fn times(evi: Evi, at: &[u64], now: u64) -> Vec<String> {
    let minutes = |ms: u64| (ms / 60_000) as i64 + i64::from(evi.utc_offset());
    let formats = at.iter().map(|&ms| match minutes(ms).div_euclid(1440) == minutes(now).div_euclid(1440) {
        true => Format::Fields { at_ms: ms as i64, skeleton: "jmm".into() },
        false => Format::date(ms as i64, Width::Short).time(Width::Short),
    });
    match evi.format(None, formats.collect()) {
        Ok(texts) if texts.len() == at.len() => texts,
        _ => at.iter().map(|&ms| Evi::clock(minutes(ms).rem_euclid(1440) as i32)).collect(),
    }
}
