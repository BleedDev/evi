//! Timezones for Evi on Phoenix: remember where someone lives and see what time it is there.
//!
//! - Set it from someone's right-click menu, in a picker of every zone: a city, a country, "EST" or "UTC+3".
//! - Their time is after their name in chat and in the member list, and on profiles a small clock shows it.
//! - Kept on this PC in the form Evi on desktop kept it, and taken over from there the first time.
//! - Once a minute the times that are on screen are asked for again, no others.

mod clock;
mod strings;
mod table;
mod views;
mod zones;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Mutex, MutexGuard};

use clock::Clock;
use evi_plugin::data::now_ms;
use evi_plugin::extensions::stores::{StoreDomain, StoreFilter, StoreKind, UserSettings};
use evi_plugin::extensions::ui::{Decorate, Piece, Rendered};
use evi_plugin::extensions::{Event, Handle, Input, Reply, Resource};
use evi_plugin::*;
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::Value;
use strings::{t, tv};
use views::{Picker, PICK};
use zones::Zone;

/// Where people's zones are saved, and their key in desktop's settings
const ZONES: &str = "zones";
/// Timers: the next minute, and finding out names
const MINUTE: &str = "minute";
const NAMES: &str = "names";
/// What's registered
const CHAT: u32 = 1;
const MEMBERS: u32 = 2;
const PROFILES: u32 = 3;
const PICKER: u32 = 4;
const PEOPLE: u32 = 5;
const LANGUAGE: u32 = 6;

type Zones = Vec<(u64, &'static Zone)>;

struct State {
    /// In the order they were set
    zones: Zones,
    names: HashMap<u64, String>,
    clock: Clock,
    /// What `clock` was made for: Discord's language and the format setting
    language: String,
    format: String,
    /// Whose time Evi was given since the last minute
    asked: HashSet<u64>,
    /// Who the picker is open for, and its search
    who: Option<u64>,
    query: String,
}

pub struct Timezones {
    evi: Evi,
    state: Mutex<State>,
    /// Held while that place shows times: dropping one takes them away
    shown: Mutex<HashMap<u32, (Resource, Handle)>>,
    picker: Mutex<Option<Handle>>,
    people: Mutex<Option<Handle>>,
    _language: Option<Handle>,
}

fn now() -> i64 {
    now_ms() as i64
}

/// When a message was sent, by its id
fn sent(message: u64) -> i64 {
    (message >> 22) as i64 + 1_420_070_400_000
}

/// `{"42":"Europe/Berlin"}` in its own order. What isn't a person or a zone is left out
#[derive(Default)]
struct Saved(Zones);

impl<'de> Deserialize<'de> for Saved {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct People;
        impl<'de> Visitor<'de> for People {
            type Value = Saved;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("zones by person")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Saved, A::Error> {
                let mut people = Zones::new();
                while let Some(id) = map.next_key::<String>()? {
                    let zone = map.next_value::<Value>()?;
                    let Some(id) = id.parse::<u64>().ok().filter(|id| *id != 0) else { continue };
                    let Some(zone) = zone.as_str().and_then(zones::find) else { continue };
                    put(&mut people, id, Some(zone));
                }
                Ok(Saved(people))
            }
        }
        from.deserialize_map(People)
    }
}

/// Desktop's settings, of which only the zones are read
struct Desktop(Saved);

impl<'de> Deserialize<'de> for Desktop {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Settings;
        impl<'de> Visitor<'de> for Settings {
            type Value = Desktop;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("settings")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Desktop, A::Error> {
                let mut zones = Saved::default();
                while let Some(key) = map.next_key::<String>()? {
                    if key == ZONES { zones = map.next_value()? } else { map.next_value::<IgnoredAny>()?; }
                }
                Ok(Desktop(zones))
            }
        }
        from.deserialize_map(Settings)
    }
}

fn put(people: &mut Zones, id: u64, zone: Option<&'static Zone>) {
    match (people.iter().position(|(who, _)| *who == id), zone) {
        (Some(n), Some(zone)) => people[n].1 = zone,
        (Some(n), None) => drop(people.remove(n)),
        (None, Some(zone)) => people.push((id, zone)),
        (None, None) => {}
    }
}

