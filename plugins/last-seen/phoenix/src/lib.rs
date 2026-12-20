//! Last Seen for Evi on Phoenix: when someone was last online, last active and last sent a
//! message, from what this Discord has seen, kept on this PC.
//!
//! - Presences (`READY`, `READY_SUPPLEMENTAL`'s merged presences, `PRESENCE_UPDATE`) say who's
//!   online: someone going offline was last seen then. Typing, reactions and voice say they were
//!   active; `MESSAGE_CREATE` when they last wrote.
//! - Offline people in the DM list get "Last seen 3h ago" (or "Active 1h ago") under their name
//!   (`Plugin::under_name`), drawn by Phoenix where a group DM shows "2 Members", as Last Seen on
//!   desktop shows it there.
//!
//! Saved with `Evi::save` every few minutes while something changed (as Last Seen on desktop
//! saves: one row per person, the same columns as its export).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use evi_plugin::*;
use serde_json::Value;

/// People remembered at most (about 70 bytes each saved), and how far past it before pruning
const CAP: usize = 25_000;
const PRUNE_SLACK: usize = 500;
/// Someone still online is seen again at most this often (their stamp only matters once they go
/// offline), so activity and song changes don't keep the data changed
const RESTAMP_MS: u64 = 5 * 60_000;
/// How often the statuses shown are checked for new text, and the data saved when it changed
const TICK_MS: u64 = 60_000;
const SAVE_MS: u64 = 5 * 60_000;
const KEY: &str = "tracker";

#[derive(Clone, Debug, Default, PartialEq)]
struct Entry {
    /// Last seen online (ms): when they went offline, or the last time seen while online
    seen: u64,
    /// `seen` is only a lower bound: they were online when Discord closed
    approx: bool,
    online: bool,
    /// Last typing, reaction or voice change
    active: u64,
    /// Last message, and where
    message: u64,
    channel: String,
    message_id: String,
    /// For pruning: higher is more recently touched
    touched: u64,
}

#[derive(Default)]
struct State {
    people: HashMap<String, Entry>,
    clock: u64,
    me: Option<String>,
    /// Friends and DM recipients: shown under names, and never pruned while others can be
    keep: HashSet<String>,
    bots: HashSet<String>,
    /// Where each person is online now: "" for Discord's own word (friends, DMs), else a server's id.
    /// Discord says "offline" in a server when someone leaves that server's view, not Discord, so a
    /// server's offline only counts once no other server says online; Discord's own offline counts
    /// at once
    online_in: HashMap<String, HashSet<String>>,
    dirty: bool,
    loaded: bool,
    last_tick: u64,
    last_save: u64,
}

struct Options {
    in_dms: AtomicBool,
    ignore_bots: AtomicBool,
}

pub struct LastSeen {
    evi: Evi,
    state: Mutex<State>,
    o: Options,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn s(v: &Value, ptr: &str) -> Option<String> {
    v.pointer(ptr).and_then(Value::as_str).filter(|x| !x.is_empty()).map(String::from)
}

fn is_online(status: &str) -> bool {
    matches!(status, "online" | "idle" | "dnd")
}

// ---- the bookkeeping ----------------------------------------------------------------------------

impl State {
    fn touch(&mut self, id: &str) -> &mut Entry {
        self.clock += 1;
        let clock = self.clock;
        let e = self.people.entry(id.to_string()).or_default();
        e.touched = clock;
        e
    }

    /// A presence, from `scope` ("" or a server's id): online marks them seen now (at most every
    /// RESTAMP_MS while they stay online); anything else, once no scope says they're online, means
    /// they were last seen now. Whether it changed.
    fn presence(&mut self, id: &str, status: &str, at: u64, scope: &str) -> bool {
        if is_online(status) {
            self.online_in.entry(id.to_string()).or_default().insert(scope.to_string());
            if let Some(old) = self.people.get(id) {
                if old.online && at.saturating_sub(old.seen) < RESTAMP_MS && at >= old.seen {
                    self.touch(id);
                    return false;
                }
            }
            let e = self.touch(id);
            e.online = true;
            e.seen = at;
            e.approx = false;
            self.prune();
            return true;
        }
        // Discord's own word ("") is the person's; a server's is only about that server
        match self.online_in.get_mut(id) {
            Some(set) if !scope.is_empty() => {
                set.remove(scope);
                if !set.is_empty() {
                    return false;
                }
                self.online_in.remove(id);
            }
            _ => {
                self.online_in.remove(id);
            }
        }
        if !self.people.get(id).is_some_and(|e| e.online) {
            return false;
        }
        let e = self.touch(id);
        e.online = false;
        e.seen = at;
        e.approx = false;
        true
    }

