//! Relationship Notifier for Evi on Phoenix: tells you when a friend is gone, when a friend request
//! you sent is answered or isn't, and when you're no longer in a group DM or server.
//!
//! - Discord lists your friends, requests, group DMs and servers when it signs in, and says what
//!   changes after. The lists are kept per account on this PC, to tell what changed while it was
//!   closed.
//! - What you do yourself isn't news: Evi says which request Phoenix makes to Discord (its method
//!   and path), and what Discord then says is gone was you. Where Evi can't, a right-click on that
//!   person, group or server in the last minute counts as one.
//! - Everything is in the history (in its settings and with /relationships), kept in the form Evi on
//!   desktop kept it, and taken over from there the first time.

mod events;
mod history;
mod lists;
mod panel;
mod strings;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use events::{id, Yours};
use evi_plugin::data::now_ms;
use evi_plugin::extensions::commands::{Argument, Command, Invocation, Kind as Takes, Outcome, Parameter, Shape};
use evi_plugin::extensions::stores::{StoreDomain, StoreFilter};
use evi_plugin::extensions::ui::Mount;
use evi_plugin::extensions::{Event, Handle, Input, Query, Reply, Resource};
use evi_plugin::*;
use history::{Entry, Kind};
use lists::{person_entry, place_entry, Lists, Person};
use serde_json::Value;
use strings::{t, tc, tv};

/// Where the history is saved, and its key in desktop's settings
const HISTORY: &str = "history";
/// Where the requests are that were told as unanswered, and still are
const UNANSWERED: &str = "unanswered";
/// Where an account's lists are saved, with its id after
const LISTS: &str = "lists-";
/// Registrations
const COMMAND: u32 = 1;
const PANEL: u32 = 2;
const LANGUAGE: u32 = 3;
/// Timers: saving what changed, looking for unanswered requests, forgetting the first click on
/// "Clear history"
const SAVE: &str = "save";
const SAVE_MS: u64 = 2_000;
const HOURLY: &str = "hourly";
const HOUR_MS: u64 = 3_600_000;
const ARMED: &str = "armed";
const ARMED_MS: u64 = 4_000;
/// Toasts for one batch of news: the last one sums up the rest
const TOASTS: usize = 3;
const TOAST_MS: u32 = 6_000;
/// Something you did yourself waits this long for Discord to say so
const YOU_MS: u64 = 60_000;

struct Config {
    off: Vec<Kind>,
    toasts: bool,
    while_away: bool,
    keep: bool,
}

#[derive(Default)]
struct State {
    accounts: HashMap<u64, Lists>,
    /// Accounts whose lists changed since they were saved
    unsaved: Vec<u64>,
    history: Vec<Entry>,
    history_unsaved: bool,
    /// Requests told as unanswered, whoever's they are
    told: BTreeSet<u64>,
    config: Config,
    /// `settings` has been read
    ready: bool,
    /// What you're ending yourself, and when you began
    own: Vec<(u64, u64)>,
    /// Your own servers: only you can end those
    owned: HashSet<u64>,
    /// The panel: the kind shown, the search and the page, and whether the next click clears
    kind: Option<Kind>,
    query: String,
    page: usize,
    armed: bool,
}

impl Config {
    fn on(&self, kind: Kind) -> bool {
        !self.off.contains(&kind)
    }
}

impl Default for Config {
    fn default() -> Self {
        Config { off: Vec::new(), toasts: true, while_away: true, keep: true }
    }
}

impl State {
    /// The account whose lists have it: the one you're using when several do
    fn account(&self, me: Option<u64>, has: impl Fn(&Lists) -> bool) -> Option<u64> {
        me.filter(|me| self.accounts.get(me).is_some_and(&has)).or_else(|| self.accounts.iter().find(|(_, l)| has(l)).map(|(id, _)| *id))
    }

    fn change(&mut self, account: u64) -> &mut Lists {
        if !self.unsaved.contains(&account) {
            self.unsaved.push(account);
        }
        let lists = self.accounts.entry(account).or_default();
        lists.at = now_ms();
        lists
    }

    /// You're ending this yourself
    fn yours(&mut self, id: u64, at: u64) {
        self.own.retain(|(what, when)| *what != id && at.saturating_sub(*when) <= YOU_MS);
        self.own.push((id, at));
    }

    /// Whether it was you, once for each time
    fn you(&mut self, id: u64, at: u64) -> bool {
        self.own.retain(|(_, when)| at.saturating_sub(*when) <= YOU_MS);
        let before = self.own.len();
        self.own.retain(|(what, _)| *what != id);
        self.own.len() < before
    }

    /// Requests that now waited a week. With that switched off nothing is told, or taken as told
    fn unanswered(&mut self, account: u64, at: u64) -> Vec<Entry> {
        if !self.config.on(Kind::RequestUnanswered) {
            return Vec::new();
        }
        let Some(lists) = self.accounts.get_mut(&account) else { return Vec::new() };
        let news = lists.unanswered(at);
        if !news.is_empty() {
            self.change(account);
            self.told.extend(news.iter().filter_map(|e| id(&e.id)));
        }
        news
    }

