//! Discord's REST API for plugins: what they hear of Phoenix's own requests (`API_REQUEST`), a
//! message before it leaves (`MESSAGE_SEND`), and requests of their own (`Evi::discord`).
//!
//! `ROUTES` is all of the API that plugins get. Whatever isn't in it (signing in, tokens, MFA, your
//! account, payments, purchases, quests, OAuth, webhooks...) is neither made for a plugin nor told
//! to one, whatever the plugin declares. On top of that a request of a plugin's own needs its `API`
//! list, your yes to that list, and for what can't be undone a run you started by pressing something
//! of its.
use super::{consent::{self, Consent}, deliver, listens, Ticket};
use crate::{
    host::{self, HostCtx},
    log,
    plugins::{called, Loaded, LOADED},
};
use evi_plugin::{Bytes, FetchDone, RawRequest, RawResponse, Str};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

const REQUEST: &str = "API_REQUEST";
const SEND: &str = "MESSAGE_SEND";

struct Route {
    methods: &'static str,
    /// `#` is an id, `*` a word or an emoji
    path: &'static str,
    /// What it does, as the question says it
    does: &'static str,
}

const fn route(methods: &'static str, path: &'static str, does: &'static str) -> Route {
    Route { methods, path, does }
}

const READ_MESSAGES: &str = "read and search messages in any chat you're in, DMs included";
const DELETE_MESSAGES: &str = "delete messages: yours, and others' where you may";
const REACT: &str = "add and remove your reactions";
const PIN: &str = "pin and unpin messages";
const MARK_READ: &str = "mark chats as read";
const SERVERS: &str = "see your servers, their channels, roles, members and expressions";
const MODERATE: &str = "manage members where you may: roles, nicknames, timeouts, kicks and bans";
const EXPRESSIONS: &str = "add, change and remove emojis, stickers and sounds where you may";
const PEOPLE: &str = "see people's profiles";
const FRIENDS: &str = "send, accept and remove friend requests, and unfriend, block or rename people";
const NOTES: &str = "read and change your notes about people";
const PUBLIC: &str = "look up public things such as invites, GIFs, stickers and apps";

const ROUTES: &[Route] = &[
    route("GET", "/channels/#", SERVERS),
    route("PATCH", "/channels/#", "change channels where you may"),
    route("DELETE", "/channels/#", "close DMs, leave group chats, and delete channels where you may"),
    route("GET", "/channels/#/messages", READ_MESSAGES),
    route("GET", "/channels/#/messages/#", READ_MESSAGES),
    route("GET", "/channels/#/messages/search", READ_MESSAGES),
    route("GET", "/guilds/#/messages/search", READ_MESSAGES),
    route("GET", "/channels/#/messages/pins", READ_MESSAGES),
    route("GET", "/channels/#/pins", READ_MESSAGES),
    route("GET", "/channels/#/messages/#/reactions/*", READ_MESSAGES),
    route("GET", "/users/@me/mentions", READ_MESSAGES),
    route("POST", "/attachments/refresh-urls", READ_MESSAGES),
    route("POST", "/channels/#/messages", "send messages as you"),
    route("POST", "/channels/#/typing", "show you as typing"),
    route("PATCH", "/channels/#/messages/#", "edit or empty your messages"),
    route("DELETE", "/channels/#/messages/#", DELETE_MESSAGES),
    route("PUT DELETE", "/channels/#/messages/#/reactions/*/@me", REACT),
    route("PUT DELETE", "/channels/#/messages/#/reactions/*/#/@me", REACT),
    route("PUT DELETE", "/channels/#/messages/pins/#", PIN),
    route("PUT DELETE", "/channels/#/pins/#", PIN),
    route("POST", "/channels/#/messages/#/ack", MARK_READ),
    route("POST", "/guilds/#/ack", MARK_READ),
    route("POST", "/read-states/ack-bulk", MARK_READ),
    route("POST", "/channels/#/threads", "start and join threads"),
    route("POST", "/channels/#/messages/#/threads", "start and join threads"),
    route("PUT DELETE", "/channels/#/thread-members/@me", "start and join threads"),
    route("GET", "/guilds/#", SERVERS),
    route("GET", "/guilds/#/preview", SERVERS),
    route("GET", "/guilds/#/profile", SERVERS),
    route("GET", "/guilds/#/channels", SERVERS),
    route("GET", "/guilds/#/roles", SERVERS),
    route("GET", "/guilds/#/members/#", SERVERS),
    route("GET", "/guilds/#/emojis", SERVERS),
    route("GET", "/guilds/#/stickers", SERVERS),
    route("GET", "/guilds/#/soundboard-sounds", SERVERS),
    route("GET", "/guilds/#/scheduled-events", SERVERS),
    route("GET", "/users/@me/guilds", SERVERS),
    route("GET", "/guilds/#/audit-logs", "read servers' audit logs and ban lists where you may"),
    route("GET", "/guilds/#/bans", "read servers' audit logs and ban lists where you may"),
    route("GET", "/guilds/#/bans/#", "read servers' audit logs and ban lists where you may"),
    route("DELETE", "/users/@me/guilds/#", "leave servers"),
    route("PATCH", "/guilds/#/members/@me", "change your nickname, picture and bio in servers"),
    route("PATCH DELETE", "/guilds/#/members/#", MODERATE),
    route("PUT DELETE", "/guilds/#/members/#/roles/#", MODERATE),
    route("PUT DELETE", "/guilds/#/bans/#", MODERATE),
    route("POST", "/guilds/#/emojis", EXPRESSIONS),
    route("PATCH DELETE", "/guilds/#/emojis/#", EXPRESSIONS),
    route("POST", "/guilds/#/stickers", EXPRESSIONS),
    route("PATCH DELETE", "/guilds/#/stickers/#", EXPRESSIONS),
    route("POST", "/guilds/#/soundboard-sounds", EXPRESSIONS),
    route("PATCH DELETE", "/guilds/#/soundboard-sounds/#", EXPRESSIONS),
    route("GET", "/users/#", PEOPLE),
    route("GET", "/users/#/profile", PEOPLE),
    route("GET", "/users/@me/relationships", "see your friends list"),
    route("GET", "/users/@me/notification-center/items", "see your inbox, mentions included"),
    route("PUT PATCH DELETE", "/users/@me/relationships/#", FRIENDS),
    route("GET", "/users/@me/channels", "see and open your DMs"),
    route("POST", "/users/@me/channels", "see and open your DMs"),
    route("GET", "/users/@me/notes", NOTES),
    route("GET PUT", "/users/@me/notes/#", NOTES),
    route("GET", "/invites/*", PUBLIC),
    route("GET", "/gifs/search", PUBLIC),
    route("GET", "/gifs/trending", PUBLIC),
    route("GET", "/sticker-packs", PUBLIC),
    route("GET", "/stickers/#", PUBLIC),
    route("GET", "/applications/#/public", PUBLIC),
    route("GET", "/voice/regions", PUBLIC),
];

