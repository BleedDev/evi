//! What Evi gives each plugin beyond Phoenix's hooks (evi_plugin's `Host`): its log, which features
//! work on this Phoenix build, who and where you are, storage, web requests, rewriting gateway
//! events, and messages Phoenix has.
//!
//! Store builds can't touch files, the network or threads themselves, so these are how they do,
//! within limits Evi keeps: storage only in the plugin's own folder, requests only over https to
//! the sites the plugin lists (`HOSTS`), on Evi's threads, with answers that stop once it's stopped.

use std::ffi::c_void;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use evi_plugin::{Bytes, FetchDone, Host, RawRequest, RawResponse, Sink, Str, ABI};

use crate::log;

struct GateState {
    alive: bool,
    active: usize,
}

/// Counts the calls running in a plugin, so its DLL goes only once they've all returned. Nothing is
/// locked while a call runs, and nobody waits to get in: a call made from inside another one can't
/// hang when the plugin is stopped meanwhile.
pub struct CallGate {
    state: Mutex<GateState>,
    idle: Condvar,
}

/// A call into a plugin under way: its DLL stays until this is dropped
#[must_use]
pub struct CallGuard<'a>(&'a CallGate);

impl CallGate {
    fn new() -> Self {
        Self { state: Mutex::new(GateState { alive: true, active: 0 }), idle: Condvar::new() }
    }

    pub fn is_alive(&self) -> bool {
        crate::lock(&self.state).alive
    }

    /// None once the plugin is stopping, at once
    pub fn enter(&self) -> Option<CallGuard<'_>> {
        let mut s = crate::lock(&self.state);
        if !s.alive {
            return None;
        }
        s.active += 1;
        Some(CallGuard(self))
    }

    /// Lets no more calls in, and waits for the ones running. Never from inside one of them
    pub fn close_and_wait(&self) {
        let mut s = crate::lock(&self.state);
        s.alive = false;
        while s.active > 0 {
            s = self.idle.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        let mut s = crate::lock(&self.0.state);
        s.active -= 1;
        if s.active == 0 && !s.alive {
            self.0.idle.notify_all();
        }
    }
}

/// A running plugin, as its host functions see it (their `ctx`).
///
/// Its locks: `people` comes first, then at most one of the leaves (`hotkeys`, `viewer`, `review`,
/// `tiles`, `choices`, `sound`), and never `people` with a leaf held. Both are held together only
/// where a leaf's change has to be for the account `people` says is shown. None of them is held over
/// a call into the plugin, waiting for a thread or a file, or the drop of a hotkey's `Binding`.
pub struct HostCtx {
    pub id: String,
    /// Closed once the plugin is stopping: late web answers aren't passed on, and stopping waits for
    /// the calls that run
    gate: CallGate,
    /// Sites its web requests may reach (from its table, once it's loaded)
    pub hosts: OnceLock<Vec<String>>,
    /// Its manifest's name
    pub(crate) name: OnceLock<String>,
    pub(crate) preview_rows: bool,
    pub(crate) people: Mutex<crate::plugins::people::People>,
    pub(crate) hotkeys: Mutex<crate::plugins::services::hotkeys::Hotkeys>,
    pub(crate) viewer: Mutex<Option<crate::plugins::services::viewer::Viewer>>,
    pub(crate) review: Mutex<Option<crate::plugins::services::review::Review>>,
    pub(crate) tiles: Mutex<crate::plugins::services::gifs::Tiles>,
    /// What it asked you to pick in a menu
    pub(crate) choices: Mutex<Option<crate::plugins::services::choices::Pending>>,
    pub(crate) sound: Mutex<crate::plugins::services::sounds::SoundState>,
    pub(crate) uses: Uses,
    /// When you last pressed one of its own buttons or menu items, until it's used up
    press: Mutex<Option<Press>>,
    /// When its buttons among Phoenix's own last came, went or changed in number
    moved: Mutex<Option<Instant>>,
    /// When you last ran a command of the plugin's
    ran: Mutex<Option<Instant>>,
    /// Questions asked since it started, or since you last pressed something of its (`Consent::bit`)
    pub(crate) asked: AtomicU8,
    /// What it may ask you for (`Consent::bit`)
    pub(crate) may_ask: AtomicU8,
    pub(crate) rest: crate::plugins::services::rest::State,
    inflight: AtomicUsize,
    /// It saved something on Phoenix's UI thread, said once
    said_slow: AtomicBool,
    /// What its icons set in vain, each said once: an icon may change many times a second
    pub(crate) said_icons: Mutex<std::collections::HashSet<String>>,
}

/// What Evi keeps only for plugins that use it. Each is counted once per plugin, until it stops.
#[derive(Default)]
pub(crate) struct Uses {
    stores: AtomicBool,
    friends: AtomicBool,
    unread: AtomicBool,
}

impl Uses {
    pub(crate) fn stores(&self) {
        if !self.stores.swap(true, Ordering::SeqCst) {
            crate::stores::start_use();
        }
    }
    fn friends(&self) {
        if !self.friends.swap(true, Ordering::SeqCst) {
            crate::discord::friends::start_use();
        }
    }
    pub(crate) fn unread(&self) {
        if !self.unread.swap(true, Ordering::SeqCst) {
            crate::native_ui::unread::start_use();
        }
    }