    /// Into the history, and what the toasts say. Only what's new and asked for
    fn tell(&mut self, news: Vec<Entry>) -> Vec<String> {
        let mut told = Vec::new();
        for entry in news {
            if !self.config.on(entry.kind) {
                continue;
            }
            let text = entry.text();
            if history::add(&mut self.history, entry) {
                told.push(text);
                self.history_unsaved = true;
            }
        }
        if !self.config.toasts {
            return Vec::new();
        }
        if told.len() > TOASTS {
            let more = told.split_off(TOASTS - 1).len();
            told.push(tc("toast.more", more as u64));
        }
        told
    }
}

pub struct RelationshipNotifier {
    evi: Evi,
    state: Mutex<State>,
    panel: Mutex<Option<Handle>>,
    command: Mutex<Option<Handle>>,
    _language: Option<Handle>,
}

fn saved_at(account: u64) -> String {
    format!("{LISTS}{account}")
}

fn command() -> Resource {
    let option = |name: &str, description: &str, kind, choices| Parameter { name: name.into(), description: description.into(), required: false, kind, choices };
    let text = || Takes::Text { min: None, max: None, autocomplete: false };
    let kinds = Kind::ALL.map(|k| (k.label().to_string(), Argument::Text(k.key().into())));
    let shape = Shape::Options(vec![
        option("show", t("command.option.show"), text(), kinds.into()),
        option("search", t("command.option.search"), text(), Vec::new()),
        option("page", t("command.option.page"), Takes::Integer { min: None, max: None }, Vec::new()),
    ]);
    Resource::Command(Command { name: "relationships".into(), description: t("command.description").into(), icon: None, shape })
}

/// Puts it there, or changes the one that is
fn put(evi: Evi, at: &Mutex<Option<Handle>>, tag: u32, resource: Resource) {
    let mut at = at.lock().unwrap_or_else(|e| e.into_inner());
    let done = match &*at {
        Some(there) => there.update(resource),
        None => evi.register(tag, resource).map(|new| *at = Some(new)),
    };
    if let Err(e) = done {
        evi.log(&format!("registration {tag}: {e:?}"));
    }
}

fn person(r: &events::Relationship, users: &HashMap<&str, &events::User>, id: u64) -> Person {
    let user = r.user.as_ref().or_else(|| users.get(id.to_string().as_str()).copied());
    let nick = r.nickname.as_deref().map(str::trim).filter(|n| !n.is_empty());
    Person {
        name: nick.or_else(|| user?.name()).map_or_else(|| format!("User {id}"), String::from),
        username: user.and_then(|u| u.username.clone()),
        since: r.since.as_deref().and_then(history::time),
        told: false,
    }
}

fn group_name(c: &events::Channel, users: &HashMap<&str, &events::User>) -> String {
    if let Some(name) = c.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        return name.into();
    }
    let known = c.recipient_ids.iter().filter_map(|id| users.get(id.as_str()).copied());
    let names: Vec<&str> = c.recipients.iter().chain(known).filter_map(events::User::name).collect();
    if names.is_empty() { "a group DM".into() } else { names.join(", ") }
}

impl RelationshipNotifier {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// After something changed: saves it soon, says what there is to say and shows it in the panel
    fn done(&self, g: MutexGuard<'_, State>, toasts: Vec<String>) {
        let unsaved = !g.unsaved.is_empty() || g.history_unsaved;
        let new = g.history_unsaved;
        drop(g);
        if unsaved && !self.evi.timer(SAVE, SAVE_MS) {
            self.evi.log("nothing is saved: this Evi has no timers");
        }
        for text in toasts {
            self.evi.notice(Notice::status(&text, Tone::Info, TOAST_MS));
        }
        if new {
            self.show();
        }
    }

    /// Puts the panel in the settings as things are now
    fn show(&self) {
        let (mut shown, entries) = {
            let g = self.lock();
            let (entries, page, pages) = panel::page(&g.history, g.kind, &g.query, g.page);
            let shown = panel::Shown {
                count: g.history.len(),
                of: Kind::ALL.map(|k| g.history.iter().filter(|e| e.kind == k).count()),
                kept: g.config.keep,
                armed: g.armed,
                filter: g.kind,
                query: g.query.clone(),
                lines: Vec::new(),
                page,
                pages,
            };
            (shown, entries.into_iter().cloned().collect::<Vec<_>>())
        };
        shown.lines = panel::lines(self.evi, &entries, now_ms());
        put(self.evi, &self.panel, PANEL, Resource::View { at: Mount::SettingsPage, root: panel::view(&shown) });
    }

    /// What /relationships answers
    fn answer(&self, call: &Invocation) -> String {
        let text = |name: &str| match call.arguments.get(name) {
            Some(Argument::Text(text)) => text.as_str(),
            _ => "",
        };
        let kind = Kind::ALL.into_iter().find(|k| k.key() == text("show"));
        let page = match call.arguments.get("page") {
            Some(Argument::Integer(n)) => usize::try_from(n.saturating_sub(1)).unwrap_or(0),
            _ => 0,
        };
        let (entries, page, pages) = {
            let g = self.lock();
            if g.history.is_empty() {
                return t("command.empty").into();
            }
            let (entries, page, pages) = panel::page(&g.history, kind, text("search"), page);
            (entries.into_iter().cloned().collect::<Vec<_>>(), page, pages)
        };
        if entries.is_empty() {
            return t("command.noMatch").into();
        }
        let first = (pages > 1).then(|| tv("command.page", &[("page", &(page + 1).to_string()), ("pages", &pages.to_string())]));
        let lines = panel::lines(self.evi, &entries, now_ms()).into_iter().map(|l| format!("{}  {}", l.time, l.text));
        first.into_iter().chain(lines).collect::<Vec<_>>().join("\n")
    }

