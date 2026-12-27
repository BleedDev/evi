//! Friend Online Alerts for Evi on Phoenix: a toast and a sound when the people you pick come online,
//! and if you ask, when they go offline, start a game or start streaming.
//!
//! - Discord's presences say who's online (friends and DMs with its own word, others per server they
//!   share with you), voice states who shows their screen. `engine` turns them into alerts.
//! - Right-click someone to pick them. The list is kept with `Evi::save`; the one from Evi on
//!   desktop is taken over the first time.

mod engine;
mod events;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard};

use engine::{Engine, Rules, Snapshot};
use evi_plugin::extensions::stores::{Relationship, StoreKind};
use evi_plugin::data::{display_name, now_ms};
use evi_plugin::*;
use serde_json::Value;

/// Where the people you picked are saved, and their key in desktop's settings
const WATCHED: &str = "watched";
/// The timer that shows the next toast: Evi takes one at a time from a plugin
const NEXT: &str = "next";
const NEXT_MS: u64 = 1_500;
/// The timer that asks Evi for your friends, for when this starts after Discord has signed in
const FRIENDS: &str = "friends";
const FRIENDS_MS: u64 = 3_000;
const WAITING: usize = 8;
const RECENT: usize = 10;

struct Person {
    now: Snapshot,
    /// Who says they're online: 0 for Discord's own word, else a server's id. A server says "offline"
    /// when they leave its view, not Discord, so that only counts once no one else says they're online
    from: Vec<u64>,
}

struct Config {
    all_friends: bool,
    toast: bool,
    sound: bool,
    in_dnd: bool,
    rules: Rules,
}

impl Default for Config {
    fn default() -> Self {
        Config { all_friends: false, toast: true, sound: true, in_dnd: false, rules: Rules::default() }
    }
}

#[derive(Default)]
struct State {
    /// Everyone online
    people: HashMap<u64, Person>,
    /// Showing their screen in voice
    live: HashSet<u64>,
    /// Friends, with the nickname you gave them
    friends: HashMap<u64, Option<String>>,
    /// The friends of the account that signed in last
    signing_in: Vec<u64>,
    /// Discord said who's online: someone it doesn't name is offline
    known: bool,
    watched: Vec<u64>,
    /// Names already looked up: that reads Discord's own files, too slow to do for every draw
    names: HashMap<u64, String>,
    engine: Engine,
    config: Config,
    dnd: bool,
    waiting: VecDeque<String>,
    /// The latest alerts, newest first: the text and the time of day
    recent: VecDeque<(String, i32)>,
}

impl State {
    fn is_watched(&self, id: u64) -> bool {
        self.watched.contains(&id) || self.config.all_friends && self.friends.contains_key(&id)
    }

    fn everyone(&self) -> Vec<u64> {
        let mut ids = self.watched.clone();
        if self.config.all_friends {
            ids.extend(self.friends.keys().filter(|id| !self.watched.contains(id)));
        }
        ids
    }

    fn now(&self, id: u64) -> Snapshot {
        let mut now = self.people.get(&id).map(|p| p.now.clone()).unwrap_or_default();
        now.streaming |= now.online && self.live.contains(&id);
        now
    }

    fn presence(&mut self, p: &events::Presence, from: u64) -> Option<u64> {
        let id = p.id()?;
        let now = p.snapshot();
        if now.online {
            let person = self.people.entry(id).or_insert(Person { now: Snapshot::default(), from: Vec::new() });
            person.now = now;
            if !person.from.contains(&from) {
                person.from.push(from);
            }
        } else {
            self.gone(id, from);
        }
        Some(id)
    }

    /// `from` doesn't say `id` is online any more
    fn gone(&mut self, id: u64, from: u64) {
        if let Some(person) = self.people.get_mut(&id) {
            person.from.retain(|f| from != 0 && *f != from);
            if person.from.is_empty() {
                self.people.remove(&id);
            }
        }
    }

    fn voice(&mut self, v: &events::Voice) -> Option<u64> {
        let id = events::id(&v.user_id)?;
        let changed = if v.self_stream && v.channel_id.is_some() { self.live.insert(id) } else { self.live.remove(&id) };
        changed.then_some(id)
    }
}

pub struct FriendOnlineAlerts {
    evi: Evi,
    state: Mutex<State>,
}