    /// Ends each use once, however often it's called. As a plugin stops, so that it's done on that
    /// thread and not on the one that drops the last `Arc` of it, which may be Phoenix's UI thread.
    pub(crate) fn end(&self) {
        if self.stores.swap(false, Ordering::SeqCst) {
            crate::stores::end_use();
        }
        if self.friends.swap(false, Ordering::SeqCst) {
            crate::discord::friends::end_use();
        }
        if self.unread.swap(false, Ordering::SeqCst) {
            crate::native_ui::unread::end_use();
        }
    }
}

impl Drop for Uses {
    fn drop(&mut self) {
        self.end();
    }
}

impl HostCtx {
    pub fn new(id: &str) -> Arc<HostCtx> {
        Self::with_rows(id, false)
    }

    pub(crate) fn with_rows(id: &str, preview_rows: bool) -> Arc<HostCtx> {
        Arc::new(HostCtx { preview_rows, id: id.to_string(), gate: CallGate::new(), hosts: OnceLock::new(), name: OnceLock::new(), people: Mutex::default(), hotkeys: Mutex::default(), viewer: Mutex::default(), review: Mutex::default(), tiles: Mutex::default(), choices: Mutex::default(), sound: Mutex::default(), uses: Uses::default(), press: Mutex::new(None), moved: Mutex::new(None), ran: Mutex::new(None), asked: AtomicU8::new(0), may_ask: AtomicU8::new(0), rest: Default::default(), inflight: AtomicUsize::new(0), said_slow: AtomicBool::new(false), said_icons: Mutex::default() })
    }
}

/// What the thing you pressed was about, as Evi knows it: never by the plugin's word
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Subject {
    Person(u64),
    Channel(u64),
}

/// What a plugin starts right after your press goes without a question of its own, within what you
/// allow it anyway, as long as the press says it all: a small change you see at once, or something
/// about the press's `Subject`. Otherwise Evi asks, naming what's meant.
struct Press {
    at: Instant,
    about: Option<Subject>,
}

/// How soon after your press a plugin has to act for it to be what you asked for
const PRESS_FOR: Duration = Duration::from_secs(1);

impl HostCtx {
    /// Whether the plugin runs: not once it's stopping
    pub fn is_alive(&self) -> bool {
        self.gate.is_alive()
    }

    /// For the time of one call into the plugin. None once it's stopping
    pub fn enter_call(&self) -> Option<CallGuard<'_>> {
        self.gate.enter()
    }

    /// No calls into the plugin from here on, and none running any more: its DLL can go
    pub fn stop_calls(&self) {
        self.gate.close_and_wait();
    }

    /// You pressed one of the plugin's own controls. Only Evi's input handling says so: nothing a
    /// plugin can call leads here.
    pub(crate) fn pressed(&self) {
        self.pressed_about(None);
    }

    pub(crate) fn pressed_about(&self, about: Option<Subject>) {
        *self.press.lock().unwrap_or_else(|e| e.into_inner()) = Some(Press { at: Instant::now(), about });
        self.asked.store(0, Ordering::Release);
        crate::plugins::services::rest::pressed(self);
    }

    /// You ran a command of the plugin's. That may open a window you type in, but it's no press: only those
    /// stand for a yes.
    pub(crate) fn ran_command(&self) {
        *self.ran.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        self.asked.store(0, Ordering::Release);
        crate::plugins::services::rest::pressed(self);
    }

    /// Whether you just asked for something, by a press or a command: a window that opens now is yours
    pub(crate) fn just_asked(&self) -> bool {
        let ran = *self.ran.lock().unwrap_or_else(|e| e.into_inner());
        let pressed = self.press.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|p| p.at);
        ran.max(pressed).is_some_and(|at| at.elapsed() < PRESS_FOR)
    }

    pub(crate) fn moved(&self) {
        *self.moved.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    /// Whether its buttons among Phoenix's own were there long enough for a click to be meant for them
    pub(crate) fn steady(&self) -> bool {
        self.moved.lock().unwrap_or_else(|e| e.into_inner()).is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
    }

    /// Whether you just did, once for each press
    pub(crate) fn take_press(&self) -> bool {
        self.take_press_about().is_some()
    }

    /// As `take_press`, with what it was about if Evi knows
    pub(crate) fn take_press_about(&self) -> Option<Option<Subject>> {
        self.press.lock().unwrap_or_else(|e| e.into_inner()).take().filter(|p| p.at.elapsed() < PRESS_FOR).map(|p| p.about)
    }

    #[cfg(test)]
    pub(crate) fn settle_for_tests(&self) {
        *crate::lock(&self.moved) = None;
    }

    #[cfg(test)]
    pub(crate) fn age_press(&self, by: Duration) {
        let mut press = crate::lock(&self.press);
        *press = press.take().and_then(|p| Some(Press { at: p.at.checked_sub(by)?, ..p }));
    }
}

/// The table handed to a plugin; `ctx` must outlive it (the plugin's `Loaded` keeps both)
pub fn table(ctx: &Arc<HostCtx>) -> Box<Host> {
    Box::new(Host {
        abi: ABI,
        size: std::mem::size_of::<Host>() as u32,
        ctx: Arc::as_ptr(ctx) as *mut c_void,
        log: h_log,
        refresh: h_refresh,
        local_minutes: h_local_minutes,
        utc_offset: h_utc_offset,
        has: h_has,
        me: h_me,
        here: h_here,
        load: h_load,
        save: h_save,
        fetch: h_fetch,
        replace: h_replace,
        message: h_message,
        dispatch: h_dispatch,
        keep_file: h_keep_file,
        file_url: h_file_url,
        timer: h_timer,
        lookup: h_lookup,
        notice: h_notice,
        discord: h_discord,
        voice: h_voice,
        compose: h_compose,
        show: h_show,
        extension: Some(h_extension),
    })
}