    fn save(&self) {
        let (lists, told, log) = {
            let mut g = self.lock();
            let ids = std::mem::take(&mut g.unsaved);
            let told: Option<Vec<String>> = (!ids.is_empty()).then(|| g.told.iter().map(u64::to_string).collect());
            let away = g.config.while_away;
            let lists: Vec<(u64, Lists)> = ids.into_iter().filter(|_| away).filter_map(|id| Some((id, g.accounts.get(&id)?.clone()))).collect();
            let log = (std::mem::take(&mut g.history_unsaved) && g.config.keep).then(|| g.history.clone());
            (lists, told, log)
        };
        let mut ok = lists.iter().all(|(id, l)| serde_json::to_string(l).is_ok_and(|text| self.evi.save(&saved_at(*id), &text)));
        if let Some(told) = told.filter(|told| !told.is_empty() || self.evi.load(UNANSWERED).is_some()) {
            ok &= serde_json::to_string(&told).is_ok_and(|text| self.evi.save(UNANSWERED, &text));
        }
        if let Some(log) = log {
            ok &= serde_json::to_string(&log).is_ok_and(|text| self.evi.save(HISTORY, &text));
        }
        if !ok {
            self.evi.log("couldn't save");
        }
    }

    /// Whoever was here: without "Catch up" no lists stay on this PC
    fn forget_lists(&self) {
        let known = self.lock().accounts.keys().map(|id| saved_at(*id)).collect();
        let saved: Vec<String> = self.evi.query(Query::StorageKeys).unwrap_or(known);
        for key in saved.iter().filter(|k| k.starts_with(LISTS)) {
            self.evi.forget(key);
        }
    }

    fn ready(&self, d: &events::Ready) {
        let Some(me) = id(&d.user.id) else { return };
        let at = now_ms();
        let users: HashMap<&str, &events::User> = d.users.iter().map(|u| (u.id.as_str(), u)).collect();
        let mut now = Lists { at, ..Default::default() };
        for r in &d.relationships {
            let Some(id) = r.person() else { continue };
            match r.kind {
                1 => now.friends.insert(id, person(r, &users, id)),
                4 => now.requests.insert(id, person(r, &users, id)),
                _ => continue,
            };
        }
        for c in d.private_channels.iter().filter(|c| c.kind == 3) {
            if let Some(id) = id(&c.id) {
                now.groups.insert(id, group_name(c, &users));
            }
        }
        let mut there = Vec::new();
        for guild in &d.guilds {
            let Some(id) = id(&guild.id) else { continue };
            match guild.name() {
                Some(name) if !guild.unavailable => drop(now.servers.insert(id, name.into())),
                _ => there.push(id),
            }
        }
        // As it was: from this session, or saved the last time
        let before = self.lock().accounts.remove(&me);
        let before = before.or_else(|| serde_json::from_str(&self.evi.load(&saved_at(me))?).ok());
        let mut g = self.lock();
        let mut missed = before.as_ref().map(|b| now.missed(b, &there)).unwrap_or_default();
        if !g.config.while_away {
            missed.clear();
        }
        g.owned.extend(d.guilds.iter().filter(|s| s.owner() == Some(me)).filter_map(|s| id(&s.id)));
        // What was told stays told for as long as the request is there
        for id in before.iter().flat_map(|b| b.requests.keys()).filter(|id| !now.requests.contains_key(id)) {
            g.told.remove(id);
        }
        if before.is_none() {
            let others: HashSet<u64> = g.accounts.values().flat_map(|l| l.requests.keys().copied()).collect();
            g.told.retain(|id| now.requests.contains_key(id) || others.contains(id));
        }
        for (id, asked) in &mut now.requests {
            asked.told |= g.told.contains(id);
        }
        g.told.extend(now.requests.iter().filter(|(_, p)| p.told).map(|(id, _)| *id));
        g.accounts.insert(me, now);
        g.change(me);
        let mut toasts = g.tell(missed);
        let unanswered = g.unanswered(me, at);
        toasts.extend(g.tell(unanswered));
        self.evi.timer(HOURLY, HOUR_MS);
        self.done(g, toasts);
    }

    fn unanswered(&self) {
        let at = now_ms();
        let mut g = self.lock();
        let mut news = Vec::new();
        for account in g.accounts.keys().copied().collect::<Vec<_>>() {
            news.extend(g.unanswered(account, at));
        }
        let toasts = g.tell(news);
        self.done(g, toasts);
    }

    /// A request Phoenix makes for you: what it ends is yours to end
    fn yours(&self, what: Yours) {
        let mut g = self.lock();
        let has = |f: &dyn Fn(&Lists) -> bool| g.accounts.values().any(f);
        let (id, known) = match what {
            Yours::Person(id) => (id, has(&|l| l.friends.contains_key(&id) || l.requests.contains_key(&id))),
            Yours::Server(id) => (id, has(&|l| l.servers.contains_key(&id))),
            Yours::Channel(id) => (id, has(&|l| l.groups.contains_key(&id))),
        };
        if known {
            g.yours(id, now_ms());
        }
    }

