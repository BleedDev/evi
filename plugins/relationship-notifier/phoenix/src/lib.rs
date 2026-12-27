//! Relationship Notifier for Evi on Phoenix: tells you when a friend is gone, when a friend request
//! you sent is answered or isn't, and when you're no longer in a group DM or server.
//!
//! - Discord lists your friends, requests, group DMs and servers when it signs in, and says what
//!   changes after. The lists are kept per account on this PC, to tell what changed while it was
//!   closed.
//! - Discord doesn't say who ended it. So the words don't either, and when you've just right-clicked
//!   that person, group or server, it was most likely you: nothing is said.
//! - Everything is in the history (/relationships), kept in the form Evi on desktop kept it, and
//!   taken over from there the first time.

mod events;
mod history;
mod lists;

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard};

use events::id;
use evi_plugin::data::now_ms;
use evi_plugin::extensions::commands::{Command, Outcome, Shape};
use evi_plugin::extensions::{Event, Handle, Reply, Resource};
use evi_plugin::*;
use history::{Entry, Kind};
use lists::{person_entry, place_entry, Lists, Person};
use serde_json::Value;

/// Where the history is saved, and its key in desktop's settings
const HISTORY: &str = "history";
const COMMAND: u32 = 1;
/// The dialog with the history
const LOG: &str = "log";
/// Timers: saving what changed, showing the next toast, looking for unanswered requests
const SAVE: &str = "save";
const SAVE_MS: u64 = 2_000;
const NEXT: &str = "next";
const NEXT_MS: u64 = 1_500;
const HOURLY: &str = "hourly";
const HOUR_MS: u64 = 3_600_000;
/// Toasts for one batch of news; the rest is in the history
const TOASTS: usize = 3;
/// Something you right-clicked this recently and that's now gone was most likely you
const YOU_MS: u64 = 60_000;
const PAGE: usize = 10;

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
    config: Option<Config>,
    waiting: VecDeque<String>,
    /// What you right-clicked last, and when
    clicked: Option<(u64, u64)>,
    /// The history dialog: the kind shown, the search and the page
    kind: Option<Kind>,
    query: String,
    page: usize,
    clearing: bool,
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

    fn you(&self, id: u64, at: u64) -> bool {
        self.clicked.is_some_and(|(what, when)| what == id && at.saturating_sub(when) < YOU_MS)
    }

    /// Into the history, and what a toast says. Only what's new and asked for
    fn tell(&mut self, news: Vec<Entry>) {
        let mut told = Vec::new();
        for entry in news {
            if self.config.as_ref().is_some_and(|c| c.off.contains(&entry.kind)) {
                continue;
            }
            let text = entry.text();
            if history::add(&mut self.history, entry) {
                told.push(text);
                self.history_unsaved = true;
            }
        }
        if self.config.as_ref().is_some_and(|c| !c.toasts) {
            return;
        }
        let more = told.len().saturating_sub(TOASTS);
        self.waiting.extend(told.into_iter().take(TOASTS));
        if more > 0 {
            self.waiting.push_back(format!("And {more} more. See /relationships."));
        }
    }
}

pub struct RelationshipNotifier {
    evi: Evi,
    state: Mutex<State>,
    _command: Option<Handle>,
}