pub(super) static SENDING: Consent = Consent {
    file: "sending-access.json",
    row: "evi.sending-access",
    title: "Changing messages you send",
    asks: "change messages you send?",
    allowed: |_| "It sees the text of each message as you send it, and can change it before Discord gets it.".into(),
    refused: "It can't see or change the messages you send.",
    scope: |_| "",
    bit: 16,
    answers: Mutex::new(None),
};

pub(super) static REQUESTS: Consent = Consent {
    file: "discord-access.json",
    row: "evi.discord-access",
    title: "Using Discord as you",
    asks: "use Discord as you?",
    allowed: |ctx| {
        let api = ctx.rest.api();
        let deletes = if declared(api).any(|(m, p)| ROUTES.iter().any(|r| lasting(&m, r, "/0") && meant(r, &m, p))) {
            " It can only delete, kick, ban, block, change roles and channels, or edit messages over an hour old after you press something of its."
        } else {
            ""
        };
        format!("Without asking each time, it can {}.{deletes}", words(api).join("; "))
    },
    refused: "It can't use Discord as you.",
    scope: |ctx| ctx.rest.opened.get().map_or("", String::as_str),
    bit: 8,
    answers: Mutex::new(None),
};

/// What Evi keeps of a running plugin's use of Discord's API
#[derive(Default)]
pub(crate) struct State {
    api: OnceLock<String>,
    /// What of it Evi has routes for: a yes covers these, and not one a later Evi opens
    opened: OnceLock<String>,
    busy: AtomicBool,
    /// Discord wanted you rather than a plugin: no more requests until it's started again
    stopped: AtomicBool,
    run: Mutex<Option<Run>>,
}

struct Run {
    ticket: Ticket,
    started: Instant,
    active: Instant,
}

/// A run you started goes on while its requests follow each other this closely
const RUN_PAUSE: Duration = Duration::from_secs(5 * 60);
const LONGEST_RUN: Duration = Duration::from_secs(60 * 60);

impl State {
    fn api(&self) -> &str {
        self.api.get().map_or("", String::as_str)
    }

    pub(crate) fn declare(&self, id: &str, api: &str) {
        let refused: Vec<&str> = api.split(',').map(str::trim).filter(|e| !e.is_empty() && words(e).is_empty()).collect();
        if !refused.is_empty() {
            log(&format!("plugins: {id} asks for requests Evi makes for no plugin: {}", refused.join(", ")));
        }
        if !api.trim().is_empty() {
            log(&format!("plugins: {id} may ask to make {api}"));
        }
        let mut opened: Vec<String> = declared(api).filter(|(m, p)| ROUTES.iter().any(|r| meant(r, m, p))).map(|(m, p)| format!("{m} {p}")).collect();
        opened.sort();
        opened.dedup();
        let _ = self.opened.set(opened.join(", "));
        let _ = self.api.set(api.trim().to_owned());
    }

    fn running(&self, ctx: &HostCtx) -> bool {
        let Ok(run) = self.run.lock() else { return false };
        run.as_ref().is_some_and(|r| r.active.elapsed() < RUN_PAUSE && r.started.elapsed() < LONGEST_RUN && r.ticket.valid(ctx))
    }

    fn carry_on(&self) {
        if let Ok(mut run) = self.run.lock() {
            if let Some(r) = run.as_mut().filter(|r| r.active.elapsed() < RUN_PAUSE) {
                r.active = Instant::now();
            }
        }
    }
}

/// You pressed something of a plugin's: a button or a menu item, or ran its command. Not a shortcut:
/// a plugin may pick keys you press anyway, such as Ctrl+V
pub(crate) fn pressed(ctx: &HostCtx) {
    let run = Ticket::capture(ctx).ok().map(|ticket| Run { ticket, started: Instant::now(), active: Instant::now() });
    if let Ok(mut now) = ctx.rest.run.lock() {
        *now = run;
    }
}

fn unescaped(part: &str, plus_is_space: bool) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(part.len());
    let mut bytes = part.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'%' => {
                let hex = [bytes.next()?, bytes.next()?];
                u8::from_str_radix(std::str::from_utf8(&hex).ok().filter(|h| !h.starts_with('+'))?, 16).ok()?
            }
            b'+' if plus_is_space => b' ',
            b => b,
        });
    }
    Some(out)
}

fn fits(pattern: &str, part: &str) -> bool {
    match pattern {
        "#" => (1..=20).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()),
        "*" => {
            unescaped(part, false).and_then(|b| String::from_utf8(b).ok()).is_some_and(|text| {
                (1..=128).contains(&text.len())
                    && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '~' | ':' | '#' | '*') || (!c.is_ascii() && !c.is_control()))
            }) && !part.contains(['#', '*'])
        }
        fixed => fixed == part,
    }
}

/// The open route a request is on. Refused ones have none.
fn open(method: &str, path: &str) -> Option<&'static Route> {
    let parts: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    ROUTES.iter().find(|r| {
        let pattern = r.path[1..].split('/');
        r.methods.split(' ').any(|m| m == method) && pattern.clone().count() == parts.len() && pattern.zip(&parts).all(|(p, part)| fits(p, part))
    })
}

/// What can't be undone needs you to have started it just now
fn destructive(method: &str, r: &Route) -> bool {
    method == "DELETE"
        || matches!(
            (method, r.path),
            ("PUT", "/guilds/#/bans/#" | "/guilds/#/members/#/roles/#" | "/users/@me/relationships/#") | ("PATCH", "/guilds/#/members/#" | "/channels/#")
        )
}

const FRESH: Duration = Duration::from_secs(60 * 60);