unsafe fn ctx<'a>(c: *mut c_void) -> &'a HostCtx {
    &*(c as *const HostCtx)
}

// ---- features -----------------------------------------------------------------------------------

/// Features that work on the Phoenix build running, as Evi sets up its hooks
static ABLE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Notes whether a feature (evi_plugin's `Feature::name`) works here
pub fn able(name: &'static str, ok: bool) {
    let mut g = ABLE.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|n| *n != name);
    if ok {
        g.push(name);
    }
}

fn able_has(name: &str) -> bool {
    ABLE.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|n| *n == name)
}

pub fn has(name: &str) -> bool {
    // With no page of Evi's in Phoenix's window, keys pressed there aren't seen, and marks and commands
    // are only in what Phoenix draws itself
    if !crate::sys::IN_WINDOW {
        match name {
            "ext.shortcuts" => return false,
            "ext.decorations" | "mark_slots" => return able_has("native_person_rows"),
            #[cfg(target_os = "linux")]
            "ext.commands" => return crate::native_commands::available(),
            _ => {}
        }
    }
    // Evi's own host surfaces (or surfaces registered before post-first-frame scans complete)
    if matches!(
        name,
        "storage"
            | "fetch"
            | "timers"
            | "text_options"
            | "extensions_v1"
            | "ext.decorations"
            | "mark_slots"
            | "ext.storage"
            | "ext.settings"
            | "ext.gateway"
            | "ext.menus"
            | "ext.system"
            | "ext.messages"
            | "ext.shortcuts"
            | "ext.global_shortcuts"
            | "ext.sounds"
            | "ext.appearance"
            | "ext.http"
            | "ext.commands"
            | "ext.media"
            | "ext.voice"
            | "ext.views"
            | "fields_v1"
            | "toasts"
            | "sounds"
            | "system_notices"
            | "dialogs"
            | "stores"
            | "ext.stores"
            | "history"
            | "ext.history"
            | "inter_plugin"
            | "row_popups"
    ) {
        return true;
    }
    match name {
        "ext.dms" => crate::native_ui::sidebar::available() || crate::native_ui::channels::available() || able_has(name),
        "compose" | "ext.composer" => crate::native_ui::compose::available(),
        "ext.on_screen" => crate::native_ui::entries::able() || able_has(name),
        "discord_ops" | "ext.discord_ops" => {
            crate::native_ui::discord_ops::available()
                || crate::native_ui::quests::available()
                || crate::native_ui::client_ops::can_status()
                || crate::native_ui::rest::available()
                || able_has(name)
        }
        "identify_properties" => crate::native_ui::identify::available() || able_has(name),
        // Told for the account shown, which the gateway names
        "channel_select" | "drafts" | "voice_select" => able_has(name) && able_has("gateway"),
        "voice" => crate::native_ui::client_ops::available() && able_has("gateway"),
        "messages" => crate::messages::works() || able_has(name),
        "files" => crate::media::port().is_some() || able_has(name),
        _ => able_has(name),
    }
}

/// Every feature and whether it works (for the log and the build check)
pub fn features() -> Vec<(&'static str, bool)> {
    evi_plugin::Feature::ALL.iter().map(|f| (f.name(), has(f.name()))).collect()
}

// ---- the basics ---------------------------------------------------------------------------------

unsafe extern "C" fn h_log(c: *mut c_void, line: Str) {
    log(&format!("{}: {}", ctx(c).id, line.get()));
    if crate::plugins::says_crashed(line.get()) {
        crate::plugins::has_crashed(&ctx(c).id);
    }
}

unsafe extern "C" fn h_refresh(_: *mut c_void) {
    crate::plugins::changed();
    crate::render::wake();
    // It hands the chat's marks to Phoenix
    crate::pages::wake();
}


unsafe extern "C" fn h_local_minutes(_: *mut c_void) -> i32 {
    crate::sys::local_minutes()
}

unsafe extern "C" fn h_utc_offset(_: *mut c_void) -> i32 {
    crate::sys::utc_offset()
}

/// A timer (timers.rs): `u64::MAX` forgets it
unsafe extern "C" fn h_timer(c: *mut c_void, id: Str, after_ms: u64) -> bool {
    let id = id.get();
    !id.is_empty() && crate::timers::set(&ctx(c).id, id, after_ms)
}

