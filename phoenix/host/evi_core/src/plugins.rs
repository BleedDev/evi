//! Plugins on Phoenix: Rust DLLs written against `evi_plugin`, loaded while Phoenix runs and unloaded
//! the moment they're switched off.
//!
//! They live in `%APPDATA%\Evi\phoenix-plugins\<id>\` (a `manifest.json` and the DLL it names), apart
//! from Evi's JavaScript plugins for Discord's desktop app. Their settings are the same
//! `plugins.<id>` entries in settings.json, so a plugin on both apps shares them.
//!
//! Evi owns every hook in Phoenix. A plugin only answers what Evi passes on: gateway events it asked
//! for (gateway.rs), its settings, and drawing over chat messages it asked to have found (uia.rs,
//! render.rs). The plugin list isn't locked while a call runs: each call goes through the plugin's
//! `CallGate` (`Loaded::enter`), and unloading waits for those running before the DLL goes.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use evi_plugin::{Colour as PColour, Host, RawCanvas, RawMessage, Rect as PRect, Str, TextStyle as PStyle, Vtable, ABI};
use serde_json::Value;
use windows::core::{HSTRING, PCSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub(crate) mod people;
pub(crate) mod registry;
mod reload;
pub(crate) mod services;

use crate::host::HostCtx;
use crate::log;
use crate::paint::{Colour, Rect};
use crate::ui::{ts, Ui};

/// An installed plugin's manifest
#[derive(Clone, Debug)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub authors: Vec<String>,
    pub enabled_by_default: bool,
    pub changelog: Vec<(String, Vec<String>)>,
    pub dll: PathBuf,
}

struct Loaded {
    id: String,
    /// The file it was loaded from: an update names a new one, and the plugin is swapped
    dll: PathBuf,
    module: HMODULE,
    /// Its DLL may be gone unless a call is under way: only `enter` gives it out, but for starting
    /// and stopping the plugin
    vt: *const Vtable,
    events: Vec<String>,
    /// The settings JSON last passed on, so unchanged settings aren't sent again (its own lock, so
    /// passing settings on never waits for a plugin's call to finish)
    settings: Mutex<String>,
    /// Owned here so its pointer stays valid as long as the plugin
    _host: Box<Host>,
    ctx: Arc<HostCtx>,
}

// The plugin promises Send + Sync (evi_plugin's trait bounds); the pointers are its own
unsafe impl Send for Loaded {}
unsafe impl Sync for Loaded {}

impl Loaded {
    /// The plugin's table for a call into it, which lasts until the guard is dropped. None once it's
    /// stopping.
    fn enter(&self) -> Option<(crate::host::CallGuard<'_>, *const Vtable)> {
        let guard = self.ctx.enter_call()?;
        Some((guard, self.vt))
    }
}

/// Never held over a call into a plugin: those go over a `snapshot`
static LOADED: RwLock<Vec<Arc<Loaded>>> = RwLock::new(Vec::new());

/// The running plugins as they are now
fn snapshot() -> Vec<Arc<Loaded>> {
    LOADED.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The same without waiting: None while the list is being changed
fn try_snapshot() -> Option<Vec<Arc<Loaded>>> {
    match LOADED.try_read() {
        Ok(g) => Some(g.clone()),
        Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner().clone()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

fn by_id(id: &str) -> Option<Arc<Loaded>> {
    LOADED.read().unwrap_or_else(|e| e.into_inner()).iter().find(|l| l.id == id).cloned()
}

/// `by_id` without waiting: also None while that can't be told
fn try_by_id(id: &str) -> Option<Arc<Loaded>> {
    try_snapshot()?.into_iter().find(|l| l.id == id)
}

fn by_ctx(ctx: &HostCtx) -> Option<Arc<Loaded>> {
    LOADED.read().unwrap_or_else(|e| e.into_inner()).iter().find(|l| std::ptr::eq(ctx, &*l.ctx)).cloned()
}

// ---- calls into plugins ---------------------------------------------------------------------------

/// Running plugins by their table, for the log
static NAMES: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());

fn name_of(vt: *const Vtable) -> String {
    let g = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    g.iter().find(|n| n.0 == vt as usize).map_or_else(|| "a plugin".into(), |n| n.1.clone())
}

/// A call into a plugin this long is logged: starting and stopping plugins waits for it, and so
/// does whatever Discord sends next
const LONG: Duration = Duration::from_secs(2);

/// Whose code a call runs
#[derive(Clone, PartialEq)]
enum Who {
    /// By its table: no name is looked up until there's something to say
    Table(usize),
    Id(String),
}

impl Who {
    fn name(&self) -> String {
        match self {
            Who::Table(vt) => name_of(*vt as *const Vtable),
            Who::Id(id) => id.clone(),
        }
    }
}

struct Running {
    number: u64,
    who: Who,
    what: &'static str,
    since: Instant,
    said: bool,
}
/// Calls under way, but the UI thread's: those are timed only
static RUNNING: Mutex<Vec<Running>> = Mutex::new(Vec::new());

/// Runs a call into a plugin (`what`, for the log), timed
fn called<R>(vt: *const Vtable, what: &'static str, f: impl FnOnce() -> R) -> R {
    called_by(Who::Table(vt as usize), what, f)
}

/// Hands a plugin the answer to a web request (host.rs, on the request's thread). Stopping the
/// plugin waits for it
pub(crate) fn answered(id: &str, f: impl FnOnce()) {
    called_by(Who::Id(id.to_string()), "web answer", f);
    changed();
}

fn called_by<R>(who: Who, what: &'static str, f: impl FnOnce() -> R) -> R {
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let since = Instant::now();
    let number = (!crate::cost::on_ui_thread()).then(|| {
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).push(Running { number, who: who.clone(), what, since, said: false });
        number
    });
    let r = f();
    let took = since.elapsed();
    if let Some(number) = number {
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.number != number);
    }
    crate::cost::plugin_call(took.as_micros() as u64, what, || who.name());
    if took >= LONG {
        log(&format!("plugins: {} took {:.1} s in its {what}", who.name(), took.as_secs_f64()));
    }
    r
}

/// Says which calls into plugins hang, from a thread that never calls one itself: a stuck plugin
/// can't keep it quiet
pub(crate) fn watch() {
    let _ = std::thread::Builder::new().name("evi watch".into()).spawn(|| loop {
        std::thread::sleep(Duration::from_secs(1));
        say_stuck();
    });
    reload::start();
}

/// A call into a plugin has been running a while. It may hold the plugin's own lock, which reading
/// its marks would wait for
fn busy_plugin() -> bool {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|c| c.since.elapsed() >= Duration::from_secs(1))
}

/// Says once which calls into plugins haven't come back in a while
fn say_stuck() {
    let stuck: Vec<(Who, &str)> = {
        let mut g = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        g.iter_mut().filter(|c| !c.said && c.since.elapsed() >= LONG).map(|c| {
            c.said = true;
            (c.who.clone(), c.what)
        }).collect()
    };
    for (who, what) in stuck {
        log(&format!("plugins: {} hasn't finished its {what} after 2 s", who.name()));
    }
}

// ---- plugins that crashed -------------------------------------------------------------------------

/// Running plugins that stopped after a crash (the SDK calls nothing in them any more), until
/// they're started again
static CRASHED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What the SDK logs for a plugin (`Boxed::guard`) when it caught a crash in it
pub(crate) fn says_crashed(line: &str) -> bool {
    line.starts_with("stopped after a crash in ")
}

/// A plugin crashed: its row says so, and evi.rest hears its id and version (once per run)
pub(crate) fn has_crashed(id: &str) {
    {
        let mut g = CRASHED.lock().unwrap_or_else(|e| e.into_inner());
        if g.iter().any(|c| c == id) {
            return;
        }
        g.push(id.to_string());
    }
    changed();
    crate::render::wake();
    if cfg!(test) {
        return;
    }
    // Not here: this is inside the plugin's call, maybe on Phoenix's UI thread
    let id = id.to_string();
    std::thread::spawn(move || {
        if let Some(p) = installed().into_iter().find(|p| p.id == id) {
            crate::pulls::report(&p.id, &p.version, "crash", "");
        }
    });
}

pub fn crashed(id: &str) -> bool {
    crate::lock(&CRASHED).iter().any(|c| c == id)
}

/// Starts a plugin again after a crash, on a thread of its own (stopping waits for its calls)
pub fn restart(id: &str) {
    let id = id.to_string();
    std::thread::spawn(move || {
        log(&format!("plugins: starting {id} again"));
        unload(&id);
        resync();
    });
}

// ---- when to ask again ----------------------------------------------------------------------------

/// Goes up whenever what plugins mark in the chat may have changed. Counted, not a flag: an event's
/// thread and pages.rs both look at it, and neither may take a change away from the other.
static CHANGES: AtomicU64 = AtomicU64::new(1);
/// `CHANGES` just before the marks Phoenix has now were read
static MARKS_OF: AtomicU64 = AtomicU64::new(0);
/// When the marks were last read. Held while they're read and handed over, so an older answer
/// never lands on a newer one.
static MARKS_READ: Mutex<Option<Instant>> = Mutex::new(None);
/// Marks are read again after this long even if nothing said they changed
const MARKS_EVERY: Duration = Duration::from_secs(5);
/// Goes up whenever what plugins say about people may have changed (people.rs)
static ROWS: AtomicU64 = AtomicU64::new(0);

/// What plugins show may have changed: a plugin said so (`refresh`), started, stopped, or did
/// something that isn't a Discord event
pub(crate) fn changed() {
    CHANGES.fetch_add(1, Ordering::SeqCst);
    ROWS.fetch_add(1, Ordering::AcqRel);
}

/// Something changed that Phoenix's marks don't have yet
fn marks_behind() -> bool {
    CHANGES.load(Ordering::SeqCst) != MARKS_OF.load(Ordering::SeqCst)
}

