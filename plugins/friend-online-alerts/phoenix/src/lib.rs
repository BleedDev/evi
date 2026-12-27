//! Friend Online Alerts for Evi on Phoenix: a toast, a Windows notification and a sound when the people
//! you pick come online, and if you ask, when they go offline, start a game or start streaming.
//!
//! - Discord's presences say who's online (friends and DMs with its own word, others per server they
//!   share with you), voice states who shows their screen. `engine` turns them into alerts.
//! - After a start, a sign-in or a reconnect it's quiet for a while; at the end everyone watched is
//!   taken as they are then, without a word.
//! - Right-click someone to pick them, or add their ID in the settings. The list is kept with
//!   `Evi::save`; the one from Evi on desktop is taken over the first time.

mod engine;
mod events;
mod panel;
mod strings;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard};

use engine::{Alert, Engine, Rules, Snapshot, GRACE_MS};
use evi_plugin::data::now_ms;
use evi_plugin::extensions::stores::{self, Relationship, StoreDomain, StoreFilter, StoreKind, VoiceState};
use evi_plugin::extensions::ui::Mount;
use evi_plugin::extensions::{Action, Event, Handle, Input, Reply, Resource};
use evi_plugin::*;
use serde_json::Value;
use strings::{t, tv};

/// Where the people you picked are saved, and their key in desktop's settings
const WATCHED: &str = "watched";
/// The timer that asks Evi who's a friend and who's online, for when this starts after Discord
/// signed in
const START: &str = "start";
const START_MS: u64 = 500;
/// The timer at the end of the quiet time
const QUIET: &str = "quiet";
const LOG_SIZE: usize = 30;
const TOAST_MS: u32 = 5_000;
const SOUNDS: [&str; 8] = ["none", "message1", "message2", "message3", "mention1", "user_join", "stream_started", "success"];
const SOUND: &str = "message2";

/// Registrations
const PANEL: u32 = 1;
const LANGUAGE: u32 = 2;

/// Who said someone's online: 0 is Discord's own word, others are servers' ids, and this is what Evi
/// had when the plugin started, until anyone says something
const STORED: u64 = u64::MAX;

struct Person {
    now: Snapshot,
    /// A server says "offline" when they leave its view, not Discord, so that only counts once no one
    /// else says they're online
    from: Vec<u64>,
}

struct Config {
    all_friends: bool,
    toast: bool,
    desktop: bool,
    /// One of `SOUNDS`
    sound: &'static str,
    volume: u8,
    in_dnd: bool,
    rules: Rules,
}

impl Default for Config {
    fn default() -> Self {
        Config { all_friends: false, toast: true, desktop: true, sound: SOUND, volume: 40, in_dnd: false, rules: Rules::default() }
    }
}

/// Someone's name and picture: looked up once, as that can read Discord's files
#[derive(Clone)]
struct Face {
    name: String,
    avatar: Option<String>,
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
    watched: Vec<u64>,
    faces: HashMap<u64, Face>,
    engine: Engine,
    config: Config,
    dnd: bool,
    /// The latest alerts, newest first: when and what
    log: VecDeque<(u64, String)>,
    /// What's in the panel's field
    typed: String,
    /// Everyone the panel has had a button for: their place says its tag
    buttons: Vec<u64>,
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

    /// Whether Discord says how they are: it does for friends, online or not
    fn is_known(&self, id: u64) -> bool {
        self.friends.contains_key(&id) || self.people.contains_key(&id)
    }

    /// Takes everyone watched as they are now, or only who's new, without an alert
    fn seed(&mut self, only_new: bool, at: u64) {
        for id in self.everyone() {
            if self.is_known(id) && !(only_new && self.engine.has(id)) {
                let now = self.now(id);
                self.engine.seed(id, now, at);
            }
        }
    }

