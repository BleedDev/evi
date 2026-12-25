//! Plugins on Phoenix: Rust DLLs written against `evi_plugin`, loaded while Phoenix runs and unloaded
//! the moment they're switched off.
//!
//! They live in `%APPDATA%\Evi\phoenix-plugins\<id>\` (a `manifest.json` and the DLL it names), apart
//! from Evi's JavaScript plugins for Discord's desktop app. Their settings are the same
//! `plugins.<id>` entries in settings.json, so a plugin on both apps shares them.
//!
//! Evi owns every hook in Phoenix. A plugin only answers what Evi passes on: gateway events it asked
//! for (gateway.rs), its settings, and drawing over chat messages it asked to have found (uia.rs,
//! render.rs). While a call runs, the plugin list is read-locked, so unloading (write lock) waits
//! for it to finish before the DLL goes.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use evi_plugin::{Colour as PColour, Host, RawCanvas, RawMessage, Rect as PRect, Str, TextStyle as PStyle, Vtable, ABI};
use serde_json::Value;
use windows::core::{HSTRING, PCSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub(crate) mod people;
pub(crate) mod registry;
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
    vt: *const Vtable,
    events: Vec<String>,
    /// The settings JSON last passed on, so unchanged settings aren't sent again
    settings: String,
    /// Owned here so its pointer stays valid as long as the plugin
    _host: Box<Host>,
    ctx: Arc<HostCtx>,
}

// The plugin promises Send + Sync (evi_plugin's trait bounds); the pointers are its own
unsafe impl Send for Loaded {}
unsafe impl Sync for Loaded {}

static LOADED: RwLock<Vec<Loaded>> = RwLock::new(Vec::new());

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