impl FriendOnlineAlerts {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn name(&self, g: &mut State, id: u64) -> String {
        if let Some(Some(nick)) = g.friends.get(&id) {
            return nick.clone();
        }
        if let Some(name) = g.names.get(&id) {
            return name.clone();
        }
        let user = self.evi.user(&id.to_string()).and_then(|u| serde_json::from_str::<Value>(&u).ok());
        match user.as_ref().map(display_name).filter(|n| n != "Unknown user") {
            Some(name) => g.names.entry(id).or_insert(name).clone(),
            None => format!("User {id}"),
        }
    }

    /// Looks at someone again, and tells you when that's worth it
    fn check(&self, g: &mut State, id: u64, at: u64) {
        if !g.is_watched(id) || self.evi.account_id().is_some_and(|me| me.get() == id) {
            return;
        }
        let (now, rules) = (g.now(id), g.config.rules);
        let Some(alert) = g.engine.observe(id, now, at, &rules) else { return };
        if g.dnd && !g.config.in_dnd {
            return;
        }
        let text = alert.text(&self.name(g, id));
        g.recent.push_front((text.clone(), self.evi.local_minutes()));
        g.recent.truncate(RECENT);
        if g.config.toast && g.waiting.len() < WAITING {
            g.waiting.push_back(text);
        }
        if g.config.sound {
            self.evi.notice(Notice::Sound(Sound::MESSAGE));
        }
    }

    /// Shows the next toast. Evi refuses one while the last still waits to be drawn
    fn toasts(&self, mut g: MutexGuard<'_, State>) {
        while let Some(text) = g.waiting.pop_front() {
            if !self.evi.toast(text.clone(), Tone::Info) {
                g.waiting.push_front(text);
                if !self.evi.timer(NEXT, NEXT_MS) {
                    g.waiting.clear();
                }
                return;
            }
        }
    }

    fn ready(&self, d: &events::Ready) {
        let mut g = self.lock();
        g.engine.grace(now_ms());
        g.signing_in.clear();
        for r in d.relationships.iter().filter(|r| r.kind == 1) {
            if let Some(id) = r.person() {
                g.friends.insert(id, r.nickname.clone().filter(|n| !n.trim().is_empty()));
                g.signing_in.push(id);
            }
        }
        for p in &d.presences {
            g.presence(p, 0);
        }
        if let Some(status) = events::own_status(&d.sessions) {
            g.dnd = status == "dnd";
        }
    }

    /// Everyone online as you sign in. Anyone this account's friends or servers had online before and
    /// don't now went offline while Discord was away
    fn supplemental(&self, d: &events::Supplemental) {
        let at = now_ms();
        let mut g = self.lock();
        g.engine.grace(at);
        for id in std::mem::take(&mut g.signing_in) {
            if let Some(person) = g.people.get_mut(&id) {
                person.from.retain(|f| *f != 0);
            }
        }
        let servers: HashSet<u64> = d.guilds.iter().filter_map(|s| events::id(&s.id)).collect();
        for person in g.people.values_mut() {
            person.from.retain(|f| !servers.contains(f));
        }
        for p in &d.merged_presences.friends {
            g.presence(p, 0);
        }
        for (server, list) in d.guilds.iter().zip(&d.merged_presences.guilds) {
            let Some(from) = events::id(&server.id) else { continue };
            for p in list.iter().flatten() {
                g.presence(p, from);
            }
        }
        g.people.retain(|_, p| !p.from.is_empty());
        for v in d.guilds.iter().flat_map(|s| &s.voice_states) {
            g.voice(v);
        }
        g.known = true;
        for id in g.everyone() {
            self.check(&mut g, id, at);
        }
    }

    fn save(&self, watched: &[u64]) {
        // Ids as text, as desktop keeps them
        let list: Vec<String> = watched.iter().map(u64::to_string).collect();
        if !serde_json::to_string(&list).is_ok_and(|text| self.evi.save(WATCHED, &text)) {
            self.evi.log("couldn't save who to watch");
        }
    }

    /// Starts or stops watching someone: whether they're watched now
    fn toggle(&self, id: u64) -> bool {
        let mut g = self.lock();
        let on = !g.watched.contains(&id);
        if on {
            g.watched.push(id);
            // How they are now isn't news
            let now = g.now(id);
            if g.known || now.online {
                g.engine.baseline(id, now);
            }
        } else {
            g.watched.retain(|w| *w != id);
            if !g.is_watched(id) {
                g.engine.forget(id);
            }
        }
        let watched = g.watched.clone();
        drop(g);
        self.save(&watched);
        self.evi.refresh();
        on
    }
}

/// The people in a saved list
fn people(list: &Value) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    for id in list.as_array().into_iter().flatten().filter_map(Value::as_str).filter_map(events::id) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