    fn activity(&mut self, id: &str, at: u64) -> bool {
        let e = self.touch(id);
        if e.active >= at {
            return false;
        }
        e.active = at;
        self.prune();
        true
    }

    fn message(&mut self, id: &str, at: u64, channel: &str, message_id: &str) -> bool {
        let e = self.touch(id);
        e.message = at;
        e.channel = channel.to_string();
        e.message_id = message_id.to_string();
        self.prune();
        true
    }

    /// Down to CAP once past CAP + PRUNE_SLACK: the least recently touched first, friends and DM
    /// recipients only when no one else is left
    fn prune(&mut self) {
        if self.people.len() <= CAP + PRUNE_SLACK {
            return;
        }
        let mut order: Vec<(bool, u64, String)> = self.people.iter().map(|(id, e)| (self.keep.contains(id), e.touched, id.clone())).collect();
        order.sort();
        let excess = self.people.len() - CAP;
        for (_, _, id) in order.into_iter().take(excess) {
            self.people.remove(&id);
        }
    }

    fn ignored(&self, id: &str, bot: bool, ignore_bots: bool) -> bool {
        id.is_empty() || self.me.as_deref() == Some(id) || ignore_bots && (bot || self.bots.contains(id))
    }
}

// ---- saving -------------------------------------------------------------------------------------

/// The saved form, as desktop's export: {"v":2,"savedAt":ms,"rows":[[id, seen, message, online,
/// active, channelId, messageId, approx], ...]}
fn serialize(people: &HashMap<String, Entry>, at: u64) -> String {
    let rows: Vec<Value> = people
        .iter()
        .map(|(id, e)| serde_json::json!([id, e.seen, e.message, e.online as u8, e.active, e.channel, e.message_id, e.approx as u8]))
        .collect();
    serde_json::json!({ "v": 2, "savedAt": at, "rows": rows }).to_string()
}

/// Saved people back. Anyone online when it was saved was last seen then, as far as is known (they
/// may have stayed online after Discord closed): approximate
fn deserialize(text: &str) -> HashMap<String, Entry> {
    let mut out = HashMap::new();
    let Ok(v) = serde_json::from_str::<Value>(text) else { return out };
    let saved_at = v.get("savedAt").and_then(Value::as_u64).unwrap_or(0);
    let Some(rows) = v.get("rows").and_then(Value::as_array) else { return out };
    let num = |r: &[Value], i: usize| r.get(i).and_then(Value::as_f64).filter(|x| *x > 0.0).map_or(0, |x| x as u64);
    let text = |r: &[Value], i: usize| r.get(i).and_then(Value::as_str).unwrap_or("").to_string();
    for (n, row) in rows.iter().enumerate() {
        let Some(r) = row.as_array() else { continue };
        let Some(id) = r.first().and_then(Value::as_str).filter(|i| !i.is_empty()) else { continue };
        let mut e = Entry { touched: n as u64, ..Entry::default() };
        let seen = num(r, 1);
        if num(r, 3) == 1 && saved_at > seen {
            e.seen = saved_at;
            e.approx = true;
        } else {
            e.seen = seen;
            e.approx = num(r, 7) == 1;
        }
        e.active = num(r, 4);
        e.message = num(r, 2);
        if e.message > 0 {
            e.channel = text(r, 5);
            e.message_id = text(r, 6);
        }
        if e.seen > 0 || e.active > 0 || e.message > 0 {
            out.insert(id.to_string(), e);
        }
    }
    out
}

// ---- words --------------------------------------------------------------------------------------

/// "5m", "3h", "2d", or None under a minute
fn span(then: u64, at: u64) -> Option<String> {
    let diff = at.saturating_sub(then);
    const UNITS: [(u64, &str); 6] = [(365 * 86_400_000, "y"), (30 * 86_400_000, "mo"), (7 * 86_400_000, "w"), (86_400_000, "d"), (3_600_000, "h"), (60_000, "m")];
    UNITS.iter().find(|(ms, _)| diff >= *ms).map(|(ms, u)| format!("{}{u}", diff / ms))
}

/// "just now", "5m ago", "3h ago"
fn relative(then: u64, at: u64) -> String {
    span(then, at).map_or_else(|| "just now".to_string(), |s| format!("{s} ago"))
}

/// "Last seen 3h ago", or "Last seen in the last 3h" when it's only a lower bound
fn seen_text(e: &Entry, at: u64) -> Option<String> {
    if e.seen == 0 {
        return None;
    }
    if !e.approx {
        return Some(format!("Last seen {}", relative(e.seen, at)));
    }
    Some(span(e.seen, at).map_or_else(|| "Last seen just now".to_string(), |s| format!("Last seen in the last {s}")))
}

/// The one line for an offline person: whichever of last seen and last active is newer
fn line_text(e: &Entry, at: u64) -> Option<String> {
    if e.active > e.seen {
        return Some(format!("Active {}", relative(e.active, at)));
    }
    seen_text(e, at)
}

// ---- the plugin ---------------------------------------------------------------------------------

impl LastSeen {
    fn load(&self, g: &mut State) {
        if g.loaded {
            return;
        }
        g.loaded = true;
        if let Some(text) = self.evi.load(KEY) {
            let saved = deserialize(&text);
            // What was seen before it loaded wins
            for (id, e) in saved {
                g.people.entry(id).or_insert(e);
            }
            g.clock = g.people.values().map(|e| e.touched).max().unwrap_or(0);
            self.evi.log(&format!("{} people remembered", g.people.len()));
        }
    }

