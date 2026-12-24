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
//! saves: one row per person, the same columns as its export), from a timer of Evi's: writing a few
//! MB takes longer than a frame, and neither a DM row being drawn nor a Discord event waits for it.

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
/// How long after the last save the next one is, when something changed
const SAVE_MS: u64 = 5 * 60_000;
/// The timer that saves
const SAVE: &str = "save";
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
    /// Friends: Discord sends each account's friends' presences when it starts, so a friend missing
    /// from them is offline. Anyone else's presence only comes when it changes
    friends: HashSet<String>,
    bots: HashSet<String>,
    /// Where each person is online now: "" for Discord's own word (friends, DMs), else a server's id.
    /// Discord says "offline" in a server when someone leaves that server's view, not Discord, so a
    /// server's offline only counts once no other server says online; Discord's own offline counts
    /// at once
    online_in: HashMap<String, HashSet<String>>,
    dirty: bool,
    loaded: bool,
    /// The timer that saves is set
    waiting: bool,
    last_save: u64,
}

struct Options {
    in_dms: AtomicBool,
    ignore_bots: AtomicBool,
}

pub struct LastSeen {
    evi: Evi,
    state: Mutex<State>,
    /// Held from copying the data until it's written, so an older copy never lands on a newer one
    /// (or on "Forget everyone"). Always taken before `state`
    saving: Mutex<()>,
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
    // Written straight into the text: this runs while the data is locked
    let mut out = Vec::with_capacity(64 + people.len() * 96);
    out.extend_from_slice(format!(r#"{{"v":2,"savedAt":{at},"rows":["#).as_bytes());
    for (i, (id, e)) in people.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        let row = (id, e.seen, e.message, e.online as u8, e.active, &e.channel, &e.message_id, e.approx as u8);
        let _ = serde_json::to_writer(&mut out, &row);
    }
    out.extend_from_slice(b"]}");
    String::from_utf8(out).unwrap_or_default()
}

/// Saved people back. Anyone online when it was saved is taken as still online: Discord only sends
/// a presence when it changes, and at start only friends' (and a few servers'), so most people who
/// are still online are never said to be. A friend missing from the presences Discord sends at start
/// went offline while it was closed; anyone else is marked offline once Discord says so. Either way
/// they were last seen when it was saved, as far as is known: approximate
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
            e.online = true;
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

/// The one line for an offline person: whichever of last seen and last active is newer. Writing a
/// message is being active too, so someone chatting whose presence Discord doesn't send (or who
/// appears offline) doesn't keep an old "Last seen". Someone known only from a message gets no line:
/// nothing says whether they're online
fn line_text(e: &Entry, at: u64) -> Option<String> {
    let active = if e.seen > 0 || e.active > 0 { e.active.max(e.message) } else { 0 };
    if active > e.seen {
        return Some(format!("Active {}", relative(active, at)));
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

    /// After an event: something changed, so the timer that saves is set (the first save comes at
    /// once, the next ones a few minutes after the last)
    fn save_later(&self) {
        let mut g = self.state.lock().unwrap();
        if !g.dirty || g.waiting {
            return;
        }
        let wait = (g.last_save + SAVE_MS).saturating_sub(now()).min(SAVE_MS);
        g.waiting = self.evi.timer(SAVE, wait);
        // An Evi without timers: from here, as before
        let now = !g.waiting && wait == 0;
        drop(g);
        if now {
            self.save();
        }
    }

    /// Saves what changed: copied while the data is locked, written after
    fn save(&self) {
        let _one = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        let at = now();
        let text = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            g.waiting = false;
            if !g.dirty {
                return;
            }
            g.dirty = false;
            g.last_save = at;
            serialize(&g.people, at)
        };
        if !self.evi.save(KEY, &text) {
            self.evi.log("couldn't save");
            // Still to be saved: the next event sets the timer again
            self.state.lock().unwrap_or_else(|e| e.into_inner()).dirty = true;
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
                    g.friends.insert(id.clone());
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
        let (mut from_friends, mut from_servers) = (0usize, 0usize);
        for (scope, p) in friends.chain(guilds) {
            if scope.is_empty() {
                from_friends += 1;
            } else {
                from_servers += 1;
            }
            if let (Some(id), Some(st)) = (s(p, "/user_id").or_else(|| s(p, "/user/id")), s(p, "/status")) {
                if is_online(&st) {
                    online.insert(id.clone());
                }
                g.dirty |= g.presence(&id, &st, at, &scope);
            }
        }
        // A friend this saved as online who isn't now went offline while Discord was closed (only
        // friends: the servers' lists are partial). Each account signed in sends its own list (only
        // its friends and servers): someone another account sees online (`online_in`) is still online
        let gone: Vec<String> = g
            .people
            .iter()
            .filter(|(id, e)| e.online && g.friends.contains(*id) && !online.contains(*id) && !g.online_in.contains_key(*id))
            .map(|(id, _)| id.clone())
            .collect();
        let swept = gone.len();
        for id in gone {
            if let Some(e) = g.people.get_mut(&id) {
                e.online = false;
                e.approx = true;
                g.dirty = true;
            }
        }
        let known = g.people.values().filter(|e| e.online).count();
        self.evi.log(&format!(
            "READY_SUPPLEMENTAL: {from_friends} friends' and {from_servers} server presences, {} online; {swept} went offline while Discord was closed; {known} of {} remembered are online now",
            online.len(),
            g.people.len()
        ));
    }

    /// A server's member list as Phoenix shows it (`ops`: SYNC with `items`, INSERT and UPDATE with an
    /// `item`): each member's presence, about that server. About as many presences come this way as
    /// in PRESENCE_UPDATE, and they're the only word on people still online since Discord started
    /// whose status hasn't changed since
    fn member_list(&self, d: &Value) {
        let Some(scope) = s(d, "/guild_id") else { return };
        let at = now();
        let ignore_bots = self.o.ignore_bots.load(Ordering::Relaxed);
        let mut g = self.state.lock().unwrap();
        self.load(&mut g);
        let mut seen = |g: &mut State, item: &Value| {
            let Some(m) = item.get("member") else { return };
            let Some(id) = s(m, "/user/id").or_else(|| s(m, "/presence/user/id")) else { return };
            let Some(st) = s(m, "/presence/status") else { return };
            let bot = m.pointer("/user/bot").and_then(Value::as_bool) == Some(true);
            if bot {
                g.bots.insert(id.clone());
            }
            if g.ignored(&id, bot, ignore_bots) {
                return;
            }
            g.dirty |= g.presence(&id, &st, at, &scope);
        };
        for op in d.get("ops").and_then(Value::as_array).into_iter().flatten() {
            match op.get("op").and_then(Value::as_str) {
                Some("SYNC") => {
                    for item in op.get("items").and_then(Value::as_array).into_iter().flatten() {
                        seen(&mut g, item);
                    }
                }
                Some("INSERT" | "UPDATE") => {
                    if let Some(item) = op.get("item") {
                        seen(&mut g, item);
                    }
                }
                _ => {}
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
                        g.friends.insert(id.clone());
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
    const EVENTS: &'static str = "READY,READY_SUPPLEMENTAL,PRESENCE_UPDATE,GUILD_MEMBER_LIST_UPDATE,MESSAGE_CREATE,TYPING_START,MESSAGE_REACTION_ADD,VOICE_STATE_UPDATE,RELATIONSHIP_ADD,CHANNEL_CREATE";

    fn new(evi: Evi) -> Self {
        LastSeen {
            evi,
            state: Mutex::new(State::default()),
            saving: Mutex::new(()),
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
            "GUILD_MEMBER_LIST_UPDATE" => self.member_list(d),
            _ => self.observe(event, d),
        }
        self.save_later();
    }

    fn timer(&self, id: &str) {
        if id == SAVE {
            self.save();
        }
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
        let _one = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut g = self.state.lock().unwrap();
            g.people.clear();
            g.dirty = false;
            g.last_save = now();
        }
        if !self.evi.save(KEY, &serialize(&HashMap::new(), now())) {
            self.evi.log("couldn't save");
            self.state.lock().unwrap().dirty = true;
        }
    }

    /// Runs while Phoenix draws the row: only reads
    fn under_name(&self, user: &str) -> Option<String> {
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

/// Switched off, updated or removed: what changed since the last save is saved
impl Drop for LastSeen {
    fn drop(&mut self) {
        self.save();
    }
}

export!(LastSeen);

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3_600_000;

    /// A plugin with nothing saved, one test at a time (`Evi::for_tests` keeps one storage for all)
    fn plugin() -> (std::sync::MutexGuard<'static, ()>, LastSeen) {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let evi = Evi::for_tests();
        evi.forget(KEY);
        let _ = Evi::timers_for_tests();
        (alone, LastSeen::new(evi))
    }

    fn saved(p: &LastSeen) -> Option<HashMap<String, Entry>> {
        p.evi.load(KEY).map(|t| deserialize(&t))
    }

    fn typing(p: &LastSeen, user: &str) {
        let ev = format!(r#"{{"t":"TYPING_START","s":1,"op":0,"d":{{"user_id":"{user}","channel_id":"9"}}}}"#);
        p.gateway("TYPING_START", &mut ev.into_bytes());
    }

    #[test]
    fn only_the_timer_saves() {
        let (_alone, p) = plugin();
        typing(&p, "1");
        // The first change is saved at once, but not from the event itself
        assert_eq!(Evi::timers_for_tests(), [(SAVE.to_string(), 0)]);
        assert_eq!(saved(&p), None);
        p.timer(SAVE);
        assert!(saved(&p).unwrap().contains_key("1"));
        // The next one waits, and is set once however much changes
        typing(&p, "2");
        typing(&p, "3");
        let set = Evi::timers_for_tests();
        assert!(set.len() == 1 && set[0].1 > SAVE_MS - 60_000 && set[0].1 <= SAVE_MS, "{set:?}");
        // A row being drawn never saves, however long ago the last save was
        p.state.lock().unwrap().last_save = 0;
        assert!(p.under_name("2").is_some());
        assert_eq!(saved(&p).unwrap().len(), 1);
        p.timer(SAVE);
        assert_eq!(saved(&p).unwrap().len(), 3);
        // Nothing changed since: nothing to save, no timer
        p.evi.forget(KEY);
        p.timer(SAVE);
        assert_eq!((saved(&p), Evi::timers_for_tests().len()), (None, 0));
    }

    #[test]
    fn stopping_saves_what_changed() {
        let (_alone, p) = plugin();
        typing(&p, "1");
        p.timer(SAVE);
        typing(&p, "2");
        let evi = p.evi;
        drop(p);
        assert!(deserialize(&evi.load(KEY).unwrap()).contains_key("2"));
    }

    #[test]
    fn forgotten_people_stay_forgotten() {
        let (_alone, p) = plugin();
        typing(&p, "1");
        p.pressed("forget");
        // The timer set before comes due after
        p.timer(SAVE);
        assert_eq!(saved(&p), Some(HashMap::new()));
        typing(&p, "2");
        p.timer(SAVE);
        assert_eq!(saved(&p).unwrap().keys().collect::<Vec<_>>(), ["2"]);
    }

    #[test]
    fn saved_as_before() {
        let e = Entry { seen: 1, message: 2, online: true, active: 3, channel: "a\"b".into(), message_id: "4".into(), approx: false, touched: 9 };
        let people = HashMap::from([("7".to_string(), e)]);
        let v: Value = serde_json::from_str(&serialize(&people, 5)).unwrap();
        assert_eq!(v, serde_json::json!({ "v": 2, "savedAt": 5, "rows": [["7", 1, 2, 1, 3, "a\"b", "4", 0]] }));
        assert_eq!(serialize(&HashMap::new(), 5), r#"{"v":2,"savedAt":5,"rows":[]}"#);
    }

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
        // A message after that is the newest sign of them
        e.message = at - 10 * 60_000;
        assert_eq!(line_text(&e, at).as_deref(), Some("Active 10m ago"));
        e.message = 0;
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
        // Online when saved: still online until Discord says otherwise, last seen when it was saved
        assert_eq!((back["1"].seen, back["1"].approx, back["1"].online), (5000, true, true));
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
        let (_alone, p) = plugin();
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
    fn online_when_saved_stays_online_until_discord_says() {
        let (_alone, p) = plugin();
        {
            let mut g = p.state.lock().unwrap();
            g.loaded = true;
            g.people = deserialize(r#"{"v":2,"savedAt":5000,"rows":[["1",4000,0,1,0,"","",0],["2",4000,0,1,0,"","",0]]}"#);
        }
        // 1 is a friend, 2 isn't; Discord's start-up presences have neither
        let ready = r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"100"},"relationships":[{"id":"1","type":1}]}}"#;
        p.gateway("READY", &mut ready.as_bytes().to_vec());
        let sup = r#"{"t":"READY_SUPPLEMENTAL","s":2,"op":0,"d":{"merged_presences":{"friends":[],"guilds":[]}}}"#;
        p.gateway("READY_SUPPLEMENTAL", &mut sup.as_bytes().to_vec());
        assert!(p.under_name("1").is_some_and(|t| t.starts_with("Last seen in the last")), "a friend missing from the list went offline");
        assert_eq!(p.under_name("2"), None, "anyone else: still online as far as is known");
        let off = r#"{"t":"PRESENCE_UPDATE","s":3,"op":0,"d":{"user":{"id":"2"},"status":"offline","activities":[]}}"#;
        p.gateway("PRESENCE_UPDATE", &mut off.as_bytes().to_vec());
        assert_eq!(p.under_name("2").as_deref(), Some("Last seen just now"));
    }

    #[test]
    fn member_lists_say_who_is_online() {
        let (_alone, p) = plugin();
        {
            let mut g = p.state.lock().unwrap();
            g.loaded = true;
            g.people = deserialize(r#"{"v":2,"savedAt":5000,"rows":[["1",4000,0,0,0,"","",0],["2",4000,0,0,0,"","",0]]}"#);
        }
        assert!(p.under_name("1").is_some(), "offline when saved");
        let list = r#"{"t":"GUILD_MEMBER_LIST_UPDATE","s":5,"op":0,"d":{"guild_id":"50","id":"everyone","ops":[
            {"op":"SYNC","range":[0,99],"items":[{"group":{"id":"online","count":1}},{"member":{"user":{"id":"1"},"presence":{"user":{"id":"1"},"status":"online"}}},{"member":{"user":{"id":"9","bot":true},"presence":{"status":"online"}}}]},
            {"op":"UPDATE","index":3,"item":{"member":{"user":{"id":"2"},"presence":{"status":"idle"}}}}]}}"#;
        p.gateway("GUILD_MEMBER_LIST_UPDATE", &mut list.as_bytes().to_vec());
        assert_eq!(p.under_name("1"), None, "online in the list");
        assert_eq!(p.under_name("2"), None, "idle is online");
        assert!(p.state.lock().unwrap().bots.contains("9"));
        let gone = r#"{"t":"GUILD_MEMBER_LIST_UPDATE","s":6,"op":0,"d":{"guild_id":"50","ops":[{"op":"UPDATE","index":1,"item":{"member":{"user":{"id":"1"},"presence":{"status":"offline"}}}}]}}"#;
        p.gateway("GUILD_MEMBER_LIST_UPDATE", &mut gone.as_bytes().to_vec());
        assert_eq!(p.under_name("1").as_deref(), Some("Last seen just now"));
    }

    #[test]
    fn another_accounts_list_doesnt_mark_yours_offline() {
        let (_alone, p) = plugin();
        let one = r#"{"t":"READY_SUPPLEMENTAL","s":2,"op":0,"d":{"merged_presences":{"friends":[{"user_id":"1","status":"online"}],"guilds":[]}}}"#;
        p.gateway("READY_SUPPLEMENTAL", &mut one.as_bytes().to_vec());
        let two = r#"{"t":"READY_SUPPLEMENTAL","s":2,"op":0,"d":{"merged_presences":{"friends":[{"user_id":"2","status":"dnd"}],"guilds":[]}}}"#;
        p.gateway("READY_SUPPLEMENTAL", &mut two.as_bytes().to_vec());
        assert_eq!(p.under_name("1"), None, "online for the first account");
        assert_eq!(p.under_name("2"), None, "online for the second");
    }
}