/// Events that change marks without the plugin saying so: Message Logger reads its own lines back
/// from messages Phoenix loads, and an edit or a delete is marked before Phoenix draws it
fn changes_marks(event: &str) -> bool {
    matches!(event, "MESSAGE_UPDATE" | "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK" | "LOAD_MESSAGES_SUCCESS")
}

/// Whether pages.rs should read the marks now. Not while a plugin seems stuck: that thread does more
/// than this
pub(crate) fn marks_due() -> bool {
    (marks_behind() || MARKS_READ.try_lock().is_ok_and(|g| g.is_none_or(|at| at.elapsed() >= MARKS_EVERY))) && !busy_plugin()
}

/// Reads what plugins mark in the chat and hands it to Phoenix's patches (tint.rs, label.rs).
/// `wait`: for a plugin starting or stopping, else it's tried again soon
pub(crate) fn hand_over_marks(wait: bool) {
    let mut read = match MARKS_READ.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(_) if wait => MARKS_READ.lock().unwrap_or_else(|e| e.into_inner()),
        // An event is having them read right now
        Err(_) => return,
    };
    // Before they're read, so a change meanwhile is read next time
    let of = CHANGES.load(Ordering::SeqCst);
    crate::cost::time(&crate::cost::LISTS, || {
        // Not read isn't the same as nothing marked: what's shown stays
        let Some(lines) = reported(wait) else { return };
        let (_, tinted, labels, notes) = marks_in(lines);
        crate::tint::set(&tinted);
        crate::label::set(labels);
        crate::label::set_notes(notes);
        MARKS_OF.store(of, Ordering::SeqCst);
        *read = Some(Instant::now());
    });
}

pub fn dir() -> PathBuf {
    crate::data::dir().join("phoenix-plugins")
}

/// Every plugin installed for Phoenix
pub fn installed() -> Vec<Installed> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir()) else { return out };
    for e in entries.flatten() {
        let p = e.path();
        let Some(m) = std::fs::read_to_string(p.join("manifest.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
        let s = |k: &str| m.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let (id, dll) = (s("id"), s("dll"));
        if id.is_empty() || dll.is_empty() || dll.contains(['/', '\\']) || !p.join(&dll).is_file() {
            continue;
        }
        out.push(Installed {
            id,
            name: s("name"),
            description: s("description"),
            version: s("version"),
            authors: m.get("authors").and_then(|a| a.as_array()).map_or(Vec::new(), |a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()),
            enabled_by_default: m.get("enabledByDefault").and_then(|v| v.as_bool()).unwrap_or(false),
            changelog: m.get("changelog").and_then(|c| c.as_array()).map_or(Vec::new(), |c| {
                c.iter()
                    .filter_map(|e| Some((e.get("version")?.as_str()?.to_string(), e.get("notes")?.as_array()?.iter().filter_map(|n| n.as_str().map(String::from)).collect())))
                    .collect()
            }),
            dll: p.join(dll),
        });
    }
    out
}

/// Serializes plugin lifecycle operations (`load`, `unload`, `remove`, `sync`) outside `LOADED`.
static LIFECYCLE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Loads a plugin's DLL and starts it
pub fn load(id: &str, dll: &Path) -> Result<(), String> {
    load_with(id, dll, HostCtx::new(id))
}

pub(crate) fn load_with(id: &str, dll: &Path, ctx: Arc<HostCtx>) -> Result<(), String> {
    let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    load_locked(id, dll, ctx)
}

/// Puts it among the loaded ones; given back when it's there already
fn join(loaded: Loaded) -> Option<Loaded> {
    let ctx = loaded.ctx.clone();
    {
        let mut g = LOADED.write().unwrap_or_else(|e| e.into_inner());
        if g.iter().any(|l| l.id == loaded.id) {
            return Some(loaded);
        }
        g.push(Arc::new(loaded));
    }
    // What it registered as it was made was asked for before it was here
    services::refresh_frames(services::reads_frames(&ctx));
    None
}

fn load_locked(id: &str, dll: &Path, ctx: Arc<HostCtx>) -> Result<(), String> {
    if by_id(id).is_some() {
        return Ok(());
    }
    let loaded = unsafe {
        let module = LoadLibraryW(&HSTRING::from(dll.as_os_str())).map_err(|e| format!("couldn't load {}: {e}", dll.display()))?;
        let Some(entry) = GetProcAddress(module, PCSTR(b"evi_plugin\0".as_ptr())) else {
            let _ = FreeLibrary(module);
            return Err("it isn't an Evi plugin (no evi_plugin export)".into());
        };
        let entry: evi_plugin::Entry = std::mem::transmute(entry);
        let host = crate::host::table(&ctx);
        let vt = called_by(Who::Id(id.to_string()), "start", || entry(&*host));
        // Its table has at least what this interface family started with (it only grows)
        if vt.is_null() || (*vt).abi != ABI || !evi_plugin::covers((*vt).size, std::mem::offset_of!(Vtable, hosts), std::mem::size_of::<Str>()) {
            // An answer to what it asked for as it was made may be on its way
            ctx.stop_calls();
            if !vt.is_null() && (*vt).abi == ABI {
                called_by(Who::Id(id.to_string()), "stop", || ((*vt).stop)((*vt).state));
            }
            let _ = FreeLibrary(module);
            return Err(format!("it was made for another version of Evi (plugin API {})", if vt.is_null() { 0 } else { (*vt).abi }));
        }
        let events = (*vt).events.get().split(',').map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect();
        let hosts = crate::host::parse_hosts((*vt).hosts.get());
        if !hosts.is_empty() {
            log(&format!("plugins: {id} may reach {}", hosts.join(", ")));
        }
        let _ = ctx.hosts.set(hosts);
        if evi_plugin::covers((*vt).size, std::mem::offset_of!(Vtable, api), std::mem::size_of::<Str>()) {
            ctx.rest.declare(id, (*vt).api.get());
        }
        Loaded { id: id.to_string(), dll: dll.to_path_buf(), module, vt, events, settings: Mutex::default(), _host: host, ctx }
    };
    NAMES.lock().unwrap_or_else(|e| e.into_inner()).push((loaded.vt as usize, id.to_string()));
    if let Some(l) = join(loaded) {
        l.ctx.stop_calls();
        let dropped_hotkey = {
            let _people = crate::lock(&l.ctx.people);
            services::clear_leaves(&l.ctx)
        };
        drop(dropped_hotkey);
        unsafe {
            called(l.vt, "stop", || ((*l.vt).stop)((*l.vt).state));
            let _ = FreeLibrary(l.module);
        }
        forget_table(l.vt);
        return Ok(());
    }
    // A plugin enabled after READY must receive the already visible account too.
    let dropped_hotkey = by_id(id).and_then(|l| services::account(&l));
    drop(dropped_hotkey);
    // Its settings, noted now (they show while it's off too)
    let _ = ui(id);
    changed();
    log(&format!("plugins: started {id}"));
    crate::render::wake();
    Ok(())
}

/// The table is gone: another plugin's may land in its place
fn forget_table(vt: *const Vtable) {
    NAMES.lock().unwrap_or_else(|e| e.into_inner()).retain(|n| n.0 != vt as usize);
}

/// Stops a plugin and unloads its DLL (after any call into it has returned). It may be back soon
pub fn unload(id: &str) {
    let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    unload_locked(id, false);
}

/// How much is unread is another number (native_ui/unread.rs)
pub(crate) fn unread_changed() {
    services::notify_stores(&snapshot(), &[(evi_plugin::extensions::stores::StoreDomain::Unread, Vec::new(), false)], &[]);
}

/// `by_you`: you switched it off or removed it
fn unload_locked(id: &str, by_you: bool) {
    if !by_you {
        crate::cover::keep(id);
    }
    let l = {
        let mut g = LOADED.write().unwrap_or_else(|e| e.into_inner());
        let Some(i) = g.iter().position(|l| l.id == id) else { return };
        g.remove(i)
    };
    // Calls that run now finish first, and web answers still on their way stop here. Before what it
    // has is cleared: a call could still add a timer or a dialog
    l.ctx.stop_calls();
    let (had_sheet, dropped_hotkey) = {
        let people = crate::lock(&l.ctx.people);
        (services::appearance::has_sheet(&people), services::clear_leaves(&l.ctx))
    };
    drop(dropped_hotkey);
    services::invalidate_layout();
    services::native_menu::clear_plugin(id);
    services::history::cancel_plugin(id);
    services::refresh_frames(services::reads_frames(&l.ctx));
    crate::ui::dialogs::clear_plugin(id);
    crate::notices::clear_plugin(id);
    if had_sheet {
        services::appearance::changed();
    }
    if let Some(map) = crate::lock(&HAS_UI).as_mut() {
        map.remove(id);
    }
    crate::lock(&UI_CACHE).remove(id);
    crate::timers::forget(id);
    unsafe {
        called(l.vt, "stop", || ((*l.vt).stop)((*l.vt).state));
        let _ = FreeLibrary(l.module);
    }
    // Here, not where the last snapshot of it is dropped: that may be Phoenix's UI thread
    l.ctx.uses.end();
    forget_table(l.vt);
    CRASHED.lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c != id);
    crate::native_ui::custom_status::plugin_stopped(id);
    changed();
    log(&format!("plugins: stopped {id}"));
    // Its buttons and icons in Phoenix's own views go now
    crate::redraw::everything();
    crate::render::wake();
}

/// Removes an installed plugin: stopped first, since Windows keeps a loaded DLL's file locked
pub fn remove(id: &str) -> Result<(), String> {
    let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    if id.is_empty() || id.contains(['/', '\\', '.']) {
        return Err("that isn't a plugin id".into());
    }
    let folder = dir().join(id);
    if !folder.exists() {
        return Err(format!("{id} isn't installed"));
    }
    // Without its manifest it isn't installed, so nothing starts it again meanwhile
    let _ = std::fs::remove_file(folder.join("manifest.json"));
    unload_locked(id, true);
    crate::cover::let_go(id);
    if let Some(map) = crate::lock(&HAS_UI).as_mut() {
        map.remove(id);
    }
    crate::lock(&UI_CACHE).remove(id);
    // One rename takes it all away at once, then the leftovers are deleted
    let staging = crate::data::dir().join("store-staging");
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let trash = staging.join(format!("{id}-removed-{n:x}"));
    std::fs::rename(&folder, &trash).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&trash);
    services::consent::forget(id);
    // What it saved goes with it
    if let Some(data) = crate::host::data_dir(id) {
        let _ = std::fs::remove_dir_all(data);
    }
    log(&format!("plugins: removed {id}"));
    Ok(())
}