    /// Every minute at most: the data is saved every few minutes while it changed
    fn tick(&self) {
        let at = now();
        let Ok(mut g) = self.state.try_lock() else { return };
        if at.saturating_sub(g.last_tick) < TICK_MS {
            return;
        }
        g.last_tick = at;
        if g.dirty && at.saturating_sub(g.last_save) >= SAVE_MS {
            g.dirty = false;
            g.last_save = at;
            let text = serialize(&g.people, at);
            if !self.evi.save(KEY, &text) {
                self.evi.log("couldn't save");
            }
        }
    }

    fn ready(&self, d: &Value) {
        let mut g = self.state.lock().unwrap();
        self.load(&mut g);
        if let Some(me) = s(d, "/user/id") {
            g.me = Some(me);
        }
        for u in d.get("users").and_then(Value::as_array).into_iter().flatten() {
            if u.get("bot").and_then(Value::as_bool) == Some(true) {
                if let Some(id) = s(u, "/id") {
                    g.bots.insert(id);
                }
            }
        }
        for r in d.get("relationships").and_then(Value::as_array).into_iter().flatten() {
            if r.get("type").and_then(Value::as_u64) == Some(1) {
                if let Some(id) = s(r, "/id").or_else(|| s(r, "/user/id")) {
                    g.keep.insert(id);
                }
            }
        }
        for c in d.get("private_channels").and_then(Value::as_array).into_iter().flatten() {
            if c.get("type").and_then(Value::as_u64) != Some(1) {
                continue;
            }
            let ids: Vec<String> = match c.get("recipient_ids").and_then(Value::as_array) {
                Some(l) => l.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
                None => c.get("recipients").and_then(Value::as_array).into_iter().flatten().filter_map(|u| s(u, "/id")).collect(),
            };
            g.keep.extend(ids);
        }
        let at = now();
        for p in d.get("presences").and_then(Value::as_array).into_iter().flatten() {
            if let (Some(id), Some(st)) = (s(p, "/user/id").or_else(|| s(p, "/user_id")), s(p, "/status")) {
                g.dirty |= g.presence(&id, &st, at, "");
            }
        }
    }