/// Account-scoped lookup backed by native stores (SQLite + live gateway) with row-label fallback.
unsafe extern "C" fn h_lookup(c: *mut c_void, kind: Str, id: Str, sink: *mut c_void, push: Sink) -> bool {
    ctx(c).uses.stores();
    let Some(value) = crate::stores::legacy_lookup(kind.get(), id.get()) else { return false };
    push(sink, Str::new(&value));
    true
}
unsafe extern "C" fn h_notice(c: *mut c_void, line: Str) -> bool {
    let mut parts = line.get().split(evi_plugin::LABEL_SEP);
    match parts.next() {
        Some("toast") => {
            let (Some(tone), Some(_icon), Some(text)) = (parts.next(), parts.next(), parts.next()) else { return false };
            crate::notices::plugin(&ctx(c).id, text, "", tone, false)
        }
        Some("sound") => {
            let Some(name) = parts.next() else { return false };
            !name.is_empty() && crate::plugins::services::sounds::play(&ctx(c).id)
        }
        Some("system") => {
            let (Some(title), Some(text)) = (parts.next(), parts.next()) else { return false };
            crate::notices::system::show(&ctx(c).id, title, text)
        }
        Some("status") => {
            let (Some(tone), Some(ms), Some(text)) = (parts.next(), parts.next(), parts.next()) else { return false };
            ms.parse().is_ok_and(|ms| crate::notices::status(&ctx(c).id, text, tone, ms))
        }
        Some("play") => {
            let (Some(name), Some(volume)) = (parts.next(), parts.next()) else { return false };
            crate::sounds::play(&ctx(c).id, name, volume)
        }
        Some("person") => {
            let (Some(user), Some(tag), Some(title), Some(text)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return false };
            crate::notices::system::person(&ctx(c).id, user, tag, title, text, parts.next() == Some("1"))
        }
        Some("only_you") => {
            let (Some(channel), Some(text)) = (parts.next(), parts.next()) else { return false };
            channel.parse().is_ok_and(|channel| crate::native_commands::only_you(channel, text).is_ok())
        }
        _ => false,
    }
}

unsafe extern "C" fn h_extension(c: *mut c_void, request: Str, sink: *mut c_void, push: Sink) {
    // Any extension call: the online count needs the presences Discord sends at sign-in
    ctx(c).uses.friends();
    let ptr = c.cast::<HostCtx>();
    Arc::increment_strong_count(ptr);
    let answer = crate::plugins::services::exchange(&Arc::from_raw(ptr), request.get());
    push(sink, Str::new(&answer));
}
unsafe extern "C" fn h_discord(c: *mut c_void, req: *const RawRequest, user: *mut c_void, done: FetchDone) -> bool {
    if req.is_null() || !has("discord") {
        return false;
    }
    let ptr = c.cast::<HostCtx>();
    Arc::increment_strong_count(ptr);
    crate::plugins::services::rest::request(&Arc::from_raw(ptr), &*req, user, done)
}
// Evi doesn't mute you or write in the message box yet: both went through Phoenix's accessibility
// tree, which costs every frame once it's asked for (pages.rs)
unsafe extern "C" fn h_voice(c: *mut c_void, line: Str) -> bool {
    use crate::plugins::services::voice;
    let Some(change) = voice::Change::parse(line.get()) else { return false };
    let ptr = c.cast::<HostCtx>();
    Arc::increment_strong_count(ptr);
    voice::request(&Arc::from_raw(ptr), change)
}
unsafe extern "C" fn h_compose(c: *mut c_void, text: Str, all: bool) -> bool {
    let ptr = c.cast::<HostCtx>();
    Arc::increment_strong_count(ptr);
    let ctx = Arc::from_raw(ptr);
    crate::plugins::services::compose::request(&ctx, None, text.get(), all).is_ok()
}
unsafe extern "C" fn h_show(c: *mut c_void, id: Str, open: bool) -> bool {
    crate::ui::dialogs::show(&ctx(c).id, id.get(), open)
}

unsafe extern "C" fn h_has(c: *mut c_void, name: Str) -> bool {
    let name = name.get();
    // Asked while a plugin starts, so the store has what READY brings
    if matches!(name, "stores" | "ext.stores" | "lookup") {
        ctx(c).uses.stores();
    }
    let looked_for = match name {
        "identify_properties" => Some("native_identify"),
        "channel_select" => Some("channel_select"),
        "drafts" => Some("drafts"),
        "voice_select" => Some("voice_select"),
        "voice" => Some("native_voice_ops"),
        // Its other operations are in by then
        "discord_ops" | "ext.discord_ops" if !has(name) => Some("native_status_ops"),
        "discord" | "requests" | "sending" => Some("native_requests"),
        _ => None,
    };
    if let Some(integration) = looked_for {
        crate::native_ui::asked(&ctx(c).id, integration);
        // Messages, custom statuses and Spotify need only this one
        if integration == "native_status_ops" {
            crate::native_ui::asked(&ctx(c).id, "native_rest");
        }
    }
    if name == "voice" && has(name) {
        crate::plugins::services::voice::VOICE.may_ask(ctx(c));
    }
    has(name) || (ctx(c).preview_rows && evi_plugin::Place::ALL.iter().any(|p| p.feature().name() == name))
}

unsafe extern "C" fn h_me(_: *mut c_void, sink: *mut c_void, push: Sink) {
    if let Some(me) = crate::discord::me() {
        push(sink, Str::new(&me));
    }
}

unsafe extern "C" fn h_here(_: *mut c_void, sink: *mut c_void, push: Sink) {
    if let Some((channel, home)) = crate::pages::here() {
        let guild = crate::discord::guild_of(&channel);
        // A server's channel when the gateway named its server; a DM when Home is selected
        let kind = match (&guild, home) {
            (Some(_), _) => "server",
            (None, _) if channel.parse().is_ok_and(|id| crate::discord::private_channel(id,None)) => "dm",
            (None, Some(true)) => "dm",
            (None, Some(false)) => "server",
            (None, None) => "",
        };
        push(sink, Str::new(&channel));
        push(sink, Str::new(guild.as_deref().unwrap_or("")));
        push(sink, Str::new(kind));
    }
}

// ---- events of a plugin's own, and kept files ----------------------------------------------------