    fn relationship(&self, event: &str, r: &events::Relationship) {
        let Some(id) = r.person() else { return };
        let me = self.evi.account_id().map(|id| id.get());
        let at = now_ms();
        let mut g = self.lock();
        let known = g.account(me, |l| l.friends.contains_key(&id) || l.requests.contains_key(&id));
        let news = match (event, r.kind) {
            ("RELATIONSHIP_REMOVE", _) => {
                let Some(account) = known else { return };
                let you = g.you(id, at);
                let lists = g.change(account);
                let gone = match (lists.friends.remove(&id), lists.requests.remove(&id)) {
                    (Some(p), _) => person_entry(Kind::FriendRemoved, id, &p, at, None),
                    (_, Some(p)) => person_entry(Kind::RequestCancelled, id, &p, at, None),
                    _ => return,
                };
                (!you).then_some(gone)
            }
            // A request you sent that's now a friendship, or someone new
            (_, 1) => {
                let Some(account) = known.or(me) else { return };
                let lists = g.change(account);
                let asked = lists.requests.remove(&id);
                let mut now = person(r, &HashMap::new(), id);
                if let Some(old) = asked.as_ref().or(lists.friends.get(&id)) {
                    if r.user.is_none() && now.name.starts_with("User ") {
                        now.name = old.name.clone();
                    }
                    now.username = now.username.or_else(|| old.username.clone());
                    now.since = now.since.or(old.since.filter(|_| asked.is_none()));
                }
                let accepted = asked.is_some().then(|| person_entry(Kind::RequestAccepted, id, &now, at, None));
                lists.friends.insert(id, now);
                accepted
            }
            ("RELATIONSHIP_ADD", 4) => {
                let Some(account) = known.or(me) else { return };
                let mut now = person(r, &HashMap::new(), id);
                now.since = now.since.or(Some(at));
                g.change(account).requests.insert(id, now);
                None
            }
            // You blocked them
            ("RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE", 2) => {
                let Some(account) = known else { return };
                let lists = g.change(account);
                lists.friends.remove(&id);
                lists.requests.remove(&id);
                None
            }
            _ => return,
        };
        // Answered or gone: another one to them can be told again
        if !g.accounts.values().any(|l| l.requests.contains_key(&id)) {
            g.told.remove(&id);
        }
        let toasts = g.tell(news.into_iter().collect());
        self.done(g, toasts);
    }

    fn group_gone(&self, id: u64) {
        let me = self.evi.account_id().map(|id| id.get());
        let at = now_ms();
        let mut g = self.lock();
        let Some(account) = g.account(me, |l| l.groups.contains_key(&id)) else { return };
        let you = g.you(id, at);
        let gone = g.change(account).groups.remove(&id).filter(|_| !you);
        let toasts = g.tell(gone.map(|name| place_entry(Kind::GroupRemoved, id, &name, at, None)).into_iter().collect());
        self.done(g, toasts);
    }

    fn server(&self, event: &str, guild: &events::Guild) {
        let Some(id) = id(&guild.id) else { return };
        let me = self.evi.account_id().map(|id| id.get());
        let at = now_ms();
        let mut g = self.lock();
        let known = g.account(me, |l| l.servers.contains_key(&id));
        let mut toasts = Vec::new();
        if event == "GUILD_DELETE" {
            // Unavailable is an outage: it comes back by itself
            let Some(account) = known.filter(|_| !guild.unavailable) else { return };
            let you = g.you(id, at) | g.owned.remove(&id);
            if let Some(name) = g.change(account).servers.remove(&id).filter(|_| !you) {
                toasts = g.tell(vec![place_entry(Kind::ServerRemoved, id, &name, at, None)]);
            }
        } else {
            match guild.owner() {
                Some(owner) if Some(owner) == me => drop(g.owned.insert(id)),
                Some(_) => drop(g.owned.remove(&id)),
                None => {}
            }
            let (Some(name), Some(account)) = (guild.name(), known.or(me)) else { return };
            if g.accounts.get(&account).is_some_and(|l| l.servers.get(&id).is_some_and(|n| n == name)) {
                return;
            }
            g.change(account).servers.insert(id, name.into());
        }
        self.done(g, toasts);
    }

    fn channel(&self, event: &str, c: &events::Channel) {
        let Some(id) = id(&c.id).filter(|_| c.kind == 3) else { return };
        if event == "CHANNEL_DELETE" {
            return self.group_gone(id);
        }
        let me = self.evi.account_id().map(|id| id.get());
        let mut g = self.lock();
        let Some(account) = g.account(me, |l| l.groups.contains_key(&id)).or(me) else { return };
        let name = group_name(c, &HashMap::new());
        let groups = &mut g.change(account).groups;
        if name != "a group DM" || !groups.contains_key(&id) {
            groups.insert(id, name);
        }
        self.done(g, Vec::new());
    }

    /// The first click asks for another, within a few seconds
    fn clear(&self) {
        let mut g = self.lock();
        if !g.armed {
            g.armed = true;
            drop(g);
            self.evi.timer(ARMED, ARMED_MS);
            return self.show();
        }
        g.armed = false;
        g.page = 0;
        g.history.clear();
        g.history_unsaved = false;
        let keep = g.config.keep;
        drop(g);
        self.evi.forget_timer(ARMED);
        if keep {
            self.evi.save(HISTORY, "[]");
        }
        self.show();
    }
}