/// The settings `sync` was last given, for starting and stopping plugins when a pull changes
static LAST_SETTINGS: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);
/// Plugins held off by a pull, so it's said once
static HELD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Follows the last settings again (pulls.rs: a plugin was pulled or let back)
pub fn resync() {
    // Read with the lifecycle held: settings changed meanwhile would be undone by older ones
    let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    let s = crate::lock(&LAST_SETTINGS).clone();
    if let Some(s) = s {
        sync_locked(&s);
    }
}

/// `sync` on a thread of its own. (What's switched after this is newer, and stays)
pub fn follow(settings: &Value) {
    *crate::lock(&LAST_SETTINGS) = Some(settings.clone());
    let _ = std::thread::Builder::new().name("evi plugins".into()).spawn(resync);
}

/// Follows Evi's settings: starts plugins switched on, stops ones switched off, passes on options.
/// A plugin evi.rest pulled doesn't run, whatever its switch says (pulls.rs)
pub fn sync(settings: &Value) {
    let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    *crate::lock(&LAST_SETTINGS) = Some(settings.clone());
    sync_locked(settings);
}

/// `sync` with `LIFECYCLE` held
fn sync_locked(settings: &Value) {
    let installed = installed();
    let pulled = |p: &Installed| crate::pulls::pull_for(&p.id, &p.version).is_some();
    let switched_on = |p: &Installed| settings.pointer(&format!("/plugins/{}/enabled", p.id)).and_then(|v| v.as_bool()).unwrap_or(p.enabled_by_default);
    {
        let mut held = crate::lock(&HELD);
        for p in installed.iter().filter(|p| switched_on(p) && pulled(p)) {
            if !held.contains(&p.id) {
                log(&format!("plugins: {} {} isn't started: evi.rest pulled it", p.id, p.version));
                held.push(p.id.clone());
            }
        }
        held.retain(|id| installed.iter().any(|p| &p.id == id && pulled(p)));
    }
    let mut swapped: HashMap<String, PathBuf> = HashMap::new();
    let enabled = |p: &Installed| switched_on(p) && !pulled(p);
    let running: Vec<(String, PathBuf)> = snapshot().iter().map(|l| (l.id.clone(), l.dll.clone())).collect();
    for (id, dll) in &running {
        if let Some(p) = installed.iter().find(|p| &p.id == id && enabled(p)) {
            if &p.dll == dll || !reload::accepts(p) {
                continue;
            }
            swapped.insert(id.clone(), dll.clone());
        }
        unload_locked(id, installed.iter().any(|p| &p.id == id && !switched_on(p)));
    }
    for p in installed.iter().filter(|p| !switched_on(p)) {
        crate::cover::let_go(&p.id);
    }
    for p in installed.iter().filter(|p| enabled(p)) {
        if let Err(e) = load_locked(&p.id, &p.dll, HostCtx::new(&p.id)) {
            log(&format!("plugins: {} didn't start: {e}", p.id));
            crate::pulls::report(&p.id, &p.version, "load", &e);
            if let Some(last) = swapped.get(&p.id) {
                reload::refuse(p);
                match load_locked(&p.id, last, HostCtx::new(&p.id)) {
                    Ok(()) => log(&format!("plugins: {} runs its last build again", p.id)),
                    Err(e) => log(&format!("plugins: {}'s last build didn't start either: {e}", p.id)),
                }
            }
        }
    }
    let mut pending = Vec::new();
    for l in snapshot() {
        // Secret values decrypted (secret.rs): the plugin gets text, settings.json keeps them protected
        let json = settings
            .pointer(&format!("/plugins/{}/settings", l.id))
            .and_then(|v| v.as_object())
            .map_or("{}".to_string(), |o| Value::Object(crate::secret::for_plugin(o)).to_string());
        let changed = {
            let mut now = crate::lock(&l.settings);
            let changed = json != *now;
            if changed {
                now.clone_from(&json);
            }
            changed
        };
        if changed {
            pending.push((l, json));
        }
    }
    for (l, json) in &pending {
        if let Some((_call, vt)) = l.enter() {
            services::configure(&l.ctx, vt, json);
        }
    }
    sweep(&installed);
}

/// Deletes DLLs an update replaced, once nothing has them loaded (a locked one waits for next time).
/// One just written stays: its manifest, which comes after it, may not name it yet
fn sweep(installed: &[Installed]) {
    for p in installed {
        let Some(folder) = p.dll.parent() else { continue };
        let Ok(entries) = std::fs::read_dir(folder) else { continue };
        for e in entries.flatten() {
            let f = e.path();
            let new = || e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().map_or(true, |d| d < Duration::from_secs(60)));
            if f != p.dll && f.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")) && !new() {
                let _ = std::fs::remove_file(&f);
            }
        }
    }
}

/// Passes settings to one loaded plugin (previews, which don't read settings.json)
pub fn sync_preview(id: &str, json: &str) {
    let Some(l) = by_id(id) else { return };
    let Some((_call, vt)) = l.enter() else { return };
    services::configure(&l.ctx, vt, json);
}

/// A gateway payload (JSON) on its way to Phoenix: to every plugin that asked for its event
/// A gateway message on its way to Phoenix, to the plugins that asked for its event; what Phoenix
/// should get instead when a plugin replaced it (`Evi::replace_event`)
pub fn gateway(buf: &mut [u8]) -> Option<Vec<u8>> {
    gateway_on(0, buf)
}

/// `connection` tells the signed-in accounts' gateway connections apart, 0 when it's not known
pub(crate) fn gateway_on(connection: usize, buf: &mut [u8]) -> Option<Vec<u8>> {
    crate::cost::time(&crate::cost::GATEWAY, || gateway_now(connection, buf))
}

fn gateway_now(connection: usize, buf: &mut [u8]) -> Option<Vec<u8>> {
    crate::cover::heard();
    let event = event_name(buf)?;
    crate::feel::gateway(&event);
    // Who you are and where channels are, whatever plugins run (one may start later and ask)
    crate::discord::seen(&event, buf);
    if event == "LOGOUT" {
        crate::native_ui::history_ops::reset();
        crate::native_ui::custom_status::reset();
        crate::native_ui::spotify::reset();
    }
    crate::native_ui::unread::seen(&event);
    if event == "USER_SETTINGS_PROTO_UPDATE" && !crate::stores::is_anothers(connection) {
        crate::native_ui::custom_status::seen(buf);
    }
    // Keep live store mirror updated even if no plugin currently subscribes.
    let store_deltas = crate::stores::observe_gateway(connection, &event, buf);
    crate::cover::gateway(&event, buf);
    // A new session: what changed while there was none wasn't said. (By now it's known whose it is.)
    if event == "READY" && !crate::stores::is_anothers(connection) {
        crate::native_ui::custom_status::forget();
    }
    // Before the event it's read from, so a plugin knows which channels you picked
    if event == "VOICE_STATE_UPDATE" {
        if let Some(picked) = crate::stores::voice_picked(connection, buf) {
            local("VOICE_CHANNEL_SELECT", &picked);
        }
    }
    crate::native_ui::dm_headers::heard(&event, buf);
    // `message` (host.rs) opens only the messages Discord's own event is about;
    // also tombstone deleted IDs in history so stale SQLite rows never resurrect.
    let about = crate::host::messages_about(&event, buf);
    if matches!(event.as_str(), "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK") {
        if let Some((ch_str, _)) = about.first() {
            if let Ok(ch) = ch_str.parse::<u64>() {
                let ids: Vec<u64> = about.iter().filter_map(|(_, id)| id.parse::<u64>().ok()).collect();
                if !ids.is_empty() {
                    services::history::record_deleted(ch, &ids);
                }
            }
        }
    }
    let g = snapshot();
    if g.is_empty() {
        return None;
    }
    let changes = CHANGES.load(Ordering::SeqCst);
    services::notify_stores(&g, &store_deltas, buf);
    let mut told = false;
    // A replacement goes on to the plugins after (as the same event, whatever it says now)
    let mut replaced: Option<Vec<u8>> = None;
    crate::host::with_messages(about, || for l in g.iter() {
        let legacy = l.events.contains(&event);
        if !legacy && !services::listens(&l.ctx, &event) { continue; }
        let Some((_call, vt)) = l.enter() else { continue };
        let now: &mut [u8] = match replaced.as_mut() {
            Some(v) => v.as_mut_slice(),
            None => &mut *buf,
        };
        let (ptr, len) = (now.as_mut_ptr(), now.len());
        if let Some(v) = crate::host::replacing(|| {
            services::deliver(&l.ctx, vt, &event, now);
            if legacy { called(vt, "gateway", || unsafe { ((*vt).gateway)((*vt).state, Str::new(&event), ptr, len) }); }
        }) {
            // Presences come by the dozen: the first few are logged
            static PRESENCES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if event != "PRESENCE_UPDATE" || PRESENCES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 3 {
                log(&format!("plugins: {} replaced a {event} ({len} -> {} bytes)", l.id, v.len()));
            }
            replaced = Some(v);
        }
        told = true;
    });
    drop(g);
    // What plugins mark changes with the event (an edit's previous version, a delete's label):
    // hand it to the patches now, before Phoenix applies the event and draws the message again.
    // Phoenix keeps a message as drawn until it changes, so marks set any later (by the UI
    // Automation loop) wouldn't show until the message is drawn for some other reason.
    if told {
        ROWS.fetch_add(1, Ordering::AcqRel);
    }
    // A `refresh` during the event wakes pages.rs, which may have read the marks before the plugin
    // was done: they're read again whatever it did
    let refreshed = CHANGES.load(Ordering::SeqCst) != changes || marks_behind();
    let rewrote = replaced.is_some() && event != "PRESENCE_UPDATE";
    if refreshed || (told && (rewrote || changes_marks(&event))) {
        hand_over_marks(true);
    }
    replaced
}