/// Events plugins may send Phoenix
const DISPATCHABLE: [&str; 4] = ["MESSAGE_CREATE", "MESSAGE_UPDATE", "MESSAGE_DELETE", "MESSAGE_DELETE_BULK"];

/// A plugin's event (`{"t":...,"d":{...}}`) to Phoenix: (name, data)
pub fn dispatch_parts(json: &str) -> Result<(String, String), String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("not JSON: {e}"))?;
    let t = v.get("t").and_then(|t| t.as_str()).ok_or("no \"t\"")?;
    if !DISPATCHABLE.contains(&t) {
        return Err(format!("plugins can't send {t}"));
    }
    let d = v.get("d").filter(|d| d.is_object()).ok_or("no \"d\" object")?;
    Ok((t.to_string(), d.to_string()))
}

unsafe extern "C" fn h_dispatch(c: *mut c_void, json: Str) -> bool {
    let c = ctx(c);
    let r = dispatch_parts(json.get()).and_then(|(t, d)| crate::inject::dispatch(crate::discord::me().as_deref(), &t, &d).map(|()| t));
    match r {
        Ok(t) => {
            log(&format!("{}: sent Phoenix {t}", c.id));
            true
        }
        Err(e) => {
            log(&format!("{}: couldn't send Phoenix an event: {e}", c.id));
            false
        }
    }
}

/// A file written while Phoenix draws holds up the chat: said once per plugin, for its author
fn saving(c: &HostCtx) {
    if crate::cost::on_ui_thread() && !c.said_slow.swap(true, Ordering::Relaxed) {
        log(&format!("{}: saves on Phoenix's UI thread, so the chat waits for the disk; a timer wouldn't", c.id));
    }
}

unsafe extern "C" fn h_keep_file(c: *mut c_void, name: Str, data: Bytes) -> bool {
    let c = ctx(c);
    saving(c);
    let data = if data.ptr.is_null() { None } else { Some(data.get()) };
    match crate::media::keep(&c.id, name.get(), data) {
        Ok(()) => true,
        Err(e) => {
            log(&format!("{}: couldn't keep {:?}: {e}", c.id, name.get()));
            false
        }
    }
}

unsafe extern "C" fn h_file_url(c: *mut c_void, name: Str, sink: *mut c_void, push: Sink) -> bool {
    match crate::media::url(&ctx(c).id, name.get()) {
        Some(u) => {
            push(sink, Str::new(&u));
            true
        }
        None => false,
    }
}

// ---- storage ------------------------------------------------------------------------------------

/// Largest value, and most one plugin keeps in all
const MAX_VALUE: usize = 8 << 20;
const MAX_TOTAL: u64 = 64 << 20;

/// A plugin's storage folder: `phoenix-data\<id>` in Evi's data folder
pub fn data_dir(id: &str) -> Option<PathBuf> {
    if id.is_empty() || id.contains(['/', '\\', '.', ':']) {
        return None;
    }
    Some(crate::data::dir().join("phoenix-data").join(id))
}

/// A key's file: its bytes in hex, so any key is a safe file name (no reserved names, no two keys
/// differing only in case landing in one file)
fn key_file(key: &str) -> Option<String> {
    if key.is_empty() || key.len() > 64 {
        return None;
    }
    Some(key.bytes().map(|b| format!("{b:02x}")).collect())
}

pub fn load(id: &str, key: &str) -> Option<String> {
    let path = data_dir(id)?.join(key_file(key)?);
    let bytes = crate::data::read_file(&path, MAX_VALUE as u64).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Saves a value (None forgets it). The file is written whole and then swapped in, so a crash
/// leaves the old value or the new one, never half of one.
pub fn save(id: &str, key: &str, value: Option<&str>) -> Result<(), String> {
    let dir = data_dir(id).ok_or("no storage for that plugin")?;
    let name = key_file(key).ok_or("keys are 1 to 64 bytes")?;
    let path = dir.join(&name);
    let Some(value) = value else {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    };
    if value.len() > MAX_VALUE {
        return Err("values are 8 MB at most".into());
    }
    let others: u64 = std::fs::read_dir(&dir).map_or(0, |d| d.flatten().filter(|e| e.file_name() != *name).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum());
    if others + value.len() as u64 > MAX_TOTAL {
        return Err("a plugin keeps 64 MB at most".into());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{name}.tmp"));
    std::fs::write(&tmp, value).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

unsafe extern "C" fn h_load(c: *mut c_void, key: Str, sink: *mut c_void, push: Sink) -> bool {
    match load(&ctx(c).id, key.get()) {
        Some(v) => {
            push(sink, Str::new(&v));
            true
        }
        None => false,
    }
}

unsafe extern "C" fn h_save(c: *mut c_void, key: Str, value: Str) -> bool {
    let c = ctx(c);
    saving(c);
    let value = if value.ptr.is_null() { None } else { Some(value.get()) };
    match save(&c.id, key.get(), value) {
        Ok(()) => true,
        Err(e) => {
            log(&format!("{}: couldn't save {:?}: {e}", c.id, key.get()));
            false
        }
    }
}

// ---- web requests -------------------------------------------------------------------------------

const MAX_BODY: u64 = 16 << 20;
const MAX_INFLIGHT: usize = 8;

/// The host of an https URL, lowercased, or why there isn't one Evi will reach
pub fn url_host(url: &str) -> Result<String, String> {
    let rest = url.get(..8).filter(|p| p.eq_ignore_ascii_case("https://")).map(|_| &url[8..]).ok_or("only https:// addresses")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err("no user names in addresses".into());
    }
    let host = match authority.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => authority,
    };
    if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.') {
        return Err("that isn't a site's name".into());
    }
    Ok(host.trim_end_matches('.').to_ascii_lowercase())
}