impl Plugin for RelationshipNotifier {
    const EVENTS: &'static str = "READY,RELATIONSHIP_ADD,RELATIONSHIP_UPDATE,RELATIONSHIP_REMOVE,CHANNEL_CREATE,CHANNEL_UPDATE,CHANNEL_DELETE,CHANNEL_RECIPIENT_REMOVE,GUILD_CREATE,GUILD_UPDATE,GUILD_DELETE,API_REQUEST";

    fn new(evi: Evi) -> Self {
        let mut state = State::default();
        if let Some(saved) = evi.load(HISTORY).and_then(|t| serde_json::from_str(&t).ok()) {
            state.history = history::parse(&saved);
        }
        if let Some(Value::Array(saved)) = evi.load(UNANSWERED).and_then(|t| serde_json::from_str(&t).ok()) {
            state.told = saved.iter().filter_map(Value::as_str).filter_map(id).collect();
        }
        strings::follow(evi);
        let settings = Resource::StoreSubscribe { store: StoreDomain::UserSettings, filter: StoreFilter::default() };
        let plugin = RelationshipNotifier { evi, state: Mutex::new(state), panel: Mutex::default(), command: Mutex::default(), _language: evi.register(LANGUAGE, settings).ok() };
        put(evi, &plugin.command, COMMAND, command());
        plugin
    }

    fn gateway(&self, event: &str, payload: &mut [u8]) {
        match event {
            "READY" => {
                if let Some(d) = events::read(payload) {
                    self.ready(&d);
                }
            }
            "API_REQUEST" => {
                if let Some(what) = events::read::<events::Request>(payload).and_then(|r| r.yours()) {
                    self.yours(what);
                }
            }
            "CHANNEL_RECIPIENT_REMOVE" => {
                let Some(d) = events::read::<events::Recipient>(payload) else { return };
                if self.evi.me().is_some_and(|me| me == d.user.id) {
                    if let Some(id) = id(&d.channel_id) {
                        self.group_gone(id);
                    }
                }
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE" => {
                if let Some(c) = events::read(payload) {
                    self.channel(event, &c);
                }
            }
            "GUILD_CREATE" | "GUILD_UPDATE" | "GUILD_DELETE" => {
                if let Some(guild) = events::read(payload) {
                    self.server(event, &guild);
                }
            }
            _ => {
                if let Some(r) = events::read(payload) {
                    self.relationship(event, &r);
                }
            }
        }
    }

    fn timer(&self, id: &str) {
        match id {
            SAVE => self.save(),
            HOURLY => {
                self.evi.timer(HOURLY, HOUR_MS);
                self.unanswered();
            }
            ARMED => {
                self.lock().armed = false;
                self.show();
            }
            _ => {}
        }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let on = |key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(true);
        let config = Config { off: Kind::ALL.into_iter().filter(|k| !on(k.key())).collect(), toasts: on("showToasts"), while_away: on("whileOffline"), keep: on("keepHistory") };
        let (keep, away) = (config.keep, config.while_away);
        let kept = self.evi.load(HISTORY).is_some();
        let desktop = v.get(HISTORY).filter(|_| keep && !kept).map(history::parse).unwrap_or_default();
        let mut g = self.lock();
        let first = !std::mem::replace(&mut g.ready, true);
        let was = std::mem::replace(&mut g.config, config);
        if keep && !first && !was.keep {
            g.history_unsaved = true;
        } else if keep && g.history.is_empty() && !desktop.is_empty() {
            g.history = desktop;
            g.history_unsaved = true;
        } else if !keep && first {
            // Kept from before it was switched off
            g.history.clear();
        }
        if away && !first && !was.while_away {
            g.unsaved = g.accounts.keys().copied().collect();
        }
        let ask = !first && g.config.on(Kind::RequestUnanswered) && !was.on(Kind::RequestUnanswered);
        self.done(g, Vec::new());
        if !keep && kept {
            self.evi.forget(HISTORY);
        }
        if !away {
            self.forget_lists();
        }
        if ask {
            self.unanswered();
        }
        self.show();
    }

    fn options(&self) -> Vec<Opt> {
        vec![
            Opt::switch("friendRemoved", t("settings.friendRemoved"), t("settings.friendRemoved.description"), true),
            Opt::switch("requestCancelled", t("settings.requestCancelled"), t("settings.requestCancelled.description"), true),
            Opt::switch("requestAccepted", t("settings.requestAccepted"), t("settings.requestAccepted.description"), true),
            Opt::switch("requestUnanswered", t("settings.requestUnanswered"), t("settings.requestUnanswered.description"), true),
            Opt::switch("groupRemoved", t("settings.groupRemoved"), t("settings.groupRemoved.description"), true),
            Opt::switch("serverRemoved", t("settings.serverRemoved"), t("settings.serverRemoved.description"), true),
            Opt::switch("showToasts", t("settings.showToasts"), t("settings.showToasts.description"), true),
            Opt::switch("whileOffline", t("settings.whileOffline"), t("settings.whileOffline.description"), true),
            Opt::switch("keepHistory", t("settings.keepHistory"), t("settings.keepHistory.description"), true),
        ]
    }

