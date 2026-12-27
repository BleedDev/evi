//! Timezones for Evi on Phoenix: remember where someone lives and see what time it is there.
//!
//! - Set it from someone's right-click menu: a city, a country, "EST" or "UTC+3".
//! - Their time is under their name in your DMs, and a small clock shows it in chat, on profiles and
//!   in the member list. Its face is filled while it's night there.
//! - Kept on this PC in the form Evi on desktop kept it, and taken over from there the first time.
//! - Once a minute the clocks that are on screen are asked for again, no others.

mod table;
mod zones;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use evi_plugin::data::{display_name, now_ms};
use evi_plugin::extensions::ui::{Decorate, Rendered};
use evi_plugin::extensions::{Event, Handle, Reply, Resource};
use evi_plugin::*;
use serde_json::Value;
use zones::{difference, offset_label, Zone};

/// Where people's zones are saved, and their key in desktop's settings
const ZONES: &str = "zones";
/// The dialog that sets one
const PICK: &str = "pick";
/// Timers: the next minute, and finding out names
const MINUTE: &str = "minute";
const NAMES: &str = "names";
/// Zones the dialog lists at once
const LISTED: usize = 12;
/// Where clocks go: a registration's tag, its setting, whether that's on at first, the row and the
/// place in it
const PLACES: [(u32, &str, bool, Place, Slot); 3] = [
    (1, "showInChat", true, Place::ChatHeader, Slot::BeforeTimestamp),
    (2, "showInMemberList", false, Place::MemberList, Slot::AfterBadges),
    (3, "showOnProfiles", true, Place::Profile, Slot::ProfileBadges),
];

#[derive(Default)]
struct State {
    zones: BTreeMap<u64, &'static Zone>,
    names: HashMap<u64, String>,
    /// Whose clock Evi was given since the last minute
    asked: HashSet<u64>,
    in_dms: bool,
    clock24: bool,
    /// Who the dialog is for, and its search
    who: u64,
    query: String,
}

pub struct Timezones {
    evi: Evi,
    state: Mutex<State>,
    /// Held while that place shows clocks: dropping one takes them away
    shown: Mutex<HashMap<u32, Handle>>,
}

fn unix() -> i64 {
    (now_ms() / 1000) as i64
}

fn saved(v: &Value) -> BTreeMap<u64, &'static Zone> {
    let people = v.as_object().into_iter().flatten();
    people.filter_map(|(id, zone)| Some((id.parse().ok().filter(|id| *id != 0)?, zones::find(zone.as_str()?)?))).collect()
}

/// Minutes since 1970 on the clock there
fn local(zone: &Zone, unix: i64) -> i64 {
    unix.div_euclid(60) + i64::from(zone.offset(unix))
}

fn clock(minutes: i64, clock24: bool) -> String {
    let m = minutes.rem_euclid(1440) as i32;
    if clock24 { format!("{:02}:{:02}", m / 60, m % 60) } else { Evi::clock(m) }
}

/// 1970 began on a Thursday
fn weekday(minutes: i64) -> &'static str {
    ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][minutes.div_euclid(1440).rem_euclid(7) as usize]
}

/// A clock face with their time, to five minutes; filled from 9 PM to 7 AM
fn face(minutes: i64) -> String {
    let m = minutes.rem_euclid(1440) / 5 * 5;
    let hand = |turn: f64, length: f64| {
        let (y, x) = (turn * std::f64::consts::TAU).sin_cos();
        format!("M12 12L{:.1} {:.1}", 12. + y * length, 12. - x * length)
    };
    let hands = hand((m % 720) as f64 / 720., 4.5) + &hand((m % 60) as f64 / 60., 6.5);
    let (fill, colour) = if (7 * 60..21 * 60).contains(&m) { ("none", "#949ba4") } else { ("#949ba4", "#2b2d31") };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="9.5" fill="{fill}" stroke="#949ba4" stroke-width="2"/><path d="{hands}" fill="none" stroke="{colour}" stroke-width="2" stroke-linecap="round"/></svg>"##
    )
}