impl Plugin for FriendOnlineAlerts {
    const EVENTS: &'static str = "READY,READY_SUPPLEMENTAL,RESUMED,PRESENCE_UPDATE,VOICE_STATE_UPDATE,SESSIONS_REPLACE,RELATIONSHIP_ADD,RELATIONSHIP_UPDATE,RELATIONSHIP_REMOVE";

    fn new(evi: Evi) -> Self {
        let mut state = State::default();
        if let Some(saved) = evi.load(WATCHED).and_then(|t| serde_json::from_str(&t).ok()) {
            state.watched = people(&saved);
        }
        evi.timer(FRIENDS, FRIENDS_MS);
        FriendOnlineAlerts { evi, state: Mutex::new(state) }
    }

    fn gateway(&self, event: &str, payload: &mut [u8]) {
        match event {
            "READY" => {
                if let Some(d) = events::read(payload) {
                    self.ready(&d);
                }
            }
            "READY_SUPPLEMENTAL" => {
                if let Some(d) = events::read(payload) {
                    self.supplemental(&d);
                }
            }
            // What was missed is sent again now
            "RESUMED" => self.lock().engine.grace(now_ms()),
            "PRESENCE_UPDATE" => {
                let Some(p) = events::read::<events::Presence>(payload) else { return };
                let mut g = self.lock();
                if let Some(id) = g.presence(&p, p.guild()) {
                    self.check(&mut g, id, now_ms());
                    self.toasts(g);
                }
            }
            "VOICE_STATE_UPDATE" => {
                let Some(v) = events::read::<events::Voice>(payload) else { return };
                let mut g = self.lock();
                if let Some(id) = g.voice(&v) {
                    self.check(&mut g, id, now_ms());
                    self.toasts(g);
                }
            }
            "SESSIONS_REPLACE" => {
                let Some(list) = events::read::<Vec<events::Session>>(payload) else { return };
                if let Some(status) = events::own_status(&list) {
                    self.lock().dnd = status == "dnd";
                }
            }
            _ => {
                let Some(r) = events::read::<events::Relationship>(payload) else { return };
                let Some(id) = r.person() else { return };
                let mut g = self.lock();
                match event {
                    "RELATIONSHIP_REMOVE" => {
                        g.friends.remove(&id);
                    }
                    "RELATIONSHIP_ADD" if r.kind == 1 => {
                        g.friends.insert(id, r.nickname.filter(|n| !n.trim().is_empty()));
                    }
                    "RELATIONSHIP_UPDATE" => {
                        if let Some(nick) = g.friends.get_mut(&id) {
                            *nick = r.nickname.filter(|n| !n.trim().is_empty());
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn timer(&self, id: &str) {
        match id {
            NEXT => self.toasts(self.lock()),
            FRIENDS if self.lock().friends.is_empty() => {
                let Ok(list) = self.evi.store_snapshot::<Vec<Relationship>>(StoreKind::Relationships) else { return };
                let friends = list.into_iter().filter(Relationship::is_friend).map(|r| (r.user_id, r.nickname.filter(|n| !n.trim().is_empty())));
                self.lock().friends.extend(friends);
            }
            _ => {}
        }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let on = |key: &str, default: bool| v.get(key).and_then(Value::as_bool).unwrap_or(default);
        let minutes = |key: &str, default: f64, max: f64| (v.get(key).and_then(Value::as_f64).unwrap_or(default).clamp(0.0, max) * 60_000.0) as u64;
        let config = Config {
            all_friends: on("watchAllFriends", false),
            toast: on("showToast", true),
            sound: on("playSound", true),
            in_dnd: on("alertInDnd", false),
            rules: Rules {
                offline: on("onOffline", false),
                game: on("onGame", false),
                stream: on("onStream", false),
                flap_ms: minutes("flapMinutes", 5.0, 60.0),
                cooldown_ms: minutes("cooldownMinutes", 2.0, 120.0),
            },
        };
        let taken = {
            let mut g = self.lock();
            let all = config.all_friends && !g.config.all_friends;
            g.config = config;
            // Everyone newly watched, as they are now
            if all && g.known {
                for id in g.friends.keys().copied().collect::<Vec<_>>() {
                    let now = g.now(id);
                    g.engine.baseline(id, now);
                }
            }
            let desktop = v.get(WATCHED).map(people).unwrap_or_default();
            if g.watched.is_empty() && !desktop.is_empty() && self.evi.load(WATCHED).is_none() {
                g.watched = desktop.clone();
                Some(desktop)
            } else {
                None
            }
        };
        if let Some(list) = taken {
            self.save(&list);
        }
    }

    fn options(&self) -> Vec<Opt> {
        vec![
            Opt::switch("watchAllFriends", "Watch all friends", "Alert for every friend, not only the people you pick.", false),
            Opt::switch("showToast", "Toast", "Shows it in the corner of Discord.", true),
            Opt::switch("playSound", "Sound", "Plays your Windows notification sound, also while Discord is behind other windows.", true),
            Opt::switch("alertInDnd", "Alert in Do Not Disturb", "Otherwise nothing shows or plays while that's your status.", false),
            Opt::switch("onOffline", "When they go offline", "", false),
            Opt::switch("onGame", "When they start a game", "", false),
            Opt::switch("onStream", "When they start streaming", "", false),
            Opt::number("flapMinutes", "Ignore reconnects (minutes)", "Coming back this soon after going offline isn't announced. 0 announces every time.", 5, 0, 60, 1),
            Opt::number("cooldownMinutes", "Cooldown per person (minutes)", "At most one alert of each kind per person in this time. 0 turns it off.", 2, 0, 120, 1),
        ]
    }

    fn panel(&self) -> Vec<Row> {
        let mut g = self.lock();
        let mut rows = Vec::new();
        if g.watched.is_empty() {
            let text = if g.config.all_friends { "All your friends. Right-click anyone else and pick Online Alerts to add them." } else { "Nobody yet. Right-click someone and pick Online Alerts." };
            rows.push(Row::info("People you watch", text));
        }
        for id in g.watched.clone() {
            let state = match g.now(id) {
                now if now.online => now.game.map_or("Online now".into(), |game| format!("Online now, playing {game}")),
                _ if g.known => "Offline".into(),
                _ => String::new(),
            };
            rows.push(Row::action(format!("stop:{id}"), self.name(&mut g, id), state, "Remove"));
        }
        rows.extend(g.recent.iter().map(|(text, minutes)| Row::info(text.clone(), Evi::clock(*minutes))));
        rows
    }

    fn pressed(&self, id: &str) {
        let Some(id) = id.strip_prefix("stop:").and_then(events::id) else { return };
        if self.lock().watched.contains(&id) {
            self.toggle(id);
        }
    }

    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let Some(id) = target.user.as_deref().and_then(events::id).filter(|_| target.kind == MenuKind::User) else { return Vec::new() };
        if self.evi.account_id().is_some_and(|me| me.get() == id) {
            return Vec::new();
        }
        let g = self.lock();
        let picked = g.watched.contains(&id);
        let item = MenuItem::new("toggle", "Online Alerts").checked(g.is_watched(id));
        vec![if !picked && g.is_watched(id) { item.subtext("On for all friends") } else { item }]
    }

    fn menu_pressed(&self, _: &str, target: &MenuTarget) {
        let Some(id) = target.user.as_deref().and_then(events::id) else { return };
        let on = self.toggle(id);
        let name = self.name(&mut self.lock(), id);
        self.evi.toast(format!("Online alerts {} for {name}", if on { "on" } else { "off" }), Tone::Success);
    }
}

export!(FriendOnlineAlerts);

#[cfg(test)]
mod tests {
    use super::*;

    /// A plugin with nothing saved, past the quiet start, one test at a time (`Evi::for_tests` keeps
    /// one storage for all). 7 and 8 are friends, 7 (Ada) is online
    fn plugin(settings: &str) -> (MutexGuard<'static, ()>, FriendOnlineAlerts) {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let evi = Evi::for_tests();
        evi.forget(WATCHED);
        let p = FriendOnlineAlerts::new(evi);
        p.settings(settings);
        send(&p, "READY", r#"{"relationships":[{"id":"7","type":1,"nickname":"Ada"},{"id":"8","type":1},{"id":"9","type":3}],"sessions":[{"session_id":"all","status":"online"}]}"#);
        send(&p, "READY_SUPPLEMENTAL", r#"{"guilds":[{"id":"50"}],"merged_presences":{"friends":[{"user_id":"7","status":"online"}],"guilds":[[]]}}"#);
        assert_eq!(Evi::notices_for_tests(), Vec::<String>::new(), "a start is quiet");
        p.lock().engine = Engine::default();
        for (id, online) in [(7, true), (8, false)] {
            p.lock().engine.baseline(id, Snapshot { online, ..Default::default() });
        }
        (alone, p)
    }

    fn send(p: &FriendOnlineAlerts, event: &str, d: &str) {
        p.gateway(event, &mut format!(r#"{{"t":"{event}","s":1,"op":0,"d":{d}}}"#).into_bytes());
    }

    fn presence(p: &FriendOnlineAlerts, id: u64, status: &str) {
        send(p, "PRESENCE_UPDATE", &format!(r#"{{"user":{{"id":"{id}"}},"status":"{status}","activities":[]}}"#));
    }

    fn toasts() -> Vec<String> {
        Evi::notices_for_tests().into_iter().filter(|n| n.starts_with("toast")).map(|n| n.rsplit(LABEL_SEP).next().unwrap().to_string()).collect()
    }

    fn user(id: &str) -> MenuTarget {
        MenuTarget { kind: MenuKind::User, user: Some(id.into()), ..Default::default() }
    }

    #[test]
    fn only_the_people_you_picked() {
        let (_alone, p) = plugin("{}");
        presence(&p, 8, "online");
        assert_eq!(toasts(), Vec::<String>::new(), "not picked");
        presence(&p, 8, "offline");
        assert_eq!(p.menu(&user("8"))[0].checked, Some(false));
        p.menu_pressed("toggle", &user("8"));
        assert_eq!(toasts(), ["Online alerts on for User 8"]);
        assert_eq!(p.menu(&user("8"))[0].checked, Some(true));
        presence(&p, 8, "idle");
        assert_eq!(toasts(), ["User 8 is online"]);
        // Kept for next time
        assert_eq!(FriendOnlineAlerts::new(p.evi).lock().watched, [8]);
        p.pressed("stop:8");
        assert_eq!(FriendOnlineAlerts::new(p.evi).lock().watched, Vec::<u64>::new());
        assert!(p.menu(&user("1")).is_empty(), "never yourself");
    }

    #[test]
    fn all_friends_with_what_was_asked() {
        let (_alone, p) = plugin(r#"{"watchAllFriends":true,"onGame":true,"onOffline":true,"playSound":false}"#);
        send(&p, "PRESENCE_UPDATE", r#"{"user":{"id":"7"},"status":"online","activities":[{"type":0,"name":"Celeste"}]}"#);
        presence(&p, 7, "offline");
        presence(&p, 9, "online");
        assert_eq!(toasts(), ["Ada started playing Celeste", "Ada went offline"]);
        assert_eq!(p.menu(&user("7"))[0].subtext.as_deref(), Some("On for all friends"));
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"8","type":1}"#);
        presence(&p, 8, "online");
        assert_eq!(toasts(), Vec::<String>::new(), "not a friend any more");
    }

    #[test]
    fn nothing_in_do_not_disturb() {
        let (_alone, p) = plugin(r#"{"watchAllFriends":true,"playSound":false}"#);
        send(&p, "SESSIONS_REPLACE", r#"[{"session_id":"a","status":"online"},{"session_id":"all","status":"dnd"}]"#);
        presence(&p, 8, "online");
        assert_eq!(Evi::notices_for_tests(), Vec::<String>::new());
        assert!(p.lock().recent.is_empty());
    }

    #[test]
    fn showing_their_screen_is_streaming() {
        let (_alone, p) = plugin(r#"{"watchAllFriends":true,"onStream":true}"#);
        send(&p, "VOICE_STATE_UPDATE", r#"{"user_id":"7","channel_id":"5","self_stream":true}"#);
        let told = Evi::notices_for_tests();
        assert!(told.iter().any(|n| n.starts_with("sound")) && told.iter().any(|n| n.ends_with("Ada started streaming")), "{told:?}");
    }

    #[test]
    fn a_reconnect_notices_who_left_but_says_nothing() {
        let (_alone, p) = plugin(r#"{"watchAllFriends":true,"onOffline":true}"#);
        send(&p, "READY", r#"{"relationships":[{"id":"7","type":1,"nickname":"Ada"}]}"#);
        send(&p, "READY_SUPPLEMENTAL", r#"{"guilds":[],"merged_presences":{"friends":[],"guilds":[]}}"#);
        assert_eq!(Evi::notices_for_tests(), Vec::<String>::new());
        assert!(!p.lock().now(7).online);
        assert_eq!(p.panel().len(), 1);
    }

    #[test]
    fn desktops_list_is_taken_over_once() {
        let (_alone, p) = plugin(r#"{"watched":["7","8","7","x"]}"#);
        assert_eq!(p.lock().watched, [7, 8]);
        p.pressed("stop:7");
        p.pressed("stop:8");
        p.settings(r#"{"watched":["7","8"]}"#);
        assert!(p.lock().watched.is_empty(), "removed here stays removed");
    }
}