    fn supplemental(&self, d: &Value) {
        let at = now();
        let mut g = self.state.lock().unwrap();
        self.load(&mut g);
        let mp = d.get("merged_presences");
        // Each server's presences are in the same order as `guilds` (their ids)
        let ids: Vec<String> = d.get("guilds").and_then(Value::as_array).into_iter().flatten().map(|g| s(g, "/id").unwrap_or_default()).collect();
        let friends = mp.and_then(|m| m.get("friends")).and_then(Value::as_array).into_iter().flatten().map(|p| (String::new(), p));
        let guilds = mp
            .and_then(|m| m.get("guilds"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, l)| Some((ids.get(i).cloned().unwrap_or_else(|| format!("#{i}")), l.as_array()?)))
            .flat_map(|(scope, l)| l.iter().map(move |p| (scope.clone(), p)));
        let mut online: HashSet<String> = HashSet::new();
        for (scope, p) in friends.chain(guilds) {
            if let (Some(id), Some(st)) = (s(p, "/user_id").or_else(|| s(p, "/user/id")), s(p, "/status")) {
                if is_online(&st) {
                    online.insert(id.clone());
                }
                g.dirty |= g.presence(&id, &st, at, &scope);
            }
        }
        // Anyone this saved as online who isn't now went offline while Discord was closed. Each
        // account signed in sends its own list (only its friends and servers): someone another
        // account sees online (`online_in`) is still online
        let gone: Vec<String> = g.people.iter().filter(|(id, e)| e.online && !online.contains(*id) && !g.online_in.contains_key(*id)).map(|(id, _)| id.clone()).collect();
        for id in gone {
            if let Some(e) = g.people.get_mut(&id) {
                e.online = false;
                e.approx = true;
                g.dirty = true;
            }
        }
    }

    /// A presence from Discord
    fn presence(&self, d: &Value) {
        let (Some(id), Some(st)) = (s(d, "/user/id"), s(d, "/status")) else { return };
        let at = now();
        let bot = d.pointer("/user/bot").and_then(Value::as_bool) == Some(true);
        let mut g = self.state.lock().unwrap();
        self.load(&mut g);
        if g.ignored(&id, bot, self.o.ignore_bots.load(Ordering::Relaxed)) {
            return;
        }
        let scope = s(d, "/guild_id").unwrap_or_default();
        let changed = g.presence(&id, &st, at, &scope);
        g.dirty |= changed;
        if changed && !is_online(&st) {
            self.evi.log(if scope.is_empty() { "someone went offline (Discord's word)" } else { "someone went offline (their last server said so)" });
        }
    }

    fn observe(&self, event: &str, d: &Value) {
        let at = now();
        let ignore_bots = self.o.ignore_bots.load(Ordering::Relaxed);
        let mut g = self.state.lock().unwrap();
        self.load(&mut g);
        match event {
            "MESSAGE_CREATE" => {
                if d.get("webhook_id").is_some_and(|w| !w.is_null()) {
                    return;
                }
                let Some(id) = s(d, "/author/id") else { return };
                let bot = d.pointer("/author/bot").and_then(Value::as_bool) == Some(true);
                if bot {
                    g.bots.insert(id.clone());
                }
                if g.ignored(&id, bot, ignore_bots) {
                    return;
                }
                let (channel, mid) = (s(d, "/channel_id").unwrap_or_default(), s(d, "/id").unwrap_or_default());
                g.dirty |= g.message(&id, at, &channel, &mid);
            }
            "TYPING_START" | "MESSAGE_REACTION_ADD" | "VOICE_STATE_UPDATE" => {
                let Some(id) = s(d, "/user_id") else { return };
                let bot = d.pointer("/member/user/bot").and_then(Value::as_bool) == Some(true);
                if g.ignored(&id, bot, ignore_bots) {
                    return;
                }
                g.dirty |= g.activity(&id, at);
            }
            "RELATIONSHIP_ADD" => {
                if d.get("type").and_then(Value::as_u64) == Some(1) {
                    if let Some(id) = s(d, "/id").or_else(|| s(d, "/user/id")) {
                        g.keep.insert(id);
                    }
                }
            }
            "CHANNEL_CREATE" => {
                if d.get("type").and_then(Value::as_u64) == Some(1) {
                    let ids: Vec<String> = match d.get("recipient_ids").and_then(Value::as_array) {
                        Some(l) => l.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
                        None => d.get("recipients").and_then(Value::as_array).into_iter().flatten().filter_map(|u| s(u, "/id")).collect(),
                    };
                    g.keep.extend(ids);
                }
            }
            _ => {}
        }
    }
}

impl Plugin for LastSeen {
    const EVENTS: &'static str = "READY,READY_SUPPLEMENTAL,PRESENCE_UPDATE,MESSAGE_CREATE,TYPING_START,MESSAGE_REACTION_ADD,VOICE_STATE_UPDATE,RELATIONSHIP_ADD,CHANNEL_CREATE";