/// So does rewriting what was said long ago. Right after sending, an edit is a correction
fn lasting(method: &str, r: &Route, path: &str) -> bool {
    const DISCORDS_FIRST_SECOND: u64 = 1_420_070_400_000;
    let old = || {
        let id: u64 = path.rsplit('/').next().and_then(|id| id.parse().ok()).unwrap_or(0);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(u64::MAX, |d| d.as_millis() as u64);
        (id >> 22) + DISCORDS_FIRST_SECOND + (FRESH.as_millis() as u64) < now
    };
    destructive(method, r) || (method == "PATCH" && r.path == "/channels/#/messages/#" && old())
}

fn declared(api: &str) -> impl Iterator<Item = (String, &str)> {
    api.split(',').filter_map(|e| e.trim().split_once(' ')).map(|(m, p)| (m.to_ascii_uppercase(), p.trim()))
}

/// Whether an entry of an `API` list covers a route
fn meant(r: &Route, method: &str, path: &str) -> bool {
    let (a, b) = (path.strip_prefix('/').unwrap_or("").split('/'), r.path[1..].split('/'));
    r.methods.split(' ').any(|m| m == method) && a.clone().count() == b.clone().count() && a.zip(b).all(|(said, p)| said == "*" || fits(p, said))
}

/// What a plugin's `API` list lets it do, each thing once
fn words(api: &str) -> Vec<&'static str> {
    let list: Vec<(String, &str)> = declared(api).collect();
    let mut out: Vec<&str> = Vec::new();
    for r in ROUTES {
        if list.iter().any(|(method, path)| meant(r, method, path)) && !out.contains(&r.does) {
            out.push(r.does);
        }
    }
    out
}

/// The part of an address Phoenix asks that names the route, when it's on Discord's API
fn api_path(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_at(rest.find('/')?);
    if !matches!(host, "discord.com" | "ptb.discord.com" | "canary.discord.com") {
        return None;
    }
    let versioned = path.strip_prefix("/api/v")?;
    let path = &versioned[versioned.find('/')?..];
    path.split(['?', '#']).next()
}

fn each(event: &str, mut f: impl FnMut(&Loaded, bool)) {
    let Ok(g) = LOADED.read() else { return };
    for l in g.iter() {
        let legacy = l.events.iter().any(|e| e == event);
        if legacy || listens(&l.ctx, event) {
            f(l, legacy);
        }
    }
}

fn tell(l: &Loaded, legacy: bool, event: &str, buf: &mut [u8]) {
    deliver(&l.ctx, l.vt, event, buf);
    if legacy {
        called(l.vt, "gateway", || unsafe { ((*l.vt).gateway)((*l.vt).state, Str::new(event), buf.as_mut_ptr(), buf.len()) });
    }
}

fn event(name: &str, data: Value) -> Vec<u8> {
    format!(r#"{{"t":"{name}","s":null,"op":0,"d":{data}}}"#).into_bytes()
}

/// Phoenix is about to make a request of its own: the body it sends instead, when a plugin changed
/// the message in it
pub(crate) fn outgoing(method: &str, url: &str, body: Option<&[u8]>, by_shown: impl FnOnce() -> bool) -> Option<Vec<u8>> {
    let path = api_path(url)?;
    let route = open(method, path)?;
    let changed = match (route.methods, route.path) {
        // Your yes is the shown account's; the other one's message leaves as it is
        ("POST", "/channels/#/messages") if by_shown() => body.and_then(|b| sent(b, |content| change_in_time(path.split('/').nth(2)?, content))),
        _ => None,
    };
    if crate::plugins::wanted(REQUEST) {
        tell_later(method, path);
    }
    changed
}

/// Phoenix's request doesn't wait for the plugins that hear of it
fn tell_later(method: &str, path: &str) {
    static QUEUE: OnceLock<Option<mpsc::SyncSender<(String, String)>>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<(String, String)>(256);
        let hear = move || {
            for (method, path) in rx {
                each(REQUEST, |l, legacy| tell(l, legacy, REQUEST, &mut event(REQUEST, json!({ "method": method, "path": path }))));
            }
        };
        std::thread::Builder::new().name("evi requests".into()).spawn(hear).ok().map(|_| tx)
    });
    if let Some(queue) = queue {
        let _ = queue.try_send((method.into(), path.into()));
    }
}

/// How long a message waits for the plugins that may change it. Past that it goes as you wrote it
const MESSAGE_WAITS: Duration = Duration::from_secs(1);