    /// Adds nothing: only remembers what you right-clicked, where Evi can't say what you do
    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let what = match target.kind {
            MenuKind::User => &target.user,
            MenuKind::Channel => &target.channel,
            MenuKind::Guild => &target.guild,
            _ => return Vec::new(),
        };
        if let Some(id) = what.as_deref().and_then(id).filter(|_| !self.evi.has(Feature::Requests)) {
            self.lock().yours(id, now_ms());
        }
        Vec::new()
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Run { tag: COMMAND, call, .. } => Reply::Command(Outcome::Reply(self.answer(&call))),
            Event::Input { tag: PANEL, node, input, .. } => {
                let mut g = self.lock();
                match (node, input) {
                    (panel::CLEAR, Input::Press) => {
                        drop(g);
                        self.clear();
                        return Reply::Handled;
                    }
                    (panel::SEARCH, Input::Input(text) | Input::Submit(text)) => (g.query, g.page) = (text, 0),
                    (panel::PREVIOUS, Input::Press) => g.page = panel::page(&g.history, g.kind, &g.query, g.page).1.saturating_sub(1),
                    (panel::NEXT, Input::Press) => g.page = panel::page(&g.history, g.kind, &g.query, g.page).1 + 1,
                    (tag, Input::Press) if tag >= panel::FILTERS => {
                        g.kind = (tag - panel::FILTERS).checked_sub(1).and_then(|n| Kind::ALL.get(n as usize)).copied();
                        g.page = 0;
                    }
                    _ => return Reply::Pass,
                }
                drop(g);
                self.show();
                Reply::Handled
            }
            Event::AccountChanged(_) | Event::StoreChanged { tag: LANGUAGE, .. } => {
                if strings::follow(self.evi) {
                    put(self.evi, &self.command, COMMAND, command());
                    self.show();
                }
                Reply::Handled
            }
            _ => Reply::Pass,
        }
    }
}

/// Switched off, updated or removed: what changed since the last save is saved
impl Drop for RelationshipNotifier {
    fn drop(&mut self) {
        self.save();
    }
}

export!(RelationshipNotifier);

#[cfg(test)]
mod tests {
    use super::*;