fn written(people: &Zones) -> String {
    let each: Vec<String> = people.iter().map(|(id, zone)| format!(r#""{id}":"{}""#, zone.id)).collect();
    format!("{{{}}}", each.join(","))
}

impl State {
    fn zone(&self, id: u64) -> Option<&'static Zone> {
        self.zones.iter().find(|(who, _)| *who == id).map(|(_, zone)| *zone)
    }

    /// "Istanbul · 3:42 PM"
    fn there(&self, zone: &Zone) -> String {
        format!("{} · {}", zone.city(), self.clock.time(zone, now(), false))
    }

    fn name(&self, id: u64) -> &str {
        self.names.get(&id).map_or(t("user.them"), String::as_str)
    }

    fn people(&self) -> Resource {
        let list: Vec<(String, String)> = self.zones.iter().map(|(id, zone)| (self.name(*id).to_string(), self.there(zone))).collect();
        views::people(&list)
    }

    fn picker(&self) -> Resource {
        let Some(who) = self.who else { return views::closed() };
        Picker { name: self.name(who), current: self.zone(who), query: &self.query, clock: &self.clock, now_ms: now() }.view()
    }
}

impl Timezones {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The picker and the people list as they are now
    fn redraw_views(&self) {
        let (people, picker) = {
            let g = self.lock();
            (g.people(), g.who.map(|_| g.picker()))
        };
        for (at, view) in [(&self.people, Some(people)), (&self.picker, picker)] {
            if let (Some(handle), Some(view)) = (&*at.lock().unwrap_or_else(|e| e.into_inner()), view) {
                let _ = handle.update(view);
            }
        }
    }

    /// After a zone, a setting or the language changed: every time again
    fn redraw(&self) {
        for (_, handle) in self.shown.lock().unwrap_or_else(|e| e.into_inner()).values() {
            let _ = handle.invalidate(None);
        }
        self.redraw_views();
    }

    fn next_minute(&self) {
        self.evi.timer(MINUTE, 60_000 - now_ms() % 60_000 + 50);
    }

    /// Follows Discord's language and the format setting. Whether anything changed
    fn learn(&self, format: Option<&str>) -> bool {
        strings::follow(self.evi);
        let settings = self.evi.store_snapshot::<UserSettings>(StoreKind::UserSettings);
        let language = settings.ok().and_then(|s| s.locale).filter(|l| !l.is_empty());
        let (language, format, zones) = {
            let g = self.lock();
            let language = language.unwrap_or_else(|| g.language.clone());
            let format = format.unwrap_or(&g.format).to_string();
            if g.language == language && g.format == format {
                return false;
            }
            (language, format, g.zones.clone())
        };
        let clock = Clock::learn(self.evi, &language, &format, zones.iter().map(|(_, zone)| *zone));
        let mut g = self.lock();
        (g.clock, g.language, g.format) = (clock, language, format);
        true
    }

    /// Sets or forgets someone's zone
    fn set(&self, id: u64, zone: Option<&'static Zone>) {
        let text = {
            let mut g = self.lock();
            if let Some(zone) = zone {
                g.clock.meet(self.evi, zone);
            }
            put(&mut g.zones, id, zone);
            written(&g.zones)
        };
        if !self.evi.save(ZONES, &text) {
            self.evi.log("couldn't save");
        }
        self.redraw();
        self.next_minute();
    }

    /// Someone's name, looked up once. Not while something is drawn: it reads a file
    fn find_name(&self, id: u64) {
        if self.lock().names.contains_key(&id) {
            return;
        }
        let user = self.evi.user(&id.to_string()).and_then(|u| serde_json::from_str::<Value>(&u).ok());
        let name = user.as_ref().and_then(|u| ["global_name", "username"].iter().filter_map(|k| u.get(*k)?.as_str()).find(|n| !n.trim().is_empty()));
        if let Some(name) = name {
            self.lock().names.insert(id, name.to_string());
        }
    }

    fn pick(&self, id: u64) {
        self.find_name(id);
        {
            let mut g = self.lock();
            (g.who, g.query) = (Some(id), String::new());
        }
        self.redraw_views();
        self.evi.show(PICK);
    }

    /// The picker is gone, or goes now
    fn close(&self, hide: bool) {
        {
            let mut g = self.lock();
            (g.who, g.query) = (None, String::new());
        }
        if hide {
            self.evi.hide(PICK);
        }
    }

    fn choose(&self, zone: &'static Zone) {
        let Some(id) = self.lock().who else { return };
        self.set(id, Some(zone));
        let text = tv("toast.set", &[("name", self.lock().name(id)), ("city", &zone.city())]);
        self.evi.toast(text, Tone::Success);
        self.close(true);
    }

    /// The time after `user`'s name, or the clock on their profile; empty for none. Asked while a row is
    /// drawn: never waits. Evi asks again after `Pass`
    fn time(&self, tag: u32, user: u64, message: Option<u64>) -> Reply {
        let Ok(mut g) = self.state.try_lock() else { return Reply::Pass };
        let Some(zone) = g.zone(user) else { return Reply::Render(Rendered::default()) };
        if message.is_none() {
            g.asked.insert(user);
        }
        let at = message.map_or_else(now, sent);
        let there = g.clock.there(zone, at);
        let tip = there.tooltip(t(if message.is_some() { "tooltip.sent" } else { "tooltip.theirs" }));
        let piece = match tag {
            CHAT => Piece::small_text(there.short, 12, tip),
            MEMBERS => Piece::small_text(there.short, 11, tip),
            _ => return Reply::Render(Rendered::svg_piece(tip, g.clock.face(zone, at), None)),
        };
        Reply::Render(Rendered { pieces: vec![piece], ..Rendered::default() })
    }

    /// Registers what the settings ask for and lets go of the rest
    fn show_in(&self, wanted: [(u32, bool, Decorate); 3]) {
        let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        for (tag, on, target) in wanted {
            let resource = Resource::Decorator { target, priority: 0 };
            if shown.get(&tag).is_some_and(|(now, _)| on && *now == resource) {
                continue;
            }
            shown.remove(&tag);
            if !on {
                continue;
            }
            // Without asking whether Evi has the place: the one on profiles is ready after plugins start
            match self.evi.register(tag, resource.clone()) {
                Ok(handle) => drop(shown.insert(tag, (resource, handle))),
                Err(why) => self.evi.log(&format!("no times in {target:?}: {why:?}")),
            }
        }
    }

    fn picked(&self, node: u32, input: Input) -> Reply {
        match (node, input) {
            (views::ROOT, Input::Closed) => self.close(false),
            (views::CLOSE, Input::Press) => self.close(true),
            (views::SEARCH, Input::Input(text)) => {
                self.lock().query = text;
                self.redraw_views();
            }
            (node, Input::Press) => {
                let zone = node.checked_sub(views::FIRST).and_then(|n| zones::all().get(n as usize));
                if let Some(zone) = zone {
                    self.choose(zone);
                }
            }
            _ => return Reply::Pass,
        }
        Reply::Handled
    }
}

impl Plugin for Timezones {
    fn new(evi: Evi) -> Self {
        let zones = evi.load(ZONES).and_then(|text| serde_json::from_str::<Saved>(&text).ok()).unwrap_or_default().0;
        let state = State {
            zones,
            names: HashMap::new(),
            clock: Clock::new(),
            language: "en-US".into(),
            format: String::new(),
            asked: HashSet::new(),
            who: None,
            query: String::new(),
        };
        let language = Resource::StoreSubscribe { store: StoreDomain::UserSettings, filter: StoreFilter::default() };
        let plugin = Timezones {
            evi,
            state: Mutex::new(state),
            shown: Mutex::default(),
            picker: Mutex::default(),
            people: Mutex::default(),
            _language: evi.register(LANGUAGE, language).ok(),
        };
        plugin.learn(Some("auto"));
        let (people, picker) = {
            let g = plugin.lock();
            (g.people(), g.picker())
        };
        for (at, tag, view) in [(&plugin.people, PEOPLE, people), (&plugin.picker, PICKER, picker)] {
            match evi.register(tag, view) {
                Ok(handle) => *at.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle),
                Err(why) => evi.log(&format!("no window: {why:?}")),
            }
        }
        plugin.next_minute();
        evi.timer(NAMES, 0);
        plugin
    }

    fn timer(&self, id: &str) {
        match id {
            MINUTE => {
                let asked = std::mem::take(&mut self.lock().asked);
                for (resource, handle) in self.shown.lock().unwrap_or_else(|e| e.into_inner()).values() {
                    // When a message was sent stays the same
                    if !matches!(resource, Resource::Decorator { target: Decorate::Message { .. }, .. }) {
                        for id in &asked {
                            let _ = handle.invalidate(Some(*id));
                        }
                    }
                }
                self.redraw_views();
                let g = self.lock();
                if !g.zones.is_empty() || g.who.is_some() {
                    self.next_minute();
                }
            }
            NAMES => {
                let ids: Vec<u64> = self.lock().zones.iter().map(|(id, _)| *id).collect();
                ids.into_iter().for_each(|id| self.find_name(id));
                self.redraw_views();
            }
            _ => {}
        }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let on = |key: &str, default: bool| v.get(key).and_then(Value::as_bool).unwrap_or(default);
        let chosen = |key: &str| v.get(key).and_then(Value::as_str);
        let desktop = serde_json::from_str::<Desktop>(json).map(|d| d.0 .0).unwrap_or_default();
        let taken = {
            let mut g = self.lock();
            let first = g.zones.is_empty() && !desktop.is_empty() && self.evi.load(ZONES).is_none();
            first.then(|| {
                desktop.iter().for_each(|(_, zone)| g.clock.meet(self.evi, zone));
                g.zones = desktop;
                written(&g.zones)
            })
        };
        if let Some(text) = taken {
            self.evi.save(ZONES, &text);
            self.evi.timer(NAMES, 0);
            self.next_minute();
        }
        self.learn(Some(chosen("timeFormat").unwrap_or("auto")));
        let slot = Slot::AfterBadges;
        let chat = match chosen("chatTime") {
            Some("sent") => Decorate::Message { slot },
            _ => Decorate::Person { place: Place::ChatHeader, slot },
        };
        self.show_in([
            (CHAT, on("showInChat", true), chat),
            (MEMBERS, on("showInMemberList", false), Decorate::Person { place: Place::MemberList, slot }),
            (PROFILES, on("showOnProfiles", true), Decorate::Person { place: Place::Profile, slot: Slot::ProfileBadges }),
        ]);
        self.redraw();
    }

    fn options(&self) -> Vec<Opt> {
        let switch = |key: &str, label, about, default| Opt::switch(key, t(label), t(about), default);
        vec![
            Opt::select("timeFormat", t("settings.timeFormat"), t("settings.timeFormat.description"), "auto", &[
                ("auto", t("settings.timeFormat.auto")),
                ("12h", t("settings.timeFormat.12h")),
                ("24h", t("settings.timeFormat.24h")),
            ]),
            Opt::select("chatTime", t("settings.chatTime"), t("settings.chatTime.description"), "current", &[
                ("current", t("settings.chatTime.current")),
                ("sent", t("settings.chatTime.sent")),
            ]),
            switch("showInChat", "settings.inChat", "settings.inChat.description", true),
            switch("showOnProfiles", "settings.onProfiles", "settings.onProfiles.description", true),
            switch("showInMemberList", "settings.inMemberList", "settings.inMemberList.description", false),
        ]
    }

    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let id = target.user.as_deref().and_then(|id| id.parse::<u64>().ok()).filter(|_| target.kind == MenuKind::User);
        let Some(id) = id else { return Vec::new() };
        let g = self.lock();
        let set = MenuItem::new("set", t("menu.set"));
        match g.zone(id) {
            Some(zone) => vec![set.subtext(&g.there(zone)), MenuItem::new("remove", t("menu.remove")).danger()],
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

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Render { tag, id } => return self.time(tag, id, None),
            Event::RenderMessage { tag, message, user } => return self.time(tag, user, Some(message)),
            Event::Input { tag: PICKER, node, input, .. } => return self.picked(node, input),
            Event::Input { tag: PEOPLE, node, input: Input::Press, .. } => {
                let nth = node.checked_sub(views::change(0)).map(|n| n as usize / 2);
                let Some(id) = nth.and_then(|n| self.lock().zones.get(n).map(|(id, _)| *id)) else { return Reply::Pass };
                if node % 2 == 0 { self.pick(id) } else { self.set(id, None) }
            }
            Event::StoreChanged { tag: LANGUAGE, .. } | Event::AccountChanged(_) => {
                if self.learn(None) {
                    self.redraw();
                }
            }
            _ => return Reply::Pass,
        }
        Reply::Handled
    }
}