/// Whether a running plugin asked for an event. True while that can't be told without waiting, as
/// this is asked on Phoenix's threads.
pub(crate) fn wanted(event: &str) -> bool {
    try_snapshot().map_or(true, |g| {
        g.iter().any(|l| l.events.iter().any(|e| e == event) || l.ctx.people.try_lock().map_or(true, |s| services::listening(&s, event)))
    })
}

/// Something you did in Phoenix, to the plugins that asked for it. Each gets its own copy, and
/// nothing reads what it changes there.
pub(crate) fn local(event: &str, data: &Value) {
    let mut told = false;
    for l in &snapshot() {
        let legacy = l.events.iter().any(|e| e == event);
        if !legacy && !services::listens(&l.ctx, event) || !services::chats::may_hear(&l.ctx, event) {
            continue;
        }
        let Some((_call, vt)) = l.enter() else { continue };
        let mut buf = format!(r#"{{"t":"{event}","s":null,"op":0,"d":{data}}}"#).into_bytes();
        services::deliver(&l.ctx, vt, event, &buf);
        if legacy {
            called(vt, "gateway", || unsafe { ((*vt).gateway)((*vt).state, Str::new(event), buf.as_mut_ptr(), buf.len()) });
        }
        told = true;
    }
    // What's typed comes several times a second, and says nothing about rows: a plugin that shows
    // something for it says so itself
    if told && event != crate::composer::TYPED {
        changed();
    }
}

fn event_name(buf: &[u8]) -> Option<String> {
    // Discord usually puts t first. A member batch can put it several KB after d.
    if let Some(rest) = buf.strip_prefix(b"{\"t\":\"") {
        if let Some(end) = rest.iter().take(96).position(|&b| b == b'"' || b == b'\\') {
            if rest[end] == b'"' {
                return std::str::from_utf8(&rest[..end]).ok().map(String::from);
            }
        }
    }
    // Skip d without building a second copy. Nested fields named t aren't event names.
    #[derive(serde::Deserialize)]
    struct Envelope {
        t: String,
    }
    serde_json::from_slice::<Envelope>(buf).ok().map(|e| e.t)
}

#[test]
fn only_the_outer_event_type_counts() {
    let reordered = br#"{"d":{"t":"other"}, "t": "READY"}"#;
    assert_eq!(event_name(reordered).as_deref(), Some("READY"));
    assert!(event_name(br#"{"d":{"t":"other"}}"#).is_none());
    assert!(event_name(br#"{"t":null}"#).is_none());
}

unsafe extern "C" fn push_id(sink: *mut c_void, id: Str) {
    (*(sink as *mut Vec<String>)).push(id.get().to_string());
}

/// Everything plugins report about chat messages: ids to find on screen, "tint:<id>" for messages
/// Phoenix should tint, "label:<id>" with a label's text and tooltip, and "note:<id>" with a note's
/// place, text and tooltip. None when the plugins that run are just changing and `wait` is off
fn reported(wait: bool) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let g = if wait { snapshot() } else { try_snapshot()? };
    for l in &g {
        let Some((_call, vt)) = l.enter() else { continue };
        called(vt, "marks", || unsafe { ((*vt).watched)((*vt).state, &mut out as *mut Vec<String> as *mut c_void, push_id) });
    }
    out.sort();
    out.dedup();
    Some(out)
}

/// A setting or a panel row a plugin has (`Plugin::options`, `Plugin::panel`)
#[derive(Clone, Debug, PartialEq)]
pub enum UiItem {
    Viewer(services::viewer::Viewer),
    Review(Box<services::review::Review>),
    Field(evi_plugin::extensions::settings::Field),
    /// A setting the plugin's own design shows (`Opt::hidden`); `ui` leaves these out
    Hidden(Box<UiItem>),
    Widget { key: std::num::NonZeroU64, scope: u64, node: u32, widget: evi_plugin::extensions::ui::Widget },
    /// A design of the plugin's own (`Mount::SettingsPage` with a styled root)
    Styled { key: std::num::NonZeroU64, scope: u64, root: Arc<evi_plugin::extensions::ui::Node> },
    Switch { key: String, label: String, description: String, default: bool },
    Number { key: String, label: String, description: String, default: i64, min: i64, max: i64, step: i64 },
    /// One line of text, at most `max` bytes; a secret one shows dots and is kept encrypted (secret.rs)
    Text { key: String, label: String, description: String, default: String, placeholder: String, max: usize, secret: bool },
    /// One of `choices` (value, label)
    Select { key: String, label: String, description: String, default: String, choices: Vec<(String, String)> },
    Row { id: String, title: String, text: String, button: Option<String>, danger: bool, enabled: bool },
}

/// The lines a plugin's `ui` gave, read back (lines Evi doesn't know are skipped)
pub fn parse_ui(lines: &[String]) -> Vec<UiItem> {
    lines
        .iter()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(evi_plugin::LABEL_SEP).collect();
            let s = |i: usize| f.get(i).map_or(String::new(), |v| v.to_string());
            let n = |i: usize| f.get(i).and_then(|v| v.parse::<i64>().ok());
            match (f.first().copied(), f.get(2).copied()) {
                (Some("hidden"), Some(_)) => {
                    let shown = format!("opt{}", l.strip_prefix("hidden")?);
                    parse_ui(&[shown]).pop().map(|i| UiItem::Hidden(Box::new(i)))
                }
                (Some("opt"), Some("switch")) => Some(UiItem::Switch { key: s(1), label: s(3), description: s(4), default: s(5) == "1" }),
                (Some("opt"), Some("number")) => {
                    let (min, max, default) = (n(6)?, n(7)?, n(5)?);
                    (min <= max).then(|| UiItem::Number { key: s(1), label: s(3), description: s(4), default: default.clamp(min, max), min, max, step: n(8).unwrap_or(1).max(1) })
                }
                (Some("opt"), Some("text")) => Some(UiItem::Text {
                    key: s(1),
                    label: s(3),
                    description: s(4),
                    default: s(5),
                    placeholder: s(6),
                    max: f.get(7).and_then(|v| v.parse::<usize>().ok()).unwrap_or(2000).clamp(1, 100_000),
                    secret: s(8) == "1",
                }),
                (Some("opt"), Some("select")) => {
                    let choices: Vec<(String, String)> = f.get(6..).unwrap_or(&[]).chunks_exact(2).map(|c| (c[0].to_string(), c[1].to_string())).collect();
                    (!choices.is_empty()).then(|| UiItem::Select { key: s(1), label: s(3), description: s(4), default: s(5), choices })
                }
                (Some("field_v1"), Some(_)) => None,
                (Some("field_v1"), None) => {
                    use evi_plugin::extensions::settings::{Control, Field};
                    let field = serde_json::from_str::<Field>(f.get(1)?).ok()?;
                    if !field.valid() { return None; }
                    let Field { key, title, description, control } = field;
                    match control {
                        Control::Switch { default } => Some(UiItem::Switch { key, label: title, description, default }),
                        Control::Button(_) | Control::Notice { .. } => Some(UiItem::Row {
                            id: key, title, text: description, button: matches!(control, Control::Button(_)).then(|| "Run".into()),
                            danger: matches!(control, Control::Notice { danger: true }), enabled: true,
                        }),
                        _ => Some(UiItem::Field(Field { key, title, description, control })),
                    }
                }
                (Some("row"), _) => {
                    let button = s(4);
                    Some(UiItem::Row { id: s(1), title: s(2), text: s(3), button: (!button.is_empty()).then_some(button), danger: s(5) == "1", enabled: s(6) != "0" })
                }
                _ => None,
            }
        })
        .filter(|i| !matches!(i, UiItem::Switch { key, .. } | UiItem::Number { key, .. } | UiItem::Text { key, .. } | UiItem::Select { key, .. } if key.is_empty()))
        // These ids are for Evi's own rows, whose buttons `press` answers itself
        .filter(|i| !matches!(i, UiItem::Row { id, .. } if id.starts_with("evi.")))
        .collect()
}

/// What of a plugin's items its settings show: a question stands alone
pub(crate) fn shown(mut items: Vec<UiItem>) -> Vec<UiItem> {
    let question = |i: &UiItem| matches!(i, UiItem::Review(_));
    if items.iter().any(question) {
        items.retain(question);
    }
    items
}

/// Plugins with settings or rows of their own, as last asked (`ui`)
static HAS_UI: std::sync::Mutex<Option<HashMap<String, bool>>> = std::sync::Mutex::new(None);
/// Last persisted `.options` contents per plugin id, avoiding disk I/O on every settings frame
static UI_CACHE: std::sync::LazyLock<std::sync::Mutex<HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

/// Whether a plugin has settings or rows of its own, as last asked
pub fn has_options(id: &str) -> bool {
    crate::lock(&HAS_UI).as_ref().and_then(|m| m.get(id).copied()).unwrap_or(false)
}

fn note_ui(id: &str, items: Vec<UiItem>) -> Vec<UiItem> {
    crate::lock(&HAS_UI).get_or_insert_with(HashMap::new).insert(id.to_string(), !items.is_empty());
    items
}

/// Where a plugin's settings are kept while it isn't running, so they show even then
fn ui_cache(id: &str) -> PathBuf {
    dir().join(id).join(".options")
}

/// A plugin's settings and rows, without the settings its own design shows
pub fn ui(id: &str) -> Vec<UiItem> {
    let mut items = asked(id);
    items.retain(|i| !matches!(i, UiItem::Hidden(_)));
    note_ui(id, items)
}

/// The same with those it shows itself
pub(crate) fn declared(id: &str) -> Vec<UiItem> {
    asked(id).into_iter().map(shown_or_not).collect()
}

pub(crate) fn shown_or_not(item: UiItem) -> UiItem {
    if let UiItem::Hidden(item) = item { *item } else { item }
}

/// Asked of the plugin when it runs (and its settings noted for when it doesn't), else its settings
/// as last noted
fn asked(id: &str) -> Vec<UiItem> {
    let mut lines: Vec<String> = Vec::new();
    let mut running = false;
    let mut extra = Vec::new();
    let mut parsed: Option<Vec<UiItem>> = None;
    if let Some(l) = try_by_id(id) {
        if let Some((_call, vt)) = l.enter() {
            running = true;
            extra = services::items(&l.ctx);
            unsafe {
                if evi_plugin::covers((*vt).size, std::mem::offset_of!(Vtable, ui), std::mem::size_of::<usize>()) {
                    called(vt, "settings page", || ((*vt).ui)((*vt).state, &mut lines as *mut Vec<String> as *mut c_void, push_id));
                }
            }
            let items = parse_ui(&lines);
            let options = items
                .iter()
                .cloned()
                .map(shown_or_not)
                .filter(|item| match item {
                    UiItem::Switch { .. } => true,
                    UiItem::Select { choices, .. } => choices.len() <= 32,
                    _ => false,
                })
                .take(64)
                .collect();
            crate::lock(&l.ctx.people).options = options;
            parsed = Some(items);
        }
    }
    if !running {
        let cached = crate::lock(&UI_CACHE).get(id).cloned();
        let text = cached.unwrap_or_else(|| {
            let disk = std::fs::read_to_string(ui_cache(id)).unwrap_or_default();
            crate::lock(&UI_CACHE).insert(id.to_string(), disk.clone());
            disk
        });
        lines = text.lines().map(String::from).collect();
        return parse_ui(&lines);
    }
    let options: String = lines
        .iter()
        .filter(|l| l.starts_with("opt") || l.starts_with("field_v1"))
        .map(|l| format!("{}\n", l.replace('\n', " ")))
        .collect();
    let unchanged = crate::lock(&UI_CACHE).get(id) == Some(&options);
    if !unchanged {
        if std::fs::read_to_string(ui_cache(id)).ok().as_deref() != Some(options.as_str()) {
            let _ = std::fs::write(ui_cache(id), &options);
        }
        crate::lock(&UI_CACHE).insert(id.to_string(), options);
    }
    let mut items = parsed.unwrap_or_else(|| parse_ui(&lines));
    items.extend(extra);
    items
}

/// A plugin's timer is due (timers.rs, on its thread). The plugin can't stop in the middle of it.
pub fn timer(id: &str, timer: &str) {
    let Some(l) = by_id(id) else { return };
    let Some((_call, vt)) = l.enter() else { return };
    unsafe {
        if evi_plugin::covers((*vt).size, std::mem::offset_of!(Vtable, timer), std::mem::size_of::<usize>()) {
            called(vt, "timer", || ((*vt).timer)((*vt).state, Str::new(timer)));
            changed();
        }
    }
}

/// Whether a plugin is running now
pub fn any_running(id: &str) -> bool {
    try_by_id(id).is_some()
}

pub(crate) fn ctx_of(id: &str) -> Option<Arc<HostCtx>> {
    try_by_id(id).map(|l| Arc::clone(&l.ctx))
}

/// Queries a running plugin's legacy `Vtable::dialog` callback (non-blocking on `LOADED`).
pub(crate) fn dialog_query(plugin_id: &str, dialog_id: &str) -> Option<Vec<String>> {
    let l = try_by_id(plugin_id)?;
    let (_call, vt) = l.enter()?;
    called(vt, "dialog", || unsafe { crate::ui::dialogs::query_vtable(vt, dialog_id) })
}

/// Sends a legacy dialog input event (`Vtable::input`) to a running plugin.
pub(crate) fn dialog_input(plugin_id: &str, dialog_id: &str, item_id: &str, value: &str, pressed: bool) {
    let Some(l) = try_by_id(plugin_id) else { return };
    let Some((_call, vt)) = l.enter() else { return };
    if pressed {
        l.ctx.pressed();
    }
    called(vt, "dialog", || unsafe {
        let _ = crate::ui::dialogs::send_vtable_input(vt, dialog_id, item_id, value);
    });
    changed();
}

/// A panel row's button was pressed
///
/// `meant`: it had been there long enough for a click to be meant for it
pub fn press(id: &str, row: &str, meant: bool) {
    if services::consent::pressed(id, row) {
        return;
    }
    if let Some(l) = by_id(id) {
        if let Some((_call, vt)) = l.enter() {
            if meant {
                l.ctx.pressed();
            }
            unsafe {
                if evi_plugin::covers((*vt).size, std::mem::offset_of!(Vtable, pressed), std::mem::size_of::<usize>()) {
                    called(vt, "button", || ((*vt).pressed)((*vt).state, Str::new(row)));
                }
            }
        }
    }
    changed();
    log(&format!("plugins: {id}: {row} pressed"));
    crate::render::wake();
}

/// Every running plugin's items for a right-click menu on `target` (`MenuTarget::line`):
/// (plugin, item); never waits for a plugin being loaded or stopped
pub(crate) fn menu_items(target: &str) -> Vec<(String, crate::menus::Entry)> {
    let mut out = Vec::new();
    let Some(g) = try_snapshot() else { return out };
    let blocked=services::choices::taken(&g);
    for l in &g {
        let Some((_call, vt)) = l.enter() else { continue };
        let mut lines: Vec<String> = Vec::new();
        unsafe {
            if !evi_plugin::covers((*vt).size, std::mem::offset_of!(Vtable, menu), std::mem::size_of::<usize>()) {
                continue;
            }
            called(vt, "menu", || ((*vt).menu)((*vt).state, Str::new(target), &mut lines as *mut Vec<String> as *mut c_void, push_id));
        }
        let extra = services::menu(l, blocked, target);
        out.extend(lines.iter().filter_map(|line| evi_plugin::MenuItem::parse(line)).filter(|i|!i.id.starts_with('\u{1e}')).map(crate::menus::Entry::from).take(8).chain(extra).take(16).map(|i| (l.id.clone(), i)));
    }
    out
}

/// The first running plugin's line under someone's name (`Plugin::under_name`); never waits
/// for a plugin being loaded or stopped
pub fn under_name(user: u64) -> Option<String> {
    let g = try_snapshot()?;
    g.iter()
        .filter(|l| l.ctx.people.try_lock().is_ok_and(|s| s.current()))
        .find_map(|l| {
            let (_call, vt) = l.enter()?;
            unsafe { people::subtitle(&l.ctx, vt, user) }
        })
}

/// What a menu is about: the person or the channel it was opened on
fn about(target: &evi_plugin::MenuTarget) -> Option<crate::host::Subject> {
    use crate::host::Subject;
    let id = |s: &Option<String>| s.as_deref()?.parse().ok();
    match target.kind {
        evi_plugin::MenuKind::User => id(&target.user).map(Subject::Person),
        evi_plugin::MenuKind::Channel => id(&target.channel).map(Subject::Channel),
        _ => None,
    }
}

/// A plugin's menu item was clicked
pub fn menu_pressed(id: &str, item: &str, target: &str) {
    let g = snapshot();
    if let Some(l) = g.iter().find(|l| l.id == id) {
        if let Some((_call, vt)) = l.enter() {
            l.ctx.pressed_about(about(&evi_plugin::MenuTarget::parse(target)));
            unsafe {
                if services::clicked(l, services::choices::taken(&g), item, target) { return; }
                if evi_plugin::covers((*vt).size, std::mem::offset_of!(Vtable, menu_pressed), std::mem::size_of::<usize>()) {
                    called(vt, "menu item", || ((*vt).menu_pressed)((*vt).state, Str::new(item), Str::new(target)));
                }
            }
        }
    }
    changed();
    log(&format!("plugins: {id}: menu item {item} clicked"));
    crate::render::wake();
}

/// `(watched, tinted, labels, notes)`
type Marks = (Vec<String>, Vec<String>, Vec<(u64, String, String)>, Vec<(u64, String, String, bool)>);

/// All message marks reported by plugins in a single pass
pub(crate) fn reported_marks() -> Marks {
    marks_in(reported(false).unwrap_or_default())
}

fn marks_in(lines: Vec<String>) -> Marks {
    let mut watched = Vec::new();
    let mut tinted = Vec::new();
    let mut labels = Vec::new();
    let mut notes: Vec<(u64, usize, String, String, bool)> = Vec::new();
    for s in lines {
        if let Some(id) = s.strip_prefix("tint:") {
            tinted.push(id.to_string());
        } else if let Some(rest) = s.strip_prefix("label:") {
            let mut parts = rest.split(evi_plugin::LABEL_SEP);
            if let (Some(Ok(id)), Some(text)) = (parts.next().map(str::parse), parts.next()) {
                labels.push((id, text.to_string(), parts.next().unwrap_or("").to_string()));
            }
        } else if let Some(rest) = s.strip_prefix("note:") {
            let mut parts = rest.split(evi_plugin::LABEL_SEP);
            if let (Some(Ok(id)), Some(Ok(at)), Some(fmt), Some(text)) = (
                parts.next().map(str::parse),
                parts.next().map(str::parse),
                parts.next(),
                parts.next(),
            ) {
                notes.push((
                    id,
                    at,
                    text.to_string(),
                    parts.next().unwrap_or("").to_string(),
                    fmt == "1",
                ));
            }
        } else {
            watched.push(s);
        }
    }
    notes.sort_by_key(|n| (n.0, n.1));
    let notes = notes.into_iter().map(|(id, _, t, tip, f)| (id, t, tip, f)).collect();
    (watched, tinted, labels, notes)
}

/// Chat messages plugins want found on screen
pub fn watched() -> Vec<String> {
    reported_marks().0
}

/// Labels plugins want Phoenix to show after messages' text: (message id, text, tooltip)
pub fn labels() -> Vec<(u64, String, String)> {
    reported_marks().2
}

/// Lines plugins want Phoenix to show under messages' text: (message id, text, tooltip, formatted),
/// each message's in order
pub fn notes() -> Vec<(u64, String, String, bool)> {
    reported_marks().3
}

/// Chat messages plugins want tinted (Phoenix draws the tint with the row)
pub fn tinted() -> Vec<String> {
    reported_marks().1
}

pub fn any() -> bool {
    try_snapshot().is_some_and(|g| !g.is_empty())
}

/// A chat message found on screen, in window CSS px
pub struct ChatMessage {
    pub id: String,
    pub row: Rect,
    pub content: Option<(Rect, String)>,
}

fn pr(r: Rect) -> PRect {
    PRect::new(r.x, r.y, r.w, r.h)
}
fn er(r: PRect) -> Rect {
    Rect::new(r.x, r.y, r.w, r.h)
}

/// Lets each plugin draw over the chat
pub fn draw_chat(ui: &mut Ui, messages: &[ChatMessage], clip: Rect, mouse: Option<(f32, f32)>) {
    let Some(g) = try_snapshot() else { return };
    if g.is_empty() {
        return;
    }
    let raw: Vec<RawMessage> = messages
        .iter()
        .map(|m| RawMessage {
            id: Str::new(&m.id),
            row: pr(m.row),
            has_content: m.content.is_some(),
            content: m.content.as_ref().map_or(PRect::default(), |c| pr(c.0)),
            text: m.content.as_ref().map_or(Str::new(""), |c| Str::new(&c.1)),
        })
        .collect();
    let (has, mx, my) = mouse.map_or((false, 0.0, 0.0), |(x, y)| (true, x, y));
    for l in &g {
        let Some((_call, vt)) = l.enter() else { continue };
        let mut cx = CanvasCtx { ui: &mut *ui, plugin: &l.id };
        let canvas = RawCanvas {
            ctx: &mut cx as *mut CanvasCtx as *mut c_void,
            fill: c_fill,
            stroke: c_stroke,
            text: c_text,
            measure: c_measure,
            text_end: c_text_end,
            colour: c_colour,
            ease: c_ease,
            clip: c_clip,
            unclip: c_unclip,
            push_layer: c_push,
            pop_layer: c_pop,
        };
        called(vt, "chat drawing", || unsafe { ((*vt).draw_chat)((*vt).state, &canvas, raw.as_ptr(), raw.len(), pr(clip), has, mx, my) });
    }
}

struct CanvasCtx<'a> {
    ui: &'a mut Ui,
    plugin: &'a str,
}

unsafe fn cx<'a>(c: *mut c_void) -> &'a mut CanvasCtx<'a> {
    &mut *(c as *mut CanvasCtx)
}