    fn new(evi: Evi) -> Self {
        LastSeen {
            evi,
            state: Mutex::new(State::default()),
            o: Options { in_dms: AtomicBool::new(true), ignore_bots: AtomicBool::new(true) },
        }
    }

    fn gateway(&self, event: &str, payload: &mut [u8]) {
        let Ok(v) = serde_json::from_slice::<Value>(payload) else { return };
        let Some(d) = v.get("d") else { return };
        match event {
            "READY" => self.ready(d),
            "READY_SUPPLEMENTAL" => self.supplemental(d),
            "PRESENCE_UPDATE" => self.presence(d),
            _ => self.observe(event, d),
        }
        self.tick();
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
        let opt = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        self.o.in_dms.store(opt("showInDms", true), Ordering::Relaxed);
        self.o.ignore_bots.store(opt("ignoreBots", true), Ordering::Relaxed);
    }

    fn options(&self) -> Vec<Opt> {
        vec![
            Opt::switch("showInDms", "In direct messages", "Under the name of offline people in the DM list.", true),
            Opt::switch("ignoreBots", "Ignore bots", "Don't track bots and apps.", true),
        ]
    }

    fn panel(&self) -> Vec<Row> {
        let n = self.state.lock().unwrap().people.len();
        vec![Row {
            id: "forget".into(),
            title: "Remembered".into(),
            text: match n {
                0 => "No one yet: Last Seen counts what this Discord sees from now on.".into(),
                1 => "1 person".into(),
                n => format!("{n} people"),
            },
            button: Some("Forget everyone".into()),
            danger: true,
            enabled: n > 0,
        }]
    }

    fn pressed(&self, id: &str) {
        if id != "forget" {
            return;
        }
        let mut g = self.state.lock().unwrap();
        g.people.clear();
        g.dirty = false;
        g.last_save = now();
        if !self.evi.save(KEY, &serialize(&g.people, now())) {
            self.evi.log("couldn't save");
        }
    }

    fn under_name(&self, user: &str) -> Option<String> {
        self.tick();
        if !self.o.in_dms.load(Ordering::Relaxed) {
            return None;
        }
        let g = self.state.try_lock().ok()?;
        if g.ignored(user, false, self.o.ignore_bots.load(Ordering::Relaxed)) {
            return None;
        }
        g.people.get(user).filter(|e| !e.online).and_then(|e| line_text(e, now()))
    }
}

export!(LastSeen);

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3_600_000;

    #[test]
    fn offline_in_one_server_isnt_offline() {
        let mut g = State::default();
        assert!(g.presence("1", "online", 100, ""));
        g.presence("1", "online", 100, "900");
        assert!(!g.presence("1", "offline", 200, "900"), "left one server's view: still online");
        assert!(g.people["1"].online);
        assert!(g.presence("1", "offline", 300, ""), "offline everywhere");
        assert!(!g.people["1"].online);
    }

    #[test]
    fn presence_online_then_offline() {
        let mut g = State::default();
        assert!(!g.presence("1", "offline", 10, ""), "never seen online: nothing");
        assert!(g.presence("1", "online", 100, ""));
        assert!(!g.presence("1", "idle", 200, ""), "still online within 5 minutes");
        assert!(g.presence("1", "offline", 300, ""));
        let e = &g.people["1"];
        assert_eq!((e.seen, e.online, e.approx), (300, false, false));
        assert!(!g.presence("1", "offline", 400, ""));
    }

    #[test]
    fn words() {
        let at = 100 * 24 * H;
        let mut e = Entry { seen: at - 3 * H, ..Entry::default() };
        assert_eq!(line_text(&e, at).as_deref(), Some("Last seen 3h ago"));
        e.active = at - H;
        assert_eq!(line_text(&e, at).as_deref(), Some("Active 1h ago"));
        e.approx = true;
        assert_eq!(seen_text(&e, at).as_deref(), Some("Last seen in the last 3h"));
        assert_eq!(relative(at - 30_000, at), "just now");
    }