    fn presence(&mut self, p: &events::Presence, from: u64) -> Option<u64> {
        let id = p.id()?;
        let now = p.snapshot();
        if now.online {
            let person = self.people.entry(id).or_insert(Person { now: Snapshot::default(), from: Vec::new() });
            person.now = now;
            person.from.retain(|f| *f != STORED);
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
            person.from.retain(|f| from != 0 && *f != from && *f != STORED);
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
    panel: Mutex<Option<Handle>>,
    _language: Option<Handle>,
}

impl FriendOnlineAlerts {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What Discord calls someone, else their id
    fn face(&self, id: u64, again: bool) -> Face {
        if let Some(face) = self.lock().faces.get(&id).filter(|_| !again) {
            return face.clone();
        }
        let user = self.evi.user(&id.to_string()).and_then(|u| serde_json::from_str::<Value>(&u).ok());
        let text = |key: &str| user.as_ref().and_then(|u| u.get(key)?.as_str()).filter(|s| !s.trim().is_empty());
        let name = text("global_name").or_else(|| text("username")).or_else(|| text("display_name").filter(|n| *n != "Unknown user"));
        let Some(name) = name else { return Face { name: id.to_string(), avatar: None } };
        let avatar = match text("avatar") {
            Some(hash) => format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png?size=128"),
            None => format!("https://cdn.discordapp.com/embed/avatars/{}.png", (id >> 22) % 6),
        };
        let face = Face { name: name.into(), avatar: Some(avatar) };
        self.lock().faces.insert(id, face.clone());
        face
    }

    fn name(&self, id: u64) -> String {
        let nickname = self.lock().friends.get(&id).cloned().flatten();
        nickname.unwrap_or_else(|| self.face(id, true).name)
    }

    fn is_me(&self, id: u64) -> bool {
        self.evi.account_id().is_some_and(|me| me.get() == id)
    }

    /// Looks at someone again, and tells you what's worth it
    fn check(&self, id: u64) {
        if self.is_me(id) {
            return;
        }
        let alerts = {
            let mut g = self.lock();
            if !g.is_watched(id) {
                return;
            }
            let (now, rules) = (g.now(id), g.config.rules);
            g.engine.observe(id, now, now_ms(), &rules)
        };
        if alerts.is_empty() {
            return;
        }
        for alert in &alerts {
            self.deliver(alert);
        }
        self.show();
    }

    fn deliver(&self, alert: &Alert) {
        let name = self.name(alert.user);
        let name = if name.trim().is_empty() { t("alert.someone") } else { name.trim() };
        let (body, text) = alert.say(name);
        let mut g = self.lock();
        g.log.push_front((now_ms(), text.clone()));
        g.log.truncate(LOG_SIZE);
        if g.dnd && !g.config.in_dnd {
            return;
        }
        let Config { toast, desktop, sound, volume, in_dnd, .. } = g.config;
        drop(g);
        if toast {
            self.evi.notice(Notice::status(&text, Tone::Info, TOAST_MS));
        }
        if desktop {
            self.evi.notice(Notice::person(&alert.user.to_string(), alert.kind.name(), name, &body).busy_too(in_dnd));
        }
        if let Some(sound) = Sound::named(sound).filter(|_| sound != "none") {
            self.evi.notice(Notice::play(sound, volume));
        }
    }

    /// Says nothing for a while, then takes everyone as they are
    fn quiet(&self) {
        self.lock().engine.grace(now_ms());
        self.evi.timer(QUIET, GRACE_MS + 100);
    }

    /// Who's a friend and who's online, as Evi has it: Discord said so before this started
    fn catch_up(&self) {
        let friends = self.evi.store_snapshot::<Vec<Relationship>>(StoreKind::Relationships).unwrap_or_default();
        let presences = self.evi.store_snapshot::<Vec<stores::Presence>>(StoreKind::Presences { user_ids: Vec::new() }).unwrap_or_default();
        let voice = self.evi.store_snapshot::<Vec<VoiceState>>(StoreKind::VoiceStates { guild: None }).unwrap_or_default();
        let sessions = self.evi.store_snapshot::<Vec<stores::Session>>(StoreKind::Sessions).unwrap_or_default();
        {
            let mut g = self.lock();
            if !g.friends.is_empty() {
                return;
            }
            g.friends.extend(friends.into_iter().filter(Relationship::is_friend).map(|r| (r.user_id, events::nickname(r.nickname))));
            for p in presences.into_iter().filter(|p| events::is_online(&p.status)) {
                let activities = p.activities.iter().map(|a| (u32::from(a.kind), a.name.as_str()));
                let now = events::online(activities);
                g.people.entry(p.user_id).or_insert(Person { now, from: vec![STORED] });
            }
            g.live.extend(voice.iter().filter(|v| v.self_stream && v.channel_id.is_some()).map(|v| v.user_id));
            if let Some(own) = sessions.iter().find(|s| s.session_id == "all").or(sessions.first()) {
                g.dnd = own.status == "dnd";
            }
            g.seed(true, now_ms());
        }
        self.show();
    }

    /// Puts the panel in the settings as things are now
    fn show(&self) {
        let (ids, all_friends, typed, log) = {
            let g = self.lock();
            (g.watched.clone(), g.config.all_friends, g.typed.clone(), g.log.clone())
        };
        let now = now_ms();
        let times = panel::times(self.evi, &log.iter().map(|(at, _)| *at).collect::<Vec<_>>(), now);
        let people = ids.iter().map(|&id| {
            let face = self.face(id, false);
            let mut g = self.lock();
            let name = g.friends.get(&id).cloned().flatten().unwrap_or(face.name);
            let at = g.buttons.iter().position(|b| *b == id).unwrap_or_else(|| {
                g.buttons.push(id);
                g.buttons.len() - 1
            });
            panel::Row { tag: panel::PEOPLE + at as u32, id, name, avatar: face.avatar }
        });
        let shown = panel::Shown {
            people: people.collect(),
            all_friends,
            can_add: self.to_add(&typed).is_some_and(|id| !ids.contains(&id)),
            typed,
            log: times.into_iter().zip(log.into_iter().map(|(_, text)| text)).collect(),
        };
        let view = Resource::View { at: Mount::SettingsPage, root: panel::view(&shown) };
        let mut panel = self.panel.lock().unwrap_or_else(|e| e.into_inner());
        let done = match &*panel {
            Some(panel) => panel.update(view),
            None => self.evi.register(PANEL, view).map(|new| *panel = Some(new)),
        };
        if let Err(e) = done {
            self.evi.log(&format!("no panel: {e:?}"));
        }
    }

    /// Whose id was typed in the panel: someone else's
    fn to_add(&self, typed: &str) -> Option<u64> {
        let typed = typed.trim();
        let id = typed.parse().ok().filter(|_| (15..=25).contains(&typed.len()) && typed.bytes().all(|b| b.is_ascii_digit()))?;
        (!self.is_me(id)).then_some(id)
    }

    fn add_typed(&self) {
        let (typed, watched) = {
            let g = self.lock();
            (g.typed.clone(), g.watched.clone())
        };
        let Some(id) = self.to_add(&typed) else { return };
        self.lock().typed.clear();
        if !watched.contains(&id) {
            self.toggle(id);
        }
        self.show();
    }

    fn ready(&self, d: &events::Ready) {
        self.quiet();
        let mut g = self.lock();
        g.faces.clear();
        g.signing_in.clear();
        for r in d.relationships.iter().filter(|r| r.kind == 1) {
            if let Some(id) = r.person() {
                g.friends.insert(id, events::nickname(r.nickname.clone()));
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
        self.quiet();
        let mut g = self.lock();
        for id in std::mem::take(&mut g.signing_in) {
            if let Some(person) = g.people.get_mut(&id) {
                person.from.retain(|f| *f != 0);
            }
        }
        let servers: HashSet<u64> = d.guilds.iter().filter_map(|s| events::id(&s.id)).collect();
        for person in g.people.values_mut() {
            person.from.retain(|f| !servers.contains(f) && *f != STORED);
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
    }

    fn save(&self, watched: &[u64]) {
        // Ids as text, as desktop keeps them
        let list: Vec<String> = watched.iter().map(u64::to_string).collect();
        if !serde_json::to_string(&list).is_ok_and(|text| self.evi.save(WATCHED, &text)) {
            self.evi.log("couldn't save who to watch");
        }
    }

    /// Starts or stops watching someone, and says so
    fn toggle(&self, id: u64) {
        let (on, watched) = {
            let mut g = self.lock();
            let on = !g.watched.contains(&id);
            if on {
                g.watched.push(id);
            } else {
                g.watched.retain(|w| *w != id);
            }
            // How they are now isn't news
            if on && g.is_known(id) {
                let now = g.now(id);
                g.engine.seed(id, now, now_ms());
            } else if !g.is_watched(id) {
                g.engine.forget(id);
            }
            (on, g.watched.clone())
        };
        self.save(&watched);
        let text = tv(if on { "toast.on" } else { "toast.off" }, &[("name", &self.name(id))]);
        self.evi.notice(Notice::status(&text, Tone::Success, 3_000));
        self.show();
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
        strings::follow(evi);
        evi.timer(START, START_MS);
        let settings = Resource::StoreSubscribe { store: StoreDomain::UserSettings, filter: StoreFilter::default() };
        let plugin = FriendOnlineAlerts { evi, state: Mutex::new(state), panel: Mutex::default(), _language: evi.register(LANGUAGE, settings).ok() };
        // What comes right after a start isn't people coming online
        plugin.quiet();
        plugin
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
            "RESUMED" => self.quiet(),
            "PRESENCE_UPDATE" => {
                let Some(p) = events::read::<events::Presence>(payload) else { return };
                let id = self.lock().presence(&p, p.guild());
                if let Some(id) = id {
                    self.check(id);
                }
            }
            "VOICE_STATE_UPDATE" => {
                let Some(v) = events::read::<events::Voice>(payload) else { return };
                let id = {
                    let mut g = self.lock();
                    g.voice(&v).filter(|_| g.config.rules.stream)
                };
                if let Some(id) = id {
                    self.check(id);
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
                        g.friends.insert(id, events::nickname(r.nickname));
                    }
                    "RELATIONSHIP_UPDATE" => {
                        if let Some(nick) = g.friends.get_mut(&id) {
                            *nick = events::nickname(r.nickname);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn timer(&self, id: &str) {
        match id {
            START => self.catch_up(),
            QUIET => self.lock().seed(false, now_ms()),
            _ => {}
        }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let on = |key: &str, default: bool| v.get(key).and_then(Value::as_bool).unwrap_or(default);
        let minutes = |key: &str, default: f64, max: f64| (v.get(key).and_then(Value::as_f64).unwrap_or(default).clamp(0.0, max) * 60_000.0) as u64;
        let chosen = v.get("sound").and_then(Value::as_str);
        // Before there was a choice there was a switch
        let muted = chosen.is_none() && !on("playSound", true);
        let sound = if muted { "none" } else { SOUNDS.into_iter().find(|s| Some(*s) == chosen).unwrap_or(SOUND) };
        let config = Config {
            all_friends: on("watchAllFriends", false),
            toast: on("showToast", true),
            desktop: on("showDesktop", true),
            sound,
            volume: v.get("volume").and_then(Value::as_f64).unwrap_or(40.0).clamp(0.0, 100.0).round() as u8,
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
            g.config = config;
            // Everyone newly watched, as they are now
            g.seed(true, now_ms());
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
        if muted {
            let _ = self.evi.perform(0, Action::SetSetting { key: "sound".into(), value: "none".into() });
        }
        self.show();
    }

    fn options(&self) -> Vec<Opt> {
        let sounds = SOUNDS.map(|s| (s, t(match s {
            "message1" => "sound.message1",
            "message2" => "sound.message2",
            "message3" => "sound.message3",
            "mention1" => "sound.mention1",
            "user_join" => "sound.user_join",
            "stream_started" => "sound.stream_started",
            "success" => "sound.success",
            _ => "sound.none",
        })));
        vec![
            Opt::switch("watchAllFriends", t("settings.watchAllFriends"), t("settings.watchAllFriends.description"), false),
            Opt::switch("showToast", t("settings.showToast"), t("settings.showToast.description"), true),
            Opt::switch("showDesktop", t("settings.showDesktop"), t("settings.showDesktop.description"), true),
            Opt::select("sound", t("settings.sound"), t("settings.sound.description"), SOUND, &sounds),
            Opt::number("volume", t("settings.volume"), t("settings.volume.description"), 40, 0, 100, 5),
            Opt::switch("alertInDnd", t("settings.alertInDnd"), t("settings.alertInDnd.description"), false),
            Opt::switch("onOffline", t("settings.onOffline"), "", false),
            Opt::switch("onGame", t("settings.onGame"), "", false),
            Opt::switch("onStream", t("settings.onStream"), "", false),
            Opt::number("flapMinutes", t("settings.flapMinutes"), t("settings.flapMinutes.description"), 5, 0, 60, 1),
            Opt::number("cooldownMinutes", t("settings.cooldownMinutes"), t("settings.cooldownMinutes.description"), 2, 0, 120, 1),
        ]
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Input { tag: PANEL, node, input, .. } => {
                match (node, input) {
                    (panel::FIELD, Input::Input(text)) => {
                        self.lock().typed = text;
                        self.show();
                    }
                    (panel::FIELD, Input::Submit(text)) => {
                        self.lock().typed = text;
                        self.add_typed();
                    }
                    (panel::ADD, Input::Press) => self.add_typed(),
                    (panel::CLEAR, Input::Press) => {
                        self.lock().log.clear();
                        self.show();
                    }
                    (tag, Input::Press) if tag >= panel::PEOPLE => {
                        let g = self.lock();
                        let id = g.buttons.get((tag - panel::PEOPLE) as usize).copied().filter(|id| g.watched.contains(id));
                        drop(g);
                        if let Some(id) = id {
                            self.toggle(id);
                        }
                    }
                    _ => return Reply::Pass,
                }
                Reply::Handled
            }
            // The language and the names are the account's
            Event::AccountChanged(_) => {
                strings::follow(self.evi);
                self.lock().faces.clear();
                self.show();
                Reply::Handled
            }
            Event::StoreChanged { tag: LANGUAGE, .. } => {
                if strings::follow(self.evi) {
                    self.show();
                }
                Reply::Handled
            }
            _ => Reply::Pass,
        }
    }

    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let Some(id) = target.user.as_deref().and_then(events::id).filter(|_| target.kind == MenuKind::User) else { return Vec::new() };
        if self.is_me(id) {
            return Vec::new();
        }
        let g = self.lock();
        let on = g.is_watched(id);
        let by_friends = on && !g.watched.contains(&id);
        let item = MenuItem::new("toggle", t("menu.alerts")).checked(on).disabled(by_friends);
        vec![if by_friends { item.subtext(t("menu.alerts.subtext")) } else { item }]
    }

    fn menu_pressed(&self, _: &str, target: &MenuTarget) {
        let Some(id) = target.user.as_deref().and_then(events::id) else { return };
        let g = self.lock();
        let by_friends = g.is_watched(id) && !g.watched.contains(&id);
        drop(g);
        if !by_friends {
            self.toggle(id);
        }
    }
}

export!(FriendOnlineAlerts);

#[cfg(test)]
mod tests {
    use super::*;

    const ID: u64 = 80351110224678912;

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
        assert_eq!(told(), NOTHING, "a start is quiet");
        wait(&p);
        (alone, p)
    }

    /// The quiet time is over
    fn wait(p: &FriendOnlineAlerts) {
        assert!(Evi::timers_for_tests().iter().any(|(id, ms)| id == QUIET && *ms > GRACE_MS));
        let engine = std::mem::take(&mut p.lock().engine);
        p.lock().engine = engine.without_grace();
        p.timer(QUIET);
    }

    const NOTHING: [String; 0] = [];

    fn send(p: &FriendOnlineAlerts, event: &str, d: &str) {
        p.gateway(event, &mut format!(r#"{{"t":"{event}","s":1,"op":0,"d":{d}}}"#).into_bytes());
    }

    fn presence(p: &FriendOnlineAlerts, id: u64, status: &str) {
        send(p, "PRESENCE_UPDATE", &format!(r#"{{"user":{{"id":"{id}"}},"status":"{status}","activities":[]}}"#));
    }

    /// Every notice, its fields with | between them
    fn told() -> Vec<String> {
        Evi::notices_for_tests().iter().map(|n| n.replace(LABEL_SEP, "|")).collect()
    }

    fn toasts() -> Vec<String> {
        told().into_iter().filter(|n| n.starts_with("status")).map(|n| n.rsplit('|').next().unwrap().to_string()).collect()
    }

    fn user(id: &str) -> MenuTarget {
        MenuTarget { kind: MenuKind::User, user: Some(id.into()), ..Default::default() }
    }

    fn input(p: &FriendOnlineAlerts, node: u32, input: Input) -> Reply {
        p.extension(Event::Input { tag: PANEL, node, input, here: None })
    }

    #[test]
    fn a_toast_a_notification_and_a_sound() {
        let (_alone, p) = plugin(r#"{"watchAllFriends":true}"#);
        presence(&p, 8, "online");
        assert_eq!(told(), ["status|info|5000|8 is online", "person|8|online|8|is online|", "play|message2|40"]);
        presence(&p, 8, "offline");
        assert_eq!(told(), NOTHING, "only if asked");
        p.settings(r#"{"watchAllFriends":true,"onOffline":true,"showToast":false,"sound":"mention1","volume":85}"#);
        presence(&p, 7, "offline");
        assert_eq!(told(), ["person|7|offline|Ada|went offline|", "play|mention1|85"]);
        p.settings(r#"{"watchAllFriends":true,"onGame":true,"showDesktop":false,"sound":"none"}"#);
        p.lock().engine = Engine::default();
        presence(&p, 7, "online");
        send(&p, "PRESENCE_UPDATE", r#"{"user":{"id":"7"},"status":"online","activities":[{"type":0,"name":"Celeste"}]}"#);
        assert_eq!(told(), ["status|info|5000|Ada started playing Celeste"]);
        let log: Vec<String> = p.lock().log.iter().map(|(_, text)| text.clone()).collect();
        assert_eq!(log, ["Ada started playing Celeste", "Ada went offline", "8 is online"]);
    }

    #[test]
    fn the_old_sound_switch_is_still_heard() {
        let (_alone, p) = plugin(r#"{"playSound":false}"#);
        assert_eq!(p.lock().config.sound, "none");
        p.settings(r#"{"playSound":false,"sound":"success"}"#);
        assert_eq!(p.lock().config.sound, "success");
        p.settings(r#"{"sound":"air horn","volume":900}"#);
        assert!(p.lock().config.sound == SOUND && p.lock().config.volume == 100);
    }

    #[test]
    fn only_the_people_you_picked() {
        let (_alone, p) = plugin("{}");
        presence(&p, 8, "online");
        assert_eq!(told(), NOTHING, "not picked");
        presence(&p, 8, "offline");
        assert_eq!(p.menu(&user("8"))[0].checked, Some(false));
        p.menu_pressed("toggle", &user("8"));
        assert_eq!(told(), ["status|success|3000|Online alerts on for 8"]);
        assert_eq!(p.menu(&user("8"))[0].checked, Some(true));
        presence(&p, 8, "idle");
        assert_eq!(toasts(), ["8 is online"]);
        // Kept for next time
        assert_eq!(FriendOnlineAlerts::new(p.evi).lock().watched, [8]);
        p.show();
        input(&p, panel::PEOPLE, Input::Press);
        assert_eq!(toasts(), ["Online alerts off for 8"]);
        assert_eq!(FriendOnlineAlerts::new(p.evi).lock().watched, Vec::<u64>::new());
        input(&p, panel::PEOPLE, Input::Press);
        assert_eq!(told(), NOTHING, "a button that's gone does nothing");
        assert!(p.menu(&user("1")).is_empty(), "never yourself");
    }

    #[test]
    fn all_friends_with_what_was_asked() {
        let (_alone, p) = plugin(r#"{"watchAllFriends":true,"onGame":true,"onOffline":true,"sound":"none"}"#);
        send(&p, "PRESENCE_UPDATE", r#"{"user":{"id":"7"},"status":"online","activities":[{"type":0,"name":"Celeste"}]}"#);
        presence(&p, 7, "offline");
        presence(&p, 9, "online");
        assert_eq!(toasts(), ["Ada started playing Celeste", "Ada went offline"]);
        let item = p.menu(&user("7")).remove(0);
        assert_eq!((item.checked, item.disabled, item.subtext.as_deref()), (Some(true), true, Some("On for all friends")));
        p.menu_pressed("toggle", &user("7"));
        assert!(p.lock().watched.is_empty() && told().is_empty(), "that item does nothing");
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"8","type":1}"#);
        presence(&p, 8, "online");
        assert_eq!(told(), NOTHING, "not a friend any more");
    }

    #[test]
    fn do_not_disturb_only_writes_it_down() {
        let (_alone, p) = plugin(r#"{"watchAllFriends":true}"#);
        send(&p, "SESSIONS_REPLACE", r#"[{"session_id":"a","status":"online"},{"session_id":"all","status":"dnd"}]"#);
        presence(&p, 8, "online");
        assert_eq!(told(), NOTHING);
        assert_eq!(p.lock().log.len(), 1);
        p.settings(r#"{"watchAllFriends":true,"alertInDnd":true,"onOffline":true}"#);
        presence(&p, 8, "offline");
        assert_eq!(told().len(), 3);
    }

    #[test]
    fn showing_their_screen_is_streaming() {
        let (_alone, p) = plugin(r#"{"watchAllFriends":true,"onStream":true}"#);
        send(&p, "VOICE_STATE_UPDATE", r#"{"user_id":"7","channel_id":"5","self_stream":true}"#);
        assert_eq!(toasts(), ["Ada started streaming"]);
    }

    #[test]
    fn a_reconnect_notices_who_left_but_says_nothing() {
        let (_alone, p) = plugin(r#"{"watchAllFriends":true,"onOffline":true}"#);
        send(&p, "READY", r#"{"relationships":[{"id":"7","type":1,"nickname":"Ada"}]}"#);
        send(&p, "READY_SUPPLEMENTAL", r#"{"guilds":[],"merged_presences":{"friends":[],"guilds":[]}}"#);
        assert!(!p.lock().now(7).online);
        wait(&p);
        assert_eq!(told(), NOTHING);
        presence(&p, 7, "online");
        assert_eq!(told(), NOTHING, "back in a moment");
    }

    #[test]
    fn someone_added_by_id() {
        let (_alone, p) = plugin("{}");
        for (typed, whose) in [("12", None), (" 80351110224678912 ", Some(ID)), ("8035111022467891a", None), ("9999999999999999999999999", None)] {
            assert_eq!(p.to_add(typed), whose, "{typed}");
        }
        input(&p, panel::FIELD, Input::Input(ID.to_string()));
        assert!(p.lock().watched.is_empty());
        input(&p, panel::FIELD, Input::Submit(ID.to_string()));
        assert!(p.lock().watched == [ID] && p.lock().typed.is_empty());
        input(&p, panel::FIELD, Input::Submit(ID.to_string()));
        assert!(p.lock().watched == [ID] && p.lock().typed.is_empty(), "already there, it stays");
        assert_eq!(toasts(), [format!("Online alerts on for {ID}")]);
        presence(&p, ID, "online");
        assert_eq!(told(), NOTHING, "nobody knew how they were");
    }

    #[test]
    fn the_panel_can_be_drawn() {
        let row = |n: u32| panel::Row { tag: panel::PEOPLE + n, id: ID, name: "Robin".into(), avatar: None };
        let shown = panel::Shown { people: (0..900).map(row).collect(), all_friends: true, typed: "1".into(), can_add: false, log: vec![("1:05 AM".into(), "Robin is online".into()); LOG_SIZE] };
        for shown in [shown, panel::Shown { people: Vec::new(), all_friends: false, typed: String::new(), can_add: true, log: Vec::new() }] {
            let view = Resource::View { at: Mount::SettingsPage, root: panel::view(&shown) };
            assert!(view.validate().is_ok(), "{:?}", view.validate());
        }
    }

    #[test]
    fn options_as_on_desktop() {
        let (_alone, p) = plugin("{}");
        let keys: Vec<String> = p.options().into_iter().map(|o| o.key).collect();
        assert_eq!(keys, ["watchAllFriends", "showToast", "showDesktop", "sound", "volume", "alertInDnd", "onOffline", "onGame", "onStream", "flapMinutes", "cooldownMinutes"]);
    }

    #[test]
    fn desktops_list_is_taken_over_once() {
        let (_alone, p) = plugin(r#"{"watched":["7","8","7","x"]}"#);
        assert_eq!(p.lock().watched, [7, 8]);
        p.toggle(7);
        p.toggle(8);
        p.settings(r#"{"watched":["7","8"]}"#);
        assert!(p.lock().watched.is_empty(), "removed here stays removed");
    }
}