fn style(s: &PStyle) -> crate::paint::TextStyle {
    let t = ts(s.size, s.weight.clamp(100, 900) as u16, Colour(s.colour.0), s.line_height);
    if s.mono {
        t.mono()
    } else {
        t
    }
}

unsafe extern "C" fn c_fill(c: *mut c_void, r: PRect, radius: f32, col: PColour) {
    cx(c).ui.p.fill(er(r), radius, Colour(col.0));
}
unsafe extern "C" fn c_stroke(c: *mut c_void, r: PRect, radius: f32, width: f32, col: PColour) {
    cx(c).ui.p.stroke(er(r), radius, width, Colour(col.0));
}
unsafe extern "C" fn c_text(c: *mut c_void, s: Str, x: f32, y: f32, w: f32, st: *const PStyle, wrap: bool) -> f32 {
    cx(c).ui.p.text(s.get(), x, y, w, &style(&*st), wrap).1
}
unsafe extern "C" fn c_measure(c: *mut c_void, s: Str, st: *const PStyle, wrap: f32, ow: *mut f32, oh: *mut f32) {
    let (_, w, h) = cx(c).ui.p.layout(s.get(), &style(&*st), if wrap > 0.0 { wrap } else { 100_000.0 }, wrap > 0.0);
    *ow = w;
    *oh = h;
}
unsafe extern "C" fn c_text_end(c: *mut c_void, s: Str, st: *const PStyle, width: f32, ox: *mut f32, oy: *mut f32) {
    let text = s.get();
    let (layout, _, _) = cx(c).ui.p.layout(text, &style(&*st), width.max(1.0), true);
    let n = text.encode_utf16().count() as u32;
    let (mut px, mut py) = (0f32, 0f32);
    let mut hm = windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS::default();
    let _ = layout.HitTestTextPosition(n.saturating_sub(1), true, &mut px, &mut py, &mut hm);
    *ox = if n == 0 { 0.0 } else { px };
    *oy = hm.top;
}
unsafe extern "C" fn c_colour(c: *mut c_void, name: Str) -> PColour {
    let k = &cx(c).ui.c;
    let col = match name.get() {
        "strong" => k.strong,
        "muted" => k.muted,
        "subtle" => k.subtle,
        "critical" => k.critical,
        "danger" => k.danger,
        "positive" => k.positive,
        "warning" => k.warning,
        "brand" => k.brand,
        "pane" => k.pane,
        "popout" => k.popout,
        "popout_border" => k.popout_border,
        "hover" => k.hover,
        "divider" => k.divider,
        _ => k.default,
    };
    PColour(col.0)
}
unsafe extern "C" fn c_ease(c: *mut c_void, key: Str, target: f32, secs: f32) -> f32 {
    let x = cx(c);
    let key = format!("plugin:{}:{}", x.plugin, key.get());
    x.ui.ease(&key, target, secs)
}
unsafe extern "C" fn c_clip(c: *mut c_void, r: PRect) {
    cx(c).ui.p.clip(er(r));
}
unsafe extern "C" fn c_unclip(c: *mut c_void) {
    cx(c).ui.p.unclip();
}
unsafe extern "C" fn c_push(c: *mut c_void, b: PRect, opacity: f32, scale: f32, ox: f32, oy: f32) {
    use windows::Foundation::Numerics::Matrix3x2;
    let ui = &mut *cx(c).ui;
    let s = scale;
    ui.p.set_transform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: ox - s * ox, M32: oy - s * oy });
    ui.p.ctx.PushLayer(
        &windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
            contentBounds: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: b.x, top: b.y, right: b.x + b.w, bottom: b.y + b.h },
            opacity: opacity.clamp(0.0, 1.0),
            maskTransform: Matrix3x2::identity(),
            ..Default::default()
        },
        None,
    );
}
unsafe extern "C" fn c_pop(c: *mut c_void) {
    let ui = &mut *cx(c).ui;
    ui.p.ctx.PopLayer();
    ui.p.set_transform(&windows::Foundation::Numerics::Matrix3x2::identity());
}