impl Timezones {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Evi asks for these people's clocks again, and for the lines in your DMs
    fn redraw(&self, ids: impl IntoIterator<Item = u64>) {
        let shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            for handle in shown.values() {
                let _ = handle.invalidate(Some(id));
            }
        }
        drop(shown);
        self.evi.refresh();
    }

    fn next_minute(&self) {
        self.evi.timer(MINUTE, 60_000 - now_ms() % 60_000 + 50);
    }

    /// Sets or forgets someone's zone
    fn set(&self, id: u64, zone: Option<&'static Zone>) {
        let text = {
            let mut g = self.lock();
            match zone {
                Some(zone) => g.zones.insert(id, zone),
                None => g.zones.remove(&id),
            };
            written(&g.zones)
        };
        if !self.evi.save(ZONES, &text) {
            self.evi.log("couldn't save");
        }
        self.redraw([id]);
        self.next_minute();
    }

    /// Someone's name, looked up once. Not while something is drawn: it reads a file
    fn name(&self, id: u64) -> String {
        if let Some(name) = self.lock().names.get(&id) {
            return name.clone();
        }
        let user = self.evi.user(&id.to_string()).and_then(|u| serde_json::from_str::<Value>(&u).ok());
        match user.as_ref().map(display_name).filter(|n| n != "Unknown user") {
            Some(name) => self.lock().names.entry(id).or_insert(name).clone(),
            None => "them".into(),
        }
    }

    fn pick(&self, id: u64) {
        self.name(id);
        {
            let mut g = self.lock();
            g.who = id;
            g.query.clear();
        }
        self.evi.show(PICK);
    }

    fn choose(&self, zone: Option<&'static Zone>) {
        let id = self.lock().who;
        self.set(id, zone);
        self.evi.hide(PICK);
        let name = self.name(id);
        self.evi.toast(zone.map_or_else(|| format!("Timezone removed for {name}"), |z| format!("Timezone set for {name}: {}", z.city())), Tone::Success);
    }

    /// The clock after `id`'s name, empty for none. Asked while a row is drawn: never waits. Evi
    /// asks again after `Pass`
    fn icon(&self, id: u64) -> Reply {
        let Ok(mut g) = self.state.try_lock() else { return Reply::Pass };
        let Some(zone) = g.zones.get(&id).copied() else { return Reply::Render(Rendered::default()) };
        g.asked.insert(id);
        let now = unix();
        let there = local(zone, now);
        let offset = zone.offset(now);
        let words = format!("Their time: {} {} ({}) · {}", weekday(there), clock(there, g.clock24), offset_label(offset), difference(offset, self.evi.utc_offset()));
        Reply::Render(Rendered::svg_piece(words, face(there), None))
    }
}

fn written(zones: &BTreeMap<u64, &'static Zone>) -> String {
    Value::Object(zones.iter().map(|(id, z)| (id.to_string(), z.id.into())).collect()).to_string()
}

impl Plugin for Timezones {
    fn new(evi: Evi) -> Self {
        let zones = evi.load(ZONES).and_then(|t| serde_json::from_str(&t).ok()).map(|v| saved(&v)).unwrap_or_default();
        let p = Timezones { evi, state: Mutex::new(State { zones, in_dms: true, ..Default::default() }), shown: Mutex::default() };
        p.next_minute();
        p.evi.timer(NAMES, 0);
        p
    }