fn load_locked(id: &str, dll: &Path, ctx: Arc<HostCtx>) -> Result<(), String> {
    if LOADED.read().unwrap().iter().any(|l| l.id == id) {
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
        let vt = entry(&*host);
        // Its table has at least what this interface family started with (it only grows)
        if vt.is_null() || (*vt).abi != ABI || !evi_plugin::covers((*vt).size, std::mem::offset_of!(Vtable, hosts), std::mem::size_of::<Str>()) {
            if !vt.is_null() && (*vt).abi == ABI {
                ((*vt).stop)((*vt).state);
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
        Loaded { id: id.to_string(), dll: dll.to_path_buf(), module, vt, events, settings: String::new(), _host: host, ctx }
    };
    let raced = {
        let mut g = LOADED.write().unwrap();
        if g.iter().any(|l| l.id == id) {
            Some(loaded)
        } else {
            g.push(loaded);
            None
        }
    };
    if let Some(l) = raced {
        *l.ctx.alive.write().unwrap_or_else(|e| e.into_inner()) = false;
        let dropped_hotkey = l.ctx.people.lock().ok().and_then(|mut s| s.hotkeys.active.take());
        drop(dropped_hotkey);
        unsafe {
            ((*l.vt).stop)((*l.vt).state);
            let _ = FreeLibrary(l.module);
        }
        return Ok(());
    }
    // A plugin enabled after READY must receive the already visible account too.
    let dropped_hotkey = LOADED
        .read()
        .ok()
        .and_then(|loaded| loaded.iter().find(|p| p.id == id).and_then(services::account));
    drop(dropped_hotkey);
    // Its settings, noted now (they show while it's off too)
    let _ = ui(id);
    log(&format!("plugins: started {id}"));
    crate::render::wake();
    Ok(())
}

/// Stops a plugin and unloads its DLL (after any call into it has returned)
pub fn unload(id: &str) {
    let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    unload_locked(id);
}

fn unload_locked(id: &str) {
    let l = {
        let mut g = LOADED.write().unwrap();
        let Some(i) = g.iter().position(|l| l.id == id) else { return };
        g.remove(i)
    };
    let (had_sheet, dropped_hotkey) = l
        .ctx
        .people
        .lock()
        .map_or((false, None), |mut s| {
            (services::appearance::has_sheet(&s), s.hotkeys.active.take())
        });
    drop(dropped_hotkey);
    services::invalidate_layout();
    services::native_menu::clear_plugin(id);
    services::history::cancel_plugin(id);
    crate::ui::dialogs::clear_plugin(id);
    crate::notices::clear_plugin(id);
    if had_sheet {
        services::appearance::changed();
    }
    if let Ok(mut g) = HAS_UI.lock() {
        if let Some(map) = g.as_mut() {
            map.remove(id);
        }
    }
    if let Ok(mut cache) = UI_CACHE.lock() {
        cache.remove(id);
    }
    crate::timers::forget(id);
    // Web answers still on their way stop here (a callback running now finishes first)
    *l.ctx.alive.write().unwrap_or_else(|e| e.into_inner()) = false;
    unsafe {
        ((*l.vt).stop)((*l.vt).state);
        let _ = FreeLibrary(l.module);
    }
    crate::native_ui::custom_status::plugin_stopped(id);
    log(&format!("plugins: stopped {id}"));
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
    unload_locked(id);
    if let Ok(mut g) = HAS_UI.lock() {
        if let Some(map) = g.as_mut() { map.remove(id); }
    }
    if let Ok(mut cache) = UI_CACHE.lock() {
        cache.remove(id);
    }
    // One rename takes it all away at once, then the leftovers are deleted
    let staging = crate::data::dir().join("store-staging");
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let trash = staging.join(format!("{id}-removed-{n:x}"));
    std::fs::rename(&folder, &trash).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&trash);
    services::chats::forget(id);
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
    let s = LAST_SETTINGS.lock().unwrap().clone();
    if let Some(s) = s {
        sync(&s);
    }
}

/// Follows Evi's settings: starts plugins switched on, stops ones switched off, passes on options.
/// A plugin evi.rest pulled doesn't run, whatever its switch says (pulls.rs)
pub fn sync(settings: &Value) {
    let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    *LAST_SETTINGS.lock().unwrap() = Some(settings.clone());
    let installed = installed();
    let pulled = |p: &Installed| crate::pulls::pull_for(&p.id, &p.version).is_some();
    let switched_on = |p: &Installed| settings.pointer(&format!("/plugins/{}/enabled", p.id)).and_then(|v| v.as_bool()).unwrap_or(p.enabled_by_default);
    {
        let mut held = HELD.lock().unwrap();
        for p in installed.iter().filter(|p| switched_on(p) && pulled(p)) {
            if !held.contains(&p.id) {
                log(&format!("plugins: {} {} isn't started: evi.rest pulled it", p.id, p.version));
                held.push(p.id.clone());
            }
        }
        held.retain(|id| installed.iter().any(|p| &p.id == id && pulled(p)));
    }
    let enabled = |p: &Installed| switched_on(p) && !pulled(p);
    let running: Vec<(String, PathBuf)> = LOADED.read().unwrap().iter().map(|l| (l.id.clone(), l.dll.clone())).collect();
    for (id, dll) in &running {
        if !installed.iter().any(|p| &p.id == id && enabled(p) && &p.dll == dll) {
            unload_locked(id);
        }
    }
    for p in installed.iter().filter(|p| enabled(p)) {
        if let Err(e) = load_locked(&p.id, &p.dll, HostCtx::new(&p.id)) {
            log(&format!("plugins: {} didn't start: {e}", p.id));
            crate::pulls::report(&p.id, &p.version, "load", &e);
        }
    }
    let mut pending = Vec::new();
    {
        let mut g = LOADED.write().unwrap();
        for l in g.iter_mut() {
            // Secret values decrypted (secret.rs): the plugin gets text, settings.json keeps them protected
            let json = settings
                .pointer(&format!("/plugins/{}/settings", l.id))
                .and_then(|v| v.as_object())
                .map_or("{}".to_string(), |o| Value::Object(crate::secret::for_plugin(o)).to_string());
            if json != l.settings {
                l.settings = json.clone();
                pending.push((l.id.clone(), json));
            }
        }
    }
    if !pending.is_empty() {
        if let Ok(g) = LOADED.read() {
            for (id, json) in pending {
                if let Some(l) = g.iter().find(|l| l.id == id) {
                    services::configure(&l.ctx, l.vt, &json);
                }
            }
        }
    }
    sweep(&installed);
}

/// Deletes DLLs an update replaced, once nothing has them loaded (a locked one waits for next time)
fn sweep(installed: &[Installed]) {
    for p in installed {
        let Some(folder) = p.dll.parent() else { continue };
        let Ok(entries) = std::fs::read_dir(folder) else { continue };
        for e in entries.flatten() {
            let f = e.path();
            if f != p.dll && f.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")) {
                let _ = std::fs::remove_file(&f);
            }
        }
    }
}