/// Whether a site is in a plugin's list: "api.example.com" itself, "*.example.com" that and every
/// site under it
pub fn allowed(hosts: &[String], host: &str) -> bool {
    hosts.iter().any(|h| match h.strip_prefix("*.") {
        Some(base) => host == base || host.ends_with(&format!(".{base}")),
        None => host == h,
    })
}

/// A plugin's `HOSTS`, as Evi reads it
pub fn parse_hosts(s: &str) -> Vec<String> {
    s.split(',').map(|h| h.trim().trim_end_matches('.').to_ascii_lowercase()).filter(|h| !h.is_empty()).collect()
}

struct Owned {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct Answer {
    status: u32,
    headers: String,
    body: Vec<u8>,
}

pub(crate) fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    // No redirects: a plugin sees the 3xx and its Location, and follows it with another request
    // (which is checked against its sites like the first)
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).redirects(0).user_agent("Evi").build())
}

pub(crate) fn image_bytes(ctx: &HostCtx, url: &str) -> Option<Vec<u8>> {
    let request = Owned { method: "GET".into(), url: url.into(), headers: vec![], body: vec![] };
    if refuse(ctx, &request).is_some() || !ctx.is_alive() { return None; }
    let response = run(&request).ok()?;
    (response.status == 200).then_some(response.body)
}