fn saved_at(account: u64) -> String {
    format!("lists-{account}")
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

    /// After an event: saves what changed soon, and shows what there is to say
    fn done(&self, g: MutexGuard<'_, State>) {
        if (!g.unsaved.is_empty() || g.history_unsaved) && !self.evi.timer(SAVE, SAVE_MS) {
            self.evi.log("nothing is saved: this Evi has no timers");
        }
        self.toasts(g);
    }

    /// Evi refuses a toast while the last still waits to be drawn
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

    fn save(&self) {
        let (lists, log) = {
            let mut g = self.lock();
            let ids = std::mem::take(&mut g.unsaved);
            let lists: Vec<(u64, Lists)> = ids.into_iter().filter_map(|id| Some((id, g.accounts.get(&id)?.clone()))).collect();
            let keep = g.config.as_ref().is_none_or(|c| c.keep);
            let log = (std::mem::take(&mut g.history_unsaved) && keep).then(|| g.history.clone());
            (lists, log)
        };
        let mut ok = lists.iter().all(|(id, l)| serde_json::to_string(l).is_ok_and(|text| self.evi.save(&saved_at(*id), &text)));
        if let Some(log) = log {
            ok &= serde_json::to_string(&log).is_ok_and(|text| self.evi.save(HISTORY, &text));
        }
        if !ok {
            self.evi.log("couldn't save");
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
        let mut news = before.map(|b| now.missed(&b, &there)).unwrap_or_default();
        if g.config.as_ref().is_some_and(|c| !c.while_away) {
            news.clear();
        }
        news.extend(now.unanswered(at));
        g.accounts.insert(me, now);
        g.change(me);
        g.tell(news);
        self.evi.timer(HOURLY, HOUR_MS);
        self.done(g);
    }

    fn unanswered(&self) {
        let at = now_ms();
        let mut g = self.lock();
        for account in g.accounts.keys().copied().collect::<Vec<_>>() {
            let news = g.accounts.get_mut(&account).map(|l| l.unanswered(at)).unwrap_or_default();
            if !news.is_empty() {
                g.change(account);
                g.tell(news);
            }
        }
        self.evi.timer(HOURLY, HOUR_MS);
        self.done(g);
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
        g.tell(news.into_iter().collect());
        self.done(g);
    }

    fn group_gone(&self, id: u64) {
        let me = self.evi.account_id().map(|id| id.get());
        let at = now_ms();
        let mut g = self.lock();
        let Some(account) = g.account(me, |l| l.groups.contains_key(&id)) else { return };
        let you = g.you(id, at);
        if let Some(name) = g.change(account).groups.remove(&id).filter(|_| !you) {
            g.tell(vec![place_entry(Kind::GroupRemoved, id, &name, at, None)]);
        }
        self.done(g);
    }

    fn server(&self, event: &str, guild: &events::Guild) {
        let Some(id) = id(&guild.id) else { return };
        let me = self.evi.account_id().map(|id| id.get());
        let at = now_ms();
        let mut g = self.lock();
        let known = g.account(me, |l| l.servers.contains_key(&id));
        if event == "GUILD_DELETE" {
            // Unavailable is an outage: it comes back by itself
            let Some(account) = known.filter(|_| !guild.unavailable) else { return };
            let you = g.you(id, at);
            if let Some(name) = g.change(account).servers.remove(&id).filter(|_| !you) {
                g.tell(vec![place_entry(Kind::ServerRemoved, id, &name, at, None)]);
            }
        } else {
            let (Some(name), Some(account)) = (guild.name(), known.or(me)) else { return };
            if g.accounts.get(&account).is_some_and(|l| l.servers.get(&id).is_some_and(|n| n == name)) {
                return;
            }
            g.change(account).servers.insert(id, name.into());
        }
        self.done(g);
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
        self.done(g);
    }

    /// "Saturday, December 13, 2026 1:05 AM", and what else is known
    fn when(&self, e: &Entry) -> String {
        let date = |ms: u64| Evi::long_date((ms / 60_000) as i64 + i64::from(self.evi.utc_offset()));
        let mut text = date(e.at);
        if e.offline_since.is_some() {
            text.push_str(" · while Discord was closed");
        }
        if let Some(name) = e.username.as_ref().filter(|n| **n != e.name) {
            text.push_str(&format!(" · {name}"));
        }
        if let Some(since) = e.since {
            text.push_str(&format!(" · friends since {}", date(since)));
        }
        text
    }

    fn clear(&self) {
        {
            let mut g = self.lock();
            g.history.clear();
            g.history_unsaved = false;
            g.clearing = false;
            g.page = 0;
        }
        self.evi.save(HISTORY, "[]");
    }
}

impl Plugin for RelationshipNotifier {
    const EVENTS: &'static str = "READY,RELATIONSHIP_ADD,RELATIONSHIP_UPDATE,RELATIONSHIP_REMOVE,CHANNEL_CREATE,CHANNEL_UPDATE,CHANNEL_DELETE,CHANNEL_RECIPIENT_REMOVE,GUILD_CREATE,GUILD_UPDATE,GUILD_DELETE";

    fn new(evi: Evi) -> Self {
        let mut state = State::default();
        if let Some(saved) = evi.load(HISTORY).and_then(|t| serde_json::from_str(&t).ok()) {
            state.history = history::parse(&saved);
        }
        let command = Command { name: "relationships".into(), description: "Friends, requests, group DMs and servers that changed".into(), icon: None, shape: Shape::Options(vec![]) };
        RelationshipNotifier { evi, state: Mutex::new(state), _command: evi.register(COMMAND, Resource::Command(command)).ok() }
    }

    fn gateway(&self, event: &str, payload: &mut [u8]) {
        match event {
            "READY" => {
                if let Some(d) = events::read(payload) {
                    self.ready(&d);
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
            NEXT => self.toasts(self.lock()),
            HOURLY => self.unanswered(),
            _ => {}
        }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let on = |key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(true);
        let config = Config { off: Kind::ALL.into_iter().filter(|k| !on(k.key())).collect(), toasts: on("showToasts"), while_away: on("whileOffline"), keep: on("keepHistory") };
        let keep = config.keep;
        let kept = self.evi.load(HISTORY).is_some();
        let mut g = self.lock();
        let was = g.config.replace(config).is_none_or(|c| c.keep);
        if !keep {
            drop(g);
            if kept {
                self.evi.forget(HISTORY);
            }
            return;
        }
        let desktop = v.get(HISTORY).map(history::parse).unwrap_or_default();
        if !was {
            g.history_unsaved = true;
        } else if !kept && g.history.is_empty() && !desktop.is_empty() {
            g.history = desktop;
            g.history_unsaved = true;
        }
        self.done(g);
    }

    fn options(&self) -> Vec<Opt> {
        vec![
            Opt::switch("friendRemoved", "Friends gone", "When you and someone aren't friends any more. Discord doesn't say who ended it, or whether they blocked you.", true),
            Opt::switch("requestAccepted", "Accepted friend requests", "Someone accepts a request you sent.", true),
            Opt::switch("requestCancelled", "Declined friend requests", "A request you sent is gone without becoming a friendship.", true),
            Opt::switch("requestUnanswered", "Unanswered friend requests", "A request you sent has had no answer for a week. Told once.", true),
            Opt::switch("groupRemoved", "Group DMs", "When you're no longer in one.", true),
            Opt::switch("serverRemoved", "Servers", "When you're no longer in one: kicked, banned, or it was deleted.", true),
            Opt::switch("showToasts", "Show toasts", "When off, it's only in the history.", true),
            Opt::switch("whileOffline", "Catch up", "When Discord starts, tells you what changed while it was closed.", true),
            Opt::switch("keepHistory", "Keep history", "Keeps the last 500 on this PC. When off, they're gone when Discord closes.", true),
        ]
    }

    fn panel(&self) -> Vec<Row> {
        let text = match self.lock().history.len() {
            0 => "Nothing yet. What you do yourself is usually left out.".into(),
            1 => "1 entry. Also with /relationships.".into(),
            n => format!("{n} entries. Also with /relationships."),
        };
        vec![Row::action("open", "History", text, "Open")]
    }

    fn pressed(&self, id: &str) {
        if id == "open" {
            self.open();
        }
    }

    fn dialog(&self, id: &str) -> Option<Dialog> {
        if id != LOG {
            return None;
        }
        let g = self.lock();
        let found: Vec<&Entry> = g.history.iter().filter(|e| e.matches(g.kind, &g.query)).collect();
        let pages = found.len().div_ceil(PAGE).max(1);
        let page = g.page.min(pages - 1);
        let choices: Vec<(&str, &str)> = std::iter::once(("all", "Everything")).chain(Kind::ALL.iter().map(|k| (k.key(), k.filter_label()))).collect();
        let mut d = Dialog::new("Relationship history")
            .item(Opt::text("query", "Search", "", &g.query, "A name or ID").max(64))
            .item(Opt::select("kind", "Show", "", g.kind.map_or("all", Kind::key), &choices));
        if found.is_empty() {
            d = d.item(Item::text(if g.history.is_empty() { "Nothing yet." } else { "Nothing matches." }));
        }
        for e in found.iter().skip(page * PAGE).take(PAGE) {
            d = d.item(Row::info(e.text(), self.when(e)));
        }
        if pages > 1 {
            d = d.item(Item::text(&format!("Page {} of {pages}", page + 1)));
            if page > 0 {
                d = d.button(Button::new("newer", "Newer"));
            }
            if page + 1 < pages {
                d = d.button(Button::new("older", "Older"));
            }
        }
        if !g.history.is_empty() {
            d = d.button(Button::new("clear", if g.clearing { "Click again to clear" } else { "Clear history" }).danger());
        }
        Some(d.button(Button::new("done", "Done").primary()))
    }

    fn input(&self, dialog: &str, id: &str, value: &str) {
        if dialog != LOG {
            return;
        }
        let mut g = self.lock();
        let clearing = std::mem::take(&mut g.clearing);
        match id {
            "query" => {
                g.query = value.into();
                g.page = 0;
            }
            "kind" => {
                g.kind = Kind::ALL.into_iter().find(|k| k.key() == value);
                g.page = 0;
            }
            "newer" => g.page = g.page.saturating_sub(1),
            "older" => g.page += 1,
            "clear" if clearing => {
                drop(g);
                self.clear();
            }
            "clear" => g.clearing = true,
            "done" => {
                drop(g);
                self.evi.hide(LOG);
            }
            _ => {}
        }
    }

    /// Adds nothing: only remembers what you right-clicked
    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let what = match target.kind {
            MenuKind::User => &target.user,
            MenuKind::Channel => &target.channel,
            MenuKind::Guild => &target.guild,
            _ => return Vec::new(),
        };
        if let Some(id) = what.as_deref().and_then(id) {
            self.lock().clicked = Some((id, now_ms()));
        }
        Vec::new()
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Run { tag: COMMAND, .. } => {
                self.open();
                Reply::Command(Outcome::Silent)
            }
            _ => Reply::Pass,
        }
    }
}

impl RelationshipNotifier {
    fn open(&self) {
        {
            let mut g = self.lock();
            g.kind = None;
            g.query.clear();
            g.page = 0;
            g.clearing = false;
        }
        self.evi.show(LOG);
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

    #[test]
    fn as_it_happens() {
        let (_alone, p) = plugin("{}");
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"7","type":1}"#);
        send(&p, "RELATIONSHIP_ADD", r#"{"id":"8","type":1,"user":{"id":"8","username":"grace"}}"#);
        send(&p, "CHANNEL_RECIPIENT_REMOVE", r#"{"channel_id":"30","user":{"id":"1"}}"#);
        send(&p, "CHANNEL_DELETE", r#"{"id":"30","type":3}"#);
        send(&p, "GUILD_DELETE", r#"{"id":"51","unavailable":true}"#);
        send(&p, "GUILD_DELETE", r#"{"id":"50"}"#);
        assert_eq!(toasts(), ["You and Ada aren't friends any more", "grace accepted your friend request", "You're no longer in Ada, grace", "You're no longer in Club"]);
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"99","type":3}"#);
        send(&p, "CHANNEL_RECIPIENT_REMOVE", r#"{"channel_id":"30","user":{"id":"7"}}"#);
        send(&p, "RELATIONSHIP_ADD", r#"{"id":"12","type":4,"user":{"id":"12","username":"alan"}}"#);
        assert_eq!(toasts(), Vec::<String>::new());
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"12","type":4}"#);
        assert_eq!(toasts(), ["Your friend request to alan was declined or cancelled"]);
    }

    #[test]
    fn nothing_when_it_was_you() {
        let (_alone, p) = plugin("{}");
        assert!(p.menu(&MenuTarget { kind: MenuKind::User, user: Some("7".into()), ..Default::default() }).is_empty());
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"7","type":1}"#);
        p.menu(&MenuTarget { kind: MenuKind::Guild, guild: Some("50".into()), ..Default::default() });
        send(&p, "GUILD_DELETE", r#"{"id":"50"}"#);
        assert_eq!(toasts(), Vec::<String>::new());
        send(&p, "GUILD_DELETE", r#"{"id":"51"}"#);
        assert_eq!(toasts(), ["You're no longer in Lab"], "not the one you clicked");
    }

    #[test]
    fn what_changed_while_closed() {
        let (_alone, p) = plugin("{}");
        let evi = p.evi;
        drop(p);
        let p = RelationshipNotifier::new(evi);
        p.settings("{}");
        send(&p, "READY", r#"{"user":{"id":"1"},"relationships":[{"id":"20","type":1}],"guilds":[{"id":"51","unavailable":true},{"id":"52","name":"New"}]}"#);
        assert_eq!(toasts(), ["You and Ada aren't friends any more", "Your friend request to grace was declined or cancelled", "You're no longer in Club"]);
        // Another account starts its own lists
        send(&p, "READY", r#"{"user":{"id":"2"},"relationships":[{"id":"21","type":1}],"guilds":[]}"#);
        assert_eq!(toasts(), Vec::<String>::new());
        evi.forget(&saved_at(2));
    }

    #[test]
    fn three_toasts_then_how_many_more() {
        let (_alone, p) = plugin("{}");
        send(&p, "READY", r#"{"user":{"id":"1"},"relationships":[{"id":"20","type":1}],"guilds":[{"id":"52","name":"New"}]}"#);
        let told = toasts();
        assert_eq!((told.len(), told[3].as_str()), (4, "And 1 more. See /relationships."));
        assert_eq!(p.lock().history.len(), 4);
    }

    #[test]
    fn only_what_was_asked() {
        let (_alone, p) = plugin(r#"{"friendRemoved":false,"showToasts":false}"#);
        send(&p, "RELATIONSHIP_REMOVE", r#"{"id":"7","type":1}"#);
        send(&p, "GUILD_DELETE", r#"{"id":"50"}"#);
        assert_eq!(toasts(), Vec::<String>::new());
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

    #[test]
    fn the_history_dialog() {
        let (_alone, p) = plugin(r#"{"showToasts":false}"#);
        for i in 0..12 {
            p.lock().history.push(place_entry(Kind::ServerRemoved, 100 + i, &format!("Server {i}"), 0, None));
        }
        let rows = |p: &RelationshipNotifier| p.dialog(LOG).unwrap().items.iter().filter(|i| matches!(i, Item::Row(_))).count();
        assert_eq!(rows(&p), 10);
        p.input(LOG, "older", "");
        assert_eq!(rows(&p), 2);
        p.input(LOG, "query", "server 1");
        assert_eq!(rows(&p), 3);
        p.input(LOG, "kind", "friendRemoved");
        assert_eq!(rows(&p), 0);
        p.input(LOG, "clear", "");
        p.input(LOG, "query", "");
        p.input(LOG, "clear", "");
        assert_eq!(p.lock().history.len(), 12, "only two clicks in a row clear it");
        p.input(LOG, "clear", "");
        assert!(p.lock().history.is_empty());
        assert_eq!(p.dialog("other"), None);
    }
}