    const READY: &str = r#"{"user":{"id":"1"},"users":[{"id":"7","username":"ada_l","global_name":"Ada"},{"id":"8","username":"grace"}],
        "relationships":[{"id":"7","type":1,"since":"2026-01-02T03:04:05+00:00"},{"user_id":"8","type":4,"since":"2099-01-01T00:00:00+00:00"},{"id":"6","type":2}],
        "private_channels":[{"id":"30","type":3,"name":null,"recipient_ids":["7","8"]},{"id":"31","type":1,"recipient_ids":["7"]}],
        "guilds":[{"id":"50","properties":{"name":"Club"}},{"id":"51","name":"Lab"}]}"#;

    /// Signed in, nothing kept from before, one test at a time (`Evi::for_tests` keeps one storage)
    fn plugin(settings: &str) -> (MutexGuard<'static, ()>, RelationshipNotifier) {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let evi = Evi::for_tests();
        evi.forget(HISTORY);
        evi.forget(&saved_at(1));
        evi.forget(UNANSWERED);
        let p = RelationshipNotifier::new(evi);
        p.settings(settings);
        send(&p, "READY", READY);
        assert_eq!(toasts(), Vec::<String>::new(), "the first look is only a look");
        (alone, p)
    }

    fn send(p: &RelationshipNotifier, event: &str, d: &str) {
        p.gateway(event, &mut format!(r#"{{"t":"{event}","s":1,"op":0,"d":{d}}}"#).into_bytes());
    }

    fn toasts() -> Vec<String> {
        Evi::notices_for_tests().into_iter().map(|n| n.rsplit(LABEL_SEP).next().unwrap().to_string()).collect()
    }

    const NOTHING: [String; 0] = [];

    #[test]
    fn as_it_happens() {
        let (_alone, p) = plugin("{}");
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"7","type":1}"#);
        send(&p, "RELATIONSHIP_ADD", r#"{"id":"8","type":1,"user":{"id":"8","username":"grace"}}"#);
        send(&p, "CHANNEL_RECIPIENT_REMOVE", r#"{"channel_id":"30","user":{"id":"1"}}"#);
        send(&p, "CHANNEL_DELETE", r#"{"id":"30","type":3}"#);
        send(&p, "GUILD_DELETE", r#"{"id":"51","unavailable":true}"#);
        send(&p, "GUILD_DELETE", r#"{"id":"50"}"#);
        assert_eq!(toasts(), ["Ada removed you as a friend", "grace accepted your friend request", "You were removed from Ada, grace", "You were removed from Club"]);
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"99","type":3}"#);
        send(&p, "CHANNEL_RECIPIENT_REMOVE", r#"{"channel_id":"30","user":{"id":"7"}}"#);
        send(&p, "RELATIONSHIP_ADD", r#"{"id":"12","type":4,"user":{"id":"12","username":"alan"}}"#);
        assert_eq!(toasts(), NOTHING);
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"12","type":4}"#);
        assert_eq!(Evi::notices_for_tests(), [["status", "info", "6000", "Your friend request to alan was declined, or they blocked you"].join(&LABEL_SEP.to_string())]);
    }

    #[test]
    fn nothing_when_it_was_you() {
        let (_alone, p) = plugin("{}");
        let ask = |method: &str, path: &str| send(&p, "API_REQUEST", &format!(r#"{{"method":"{method}","path":"{path}"}}"#));
        ask("DELETE", "/users/@me/relationships/7");
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"7","type":1}"#);
        ask("DELETE", "/users/@me/guilds/50");
        send(&p, "GUILD_DELETE", r#"{"id":"50"}"#);
        ask("DELETE", "/channels/30");
        send(&p, "CHANNEL_DELETE", r#"{"id":"30","type":3}"#);
        ask("PUT", "/users/@me/relationships/12");
        send(&p, "RELATIONSHIP_ADD", r#"{"id":"12","type":4,"user":{"id":"12","username":"alan"}}"#);
        assert_eq!(toasts(), NOTHING);
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"12","type":4}"#);
        send(&p, "GUILD_DELETE", r#"{"id":"51"}"#);
        assert_eq!(toasts(), ["Your friend request to alan was declined, or they blocked you", "You were removed from Lab"], "asking isn't ending");
        send(&p, "GUILD_CREATE", r#"{"id":"60","name":"Mine","owner_id":"1"}"#);
        send(&p, "GUILD_DELETE", r#"{"id":"60"}"#);
        assert_eq!(toasts(), NOTHING, "nobody else can end your own");
    }

    #[test]
    fn a_request_of_yours_counts_once_and_not_for_long() {
        let mut g = State::default();
        g.yours(7, 1_000);
        assert!(!g.you(8, 2_000) && g.you(7, 2_000) && !g.you(7, 2_000));
        g.yours(7, 1_000);
        assert!(!g.you(7, 1_001 + YOU_MS));
    }

    #[test]
    fn what_changed_while_closed() {
        let (_alone, p) = plugin("{}");
        let evi = p.evi;
        drop(p);
        let p = RelationshipNotifier::new(evi);
        p.settings("{}");
        send(&p, "READY", r#"{"user":{"id":"1"},"relationships":[{"id":"20","type":1}],"guilds":[{"id":"51","unavailable":true},{"id":"52","name":"New"}]}"#);
        assert_eq!(toasts(), ["Ada is no longer your friend", "Your friend request to grace is gone: declined, cancelled, or they blocked you", "You're no longer in Club"]);
        // Another account starts its own lists
        send(&p, "READY", r#"{"user":{"id":"2"},"relationships":[{"id":"21","type":1}],"guilds":[]}"#);
        assert_eq!(toasts(), NOTHING);
        evi.forget(&saved_at(2));
    }

    #[test]
    fn without_catching_up_no_lists_are_kept() {
        let (_alone, p) = plugin("{}");
        p.timer(SAVE);
        assert!(p.evi.load(&saved_at(1)).is_some());
        p.settings(r#"{"whileOffline":false}"#);
        assert_eq!(p.evi.load(&saved_at(1)), None);
        send(&p, "READY", r#"{"user":{"id":"1"},"relationships":[{"id":"20","type":1}],"guilds":[{"id":"51","name":"Lab"}]}"#);
        p.timer(SAVE);
        assert_eq!((toasts(), p.evi.load(&saved_at(1))), (Vec::new(), None));
        p.settings("{}");
        p.timer(SAVE);
        assert!(p.evi.load(&saved_at(1)).is_some_and(|l| l.contains("Lab")));
    }

    #[test]
    fn unanswered_once_and_only_if_asked() {
        const ASKED: &str = r#"{"user":{"id":"1"},"relationships":[{"id":"7","type":1},{"id":"8","type":4,"user":{"id":"8","username":"grace"},"since":"2026-01-01T00:00:00+00:00"}],"guilds":[]}"#;
        let (_alone, p) = plugin(r#"{"requestUnanswered":false,"whileOffline":false}"#);
        p.evi.forget(UNANSWERED);
        send(&p, "READY", ASKED);
        p.timer(HOURLY);
        assert_eq!(toasts(), NOTHING);
        p.settings(r#"{"whileOffline":false}"#);
        assert_eq!(toasts(), ["Your friend request to grace has had no answer for a week"]);
        p.timer(HOURLY);
        p.timer(SAVE);
        let p = RelationshipNotifier::new(p.evi);
        p.settings(r#"{"whileOffline":false,"keepHistory":false}"#);
        send(&p, "READY", ASKED);
        assert_eq!((toasts(), p.lock().history.len()), (Vec::new(), 0), "told before the restart");
        p.evi.forget(UNANSWERED);
    }

    #[test]
    fn two_toasts_then_how_many_more() {
        let (_alone, p) = plugin("{}");
        send(&p, "READY", r#"{"user":{"id":"1"},"relationships":[{"id":"20","type":1}],"guilds":[{"id":"52","name":"New"}]}"#);
        let told = toasts();
        assert_eq!((told.len(), told[2].as_str()), (3, "And 2 more. See /relationships."));
        assert_eq!(p.lock().history.len(), 4);
    }

    #[test]
    fn only_what_was_asked() {
        let (_alone, p) = plugin(r#"{"friendRemoved":false,"showToasts":false}"#);
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"7","type":1}"#);
        send(&p, "GUILD_DELETE", r#"{"id":"50"}"#);
        assert_eq!(toasts(), NOTHING);
        assert_eq!(p.lock().history.iter().map(|e| e.kind).collect::<Vec<_>>(), [Kind::ServerRemoved]);
    }

    #[test]
    fn the_history_is_kept_unless_told_not_to() {
        let (_alone, p) = plugin(r#"{"history":[{"kind":"groupRemoved","id":"3","name":"Old","at":5}]}"#);
        send(&p, "GUILD_DELETE", r#"{"id":"50"}"#);
        p.timer(SAVE);
        let evi = p.evi;
        assert_eq!(RelationshipNotifier::new(evi).lock().history.len(), 2);
        p.settings(r#"{"keepHistory":false}"#);
        assert_eq!(evi.load(HISTORY), None);
        send(&p, "GUILD_DELETE", r#"{"id":"51"}"#);
        p.timer(SAVE);
        assert_eq!((evi.load(HISTORY), p.lock().history.len()), (None, 3));
        p.settings("{}");
        p.timer(SAVE);
        assert_eq!(RelationshipNotifier::new(evi).lock().history.len(), 3);
    }

    fn servers(p: &RelationshipNotifier, n: u64) {
        for i in 0..n {
            p.lock().history.push(place_entry(Kind::ServerRemoved, 100 + i, &format!("Server {i}"), 0, None));
        }
    }

    #[test]
    fn the_panel_searches_filters_pages_and_clears() {
        let (_alone, p) = plugin(r#"{"showToasts":false}"#);
        servers(&p, 45);
        let press = |node| p.extension(Event::Input { tag: PANEL, node, input: Input::Press, here: None });
        let at = || {
            let g = p.lock();
            let (entries, page, pages) = panel::page(&g.history, g.kind, &g.query, g.page);
            (entries.len(), page, pages)
        };
        assert_eq!(at(), (20, 0, 3));
        (0..5).for_each(|_| drop(press(panel::NEXT)));
        assert_eq!(at(), (5, 2, 3));
        press(panel::PREVIOUS);
        assert_eq!(at(), (20, 1, 3));
        p.extension(Event::Input { tag: PANEL, node: panel::SEARCH, input: Input::Input("server 1".into()), here: None });
        assert_eq!(at(), (11, 0, 1));
        press(panel::FILTERS + 1);
        assert_eq!((at(), p.lock().kind), ((0, 0, 1), Some(Kind::FriendRemoved)));
        press(panel::FILTERS);
        assert_eq!(p.lock().kind, None);
        press(panel::CLEAR);
        assert_eq!(Evi::timers_for_tests().iter().find(|(id, _)| id == ARMED).map(|t| t.1), Some(4_000));
        p.timer(ARMED);
        press(panel::CLEAR);
        assert_eq!(p.lock().history.len(), 45, "too late");
        press(panel::CLEAR);
        assert!(p.lock().history.is_empty());
    }

    #[test]
    fn the_command_answers_in_a_list() {
        let (_alone, p) = plugin(r#"{"showToasts":false}"#);
        let ask = |arguments: &[(&str, Argument)]| {
            let call = Invocation { arguments: arguments.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(), ..Default::default() };
            match p.extension(Event::Run { tag: COMMAND, call, here: None }) {
                Reply::Command(Outcome::Reply(text)) => text,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(ask(&[]), "Nothing yet.");
        servers(&p, 45);
        assert!(ask(&[]).starts_with("Page 1 of 3\n") && ask(&[]).lines().count() == 21);
        let last = ask(&[("page", Argument::Integer(99))]);
        assert!(last.starts_with("Page 3 of 3\n") && last.ends_with("  You were removed from Server 44"), "{last}");
        let text = |t: &str| Argument::Text(t.into());
        assert_eq!(ask(&[("search", text("server 30"))]).lines().count(), 1);
        assert_eq!(ask(&[("show", text("friendRemoved"))]), "Nothing matches.");
    }

    #[test]
    fn everything_can_be_drawn_and_asked_for() {
        let (_alone, p) = plugin("{}");
        servers(&p, 45);
        p.lock().history[0].since = Some(1);
        p.lock().history[0].offline_since = Some(1);
        for kind in [None, Some(Kind::GroupRemoved)] {
            let g = p.lock();
            let (entries, page, pages) = panel::page(&g.history, kind, "", 1);
            let lines = panel::lines(p.evi, &entries.into_iter().cloned().collect::<Vec<_>>(), 5);
            let shown = panel::Shown { count: 45, of: [0, 0, 0, 0, 0, 45], kept: true, armed: true, filter: kind, query: "x".into(), lines, page, pages };
            let view = Resource::View { at: Mount::SettingsPage, root: panel::view(&shown) };
            assert!(view.validate().is_ok(), "{:?}", view.validate());
        }
        assert!(command().validate().is_ok(), "{:?}", command().validate());
        let one = panel::lines(p.evi, &[Entry { kind: Kind::FriendRemoved, id: "7".into(), name: "Ada".into(), username: None, at: 5, since: Some(1), offline_since: Some(1) }], 5);
        assert!(one[0].details.starts_with("While you were offline · Friends since Thursday, January 1, 1970"), "{one:?}");
    }

    #[test]
    fn options_as_on_desktop() {
        let (_alone, p) = plugin("{}");
        let keys: Vec<String> = p.options().into_iter().map(|o| o.key).collect();
        assert_eq!(keys, ["friendRemoved", "requestCancelled", "requestAccepted", "requestUnanswered", "groupRemoved", "serverRemoved", "showToasts", "whileOffline", "keepHistory"]);
    }
}