    fn timer(&self, id: &str) {
        match id {
            MINUTE => {
                let (asked, dms) = {
                    let mut g = self.lock();
                    (std::mem::take(&mut g.asked), g.in_dms && !g.zones.is_empty())
                };
                if dms || !asked.is_empty() {
                    self.redraw(asked);
                }
                if !self.lock().zones.is_empty() {
                    self.next_minute();
                }
            }
            NAMES => {
                let ids: Vec<u64> = self.lock().zones.keys().copied().collect();
                for id in ids {
                    self.name(id);
                }
            }
            _ => {}
        }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let on = |key: &str, default: bool| v.get(key).and_then(Value::as_bool).unwrap_or(default);
        let desktop = v.get(ZONES).map(saved).unwrap_or_default();
        let taken = {
            let mut g = self.lock();
            g.in_dms = on("showInDms", true);
            g.clock24 = v.get("timeFormat").and_then(Value::as_str) == Some("24h");
            let first = g.zones.is_empty() && !desktop.is_empty() && self.evi.load(ZONES).is_none();
            first.then(|| {
                g.zones = desktop;
                written(&g.zones)
            })
        };
        if let Some(text) = taken {
            self.evi.save(ZONES, &text);
            self.evi.timer(NAMES, 0);
            self.next_minute();
        }
        {
            let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
            for (tag, key, default, place, slot) in PLACES {
                if !on(key, default) {
                    shown.remove(&tag);
                } else if let std::collections::hash_map::Entry::Vacant(e) = shown.entry(tag) {
                    // Without asking whether Evi has the place: the one on profiles is ready after plugins start
                    match self.evi.register(tag, Resource::Decorator { target: Decorate::Person { place, slot }, priority: 0 }) {
                        Ok(handle) => drop(e.insert(handle)),
                        Err(why) => self.evi.log(&format!("no clocks in {}: {why:?}", place.name())),
                    }
                }
            }
        }
        let all: Vec<u64> = self.lock().zones.keys().copied().collect();
        self.redraw(all);
    }

    fn options(&self) -> Vec<Opt> {
        vec![
            Opt::select("timeFormat", "Time format", "", "auto", &[("auto", "Like Discord"), ("12h", "12-hour (3:42 PM)"), ("24h", "24-hour (15:42)")]),
            Opt::switch("showInDms", "In your DMs", "Their time under their name.", true),
            Opt::switch("showInChat", "In chat", "A small clock on each message, filled while it's night there.", true),
            Opt::switch("showOnProfiles", "On profiles", "A clock next to the badges; hover it for their time.", true),
            Opt::switch("showInMemberList", "In the member list", "A small clock after each name.", false),
        ]
    }

    fn panel(&self) -> Vec<Row> {
        let g = self.lock();
        if g.zones.is_empty() {
            return vec![Row::info("People", "Nobody yet. Right-click someone and choose Set Timezone.")];
        }
        let now = unix();
        let mut people: Vec<Row> = g
            .zones
            .iter()
            .map(|(id, zone)| {
                let name = g.names.get(id).cloned().unwrap_or_else(|| format!("User {id}"));
                Row::action(id.to_string(), name, format!("{} · {}", zone.city(), clock(local(zone, now), g.clock24)), "Change")
            })
            .collect();
        people.sort_by_cached_key(|r| r.title.to_lowercase());
        people
    }