    #[test]
    fn saved_and_back() {
        let mut g = State::default();
        g.presence("1", "online", 1000, "");
        g.presence("2", "online", 1000, "");
        g.presence("2", "offline", 2000, "");
        g.message("3", 1500, "9", "8");
        let text = serialize(&g.people, 5000);
        let back = deserialize(&text);
        // Online when saved: last seen when it was saved, approximately
        assert_eq!((back["1"].seen, back["1"].approx, back["1"].online), (5000, true, false));
        assert_eq!((back["2"].seen, back["2"].approx), (2000, false));
        assert_eq!((back["3"].message, back["3"].channel.as_str(), back["3"].message_id.as_str()), (1500, "9", "8"));
        // Desktop's export reads the same
        let desktop = r#"{"v":2,"savedAt":10,"rows":[["7",5,0,0,0,"","",1]]}"#;
        assert!(deserialize(desktop)["7"].approx);
    }

    #[test]
    fn prunes_others_before_friends() {
        let mut g = State::default();
        g.keep.insert("0".into());
        for i in 0..(CAP + PRUNE_SLACK + 1) {
            g.message(&i.to_string(), 1, "", "");
        }
        assert_eq!(g.people.len(), CAP);
        assert!(g.people.contains_key("0"), "a friend stays");
        assert!(!g.people.contains_key("1"));
    }

    #[test]
    fn under_offline_names_only() {
        let p = LastSeen::new(Evi::for_tests());
        let ready = r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"100"},"relationships":[{"id":"1","type":1}],"private_channels":[{"type":1,"recipient_ids":["3"]}]}}"#;
        p.gateway("READY", &mut ready.as_bytes().to_vec());
        let sup = r#"{"t":"READY_SUPPLEMENTAL","s":2,"op":0,"d":{"merged_presences":{"friends":[{"user_id":"1","status":"online"}],"guilds":[[{"user_id":"3","status":"dnd"}]]}}}"#;
        p.gateway("READY_SUPPLEMENTAL", &mut sup.as_bytes().to_vec());
        assert_eq!(p.under_name("3"), None, "online: nothing under the name");
        let off = r#"{"t":"PRESENCE_UPDATE","s":3,"op":0,"d":{"user":{"id":"3"},"status":"offline","activities":[]}}"#;
        p.gateway("PRESENCE_UPDATE", &mut off.as_bytes().to_vec());
        assert_eq!(p.under_name("3").as_deref(), Some("Last seen just now"));
        assert_eq!(p.under_name("100"), None, "you");
        assert_eq!(p.under_name("7"), None, "never seen");
        let msg = r#"{"t":"MESSAGE_CREATE","s":4,"op":0,"d":{"id":"8","channel_id":"9","author":{"id":"5"},"content":"hi"}}"#;
        p.gateway("MESSAGE_CREATE", &mut msg.as_bytes().to_vec());
        assert_eq!(p.under_name("5"), None, "only a message: nothing to say about being online");
        p.settings(r#"{"showInDms":false}"#);
        assert_eq!(p.under_name("3"), None);
    }

    #[test]
    fn another_accounts_list_doesnt_mark_yours_offline() {
        let p = LastSeen::new(Evi::for_tests());
        let one = r#"{"t":"READY_SUPPLEMENTAL","s":2,"op":0,"d":{"merged_presences":{"friends":[{"user_id":"1","status":"online"}],"guilds":[]}}}"#;
        p.gateway("READY_SUPPLEMENTAL", &mut one.as_bytes().to_vec());
        let two = r#"{"t":"READY_SUPPLEMENTAL","s":2,"op":0,"d":{"merged_presences":{"friends":[{"user_id":"2","status":"dnd"}],"guilds":[]}}}"#;
        p.gateway("READY_SUPPLEMENTAL", &mut two.as_bytes().to_vec());
        assert_eq!(p.under_name("1"), None, "online for the first account");
        assert_eq!(p.under_name("2"), None, "online for the second");
    }
}