/// Ids of installed plugins, for the store (only these run on Phoenix)
pub fn installed_ids() -> HashMap<String, String> {
    installed().into_iter().map(|p| (p.id, p.version)).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use evi_plugin::{Evi, Plugin};

    /// A plugin that panics is stopped by the SDK, whose log line tells Evi
    #[test]
    fn a_crash_is_noticed() {
        struct Crashes;
        impl Plugin for Crashes {
            fn new(_: Evi) -> Self { Self }
            fn timer(&self, _: &str) { panic!("as meant") }
        }
        let id = "crash-test";
        let ctx = HostCtx::new(id);
        let host = crate::host::table(&ctx);
        unsafe {
            let vt = evi_plugin::__export::<Crashes>(&*host);
            assert!(!crashed(id));
            ((*vt).timer)((*vt).state, Str::new("t"));
            assert!(crashed(id));
            // Once, however often it's said
            has_crashed(id);
            assert_eq!(CRASHED.lock().unwrap().iter().filter(|c| *c == id).count(), 1);
            ((*vt).stop)((*vt).state);
        }
        CRASHED.lock().unwrap().retain(|c| c != id);
        assert!(!says_crashed("has stopped after a crash in timer"));
    }

    #[test]
    fn a_call_that_hangs_is_said_once() {
        let vt = 0x1000 as *const Vtable;
        NAMES.lock().unwrap().push((vt as usize, "slow-test".into()));
        assert_eq!(name_of(vt), "slow-test");
        let said = || RUNNING.lock().unwrap().iter().find(|c| c.who == Who::Table(vt as usize)).map(|c| c.said);
        called(vt, "timer", || {
            say_stuck();
            assert_eq!(said(), Some(false));
            for c in RUNNING.lock().unwrap().iter_mut().filter(|c| c.who == Who::Table(vt as usize)) {
                c.since -= LONG;
            }
            // pages.rs doesn't read marks meanwhile: it would wait for the same plugin
            assert!(busy_plugin());
            changed();
            assert!(!marks_due());
            say_stuck();
            assert_eq!(said(), Some(true));
        });
        assert_eq!(said(), None);
        forget_table(vt);
        assert_eq!(name_of(vt), "a plugin");
    }

    #[test]
    fn marks_wait_out_a_plugin_starting() {
        // Tests that load plugins hold this, so nothing else reads marks meanwhile
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        for e in ["MESSAGE_UPDATE", "MESSAGE_DELETE", "MESSAGE_DELETE_BULK", "LOAD_MESSAGES_SUCCESS"] {
            assert!(changes_marks(e));
        }
        assert!(!changes_marks("MESSAGE_CREATE") && !changes_marks("PRESENCE_UPDATE"));
        // Starting or stopping: nothing is read, which isn't the same as nothing marked
        let busy = LOADED.write().unwrap();
        let before = *MARKS_READ.lock().unwrap();
        changed();
        hand_over_marks(false);
        assert_eq!(*MARKS_READ.lock().unwrap(), before, "not handed over");
        assert!(marks_behind(), "tried again");
        drop(busy);
        hand_over_marks(false);
        assert!(MARKS_READ.lock().unwrap().is_some());
    }

    /// Runs `f` with a plugin in the list, as if its DLL had been loaded
    pub(crate) unsafe fn with_plugin<P: Plugin>(id: &str, events: &str, f: impl FnOnce(&Arc<HostCtx>)) {
        let ctx = HostCtx::new(id);
        let host = crate::host::table(&ctx);
        let vt = evi_plugin::__export::<P>(&*host);
        let events = events.split(',').map(String::from).collect();
        LOADED.write().unwrap().push(Arc::new(Loaded { id: id.into(), dll: PathBuf::new(), module: HMODULE::default(), vt, events, settings: Mutex::default(), _host: host, ctx: ctx.clone() }));
        f(&ctx);
        let l = {
            let mut g = LOADED.write().unwrap();
            let i = g.iter().position(|l| l.id == id).unwrap();
            g.remove(i)
        };
        // Other tests may be calling it from a snapshot
        l.ctx.stop_calls();
        ((*l.vt).stop)((*l.vt).state);
    }

    #[test]
    fn a_call_holds_up_its_own_plugins_end_and_no_list() {
        use std::sync::atomic::AtomicBool;
        static INSIDE: AtomicBool = AtomicBool::new(false);
        static GO: AtomicBool = AtomicBool::new(false);
        struct Slow;
        impl Plugin for Slow {
            fn new(_: Evi) -> Self { Self }
            fn timer(&self, _: &str) {
                INSIDE.store(true, Ordering::SeqCst);
                while !GO.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let id = "slow-call-test";
        unsafe {
            with_plugin::<Slow>(id, "", |ctx| {
                std::thread::scope(|s| {
                    let call = s.spawn(|| timer(id, "t"));
                    while !INSIDE.load(Ordering::SeqCst) {
                        std::thread::yield_now();
                    }
                    // Tried a few times, as other tests look at the list too
                    let free = (0..1000).any(|_| {
                        std::thread::sleep(Duration::from_millis(1));
                        LOADED.try_write().is_ok()
                    });
                    let stopping = s.spawn(|| ctx.stop_calls());
                    while ctx.is_alive() {
                        std::thread::yield_now();
                    }
                    let waits = !stopping.is_finished();
                    let plugin = by_id(id).unwrap();
                    let turned_away = plugin.enter().is_none();
                    GO.store(true, Ordering::SeqCst);
                    stopping.join().unwrap();
                    call.join().unwrap();
                    assert!(free, "the list can change while the call runs");
                    assert!(waits, "the DLL can't go while the call runs");
                    assert!(turned_away);
                });
            });
        }
    }

    static HEARD: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    struct Listener(Evi);
    impl Plugin for Listener {
        fn new(evi: Evi) -> Self { Self(evi) }
        fn gateway(&self, event: &str, payload: &mut [u8]) {
            assert!(!self.0.replace_event(r#"{"t":"DRAFT_CHANGE","d":{}}"#), "nothing reads a change");
            HEARD.lock().unwrap().push((event.into(), String::from_utf8(payload.to_vec()).unwrap()));
        }
    }

    #[test]
    fn what_you_type_waits_for_your_yes() {
        use serde_json::json;
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os("APPDATA");
        let root = std::env::temp_dir().join(format!("evi-typing-access-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Evi")).unwrap();
        std::env::set_var("APPDATA", &root);
        let id = "typing-test";
        let heard = || std::mem::take(&mut *HEARD.lock().unwrap());
        let typed = json!({ "channel_id": "80", "content": "a \"b\"" });
        let hears_typing = || {
            local("DRAFT_CHANGE", &typed);
            heard()
        };
        assert!(!wanted("DRAFT_CHANGE"));
        unsafe {
            with_plugin::<Listener>(id, "CHANNEL_SELECT,DRAFT_CHANGE", |ctx| {
                assert!(wanted("DRAFT_CHANGE") && !wanted("NOT_AN_EVENT"));
                local("CHANNEL_SELECT", &json!({ "guild_id": null, "channel_id": "80" }));
                assert_eq!(heard(), [("CHANNEL_SELECT".to_string(), r#"{"t":"CHANNEL_SELECT","s":null,"op":0,"d":{"channel_id":"80","guild_id":null}}"#.to_string())]);

                assert!(hears_typing().is_empty(), "not before you said yes");
                let token = loop {
                    if let Some(r) = &*ctx.review.lock().unwrap() { break r.token; }
                    std::thread::sleep(Duration::from_millis(5));
                };
                services::review::reply(token, true);
                while !services::items(ctx).iter().any(|i| matches!(i, UiItem::Row { button: Some(b), .. } if b == "Turn off")) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(hears_typing(), [("DRAFT_CHANGE".to_string(), r#"{"t":"DRAFT_CHANGE","s":null,"op":0,"d":{"channel_id":"80","content":"a \"b\""}}"#.to_string())]);
                assert!(services::consent::pressed(id, "evi.typing-access"));
                assert!(hears_typing().is_empty(), "turned off in its settings");
            });
        }
        services::consent::forget(id);
        match old { Some(v) => std::env::set_var("APPDATA", v), None => std::env::remove_var("APPDATA") }
        let _ = std::fs::remove_dir_all(root);
    }

    static JOINED: Mutex<Vec<(u32, u64)>> = Mutex::new(Vec::new());
    struct Joins(#[allow(dead_code)] evi_plugin::extensions::Handle);
    impl Plugin for Joins {
        fn new(evi: Evi) -> Self {
            Self(evi.register(9, evi_plugin::extensions::Resource::VoiceJoin).unwrap())
        }
        fn extension(&self, event: evi_plugin::extensions::Event) -> evi_plugin::extensions::Reply {
            if let evi_plugin::extensions::Event::VoiceJoin { tag, channel } = event {
                JOINED.lock().unwrap().push((tag, channel));
            }
            evi_plugin::extensions::Reply::Pass
        }
    }

    /// In processes of their own: they sign accounts in, and the other tests have none
    #[test]
    fn with_accounts_signed_in() {
        for test in ["plugins::tests::voice_reaches_a_plugin", "plugins::tests::opening_something_takes_a_click"] {
            let run = std::process::Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", test]).output().unwrap();
            let said = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && said.contains("1 passed"), "{said}");
        }
    }

    #[test]
    #[ignore = "run by with_accounts_signed_in"]
    fn opening_something_takes_a_click() {
        use crate::handoff::{go, Place};
        use evi_plugin::{extensions::Error, links::Destination};
        crate::discord::fixture_accounts();
        unsafe {
            with_plugin::<Listener>("opens-test", "", |ctx| {
                drop(snapshot().iter().find_map(|l| services::account(l)));
                let chat = Place::Chat(Destination { guild: None, channel: 7.try_into().unwrap(), message: None });
                let person = Place::Person(8.try_into().unwrap());
                for (first, then) in [(chat, person), (person, chat)] {
                    assert_eq!(go(ctx, 1, first), Err(Error::Refused));
                    ctx.pressed();
                    assert_eq!((go(ctx, 1, first), go(ctx, 1, then)), (Ok(()), Err(Error::Refused)), "one click opens one thing");
                }
            });
        }
    }

    #[test]
    #[ignore = "run by with_accounts_signed_in"]
    fn voice_reaches_a_plugin() {
        use serde_json::json;
        crate::discord::fixture_accounts();
        let send = |connection: usize, event: &str, d: Value| {
            gateway_on(connection, &mut serde_json::to_vec(&json!({ "t": event, "d": d })).unwrap());
        };
        let moved = |connection: usize, user: &str, channel: Option<&str>| {
            send(connection, "VOICE_STATE_UPDATE", json!({ "user_id": user, "session_id": format!("pc{user}"), "guild_id": "12", "channel_id": channel }));
            std::mem::take(&mut *HEARD.lock().unwrap()).into_iter().map(|(event, payload)| match event.as_str() {
                "VOICE_CHANNEL_SELECT" => format!("picked {}", serde_json::from_str::<Value>(&payload).unwrap()["d"]),
                _ => event,
            }).collect::<Vec<_>>()
        };
        unsafe {
            with_plugin::<Listener>("voice-test", "VOICE_CHANNEL_SELECT,VOICE_STATE_UPDATE", |_| {
                for (connection, user) in [(1, "101"), (2, "102")] {
                    send(connection, "READY", json!({ "session_id": format!("pc{user}"), "user": { "id": user }, "guilds": [] }));
                }
                crate::stores::voice_asks(Some(20));
                assert_eq!(moved(1, "101", Some("20")), [r#"picked {"channel_id":"20","guild_id":"12"}"#, "VOICE_STATE_UPDATE"], "before the event");
                assert_eq!(moved(2, "101", Some("20")), ["VOICE_STATE_UPDATE"], "the other account hears of it too");
                assert_eq!(moved(1, "101", Some("30")), ["VOICE_STATE_UPDATE"], "somebody moved you");
                crate::stores::voice_asks(None);
                assert_eq!(moved(1, "101", None), [r#"picked {"channel_id":null,"guild_id":"12"}"#, "VOICE_STATE_UPDATE"]);
                crate::stores::voice_asks(Some(20));
                assert_eq!(moved(2, "102", Some("20")), ["VOICE_STATE_UPDATE"], "an account that isn't shown");
            });
            with_plugin::<Joins>("joins-test", "", |_| {
                drop(snapshot().iter().find_map(|l| services::account(l)));
                for channel in [Some("40"), Some("40"), None, Some("50")] {
                    moved(1, "101", channel);
                    moved(2, "102", channel);
                }
                assert_eq!(*JOINED.lock().unwrap(), [(9, 40), (9, 50)]);
            });
        }
    }

    /// pages.rs, woken by the plugin's `refresh`, reads the marks before the plugin has set its own:
    /// Phoenix still has them once the event is passed on
    #[test]
    fn marks_set_after_a_refresh_go_with_the_event() {
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        static MARK: Mutex<Option<u64>> = Mutex::new(None);
        static READ: Mutex<Vec<Option<u64>>> = Mutex::new(Vec::new());
        struct Marks(Evi);
        impl Plugin for Marks {
            fn new(evi: Evi) -> Self { Self(evi) }
            fn gateway(&self, _: &str, _: &mut [u8]) {
                self.0.refresh();
                std::thread::spawn(|| hand_over_marks(false)).join().unwrap();
                *MARK.lock().unwrap() = Some(77);
            }
            fn watched(&self) -> Vec<String> {
                let mark = *MARK.lock().unwrap();
                READ.lock().unwrap().push(mark);
                mark.map(|m| format!("tint:{m}")).into_iter().collect()
            }
        }
        unsafe {
            with_plugin::<Marks>("marks-test", "MESSAGE_CREATE", |_| {
                let mut event = br#"{"t":"MESSAGE_CREATE","d":{"id":"77","channel_id":"5"}}"#.to_vec();
                assert!(gateway(&mut event).is_none());
                let read = READ.lock().unwrap().clone();
                assert!(read.contains(&None), "read by the other thread meanwhile");
                assert_eq!(read.last(), Some(&Some(77)));
            });
        }
        hand_over_marks(true);
    }

    #[test]
    fn a_question_stands_alone_and_evis_rows_are_its_own() {
        use evi_plugin::{extensions::settings::{Control, Field}, Opt, Row};
        const EVIS: &str = "evi.chat-access";
        struct Rows;
        impl Plugin for Rows {
            fn new(_: Evi) -> Self { Self }
            fn options(&self) -> Vec<Opt> { vec![Opt::switch("on", "On", "", true), Opt::switch("own", "Own", "", true).hidden()] }
            fn fields(&self) -> Vec<Field> {
                [EVIS, "field"].map(|id| Field::new(id, "A field", Control::Button(None))).into()
            }
            fn panel(&self) -> Vec<Row> { [EVIS, "row"].map(|id| Row::action(id, "A row", "", "Press")).into() }
        }
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let id = "rows-test";
        let rows = |items: &[UiItem]| items.iter().filter_map(|i| match i { UiItem::Row { id, .. } => Some(id.clone()), _ => None }).collect::<Vec<_>>();
        unsafe {
            with_plugin::<Rows>(id, "", |ctx| {
                let items = shown(ui(id));
                assert_eq!((items.len(), rows(&items)), (3, vec!["field".to_string(), "row".into()]));
                assert_eq!(declared(id).len(), 4);
                let question = services::review::confirm(ctx, "Let it?".into(), "It can then.".into(), "Allow", false).unwrap();
                assert_eq!(ui(id).len(), 4);
                assert!(matches!(&shown(ui(id))[..], [UiItem::Review(_)]));
                drop(question);
                assert_eq!(shown(ui(id)).len(), 3);
            });
        }
    }

    #[test]
    fn a_web_answer_is_a_call_too() {
        let running = || RUNNING.lock().unwrap().iter().any(|c| c.who == Who::Id("web-test".into()) && c.what == "web answer");
        let before = CHANGES.load(Ordering::SeqCst);
        answered("web-test", || assert!(running()));
        assert!(!running());
        assert!(CHANGES.load(Ordering::SeqCst) > before);
        assert_eq!(Who::Id("web-test".into()).name(), "web-test");
    }
}

#[cfg(test)]
mod subjects {
    use super::about;
    use crate::host::Subject;
    use evi_plugin::{MenuKind, MenuTarget};

    #[test]
    fn a_menu_is_about_what_it_was_opened_on() {
        let on = |kind| about(&MenuTarget { kind, channel: Some("5".into()), user: Some("42".into()), message: Some("7".into()), guild: Some("9".into()) });
        assert_eq!((on(MenuKind::User), on(MenuKind::Channel)), (Some(Subject::Person(42)), Some(Subject::Channel(5))));
        for kind in [MenuKind::Message, MenuKind::Guild, MenuKind::Attach, MenuKind::Other] {
            assert_eq!(on(kind), None, "{kind:?}: it could be about several things");
        }
    }
}

#[cfg(test)]
mod followers {
    use super::*;
    use windows::Win32::Foundation::HMODULE;

    struct Private(#[allow(dead_code)] Option<evi_plugin::extensions::Handle>);
    impl evi_plugin::Plugin for Private {
        fn new(evi: evi_plugin::Evi) -> Self {
            use evi_plugin::extensions::{cover::Area, Resource};
            Private(evi.register(1, Resource::StreamCover { areas: vec![Area::DmList], channels: vec![] }).ok())
        }
    }

    #[test]
    fn a_stopped_plugins_cover_stays_unless_you_stopped_it() {
        crate::host::able("ext.stream_cover", true);
        let id = "cover-test";
        let start = || {
            let ctx = HostCtx::new(id);
            let host = crate::host::table(&ctx);
            let vt = unsafe { evi_plugin::__export::<Private>(&*host) };
            LOADED.write().unwrap().push(Arc::new(Loaded { id: id.into(), dll: PathBuf::new(), module: HMODULE::default(), vt, events: Vec::new(), settings: Default::default(), _host: host, ctx }));
        };
        let _alone = crate::cover::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
        start();
        assert!(!services::cover_areas_of(id).is_empty());
        unload_locked(id, false);
        assert!(services::cover_areas_of(id).is_empty() && crate::cover::keeps(id));
        crate::cover::let_go(id);
        assert!(!crate::cover::keeps(id), "switched off while it was pulled");
        start();
        unload_locked(id, true);
        assert!(!crate::cover::keeps(id));
    }

    struct Joins(Mutex<Option<evi_plugin::extensions::Handle>>);
    impl evi_plugin::Plugin for Joins {
        fn new(evi: evi_plugin::Evi) -> Self {
            Joins(Mutex::new(evi.register(1, evi_plugin::extensions::Resource::VoiceJoin).ok()))
        }
        fn pressed(&self, _: &str) {
            drop(self.0.lock().unwrap().take());
        }
    }

    #[test]
    fn a_plugin_without_covers_starts_and_stops_unasked() {
        let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
        let id = "no-cover-test";
        let ctx = HostCtx::new(id);
        let host = crate::host::table(&ctx);
        let vt = unsafe { evi_plugin::__export::<Joins>(&*host) };
        crate::on_screen::take_changed();
        assert!(join(Loaded { id: id.into(), dll: PathBuf::new(), module: HMODULE::default(), vt, events: Vec::new(), settings: Default::default(), _host: host, ctx: ctx.clone() }).is_none());
        assert_eq!(ctx.people.lock().unwrap().registry.entries().count(), 1);
        unsafe { ((*vt).pressed)((*vt).state, evi_plugin::Str::new("x")) };
        assert_eq!(ctx.people.lock().unwrap().registry.entries().count(), 0, "released");
        unload_locked(id, true);
        assert!(!crate::on_screen::take_changed());
    }

    type Lists = Vec<(u32, Vec<evi_plugin::extensions::on_screen::Shown>)>;
    static TOLD: Mutex<Lists> = Mutex::new(Vec::new());
    struct Follower(#[allow(dead_code)] Vec<evi_plugin::extensions::Handle>);
    impl evi_plugin::Plugin for Follower {
        fn new(evi: evi_plugin::Evi) -> Self {
            use evi_plugin::extensions::{on_screen::Part, Resource};
            let rows = Resource::OnScreen { parts: vec![Part::DmRow], channels: vec![] };
            let one = Resource::OnScreen { parts: vec![Part::DmRow, Part::ChatHeader], channels: vec![80.try_into().unwrap()] };
            Follower([(1, rows), (2, one)].into_iter().map(|(tag, r)| evi.register(tag, r).unwrap()).collect())
        }
        fn extension(&self, event: evi_plugin::extensions::Event) -> evi_plugin::extensions::Reply {
            if let evi_plugin::extensions::Event::OnScreen { tag, shown } = event {
                TOLD.lock().unwrap().push((tag, shown));
            }
            evi_plugin::extensions::Reply::Pass
        }
    }

    #[test]
    fn a_plugin_hears_where_its_chats_are_once_for_each_change() {
        use crate::cover::{Kind, Mark};
        let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
        crate::host::able("ext.on_screen", true);
        let id = "on-screen-test";
        let ctx = HostCtx::new(id);
        let host = crate::host::table(&ctx);
        let vt = unsafe { evi_plugin::__export::<Follower>(&*host) };
        assert!(crate::on_screen::take_changed(), "it registered as it was made");
        let mut told = Default::default();
        assert!(services::tell_on_screen(&[], &mut told) && told.is_empty(), "but isn't among the loaded ones yet");
        assert!(join(Loaded { id: id.into(), dll: PathBuf::new(), module: HMODULE::default(), vt, events: Vec::new(), settings: Default::default(), _host: host, ctx }).is_none());
        assert!(crate::on_screen::take_changed(), "so it's looked at again");
        let mark = |channel, kind, top| Mark { channel, kind, rect: [72, top, 424, top + 44], clip: [0, 0, 1000, 1000] };
        let mut hears = |marks: &[Mark]| {
            for _ in 0..200 {
                if services::tell_on_screen(&crate::on_screen::shown(marks, 1.0), &mut told) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let mut heard = std::mem::take(&mut *TOLD.lock().unwrap());
            heard.sort_by_key(|h| h.0);
            heard.into_iter().map(|(tag, shown)| (tag, shown.iter().map(|s| (s.channel.get(), s.rect.y as i32)).collect::<Vec<_>>())).collect::<Vec<_>>()
        };
        let marks = [mark(80, Kind::Header, 32), mark(81, Kind::Row, 344), mark(80, Kind::Row, 300)];
        assert_eq!(hears(&[]), [(1, vec![]), (2, vec![])], "at once, also that there's nothing");
        assert_eq!(hears(&marks), [(1, vec![(80, 300), (81, 344)]), (2, vec![(80, 300), (80, 32)])]);
        assert_eq!(hears(&marks), [], "nothing moved");
        assert_eq!(hears(&[marks[0], mark(81, Kind::Row, 388), marks[2]]), [(1, vec![(80, 300), (81, 388)])], "not one of the other's chats");

        unload_locked(id, true);
        assert_eq!(hears(&[]), []);
        crate::host::able("ext.on_screen", false);
    }
}