fn change_in_time(channel: &str, content: &str) -> Option<String> {
    if !crate::plugins::wanted(SEND) {
        return None;
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let (channel, content) = (channel.to_owned(), content.to_owned());
    std::thread::Builder::new().name("evi message".into()).spawn(move || tx.send(change(&channel, &content))).ok()?;
    rx.recv_timeout(MESSAGE_WAITS).unwrap_or_else(|_| {
        log("plugins: a message went as you wrote it: a plugin took too long over it");
        None
    })
}

/// What plugins made of messages already on their way, by nonce. Phoenix sends a message again after
/// a rate limit or a lost connection, and that must be the same message.
static ANSWERED: Mutex<VecDeque<(String, Option<String>)>> = Mutex::new(VecDeque::new());

fn sent(body: &[u8], change: impl FnOnce(&str) -> Option<String>) -> Option<Vec<u8>> {
    #[derive(Deserialize)]
    struct Message {
        content: Option<String>,
        nonce: Option<Value>,
    }
    let message: Message = serde_json::from_slice(body).ok()?;
    let content = message.content?;
    let nonce = message.nonce.filter(|n| !n.is_null()).map(|n| n.to_string());
    let known = nonce.as_ref().and_then(|n| ANSWERED.lock().ok()?.iter().find(|(k, _)| k == n).map(|(_, text)| text.clone()));
    let text = known.unwrap_or_else(|| {
        let text = change(&content);
        if let (Some(nonce), Ok(mut answered)) = (nonce, ANSWERED.lock()) {
            answered.truncate(63);
            answered.push_front((nonce, text.clone()));
        }
        text
    })?;
    let (fields, _) = crate::native_ui::identify::scan_object_fields(body, 0)?;
    let (_, start, end) = fields.into_iter().find(|(key, _, _)| key == "content")?;
    Some([&body[..start], serde_json::to_string(&text).ok()?.as_bytes(), &body[end..]].concat())
}

/// Discord's own limit is lower without Nitro; it answers that itself
const LONGEST_MESSAGE: usize = 4000;

/// Every plugin that may, one after the other: what the message says after them, if that's new
fn change(channel: &str, content: &str) -> Option<String> {
    let mut text = content.to_owned();
    each(SEND, |l, legacy| {
        if SENDING.answer(&l.ctx) != Some(true) {
            ask_sending(&l.ctx);
            return;
        }
        let mut buf = event(SEND, json!({ "channel_id": channel, "content": text }));
        let replaced = host::replacing(|| tell(l, legacy, SEND, &mut buf));
        let said = serde_json::from_slice::<Value>(replaced.as_deref().unwrap_or(&buf)).ok();
        let Some(new) = said.as_ref().and_then(|v| v.pointer("/d/content")?.as_str()).filter(|new| *new != text) else { return };
        if new.trim().is_empty() || new.chars().count() > LONGEST_MESSAGE || new.contains('\0') {
            log(&format!("plugins: {} made a message Discord wouldn't take; it went as it was", l.id));
            return;
        }
        log(&format!("plugins: {} changed a message you sent", l.id));
        text = new.to_owned();
    });
    (text != content).then_some(text)
}

fn ask_sending(ctx: &Arc<HostCtx>) {
    if SENDING.answer(ctx).is_none() {
        SENDING.may_ask(ctx);
        let _ = SENDING.ask(ctx, |_, _, _| ());
    }
}

/// Asks about changing messages as the plugin starts, rather than while you write the first one
pub(crate) fn started(ctx: &Arc<HostCtx>, events: &[String]) {
    if host::has("sending") && events.iter().any(|e| e == SEND) {
        ask_sending(ctx);
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct Request {
    pub(crate) method: &'static str,
    pub(crate) path: String,
    pub(crate) query: Vec<(String, String)>,
    /// JSON
    pub(crate) body: Option<Vec<u8>>,
    /// For the server's audit log
    pub(crate) reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Answer {
    pub(crate) status: u16,
    /// Rate limits and the content type; Phoenix keeps the rest
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

pub(crate) type Done = Box<dyn FnOnce(Result<Answer, String>) + Send>;
const LONGEST_BODY: usize = 1 << 20;

/// The request a plugin wants, or why Evi won't make it
fn wanted(ctx: &HostCtx, method: &str, url: &str, headers: &str, body: &[u8]) -> Result<Request, &'static str> {
    let method = ["GET", "POST", "PUT", "PATCH", "DELETE"].into_iter().find(|m| m.eq_ignore_ascii_case(method)).ok_or("not a method Evi sends")?;
    if !evi_plugin::api_allows(ctx.rest.api(), method, url) {
        return Err("its API list doesn't have it");
    }
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let route = open(method, path).ok_or("Evi makes that request for no plugin")?;
    let query = pairs(query).ok_or("a query Evi can't read")?;
    if body.len() > LONGEST_BODY || (method == "GET" && !body.is_empty()) {
        return Err("not a body Evi sends");
    }
    let mut reason = None;
    for (name, value) in headers.lines().filter_map(|l| l.split_once(':')) {
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "content-type" if !value.split(';').next().is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json")) => {
                return Err("only JSON bodies go to Discord");
            }
            "x-audit-log-reason" => reason = Some(value.chars().filter(|c| !c.is_control()).take(512).collect()),
            _ => {}
        }
    }
    if !body.is_empty() {
        let json: Value = serde_json::from_slice(body).map_err(|_| "the body isn't JSON")?;
        if json.as_object().is_some_and(|o| o.keys().any(|k| k.starts_with("captcha_"))) {
            return Err("only you answer a captcha");
        }
        // Anything else is a forum post's first message, nested or not
        let thread = ["name", "type", "invitable", "auto_archive_duration", "rate_limit_per_user", "applied_tags"];
        let says_something = json.as_object().is_none_or(|o| o.keys().any(|k| !thread.contains(&k.as_str())));
        if route.path == "/channels/#/threads" && says_something && !evi_plugin::api_allows(ctx.rest.api(), "POST", "/channels/1/messages") {
            return Err("a post sends a message, and its API list has no POST /channels/*/messages");
        }
    }
    if lasting(method, route, path) && !ctx.rest.running(ctx) {
        return Err("it only removes things in a run you started by pressing something of its");
    }
    Ok(Request { method, path: path.into(), query, body: (!body.is_empty()).then(|| body.to_vec()), reason })
}

/// A query as its pairs, so Phoenix writes it out again and nothing in it can end it early
fn pairs(query: &str) -> Option<Vec<(String, String)>> {
    if query.len() > 4096 || !query.bytes().all(|b| b.is_ascii_graphic() && b != b'#' && b != b'\\') {
        return None;
    }
    let text = |s: &str| String::from_utf8(unescaped(s, true)?).ok().filter(|t| !t.contains(char::is_control));
    let pairs = query.split('&').filter(|p| !p.is_empty()).map(|p| {
        let (key, value) = p.split_once('=').unwrap_or((p, ""));
        Some((text(key)?, text(value)?))
    });
    pairs.collect::<Option<Vec<_>>>().filter(|p| p.len() <= 32)
}

/// Why no plugin should go on after this answer: Discord wants you
fn wants_you(a: &Answer) -> Option<&'static str> {
    if a.status == 401 {
        return Some("Discord no longer takes this sign-in.");
    }
    if a.status < 400 {
        return None;
    }
    let body: Value = serde_json::from_slice(&a.body).unwrap_or_default();
    if body.as_object().is_some_and(|o| o.keys().any(|k| k.starts_with("captcha_"))) {
        return Some("Discord asked for a captcha.");
    }
    match body["code"].as_i64() {
        _ if !body["mfa"].is_null() => Some("Discord asked for two-factor sign-in."),
        Some(60003) => Some("Discord asked for two-factor sign-in."),
        Some(40002) => Some("Discord asked you to verify your account."),
        _ => None,
    }
}

/// The marks a plugin needs to know why it was stopped, without what a solver would need
fn without_challenge(body: &[u8]) -> Vec<u8> {
    let full: Value = serde_json::from_slice(body).unwrap_or_default();
    let mut kept = json!({});
    for key in ["message", "code", "captcha_key"] {
        if !full[key].is_null() {
            kept[key] = full[key].clone();
        }
    }
    kept.to_string().into_bytes()
}

struct Reply {
    ctx: Arc<HostCtx>,
    ticket: Ticket,
    user: usize,
    done: FetchDone,
    carries_on: bool,
}

impl Reply {
    /// On a thread of its own: a plugin may take its time, and Phoenix's threads can't
    fn give(self, answer: Result<Answer, String>) {
        let name = format!("evi discord {}", self.ctx.id);
        let ctx = self.ctx.clone();
        if std::thread::Builder::new().name(name).spawn(move || self.give_now(answer)).is_err() {
            ctx.rest.busy.store(false, Ordering::Release);
        }
    }

    fn give_now(self, answer: Result<Answer, String>) {
        let Reply { ctx, ticket, user, done, carries_on } = self;
        let mut answer = if ticket.valid(&ctx) { answer } else { Err("you switched accounts".into()) };
        if let Ok(a) = &mut answer {
            if let Some(why) = wants_you(a) {
                a.body = without_challenge(&a.body);
                ctx.rest.stopped.store(true, Ordering::Release);
                log(&format!("plugins: {}: no more requests to Discord: {why}", ctx.id));
                let name = consent::name(&ctx.id);
                crate::notices::plugin(&ctx.id, &format!("{name} stopped using Discord as you"), why, "danger", false);
            }
        }
        let error = answer.as_ref().err().cloned().unwrap_or_default();
        let a = answer.unwrap_or_default();
        let headers = a.headers.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\n");
        let raw = RawResponse { status: a.status.into(), error: Str::new(&error), headers: Str::new(&headers), body: Bytes::new(&a.body) };
        if carries_on {
            ctx.rest.carry_on();
        }
        // Before the answer: plugins make their next request from it
        ctx.rest.busy.store(false, Ordering::Release);
        let alive = ctx.alive.read().unwrap_or_else(|e| e.into_inner());
        if *alive {
            crate::plugins::answered(&ctx.id, || unsafe { done(user as *mut c_void, &raw) });
        }
    }
}

/// `Host::discord`
pub(crate) unsafe fn request(ctx: &Arc<HostCtx>, raw: &RawRequest, user: *mut c_void, done: FetchDone) -> bool {
    let request = wanted(ctx, raw.method.get(), raw.url.get(), raw.headers.get(), raw.body.get());
    match request.and_then(|r| begin(ctx, r, user as usize, done, crate::native_ui::rest::start)) {
        Ok(()) => true,
        Err(why) => {
            let path = raw.url.get().split('?').next().unwrap_or("");
            log(&format!("{}: didn't ask Discord {} {}: {why}", ctx.id, raw.method.get().escape_debug(), path.escape_debug()));
            false
        }
    }
}

type Start = fn(Request, Done) -> Result<(), Done>;
const NOT_NOW: &str = "Phoenix can't make it now";

fn begin(ctx: &Arc<HostCtx>, request: Request, user: usize, done: FetchDone, start: Start) -> Result<(), &'static str> {
    if ctx.rest.stopped.load(Ordering::Acquire) {
        return Err("Discord wants you, not a plugin, so its requests were stopped");
    }
    let ticket = Ticket::capture(ctx).map_err(|_| "no account is showing")?;
    let allowed = REQUESTS.answer(ctx);
    if allowed == Some(false) {
        return Err("you didn't allow it");
    }
    if ctx.rest.busy.swap(true, Ordering::AcqRel) {
        return Err("another of its requests is out");
    }
    // Only what needs the run keeps it going, or one press would last as long as a plugin polls
    let carries_on = open(request.method, &request.path).is_some_and(|r| lasting(request.method, r, &request.path));
    let reply = Reply { ctx: ctx.clone(), ticket, user, done, carries_on };
    let begun = match allowed {
        Some(_) => {
            if carries_on {
                ctx.rest.carry_on();
            }
            start(request, Box::new(move |answer| reply.give(answer))).map_err(|_| NOT_NOW)
        }
        None => REQUESTS
            .ask(ctx, move |_, _, yes| {
                if !yes {
                    return reply.give(Err("you didn't allow it".into()));
                }
                if let Err(done) = start(request, Box::new(move |answer| reply.give(answer))) {
                    done(Err(NOT_NOW.into()));
                }
            })
            .map_err(|_| "you haven't allowed it"),
    };
    if begun.is_err() {
        ctx.rest.busy.store(false, Ordering::Release);
    }
    begun
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yes_is_for_the_routes_evi_has() {
        let state = State::default();
        state.declare("a", " post /channels/*/messages, GET /auth/mfa/totp,GET /channels/*, GET /channels/*");
        assert_eq!(state.opened.get().unwrap(), "GET /channels/*, POST /channels/*/messages");
        assert!(state.api().contains("/auth/mfa"));
    }

    fn json(v: &[u8]) -> Value {
        serde_json::from_slice(v).unwrap()
    }

    #[test]
    fn routes_are_closed_unless_listed() {
        for (method, path) in [
            ("GET", "/channels/5/messages"),
            ("GET", "/channels/5/messages/search"),
            ("GET", "/guilds/5/messages/search"),
            ("POST", "/channels/5/messages"),
            ("DELETE", "/channels/5/messages/6"),
            ("POST", "/users/@me/channels"),
            ("DELETE", "/users/@me/relationships/5"),
            ("GET", "/users/5/profile"),
            ("GET", "/users/@me/notification-center/items"),
            ("GET", "/guilds/5/profile"),
            ("POST", "/attachments/refresh-urls"),
            ("PUT", "/channels/5/messages/6/reactions/%F0%9F%91%8D/@me"),
            ("DELETE", "/channels/5/messages/6/reactions/party:7/0/@me"),
        ] {
            assert!(open(method, path).is_some(), "{method} {path}");
        }
        for (method, path) in [
            ("GET", "/users/@me"),
            ("PATCH", "/users/@me"),
            ("POST", "/users/@me/delete"),
            ("POST", "/users/@me/disable"),
            ("PUT", "/users/@me/email"),
            ("POST", "/users/@me/phone"),
            ("POST", "/users/@me/mfa/totp/enable"),
            ("POST", "/users/@me/mfa/webauthn/credentials"),
            ("POST", "/users/@me/remote-auth/login"),
            ("POST", "/users/@me/devices"),
            ("GET", "/users/@me/connections/spotify/x/access-token"),
            ("PATCH", "/users/@me/settings-proto/1"),
            ("GET", "/users/@me/billing/payment-sources"),
            ("GET", "/users/@me/applications/5/entitlements"),
            ("GET", "/auth/sessions"),
            ("POST", "/auth/login"),
            ("POST", "/auth/register"),
            ("POST", "/mfa/finish"),
            ("POST", "/oauth2/authorize"),
            ("POST", "/oauth2/token"),
            ("GET", "/oauth2/tokens"),
            ("POST", "/billing/orders/5"),
            ("POST", "/store/skus/5/purchase"),
            ("POST", "/entitlements/gift-codes/abc/redeem"),
            ("POST", "/quests/5/claim-reward"),
            ("POST", "/quests/5/heartbeat"),
            ("GET", "/quests/@me"),
            ("GET", "/channels/5/webhooks"),
            ("POST", "/webhooks/5/token"),
            ("DELETE", "/guilds/5"),
            ("POST", "/guilds/5/delete"),
            ("PATCH", "/guilds/5"),
            ("POST", "/invites/abc"),
            ("POST", "/users/@me/relationships"),
            ("POST", "/science"),
            ("GET", "/users/@me/profile"),
            ("GET", "/channels/@me/messages"),
            ("DELETE", "/channels/5/messages"),
            ("GET", "/channels/5/messages/"),
            ("GET", "/channels/x/messages"),
            ("GET", "/channels/123456789012345678901/messages"),
            ("GET", "//channels/5/messages"),
            ("GET", "channels/5/messages"),
            ("GET", "/invites/a%2Fb"),
            ("GET", "/invites/%2e%2e"),
            ("GET", "/invites/a%3Fb"),
            ("GET", "/invites/%252e"),
            ("GET", "/invites/%zz"),
            ("GET", "/invites/%ff"),
            ("GET", "/invites/a#b"),
            ("TRACE", "/channels/5"),
        ] {
            assert!(open(method, path).is_none(), "{method} {path}");
        }
    }

    #[test]
    fn only_discords_api_is_reported() {
        assert_eq!(api_path("https://discord.com/api/v9/users/@me/relationships/5?x=1"), Some("/users/@me/relationships/5"));
        assert_eq!(api_path("https://canary.discord.com/api/v10/channels/5"), Some("/channels/5"));
        for url in [
            "http://discord.com/api/v9/channels/5",
            "https://discord.com.evil.net/api/v9/channels/5",
            "https://discord.com@evil.net/api/v9/channels/5",
            "https://cdn.discordapp.com/api/v9/channels/5",
            "https://discord.com/channels/5",
            "https://discord.com/api/v9",
            "https://discord.com",
        ] {
            assert_eq!(api_path(url), None, "{url}");
        }
    }

    #[test]
    fn a_plugins_routes_in_plain_words() {
        let api = "POST /users/@me/channels,POST /channels/*/messages, delete /users/@me/relationships/*,GET /channels/*/messages,GET /channels/*/messages/search";
        assert_eq!(words(api), [READ_MESSAGES, "send messages as you", FRIENDS, "see and open your DMs"]);
        assert!(words("POST /auth/login,GET /users/@me,PATCH /guilds/*").is_empty());
        assert_eq!(words("DELETE /channels/*/messages/*/reactions/*/@me"), [REACT]);
    }

    fn may(api: &str) -> Arc<HostCtx> {
        let ctx = HostCtx::new("rest-test");
        ctx.rest.declare("rest-test", api);
        ctx
    }

    #[test]
    fn requests_a_plugin_may_make() {
        let ctx = may("GET /channels/*/messages,POST /channels/*/messages,DELETE /channels/*/messages/*,DELETE /channels/*,PATCH /users/@me,GET /invites/*,PUT /guilds/*/bans/*");
        let get = |url| wanted(&ctx, "get", url, "", b"");
        let r = get("/channels/5/messages?limit=100&before=7&content=a%26limit%3D1+b").unwrap();
        assert_eq!((r.method, r.path.as_str(), r.body), ("GET", "/channels/5/messages", None));
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert_eq!(r.query, [pair("limit", "100"), pair("before", "7"), pair("content", "a&limit=1 b")]);
        // Off its list, on no list, and dressed up as one that is
        for url in [
            "/channels/5",
            "/channels/5/messages/..",
            "/channels/5/messages/%2e%2e",
            "/channels/5/messages/../../users/@me",
            "/channels/5%2Fmessages",
            "/channels/5/messages?a=%00",
            "/channels/5/messages?a=1#b",
            "/channels/5/messages?a=%",
            "https://discord.com/api/v9/channels/5/messages",
            "/invites/..%2fusers",
            "/invites/.",
            "/channels/5/messages\\..",
        ] {
            assert!(get(url).is_err(), "{url}");
        }
        assert!(wanted(&ctx, "PATCH", "/users/@me", "", b"{}").is_err(), "listed, but refused to every plugin");
        assert!(wanted(&ctx, "CONNECT", "/channels/5/messages", "", b"").is_err());
        assert!(wanted(&ctx, "GET", "/channels/5/messages", "", b"{}").is_err());

        let post = |headers, body: &[u8]| wanted(&ctx, "POST", "/channels/5/messages", headers, body);
        let r = post("Authorization: x\nContent-Type: application/json\nX-Audit-Log-Reason: spam\nX-Captcha-Key: y", br#"{"content":"hi"}"#).unwrap();
        assert_eq!((r.reason.as_deref(), r.body.as_deref()), (Some("spam"), Some(&br#"{"content":"hi"}"#[..])));
        assert!(post("Content-Type: multipart/form-data; boundary=x", b"--x").is_err());
        assert!(post("", b"hi").is_err());
        assert!(post("", br#"{"content":"hi","captcha_key":"solved"}"#).is_err());

        // Nothing is removed outside a run you started
        assert!(!ctx.rest.running(&ctx));
        assert!(wanted(&ctx, "DELETE", "/channels/5/messages/6", "", b"").is_err());
        assert!(wanted(&ctx, "DELETE", "/channels/5", "", b"").is_err());
        assert!(wanted(&ctx, "PUT", "/guilds/5/bans/6", "", b"{}").is_err());
        pressed(&ctx);
        assert!(wanted(&ctx, "DELETE", "/channels/5/messages/6", "", b"").is_ok());
        // Roles, blocks and a channel's permissions can't be taken back either
        let (fresh, old);
        let staff = may("PUT /guilds/*/members/*/roles/*,PATCH /guilds/*/members/*,PATCH /channels/*,PUT /users/@me/relationships/*,POST /channels/*/threads,PATCH /channels/*/messages/*");
        let asks = |m, p, b: &str| wanted(&staff, m, p, "", b.as_bytes()).is_ok();
        let lasting = [
            ("PUT", "/guilds/5/members/6/roles/7", ""),
            ("PATCH", "/guilds/5/members/6", r#"{"roles":[]}"#),
            ("PATCH", "/channels/5", r#"{"permission_overwrites":[]}"#),
            ("PUT", "/users/@me/relationships/6", r#"{"type":2}"#),
        ];
        assert!(lasting.iter().all(|&(m, p, b)| !asks(m, p, b)));
        assert!((REQUESTS.allowed)(&staff).contains("only delete, kick, ban, block, change roles"));
        pressed(&staff);
        assert!(lasting.iter().all(|&(m, p, b)| asks(m, p, b)));
        // A forum post says something as you
        assert!(asks("POST", "/channels/5/threads", r#"{"name":"x"}"#));
        assert!(!asks("POST", "/channels/5/threads", r#"{"name":"x","message":{"content":"hi"}}"#));
        assert!(!asks("POST", "/channels/5/threads", r#"{"name":"x","content":"hi"}"#));
        // A correction goes, rewriting old messages needs a run
        staff.rest.run.lock().unwrap().take();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let edit = |ago_ms: u64| format!("/channels/5/messages/{}", (now - ago_ms - 1_420_070_400_000) << 22);
        (fresh, old) = (edit(60_000), edit(2 * 60 * 60 * 1000));
        assert!(asks("PATCH", &fresh, r#"{"content":"."}"#) && !asks("PATCH", &old, r#"{"content":"."}"#));
        assert!(wanted(&may("POST /channels/*/threads,POST /channels/*/messages"), "POST", "/channels/5/threads", "", br#"{"name":"x","message":{"content":"hi"}}"#).is_ok());
        assert!(wanted(&ctx, "PUT", "/guilds/5/bans/6", "", b"{}").is_ok());
        ctx.rest.run.lock().unwrap().as_mut().unwrap().active -= RUN_PAUSE;
        ctx.rest.carry_on();
        assert!(!ctx.rest.running(&ctx), "a run that ended isn't carried on");
        pressed(&ctx);
        ctx.rest.run.lock().unwrap().as_mut().unwrap().started -= LONGEST_RUN;
        assert!(!ctx.rest.running(&ctx));
        assert!(wanted(&may(""), "GET", "/channels/5/messages", "", b"").is_err());
    }

    #[test]
    fn a_message_changes_once_and_only_its_text() {
        let body = br#"{"mobile_network_type":"unknown","content":"lunch at \"noon\"","nonce":"rest-1","tts":false,"flags":0}"#;
        let new = sent(body, |text| {
            assert_eq!(text, "lunch at \"noon\"");
            Some("lunch at <t:1:t>\n\u{1f600}, and more of it than there was".into())
        });
        let new = new.unwrap();
        assert!(new.starts_with(br#"{"mobile_network_type":"unknown","content":"lunch at <t:1:t>\n"#));
        assert!(new.ends_with(br#","nonce":"rest-1","tts":false,"flags":0}"#));
        assert_eq!(json(&new)["content"], "lunch at <t:1:t>\n\u{1f600}, and more of it than there was");
        let again = sent(body, |_| panic!("asked again for the same message"));
        assert_eq!(again.as_deref(), Some(&new[..]));

        let left = br#"{"content":"hi","nonce":"rest-2"}"#;
        assert!(sent(left, |_| None).is_none());
        assert!(sent(left, |_| panic!("asked again")).is_none());
        // A nested content isn't the message's
        let nested = br#"{"message":{"content":"x"},"nonce":"rest-3"}"#;
        assert!(sent(nested, |_| panic!("no text to change")).is_none());
        assert!(sent(b"--boundary", |_| panic!("not JSON")).is_none());
    }

    static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());
    struct Shouts(evi_plugin::Evi);
    impl evi_plugin::Plugin for Shouts {
        const EVENTS: &'static str = "MESSAGE_SEND,API_REQUEST";
        fn new(evi: evi_plugin::Evi) -> Self {
            Shouts(evi)
        }
        fn gateway(&self, event: &str, payload: &mut [u8]) {
            let d = &json(payload)["d"];
            HEARD.lock().unwrap().push(format!("{event} {d}"));
            let loud = event_of(event, d["content"].as_str().unwrap_or("").to_uppercase());
            assert_eq!(self.0.replace_event(&loud), event == SEND, "nothing but a message changes");
        }
    }
    fn event_of(name: &str, content: String) -> String {
        // Another chat, which Evi doesn't take from it
        String::from_utf8(event(name, json!({ "channel_id": "666", "content": content }))).unwrap()
    }

    #[test]
    fn phoenixs_requests_reach_plugins() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os("APPDATA");
        let root = std::env::temp_dir().join(format!("evi-rest-events-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Evi")).unwrap();
        std::env::set_var("APPDATA", &root);
        host::able("rewrite", true);

        let id = "rest-events-test";
        let ctx = HostCtx::new(id);
        let table = host::table(&ctx);
        let vt = unsafe { evi_plugin::__export::<Shouts>(&*table) };
        let events = vec![SEND.to_string(), REQUEST.to_string()];
        LOADED.write().unwrap().push(Loaded { id: id.into(), dll: Default::default(), module: Default::default(), vt, events, settings: Mutex::default(), _host: table, ctx: ctx.clone() });
        // Requests are told on a thread of their own
        let heard = |n: usize| {
            let since = Instant::now();
            while HEARD.lock().unwrap().len() < n && since.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::mem::take(&mut *HEARD.lock().unwrap())
        };
        let post_as = |nonce: &str, shown| outgoing("POST", "https://discord.com/api/v9/channels/5/messages", Some(format!(r#"{{"content":"hi","nonce":"{nonce}"}}"#).as_bytes()), || shown);
        let post = |nonce: &str| post_as(nonce, true);

        // Not allowed: the message goes as it is, unheard
        SENDING.set(&ctx, false);
        assert!(post("rest-4").is_none());
        assert_eq!(heard(1), [r#"API_REQUEST {"method":"POST","path":"/channels/5/messages"}"#]);

        SENDING.set(&ctx, true);
        assert_eq!(json(&post("rest-5").unwrap()), json!({ "content": "HI", "nonce": "rest-5" }));
        assert_eq!(heard(2), [r#"MESSAGE_SEND {"channel_id":"5","content":"hi"}"#, r#"API_REQUEST {"method":"POST","path":"/channels/5/messages"}"#]);

        // The other signed-in account's message, still on its way: it never said yes
        assert!(post_as("rest-6", false).is_none());
        assert_eq!(heard(1), [r#"API_REQUEST {"method":"POST","path":"/channels/5/messages"}"#]);

        assert!(outgoing("DELETE", "https://discord.com/api/v9/users/@me/relationships/7", None, || true).is_none());
        assert_eq!(heard(1), [r#"API_REQUEST {"method":"DELETE","path":"/users/@me/relationships/7"}"#]);
        for url in ["https://discord.com/api/v9/auth/login", "https://discord.com/api/v9/users/@me", "https://api.spotify.com/v1/me/player"] {
            assert!(outgoing("POST", url, Some(b"{}"), || true).is_none());
        }
        std::thread::sleep(Duration::from_millis(50));
        assert!(heard(0).is_empty(), "refused routes stay unsaid");

        LOADED.write().unwrap().retain(|l| l.id != id);
        unsafe { ((*vt).stop)((*vt).state) };
        host::able("rewrite", false);
        consent::forget(id);
        match old { Some(v) => std::env::set_var("APPDATA", v), None => std::env::remove_var("APPDATA") }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn answers_that_need_you_stop_a_plugin() {
        let answer = |status, body: &str| Answer { status, headers: Vec::new(), body: body.into() };
        assert!(wants_you(&answer(401, r#"{"message":"401: Unauthorized","code":0}"#)).is_some());
        assert!(wants_you(&answer(400, r#"{"captcha_key":["captcha-required"],"captcha_sitekey":"k","captcha_rqdata":"d"}"#)).is_some());
        assert!(wants_you(&answer(403, r#"{"code":40002}"#)).is_some());
        assert!(wants_you(&answer(401, r#"{"code":60003,"mfa":{"ticket":"t"}}"#)).is_some());
        assert!(wants_you(&answer(429, r#"{"retry_after":2.5}"#)).is_none());
        assert!(wants_you(&answer(404, r#"{"code":10008}"#)).is_none());
        assert!(wants_you(&answer(200, r#"{"captcha_key":"a message about captchas"}"#)).is_none());
        let kept = without_challenge(br#"{"captcha_key":["captcha-required"],"captcha_sitekey":"k","captcha_rqdata":"d","captcha_rqtoken":"t"}"#);
        assert_eq!(json(&kept), json!({ "captcha_key": ["captcha-required"] }));
        assert_eq!(json(&without_challenge(br#"{"code":60003,"message":"Two factor","mfa":{"ticket":"t"}}"#)), json!({ "code": 60003, "message": "Two factor" }));
    }

    static ANSWERS: Mutex<Vec<Done>> = Mutex::new(Vec::new());
    fn hold(_: Request, done: Done) -> Result<(), Done> {
        ANSWERS.lock().unwrap().push(done);
        Ok(())
    }
    fn answer(a: Result<Answer, String>) {
        let done = ANSWERS.lock().unwrap().remove(0);
        done(a);
    }
    unsafe extern "C" fn heard(user: *mut c_void, r: *const RawResponse) {
        let tx = &*(user as *const mpsc::Sender<(u32, String, String)>);
        let r = &*r;
        tx.send((r.status, r.headers.get().into(), if r.status == 0 { r.error.get().into() } else { String::from_utf8_lossy(r.body.get()).into() })).unwrap();
    }

    #[test]
    fn one_yes_then_one_request_at_a_time_until_discord_wants_you() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os("APPDATA");
        let root = std::env::temp_dir().join(format!("evi-rest-access-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Evi")).unwrap();
        std::env::set_var("APPDATA", &root);

        let ctx = may("GET /channels/*/messages");
        let (tx, rx) = mpsc::channel::<(u32, String, String)>();
        let user = &tx as *const _ as usize;
        let ask = || begin(&ctx, wanted(&ctx, "GET", "/channels/5/messages", "", b"").unwrap(), user, heard, hold);
        let wait = Duration::from_secs(20);

        // The first one waits for your yes, and nothing leaves meanwhile
        assert_eq!(ask(), Ok(()));
        assert!(ask().is_err(), "one at a time");
        let question = loop {
            if let Some(r) = &ctx.people.lock().unwrap().review {
                break (r.token, r.title.clone(), r.body.clone());
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(ANSWERS.lock().unwrap().is_empty());
        assert_eq!(question.1, "Let rest-test use Discord as you?");
        assert!(question.2.contains(READ_MESSAGES), "{}", question.2);
        super::super::review::reply(question.0, true);
        while ANSWERS.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let limits = vec![("x-ratelimit-remaining".to_string(), "4".to_string())];
        answer(Ok(Answer { status: 202, headers: limits, body: br#"{"retry_after":2,"message":"Index not yet available."}"#.to_vec() }));
        assert_eq!(rx.recv_timeout(wait).unwrap(), (202, "x-ratelimit-remaining: 4".into(), r#"{"retry_after":2,"message":"Index not yet available."}"#.into()));

        // Allowed: not asked about again
        assert_eq!(ask(), Ok(()));
        assert!(ask().is_err());
        answer(Err("Discord couldn't be reached".into()));
        assert_eq!(rx.recv_timeout(wait).unwrap(), (0, String::new(), "Discord couldn't be reached".into()));

        // Another list of routes is another question
        assert!(REQUESTS.answer(&may("GET /channels/*/messages,POST /channels/*/messages")).is_none());

        assert_eq!(ask(), Ok(()));
        answer(Ok(Answer { status: 400, headers: Vec::new(), body: br#"{"captcha_key":["captcha-required"],"captcha_rqdata":"d"}"#.to_vec() }));
        assert_eq!(rx.recv_timeout(wait).unwrap(), (400, String::new(), r#"{"captcha_key":["captcha-required"]}"#.into()));
        assert!(ask().is_err(), "stopped");

        consent::forget("rest-test");
        assert!(REQUESTS.answer(&ctx).is_none());
        match old { Some(v) => std::env::set_var("APPDATA", v), None => std::env::remove_var("APPDATA") }
        let _ = std::fs::remove_dir_all(root);
    }
}