/// Passes settings to one loaded plugin (previews, which don't read settings.json)
pub fn sync_preview(id: &str, json: &str) {
    if let Some(l) = LOADED.read().unwrap().iter().find(|l| l.id == id) {
        services::configure(&l.ctx, l.vt, json);
    }
}

/// A gateway payload (JSON) on its way to Phoenix: to every plugin that asked for its event
/// A gateway message on its way to Phoenix, to the plugins that asked for its event; what Phoenix
/// should get instead when a plugin replaced it (`Evi::replace_event`)
pub fn gateway(buf: &mut [u8]) -> Option<Vec<u8>> {
    crate::cost::time(&crate::cost::GATEWAY, || gateway_now(buf))
}

fn gateway_now(buf: &mut [u8]) -> Option<Vec<u8>> {
    let event = event_name(buf)?;
    // Who you are and where channels are, whatever plugins run (one may start later and ask)
    crate::discord::seen(&event, buf);
    match event.as_str() {
        "LOGOUT" => {
            crate::native_ui::history_ops::reset();
            crate::native_ui::custom_status::reset();
            crate::native_ui::spotify::reset();
        }
        "USER_SETTINGS_PROTO_UPDATE" => crate::native_ui::custom_status::seen(buf),
        _ => {}
    }
    // Keep live store mirror updated even if no plugin currently subscribes.
    let store_deltas = crate::stores::observe_gateway(&event, buf);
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
    // Waits out a plugin starting or stopping, so no event is missed
    let Ok(g) = LOADED.read() else { return None };
    if g.is_empty() {
        return None;
    }
    services::notify_stores(&g, &store_deltas, buf);
    let mut told = false;
    // A replacement goes on to the plugins after (as the same event, whatever it says now)
    let mut replaced: Option<Vec<u8>> = None;
    crate::host::with_messages(about, || for l in g.iter() {
        let legacy = l.events.contains(&event);
        if !legacy && !services::listens(&l.ctx, &event) { continue; }
        let now: &mut [u8] = match replaced.as_mut() {
            Some(v) => v.as_mut_slice(),
            None => &mut *buf,
        };
        let (ptr, len) = (now.as_mut_ptr(), now.len());
        if let Some(v) = crate::host::replacing(|| {
            services::deliver(&l.ctx, l.vt, &event, now);
            if legacy { unsafe { ((*l.vt).gateway)((*l.vt).state, Str::new(&event), ptr, len) }; }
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
        crate::cost::time(&crate::cost::LISTS, || {
            let (_, tinted, labels, notes) = reported_marks();
            crate::tint::set(&tinted);
            crate::label::set(labels);
            crate::label::set_notes(notes);
        });
    }
    replaced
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
/// place, text and tooltip
fn reported() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let Ok(g) = LOADED.try_read() else { return out };
    for l in g.iter() {
        unsafe { ((*l.vt).watched)((*l.vt).state, &mut out as *mut Vec<String> as *mut c_void, push_id) };
    }
    out.sort();
    out.dedup();
    out
}

/// A setting or a panel row a plugin has (`Plugin::options`, `Plugin::panel`)
#[derive(Clone, Debug, PartialEq)]
pub enum UiItem {
    Viewer(services::viewer::Viewer),
    Review(Box<services::review::Review>),
    Field(evi_plugin::extensions::settings::Field),
    Command(evi_plugin::extensions::commands::Command),
    Widget { key: std::num::NonZeroU64, scope: u64, node: u32, widget: evi_plugin::extensions::ui::Widget },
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
        .collect()
}

/// Plugins with settings or rows of their own, as last asked (`ui`)
static HAS_UI: std::sync::Mutex<Option<HashMap<String, bool>>> = std::sync::Mutex::new(None);
/// Last persisted `.options` contents per plugin id, avoiding disk I/O on every settings frame
static UI_CACHE: std::sync::LazyLock<std::sync::Mutex<HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

/// Whether a plugin has settings or rows of its own, as last asked
pub fn has_options(id: &str) -> bool {
    HAS_UI.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(id).copied())).unwrap_or(false)
}

fn note_ui(id: &str, items: Vec<UiItem>) -> Vec<UiItem> {
    if let Ok(mut g) = HAS_UI.lock() {
        g.get_or_insert_with(HashMap::new).insert(id.to_string(), !items.is_empty());
    }
    items
}

/// Where a plugin's settings are kept while it isn't running, so they show even then
fn ui_cache(id: &str) -> PathBuf {
    dir().join(id).join(".options")
}

/// A plugin's settings and rows: asked of it when it runs (and its settings noted for when it
/// doesn't), else its settings as last noted
pub fn ui(id: &str) -> Vec<UiItem> {
    let mut lines: Vec<String> = Vec::new();
    let mut running = false;
    let mut extra = Vec::new();
    let mut parsed: Option<Vec<UiItem>> = None;
    if let Ok(g) = LOADED.try_read() {
        if let Some(l) = g.iter().find(|l| l.id == id) {
            running = true;
            extra = services::items(&l.ctx);
            unsafe {
                if evi_plugin::covers((*l.vt).size, std::mem::offset_of!(Vtable, ui), std::mem::size_of::<usize>()) {
                    ((*l.vt).ui)((*l.vt).state, &mut lines as *mut Vec<String> as *mut c_void, push_id);
                }
            }
            let items = parse_ui(&lines);
            let options = items
                .iter()
                .filter(|item| match item {
                    UiItem::Switch { .. } => true,
                    UiItem::Select { choices, .. } => choices.len() <= 32,
                    _ => false,
                })
                .take(64)
                .cloned()
                .collect();
            if let Ok(mut state) = l.ctx.people.lock() {
                state.options = options;
            }
            parsed = Some(items);
        }
    }
    if !running {
        let cached = UI_CACHE.lock().ok().and_then(|c| c.get(id).cloned());
        let text = cached.unwrap_or_else(|| {
            let disk = std::fs::read_to_string(ui_cache(id)).unwrap_or_default();
            if let Ok(mut cache) = UI_CACHE.lock() {
                cache.insert(id.to_string(), disk.clone());
            }
            disk
        });
        lines = text.lines().map(String::from).collect();
        return note_ui(id, parse_ui(&lines));
    }
    let options: String = lines
        .iter()
        .filter(|l| l.starts_with("opt") || l.starts_with("field_v1"))
        .map(|l| format!("{}\n", l.replace('\n', " ")))
        .collect();
    let unchanged = UI_CACHE
        .lock()
        .ok()
        .is_some_and(|c| c.get(id).map(String::as_str) == Some(options.as_str()));
    if !unchanged {
        if std::fs::read_to_string(ui_cache(id)).ok().as_deref() != Some(options.as_str()) {
            let _ = std::fs::write(ui_cache(id), &options);
        }
        if let Ok(mut cache) = UI_CACHE.lock() {
            cache.insert(id.to_string(), options);
        }
    }
    let mut items = parsed.unwrap_or_else(|| parse_ui(&lines));
    items.extend(extra);
    note_ui(id, items)
}

/// A plugin's timer is due (timers.rs, on its thread). The list stays read meanwhile, so the plugin
/// can't stop in the middle of it.
pub fn timer(id: &str, timer: &str) {
    let Ok(g) = LOADED.read() else { return };
    let Some(l) = g.iter().find(|l| l.id == id) else { return };
    unsafe {
        if evi_plugin::covers((*l.vt).size, std::mem::offset_of!(Vtable, timer), std::mem::size_of::<usize>()) {
            ((*l.vt).timer)((*l.vt).state, Str::new(timer));
        }
    }
}

/// Whether a plugin is running now
pub fn any_running(id: &str) -> bool {
    LOADED.try_read().is_ok_and(|g| g.iter().any(|l| l.id == id))
}

/// Host context for a currently running plugin (non-blocking on `LOADED`).
pub(crate) fn ctx_of(id: &str) -> Option<Arc<HostCtx>> {
    LOADED.try_read().ok()?.iter().find(|l| l.id == id).map(|l| Arc::clone(&l.ctx))
}

/// Queries a running plugin's legacy `Vtable::dialog` callback (non-blocking on `LOADED`).
pub(crate) fn dialog_query(plugin_id: &str, dialog_id: &str) -> Option<Vec<String>> {
    let g = LOADED.try_read().ok()?;
    let l = g.iter().find(|l| l.id == plugin_id)?;
    unsafe { crate::ui::dialogs::query_vtable(l.vt, dialog_id) }
}

/// Sends a legacy dialog input event (`Vtable::input`) to a running plugin.
pub(crate) fn dialog_input(plugin_id: &str, dialog_id: &str, item_id: &str, value: &str) {
    let Ok(g) = LOADED.try_read() else { return };
    let Some(l) = g.iter().find(|l| l.id == plugin_id) else { return };
    unsafe {
        let _ = crate::ui::dialogs::send_vtable_input(l.vt, dialog_id, item_id, value);
    }
}

/// A panel row's button was pressed
pub fn press(id: &str, row: &str) {
    if row == services::chats::ROW {
        services::chats::pressed(id);
        return;
    }
    if let Ok(g) = LOADED.read() {
        if let Some(l) = g.iter().find(|l| l.id == id) {
            unsafe {
                if evi_plugin::covers((*l.vt).size, std::mem::offset_of!(Vtable, pressed), std::mem::size_of::<usize>()) {
                    ((*l.vt).pressed)((*l.vt).state, Str::new(row));
                }
            }
        }
    }
    log(&format!("plugins: {id}: {row} pressed"));
    crate::render::wake();
}

/// Every running plugin's items for a right-click menu on `target` (`MenuTarget::line`):
/// (plugin, item); never waits for a plugin being loaded or stopped
pub(crate) fn menu_items(target: &str) -> Vec<(String, crate::menus::Entry)> {
    let mut out = Vec::new();
    let Ok(g) = LOADED.try_read() else { return out };
    let blocked=services::choices::taken(&g);
    for l in g.iter() {
        let mut lines: Vec<String> = Vec::new();
        unsafe {
            if !evi_plugin::covers((*l.vt).size, std::mem::offset_of!(Vtable, menu), std::mem::size_of::<usize>()) {
                continue;
            }
            ((*l.vt).menu)((*l.vt).state, Str::new(target), &mut lines as *mut Vec<String> as *mut c_void, push_id);
        }
        let extra = services::menu(l, blocked, target);
        out.extend(lines.iter().filter_map(|line| evi_plugin::MenuItem::parse(line)).filter(|i|!i.id.starts_with('\u{1e}')).map(crate::menus::Entry::from).take(8).chain(extra).take(16).map(|i| (l.id.clone(), i)));
    }
    out
}

/// The first running plugin's line under someone's name (`Plugin::under_name`); never waits
/// for a plugin being loaded or stopped
pub fn under_name(user: &str) -> Option<String> {
    let g = LOADED.try_read().ok()?;
    g.iter()
        .filter(|l| l.ctx.people.try_lock().is_ok_and(|s| s.current()))
        .find_map(|l| unsafe { people::subtitle(l.vt, user) })
}

/// A plugin's menu item was clicked
pub fn menu_pressed(id: &str, item: &str, target: &str) {
    if let Ok(g) = LOADED.read() {
        if let Some(l) = g.iter().find(|l| l.id == id) {
            unsafe {
                if services::clicked(l, services::choices::taken(&g), item, target) { return; }
                if evi_plugin::covers((*l.vt).size, std::mem::offset_of!(Vtable, menu_pressed), std::mem::size_of::<usize>()) {
                    ((*l.vt).menu_pressed)((*l.vt).state, Str::new(item), Str::new(target));
                }
            }
        }
    }
    log(&format!("plugins: {id}: menu item {item} clicked"));
    crate::render::wake();
}

/// All message marks reported by plugins in a single pass:
/// `(watched, tinted, labels, notes)`
pub(crate) fn reported_marks() -> (
    Vec<String>,
    Vec<String>,
    Vec<(u64, String, String)>,
    Vec<(u64, String, String, bool)>,
) {
    let mut watched = Vec::new();
    let mut tinted = Vec::new();
    let mut labels = Vec::new();
    let mut notes: Vec<(u64, usize, String, String, bool)> = Vec::new();
    for s in reported() {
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
    LOADED.try_read().is_ok_and(|g| !g.is_empty())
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
    let Ok(g) = LOADED.try_read() else { return };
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
    for l in g.iter() {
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
        unsafe { ((*l.vt).draw_chat)((*l.vt).state, &canvas, raw.as_ptr(), raw.len(), pr(clip), has, mx, my) };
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