    fn pressed(&self, id: &str) {
        if let Ok(id) = id.parse() {
            self.pick(id);
        }
    }

    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let id = target.user.as_deref().and_then(|id| id.parse::<u64>().ok()).filter(|_| target.kind == MenuKind::User);
        let Some(id) = id.filter(|id| self.evi.account_id().is_none_or(|me| me.get() != *id)) else { return Vec::new() };
        let g = self.lock();
        let set = MenuItem::new("set", "Set Timezone");
        match g.zones.get(&id) {
            Some(zone) => vec![
                set.subtext(&format!("{} · {}", zone.city(), clock(local(zone, unix()), g.clock24))),
                MenuItem::new("remove", "Remove Timezone").danger(),
            ],
            None => vec![set],
        }
    }

    fn menu_pressed(&self, item: &str, target: &MenuTarget) {
        let Some(id) = target.user.as_deref().and_then(|id| id.parse().ok()) else { return };
        match item {
            "set" => self.pick(id),
            "remove" => self.set(id, None),
            _ => {}
        }
    }

    fn dialog(&self, id: &str) -> Option<Dialog> {
        if id != PICK {
            return None;
        }
        let g = self.lock();
        let now = unix();
        let current = g.zones.get(&g.who).copied();
        let hint = match current {
            Some(z) => format!("Now {}, {} {} there.", z.city(), weekday(local(z, now)), clock(local(z, now), g.clock24)),
            None => "Search a city, a region, an abbreviation like EST, or an offset like UTC+3.".into(),
        };
        let mut d = Dialog::new(&format!("Set timezone for {}", g.names.get(&g.who).map_or("them", String::as_str)))
            .item(Item::text(&hint))
            .item(Opt::text("query", "Search", "", &g.query, "Istanbul, PST, UTC+3…").max(64));
        let found = zones::search(&g.query, now);
        let searched = !g.query.trim().is_empty();
        if searched {
            for zone in found.iter().take(LISTED) {
                let about = [zone.region(), offset_label(zone.offset(now)), clock(local(zone, now), g.clock24)];
                let about = about.iter().filter(|s| !s.is_empty()).map(String::as_str).collect::<Vec<_>>().join(" · ");
                d = d.item(Row::action(zone.id, zone.city(), about, "Choose"));
            }
            match found.len() {
                0 => d = d.item(Item::text(&format!("No timezone matches “{}”.", g.query.trim()))),
                n if n > LISTED => d = d.item(Item::text(&format!("{} more. Type more to narrow it down.", n - LISTED))),
                _ => {}
            }
        }
        if current.is_some() {
            d = d.button(Button::new("remove", "Remove").danger());
        }
        d = d.button(Button::new("cancel", "Cancel"));
        if let Some(first) = found.first().filter(|_| searched) {
            d = d.button(Button::new("first", &format!("Choose {}", first.city())).primary());
        }
        Some(d)
    }

    fn input(&self, dialog: &str, id: &str, value: &str) {
        if dialog != PICK {
            return;
        }
        match id {
            "" => {}
            "query" => self.lock().query = value.into(),
            "cancel" => drop(self.evi.hide(PICK)),
            "remove" => self.choose(None),
            "first" => {
                let first = zones::search(&self.lock().query, unix()).first().copied();
                if first.is_some() {
                    self.choose(first);
                }
            }
            zone => {
                if let Some(zone) = zones::find(zone) {
                    self.choose(Some(zone));
                }
            }
        }
    }

    /// "3:42 PM · 2h ahead of you". Asked while the DM list is drawn: never waits
    fn under_name(&self, user: &str) -> Option<String> {
        let g = self.state.try_lock().ok().filter(|g| g.in_dms)?;
        let zone = g.zones.get(&user.parse().ok()?)?;
        let now = unix();
        Some(format!("{} · {}", clock(local(zone, now), g.clock24), difference(zone.offset(now), self.evi.utc_offset())))
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Render { id, .. } => self.icon(id),
            _ => Reply::Pass,
        }
    }
}

export!(Timezones);

#[cfg(test)]
mod tests {
    use super::*;