export!(Timezones);

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::ui::{Node, Widget};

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

    fn drawn(p: &Timezones, event: Event) -> Option<Piece> {
        match p.extension(event) {
            Reply::Render(r) => r.pieces.into_iter().next(),
            other => panic!("{other:?}"),
        }
    }

    fn texts(view: Resource) -> Vec<String> {
        fn add(node: &Node, out: &mut Vec<String>) {
            if let Widget::Text { value, .. } = node.widget.plain() { out.push(value.clone()); }
            node.children.iter().for_each(|c| add(c, out));
        }
        view.validate().unwrap();
        let Resource::View { root, .. } = view else { panic!() };
        let mut out = vec![];
        add(&root, &mut out);
        out
    }

    fn press(p: &Timezones, tag: u32, node: u32, input: Input) {
        assert_eq!(p.extension(Event::Input { tag, node, input, here: None }), Reply::Handled);
    }

    fn nth(zone: &str) -> u32 {
        views::FIRST + zones::all().iter().position(|z| z.id == zone).unwrap() as u32
    }

    /// `Evi::for_tests` is at UTC, and you're user 1
    #[test]
    fn set_from_the_menu_shown_then_removed() {
        let (_alone, p) = plugin("{}");
        for who in ["1", "7"] {
            assert_eq!(p.menu(&on(who)), [MenuItem::new("set", "Set Timezone")], "yourself too");
        }
        let chat = || Event::Render { tag: CHAT, id: 7 };
        assert_eq!(drawn(&p, chat()), None);
        p.menu_pressed("set", &on("7"));
        let shown = texts(p.lock().picker());
        assert_eq!(shown[..2], ["Set timezone for Ada", "Search a city, a region, an abbreviation like EST, or an offset like UTC+3."]);
        assert!(shown.len() > 4 * 400, "every zone");
        press(&p, PICKER, views::SEARCH, Input::Input("india".into()));
        assert_eq!(texts(p.lock().picker())[2..5], ["Kolkata", "Asia", "UTC+5:30"]);
        press(&p, PICKER, nth("Asia/Kolkata"), Input::Press);
        assert_eq!(p.lock().who, None);
        assert!(Evi::shown_for_tests().ends_with(&[("hide", PICK.into())]));

        let time = drawn(&p, chat()).unwrap();
        assert_eq!(time.px, Some(12));
        let tip = time.tip.unwrap();
        assert!(tip.starts_with("Their time: ") && tip.ends_with(" (UTC+5:30) · 5h 30m ahead of you") && tip.contains(&time.text), "{tip}");
        assert_eq!(drawn(&p, Event::Render { tag: MEMBERS, id: 7 }).unwrap().px, Some(11));
        assert_eq!(drawn(&p, Event::Render { tag: PROFILES, id: 7 }).unwrap().icons.len(), 1);
        let menu = p.menu(&on("7"));
        assert!(menu[0].subtext.as_deref().unwrap().starts_with("Kolkata · ") && menu[1] == MenuItem::new("remove", "Remove Timezone").danger());
        assert_eq!(p.evi.load(ZONES).as_deref(), Some(r#"{"7":"Asia/Kolkata"}"#));
        p.menu_pressed("remove", &on("7"));
        assert_eq!((drawn(&p, chat()), p.evi.load(ZONES).as_deref()), (None, Some("{}")));
    }

    #[test]
    fn when_the_message_was_sent() {
        let (_alone, p) = plugin(r#"{"chatTime":"sent","timeFormat":"24h"}"#);
        p.set(7, zones::find("Asia/Tokyo"));
        // 2026-07-01 12:00 UTC
        let message = ((1_782_907_200_000_u64 - 1_420_070_400_000) << 22) + 5;
        let time = drawn(&p, Event::RenderMessage { tag: CHAT, message, user: 7 }).unwrap();
        assert_eq!((time.text.as_str(), time.tip.as_deref()), ("21:00", Some("Their time when sent: Wed 21:00 (UTC+9) · 9h ahead of you")));
        assert!(p.lock().asked.is_empty(), "it doesn't change by the minute");
        assert_eq!(drawn(&p, Event::RenderMessage { tag: CHAT, message, user: 8 }), None);
    }

    #[test]
    fn desktops_are_taken_over_once_in_their_order() {
        let settings = r#"{"zones":{"900":"Europe/Paris","7":"Asia/Calcutta","8":"Nowhere/Else","x":"UTC"},"timeFormat":"24h"}"#;
        let (_alone, p) = plugin(settings);
        assert_eq!(p.evi.load(ZONES).as_deref(), Some(r#"{"900":"Europe/Paris","7":"Asia/Kolkata"}"#));
        for who in ["7", "900"] {
            p.menu_pressed("remove", &on(who));
        }
        p.settings(settings);
        assert_eq!(texts(p.lock().people()), ["People", "Nobody yet. Right-click someone and choose Set Timezone."], "removed stays removed");
    }

    #[test]
    fn the_people_list() {
        let (_alone, p) = plugin("{}");
        p.set(900, zones::find("UTC"));
        p.set(7, zones::find("Europe/Paris"));
        p.set(900, zones::find("Asia/Tokyo"));
        p.timer(NAMES);
        let shown = texts(p.lock().people());
        assert_eq!((shown.len(), shown[1].as_str(), shown[5].as_str()), (9, "them", "Ada"), "a new zone keeps its place");
        assert!(shown[2].starts_with("Tokyo · ") && shown[3..5] == ["Change", "Remove"]);
        press(&p, PEOPLE, views::change(1), Input::Press);
        assert_eq!(p.lock().who, Some(7));
        press(&p, PICKER, views::ROOT, Input::Closed);
        press(&p, PEOPLE, views::remove(0), Input::Press);
        assert_eq!(p.evi.load(ZONES).as_deref(), Some(r#"{"7":"Europe/Paris"}"#));
        assert_eq!(p.extension(Event::Input { tag: PEOPLE, node: views::change(5), input: Input::Press, here: None }), Reply::Pass);
    }

    #[test]
    fn settings_and_the_minute() {
        let (_alone, p) = plugin("{}");
        let keys: Vec<String> = p.options().into_iter().map(|o| o.key).collect();
        assert_eq!(keys, ["timeFormat", "chatTime", "showInChat", "showOnProfiles", "showInMemberList"]);
        p.set(7, zones::find("UTC"));
        assert!(drawn(&p, Event::Render { tag: CHAT, id: 7 }).is_some() && p.lock().asked.len() == 1);
        Evi::timers_for_tests();
        p.timer(MINUTE);
        assert!(p.lock().asked.is_empty());
        assert_eq!(Evi::timers_for_tests()[0].0, MINUTE);
    }

    #[test]
    fn a_search_with_nothing() {
        let (_alone, p) = plugin("{}");
        p.pick(7);
        press(&p, PICKER, views::SEARCH, Input::Input("zzz".into()));
        assert_eq!(texts(p.lock().picker())[2..], ["No timezone matches \u{201c}zzz\u{201d}."]);
    }
}