fn run(r: &Owned) -> Result<Answer, String> {
    let mut req = agent().request(&r.method, &r.url);
    for (k, v) in &r.headers {
        req = req.set(k, v);
    }
    let resp = match if r.body.is_empty() { req.call() } else { req.send_bytes(&r.body) } {
        Ok(resp) | Err(ureq::Error::Status(_, resp)) => resp,
        Err(e) => return Err(e.to_string()),
    };
    let status = resp.status() as u32;
    let mut headers = Vec::new();
    for name in resp.headers_names() {
        for v in resp.all(&name) {
            headers.push(format!("{name}: {v}"));
        }
    }
    let mut body = Vec::new();
    resp.into_reader().take(MAX_BODY + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
    if body.len() as u64 > MAX_BODY {
        return Err("the answer is over 16 MB".into());
    }
    Ok(Answer { status, headers: headers.join("\n"), body })
}

/// Checks a request against the plugin's limits; Some(why not) when Evi won't make it
fn refuse(c: &HostCtx, r: &Owned) -> Option<String> {
    if !matches!(r.method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD") {
        return Some(format!("{:?} isn't a method Evi sends", r.method));
    }
    let host = match url_host(&r.url) {
        Ok(h) => h,
        Err(e) => return Some(e),
    };
    if !allowed(c.hosts.get().map_or(&[][..], |h| h.as_slice()), &host) {
        return Some(format!("{host} isn't one of its sites (HOSTS)"));
    }
    None
}

// ---- rewriting gateway events -------------------------------------------------------------------

std::thread_local! {
    /// While plugins get a gateway event on this thread: Some, and a plugin's replacement goes in it
    static REPLACE: std::cell::RefCell<Option<Option<Vec<u8>>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` (one plugin's gateway callback) with `replace` allowed: what it replaced the event with
pub fn replacing(f: impl FnOnce()) -> Option<Vec<u8>> {
    REPLACE.with(|r| *r.borrow_mut() = Some(None));
    f();
    REPLACE.with(|r| r.borrow_mut().take().flatten())
}

unsafe extern "C" fn h_replace(_: *mut c_void, json: Str) -> bool {
    if !has("rewrite") {
        return false;
    }
    let v = json.get().as_bytes().to_vec();
    // A whole gateway message: an object naming its event
    if v.first() != Some(&b'{') || !v.windows(5).take(96).any(|w| w == b"\"t\":\"") {
        return false;
    }
    REPLACE.with(|r| match r.borrow_mut().as_mut() {
        Some(slot) => {
            *slot = Some(v);
            true
        }
        None => false,
    })
}

// ---- messages Phoenix has ----------------------------------------------------------------------

std::thread_local! {
    /// While plugins get a delete or an edit from Discord: the messages it's about, (channel, id).
    /// `message` looks up these and nothing else, so a plugin can't read your chats through it.
    static ABOUT: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The messages a gateway event from Discord is about, for `message`: a delete's, a bulk delete's
/// or an edit's (read before any plugin replaces the event, so a made-up one opens nothing)
pub fn messages_about(event: &str, buf: &[u8]) -> Vec<(String, String)> {
    if !matches!(event, "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK" | "MESSAGE_UPDATE") {
        return Vec::new();
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(buf) else { return Vec::new() };
    let d = &v["d"];
    let Some(channel) = d["channel_id"].as_str() else { return Vec::new() };
    let ids: Vec<&str> = match d["ids"].as_array() {
        Some(a) if event == "MESSAGE_DELETE_BULK" => a.iter().filter_map(|x| x.as_str()).collect(),
        _ => d["id"].as_str().into_iter().collect(),
    };
    ids.into_iter().map(|id| (channel.to_string(), id.to_string())).collect()
}

/// Runs `f` (plugins getting one gateway event) with `message` open to the messages it's about
pub fn with_messages<R>(about: Vec<(String, String)>, f: impl FnOnce() -> R) -> R {
    ABOUT.with(|a| *a.borrow_mut() = about);
    let r = crate::messages::together(f);
    ABOUT.with(|a| a.borrow_mut().clear());
    r
}

unsafe extern "C" fn h_message(c: *mut c_void, channel: Str, id: Str, sink: *mut c_void, push: Sink) -> bool {
    let (channel, id) = (channel.get(), id.get());
    if !ABOUT.with(|a| a.borrow().iter().any(|(c, i)| c == channel && i == id)) {
        log(&format!("{}: didn't get a message: only the one a delete or edit is about, while it handles it", ctx(c).id));
        return false;
    }
    match crate::messages::message(channel, id) {
        Some(v) => {
            push(sink, Str::new(&v));
            true
        }
        None => false,
    }
}

pub(crate) fn fetch_extension(ctx: &Arc<HostCtx>, tag: u32, request: evi_plugin::Request, hosts: Vec<String>) -> Result<(), evi_plugin::extensions::Error> {
    use evi_plugin::extensions::Error;
    let ticket = crate::plugins::services::Ticket::capture(ctx)?;
    let dest = url_host(&request.url).map_err(|_| Error::Refused)?;
    if !allowed(&hosts, &dest) || request.headers.iter().any(|(k, v)| {
        k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || v.contains(['\r','\n','\0'])
            || matches!(k.to_ascii_lowercase().as_str(), "host" | "content-length" | "transfer-encoding" | "connection")
    }) { return Err(Error::Refused); }
    let owned = Owned { method: request.method, url: request.url, headers: request.headers, body: request.body };
    if refuse(ctx, &owned).is_some() { return Err(Error::Refused); }
    if ctx.inflight.fetch_add(1, Ordering::SeqCst) >= MAX_INFLIGHT {
        ctx.inflight.fetch_sub(1, Ordering::SeqCst);
        return Err(Error::Refused);
    }
    let hc = ctx.clone();
    let job = std::thread::Builder::new().name(format!("evi fetch {}", hc.id)).spawn(move || {
        // JSON encodes each byte separately. Leave larger files to the binary fetch callback.
        let answer = run(&owned).map_err(Error::Failed).and_then(|a| {
            if a.body.len() > 256 * 1024 { return Err(Error::Failed("use fetch for responses over 256 KiB".into())); }
            let headers: Vec<_> = a.headers.lines().filter_map(|line| line.split_once(": ")).collect();
            Ok(serde_json::json!({"status":a.status,"headers":headers,"body":a.body}))
        });
        hc.inflight.fetch_sub(1, Ordering::SeqCst);
        crate::plugins::services::complete(&hc, ticket, tag, answer);
    });
    job.map(|_| ()).map_err(|e| {
        ctx.inflight.fetch_sub(1, Ordering::SeqCst);
        Error::Failed(e.to_string())
    })
}

unsafe extern "C" fn h_fetch(c: *mut c_void, req: *const RawRequest, user: *mut c_void, done: FetchDone) -> bool {
    let ptr = c as *const HostCtx;
    let hc = ctx(c);
    if req.is_null() {
        return false;
    }
    let r = &*req;
    let owned = Owned {
        method: r.method.get().to_ascii_uppercase(),
        url: r.url.get().to_string(),
        headers: r.headers.get().lines().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).filter(|(k, _)| !k.is_empty()).collect(),
        body: r.body.get().to_vec(),
    };
    if let Some(why) = refuse(hc, &owned) {
        log(&format!("{}: didn't fetch {}: {why}", hc.id, owned.url));
        return false;
    }
    if hc.inflight.fetch_add(1, Ordering::SeqCst) >= MAX_INFLIGHT {
        hc.inflight.fetch_sub(1, Ordering::SeqCst);
        log(&format!("{}: didn't fetch {}: {MAX_INFLIGHT} requests are already on their way", hc.id, owned.url));
        return false;
    }
    // The plugin's `Loaded` holds the Arc while it runs; this thread holds one more
    Arc::increment_strong_count(ptr);
    let hc: Arc<HostCtx> = Arc::from_raw(ptr);
    let user = user as usize;
    let spawned = std::thread::Builder::new().name(format!("evi fetch {}", hc.id)).spawn({
        let hc = hc.clone();
        move || {
            let answer = run(&owned);
            let error = answer.as_ref().err().cloned().unwrap_or_default();
            let raw = match &answer {
                Ok(a) => RawResponse { status: a.status, error: Str::new(""), headers: Str::new(&a.headers), body: Bytes::new(&a.body) },
                Err(_) => RawResponse { status: 0, error: Str::new(&error), headers: Str::new(""), body: Bytes::new(&[]) },
            };
            if let Some(_call) = hc.enter_call() {
                crate::plugins::answered(&hc.id, || done(user as *mut c_void, &raw));
            }
            hc.inflight.fetch_sub(1, Ordering::SeqCst);
        }
    });
    if spawned.is_err() {
        hc.inflight.fetch_sub(1, Ordering::SeqCst);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(url_host("https://API.Example.com:8443/x?y#z").as_deref(), Ok("api.example.com"));
        assert!(url_host("http://example.com").is_err());
        assert!(url_host("https://user@example.com/").is_err());
        assert!(url_host("https://exa mple.com/").is_err());
        assert!(url_host("https:///x").is_err());
        let list = parse_hosts(" api.example.com, *.cdn.example.org ,");
        assert!(allowed(&list, "api.example.com"));
        assert!(!allowed(&list, "example.com"));
        assert!(!allowed(&list, "evilapi.example.com"));
        assert!(allowed(&list, "cdn.example.org"));
        assert!(allowed(&list, "a.b.cdn.example.org"));
        assert!(!allowed(&list, "xcdn.example.org"));
        assert!(!allowed(&[], "api.example.com"));
    }

    unsafe extern "C" fn push(sink: *mut c_void, s: Str) {
        (*(sink as *mut Vec<String>)).push(s.get().to_string());
    }
    unsafe extern "C" fn never(_: *mut c_void, _: *const RawResponse) {
        panic!("a refused request was answered");
    }

    #[test]
    fn through_the_table() {
        // A scratch APPDATA (the store test moves it too, so they take turns)
        let tmp = std::env::temp_dir().join(format!("evi-host-test-{}", std::process::id()));
        let _env = crate::data::EnvGuard::set(&[("APPDATA", tmp.as_path())]);
        let _ = std::fs::remove_dir_all(&tmp);
        let id = "evi-host-test";
        let ctx = HostCtx::new(id);
        let _ = ctx.hosts.set(parse_hosts("api.example.com"));
        let t = table(&ctx);
        unsafe {
            let mut out: Vec<String> = Vec::new();
            let sink = &mut out as *mut Vec<String> as *mut c_void;
            assert!(!(t.load)(t.ctx, Str::new("k"), sink, push));
            assert!((t.save)(t.ctx, Str::new("k"), Str::new("one")));
            assert!((t.save)(t.ctx, Str::new("k"), Str::new("two")));
            assert!((t.load)(t.ctx, Str::new("k"), sink, push));
            assert_eq!(out, ["two"]);
            assert!(!(t.save)(t.ctx, Str::new(""), Str::new("x")));
            assert!((t.save)(t.ctx, Str::new("k"), Str { ptr: std::ptr::null(), len: 0 }));
            assert!(!(t.load)(t.ctx, Str::new("k"), sink, push));
            // Refused before anything is sent: not https, not its site
            for url in ["http://api.example.com/", "https://example.org/", "https://api.example.com.evil.net/"] {
                let req = RawRequest { method: Str::new("GET"), url: Str::new(url), headers: Str::new(""), body: Bytes::new(&[]) };
                assert!(!(t.fetch)(t.ctx, &req, std::ptr::null_mut(), never), "{url}");
            }
            assert!((t.has)(t.ctx, Str::new("storage")));
            // Messages: only the one the event being handled is about
            assert!(!(t.message)(t.ctx, Str::new("5"), Str::new("901"), sink, push));
            let about = messages_about("MESSAGE_DELETE_BULK", br#"{"t":"MESSAGE_DELETE_BULK","d":{"ids":["901","902"],"channel_id":"5"}}"#);
            assert_eq!(about, [("5".to_string(), "901".to_string()), ("5".into(), "902".into())]);
            assert_eq!(messages_about("MESSAGE_UPDATE", br#"{"t":"MESSAGE_UPDATE","d":{"id":"9","channel_id":"5","message_reference":{"message_id":"8","channel_id":"6"}}}"#), [("5".to_string(), "9".to_string())]);
            assert!(messages_about("MESSAGE_CREATE", br#"{"t":"MESSAGE_CREATE","d":{"id":"9","channel_id":"5"}}"#).is_empty());
            with_messages(about, || {
                ABOUT.with(|a| assert!(a.borrow().iter().any(|(c, i)| c == "5" && i == "902")));
                assert!(!(t.message)(t.ctx, Str::new("5"), Str::new("903"), sink, push));
                assert!(!(t.message)(t.ctx, Str::new("6"), Str::new("901"), sink, push));
            });
            ABOUT.with(|a| assert!(a.borrow().is_empty()));
            assert!(!(t.has)(t.ctx, Str::new("teleport")));
        }
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn stopping_waits_for_calls_and_lets_none_in() {
        let gate = CallGate::new();
        let call = gate.enter().expect("it runs");
        drop(gate.enter().expect("a call inside another"));
        std::thread::scope(|s| {
            let stopping = s.spawn(|| gate.close_and_wait());
            while gate.is_alive() {
                std::thread::yield_now();
            }
            // The call that's running makes another one: turned away, not left waiting for itself
            assert!(gate.enter().is_none());
            assert!(!stopping.is_finished(), "a call still runs");
            drop(call);
            stopping.join().unwrap();
        });
        assert!(gate.enter().is_none() && !gate.is_alive());
    }

    #[test]
    fn an_image_being_worked_on_holds_up_nothing_else() {
        let ctx = HostCtx::new("leaf-locks");
        let _viewer = ctx.viewer.lock().unwrap();
        assert!(ctx.people.try_lock().is_ok());
        assert!(ctx.review.try_lock().is_ok() && ctx.hotkeys.try_lock().is_ok());
        assert!(ctx.tiles.try_lock().is_ok() && ctx.choices.try_lock().is_ok() && ctx.sound.try_lock().is_ok());
    }

    #[test]
    fn keys() {
        assert_eq!(key_file("Ab").as_deref(), Some("4162"));
        assert_ne!(key_file("a"), key_file("A"));
        assert_eq!(key_file("con").as_deref(), Some("636f6e"));
        assert!(key_file("").is_none());
        assert!(key_file(&"x".repeat(65)).is_none());
        assert!(data_dir("../x").is_none());
        assert!(data_dir("message-logger").is_some());
    }
}