    /// One test at a time: `Evi::for_tests` keeps one storage
    fn plugin(settings: &str) -> (MutexGuard<'static, ()>, Timezones) {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let evi = Evi::for_tests();
        evi.forget(ZONES);
        Evi::put_for_tests("user", "7", r#"{"id":"7","username":"ada","global_name":"Ada"}"#);
        let p = Timezones::new(evi);
        p.settings(settings);
        (alone, p)
    }

    fn on(user: &str) -> MenuTarget {
        MenuTarget { kind: MenuKind::User, user: Some(user.into()), ..Default::default() }
    }

    fn icon(p: &Timezones, id: u64) -> Option<String> {
        match p.extension(Event::Render { tag: 1, id }) {
            Reply::Render(r) => r.pieces.first().map(|p| p.text.clone()),
            other => panic!("{other:?}"),
        }
    }

    fn buttons(p: &Timezones) -> Vec<String> {
        p.dialog(PICK).unwrap().buttons.into_iter().map(|b| b.label).collect()
    }

    /// `Evi::for_tests` is at UTC, and you're user 1
    #[test]
    fn set_from_the_menu_shown_then_removed() {
        let (_alone, p) = plugin("{}");
        assert!(p.menu(&on("1")).is_empty(), "you");
        assert_eq!(p.menu(&on("7")), [MenuItem::new("set", "Set Timezone")]);
        assert_eq!((icon(&p, 7), p.under_name("7")), (None, None));
        p.menu_pressed("set", &on("7"));
        assert_eq!(p.dialog(PICK).unwrap().title, "Set timezone for Ada");
        assert_eq!(buttons(&p), ["Cancel"]);
        p.input(PICK, "query", "india");
        assert_eq!(buttons(&p), ["Cancel", "Choose Kolkata"]);
        p.input(PICK, "first", "");
        assert!(p.under_name("7").unwrap().ends_with(" · 5h 30m ahead of you"));
        let words = icon(&p, 7).unwrap();
        assert!(words.starts_with("Their time: ") && words.ends_with(" (UTC+5:30) · 5h 30m ahead of you") && words.len() < 120, "{words}");
        assert!(p.menu(&on("7"))[0].subtext.as_deref().unwrap().starts_with("Kolkata · "));
        assert_eq!(p.evi.load(ZONES).as_deref(), Some(r#"{"7":"Asia/Kolkata"}"#));
        assert_eq!(p.panel()[0].title, "Ada");
        p.menu_pressed("remove", &on("7"));
        assert_eq!((icon(&p, 7), p.under_name("7"), p.evi.load(ZONES).as_deref()), (None, None, Some("{}")));
    }

    #[test]
    fn desktops_are_taken_over_once() {
        let settings = r#"{"zones":{"7":"Asia/Calcutta","8":"Nowhere/Else","x":"UTC"},"timeFormat":"24h"}"#;
        let (_alone, p) = plugin(settings);
        assert_eq!(p.evi.load(ZONES).as_deref(), Some(r#"{"7":"Asia/Kolkata"}"#));
        p.menu_pressed("remove", &on("7"));
        p.settings(settings);
        assert_eq!(p.panel()[0].title, "People", "removed stays removed");
    }

    #[test]
    fn settings_and_the_minute() {
        let (_alone, p) = plugin(r#"{"showInDms":false,"timeFormat":"24h"}"#);
        p.set(7, zones::find("UTC"));
        assert_eq!(p.under_name("7"), None);
        assert!(icon(&p, 7).is_some());
        assert_eq!(p.lock().asked.len(), 1);
        Evi::timers_for_tests();
        p.timer(MINUTE);
        assert!(p.lock().asked.is_empty());
        assert_eq!(Evi::timers_for_tests()[0].0, MINUTE);
        assert_eq!([clock(5, true), clock(15 * 60 + 42, true), clock(15 * 60 + 42, false)], ["00:05", "15:42", "3:42 PM"]);
    }

    #[test]
    fn faces() {
        assert!(face(15 * 60).contains("M12 12L16.5 12.0M12 12L12.0 5.5"), "{}", face(15 * 60));
        assert_eq!(face(15 * 60), face(15 * 60 + 4));
        assert_ne!(face(3 * 60), face(15 * 60), "night and day");
    }

    #[test]
    fn a_search_with_nothing_or_too_much() {
        let (_alone, p) = plugin("{}");
        p.pressed("7");
        for (query, last) in [("zzz", "No timezone matches “zzz”."), ("america", "Type more to narrow it down.")] {
            p.input(PICK, "query", query);
            let d = p.dialog(PICK).unwrap();
            assert!(matches!(d.items.last(), Some(Item::Text(t)) if t.ends_with(last)), "{query}");
        }
        p.input(PICK, "Europe/Paris", "");
        assert_eq!(p.lock().zones[&7].id, "Europe/Paris");
    }
}
