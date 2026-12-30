//! Evi's data folder (%APPDATA%\Evi, ~/.config/evi on Linux), shared with Evi on Discord's desktop
//! app: the plugins and themes installed there, and settings.json, which both read and write.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// Held by tests that point APPDATA (`sys::EVI_DIR_VAR`) somewhere else, so they don't move each other's files
#[cfg(test)]
pub static TEST_APPDATA: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Environment variables changed for one test: it holds `TEST_APPDATA`, and puts back what they were
/// when it's dropped, also when the test fails. One per test (a second would wait for the first)
#[cfg(test)]
pub(crate) struct EnvGuard {
    /// What each was before its first change
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    /// (let go after `drop` has put them back)
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl EnvGuard {
    pub(crate) fn set(vars: &[(&'static str, &Path)]) -> Self {
        let mut guard = Self { saved: Vec::new(), _lock: TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner()) };
        for &(key, value) in vars {
            guard.put(key, value);
        }
        guard
    }

    /// Changes one more, or one of them again
    pub(crate) fn put(&mut self, key: &'static str, value: impl AsRef<std::ffi::OsStr>) {
        if !self.saved.iter().any(|(k, _)| *k == key) {
            self.saved.push((key, std::env::var_os(key)));
        }
        std::env::set_var(key, value);
    }
}

#[cfg(test)]
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, before) in self.saved.drain(..) {
            match before {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

pub fn dir() -> PathBuf {
    crate::sys::evi_dir()
}

/// The most that's read of a file in Evi's folders: a plugin's manifest and what else describes it, and
/// anything else that's text
pub(crate) const MOST_MANIFEST: u64 = 4 << 20;
pub(crate) const MOST_TEXT: u64 = 32 << 20;

/// A file somebody else may have put there, whole. Only a real file of `most` bytes or less: reading a
/// named pipe waits for whoever writes to it, and holds up everything after it
pub(crate) fn read_file(p: &Path, most: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    // (opening a pipe waits too, without this. It means nothing to a file)
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
    let file = open.open(p)?;
    let is = file.metadata()?;
    if !is.is_file() {
        return Err(std::io::Error::other("it isn't a file"));
    }
    let mut bytes = Vec::new();
    if is.len() > most || file.take(most + 1).read_to_end(&mut bytes)? as u64 > most {
        return Err(std::io::Error::other("it's too big"));
    }
    Ok(bytes)
}

/// `read_file` for one with text in it
pub(crate) fn read_text(p: &Path, most: u64) -> Option<String> {
    String::from_utf8(read_file(p, most).ok()?).ok()
}

fn read(p: &Path) -> Option<String> {
    read_text(p, MOST_TEXT)
}

static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static WRITE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Up by one whenever Evi writes one of its files or reads them all: what was being read then may
/// be from before
static CHANGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn write_atomic_locked(p: &Path, text: &str) -> Result<(), String> {
    CHANGES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let seq = WRITE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = p.with_extension(format!("tmp-phoenix-{}-{seq}", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    if let Err(e) = std::fs::rename(&tmp, p) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

pub(crate) fn write_atomic(p: &Path, text: &str) -> Result<(), String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_atomic_locked(p, text)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub authors: Vec<String>,
    pub native: bool,
    pub enabled_by_default: bool,
    /// It has settings Evi can show without running it
    pub has_settings: bool,
    pub store: bool,
    /// (version, notes), newest first
    pub changelog: Vec<(String, Vec<String>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub file: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
}

pub struct Data {
    pub settings: Value,
    pub plugins: Vec<Plugin>,
    pub themes: Vec<Theme>,
    /// The last save that failed, said where it happened
    pub error: Option<String>,
    /// Never written (previews)
    pub read_only: bool,
}

/// What settings.json says. Anything but an object is as good as none: writing a setting into it
/// would end Discord
fn settings_in(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok().filter(Value::is_object)
}

/// A plugin defines settings when its definition has a `settings` key (a settings panel alone needs
/// the plugin running, which it isn't on Phoenix).
fn defines_settings(code: &str) -> bool {
    let b = code.as_bytes();
    let mut i = 0;
    while let Some(p) = code[i..].find("settings") {
        let at = i + p;
        let before = if at > 0 { b[at - 1] } else { b' ' };
        let mut j = at + 8;
        while j < b.len() && b[j] == b' ' {
            j += 1;
        }
        if !(before.is_ascii_alphanumeric() || before == b'_' || before == b'.' || before == b'$') && j < b.len() && matches!(b[j], b':' | b',' | b'}') {
            return true;
        }
        i = at + 8;
    }
    false
}

/// `/** @name Midnight @author ... */` headers, as BetterDiscord themes write them
fn theme_meta(file: &str, css: &str) -> Theme {
    let head = css.find("*/").map_or("", |e| &css[..e]);
    let tag = |t: &str| {
        head.lines()
            .find_map(|l| l.trim().trim_start_matches(['*', '/', ' ']).strip_prefix(t).map(|v| v.trim().to_string()))
            .unwrap_or_default()
    };
    let name = tag("@name");
    Theme {
        file: file.to_string(),
        name: if name.is_empty() { file.trim_end_matches(".css").to_string() } else { name },
        author: tag("@author"),
        version: tag("@version"),
        description: tag("@description"),
    }
}

impl Data {
    pub fn load() -> Data {
        CHANGES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let data = Self::read_all();
        data.sync_plugins();
        data
    }

    fn same(&self, other: &Data) -> bool {
        self.settings == other.settings && self.plugins == other.plugins && self.themes == other.themes
    }

    /// Unlike `load`, starts and stops no plugins.
    pub(crate) fn reread(&mut self) {
        *self = Data { read_only: self.read_only, error: self.error.take(), ..Self::read_all() };
    }

    /// What's on disk now, without starting or stopping anything (any thread)
    fn read_all() -> Data {
        let dir = dir();
        let settings: Value = read(&dir.join("settings.json")).and_then(|s| settings_in(&s)).unwrap_or(json!({}));
        let mut plugins = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir.join("plugins")) {
            for e in entries.flatten() {
                let p = e.path();
                if !p.is_dir() {
                    continue;
                }
                let Some(m) = read_text(&p.join("manifest.json"), MOST_MANIFEST).and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
                let s = |k: &str| m.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                let main = m.get("main").and_then(|v| v.as_str()).unwrap_or("index.js");
                let code = read(&p.join(main)).unwrap_or_default();
                plugins.push(Plugin {
                    id: s("id"),
                    name: s("name"),
                    description: s("description"),
                    version: s("version"),
                    authors: m.get("authors").and_then(|a| a.as_array()).map_or(Vec::new(), |a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()),
                    // A native module file (or `true`)
                    native: m.get("native").is_some_and(|v| v.as_bool().unwrap_or(false) || v.as_str().is_some_and(|s| !s.is_empty())),
                    enabled_by_default: m.get("enabledByDefault").and_then(|v| v.as_bool()).unwrap_or(false),
                    has_settings: defines_settings(&code),
                    store: p.join(".evi-store.json").exists() || p.join(".store").exists(),
                    changelog: m.get("changelog").and_then(|c| c.as_array()).map_or(Vec::new(), |c| {
                        c.iter()
                            .filter_map(|e| {
                                let v = e.get("version")?.as_str()?.to_string();
                                let notes = e.get("notes")?.as_array()?.iter().filter_map(|n| n.as_str().map(String::from)).collect();
                                Some((v, notes))
                            })
                            .collect()
                    }),
                });
            }
        }
        plugins.retain(|p| !p.id.is_empty());
        // Only what runs in Phoenix: the plugins installed for it (phoenix-plugins), with the settings
        // of the desktop copy when there is one (they share settings)
        let desktop = std::mem::take(&mut plugins);
        for p in crate::plugins::installed() {
            let d = desktop.iter().find(|d| d.id == p.id);
            let own_settings = !crate::plugins::ui(&p.id).is_empty();
            plugins.push(Plugin {
                id: p.id,
                name: p.name,
                description: p.description,
                version: p.version,
                authors: p.authors,
                native: false,
                enabled_by_default: p.enabled_by_default,
                // Its own settings (`Plugin::options`), or the desktop copy's
                has_settings: own_settings || d.is_some_and(|d| d.has_settings),
                store: false,
                changelog: p.changelog,
            });
        }
        plugins.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let mut themes = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir.join("themes")) {
            for e in entries.flatten() {
                let f = e.file_name().to_string_lossy().into_owned();
                if f.ends_with(".css") {
                    themes.push(theme_meta(&f, &read(&e.path()).unwrap_or_default()));
                }
            }
        }
        themes.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Data { settings, plugins, themes, error: None, read_only: false }
    }

    pub fn enabled(&self, p: &Plugin) -> bool {
        self.settings.pointer(&format!("/plugins/{}/enabled", p.id)).and_then(|v| v.as_bool()).unwrap_or(p.enabled_by_default)
    }

    pub fn set_enabled(&mut self, id: &str, on: bool) {
        if !self.settings.get("plugins").is_some_and(|v| v.is_object()) {
            self.settings["plugins"] = json!({});
        }
        let entry = &mut self.settings["plugins"][id];
        if !entry.is_object() {
            *entry = json!({});
        }
        entry["enabled"] = json!(on);
    }

    /// A plugin's setting (`plugins.<id>.settings.<key>`), shared with its desktop copy
    pub fn plugin_setting(&self, id: &str, key: &str) -> Option<&Value> {
        self.settings.get("plugins")?.get(id)?.get("settings")?.get(key)
    }

    pub fn set_plugin_setting(&mut self, id: &str, key: &str, value: Value) {
        if !self.settings.get("plugins").is_some_and(|v| v.is_object()) {
            self.settings["plugins"] = json!({});
        }
        let entry = &mut self.settings["plugins"][id];
        if !entry.is_object() {
            *entry = json!({});
        }
        if !entry.get("settings").is_some_and(|v| v.is_object()) {
            entry["settings"] = json!({});
        }
        entry["settings"][key] = value;
    }

    /// Back to each plugin's own default (its saved settings stay)
    pub fn reset_enabled(&mut self) {
        if let Some(map) = self.settings.get_mut("plugins").and_then(|v| v.as_object_mut()) {
            for v in map.values_mut() {
                if let Some(o) = v.as_object_mut() {
                    o.remove("enabled");
                }
            }
        }
    }

    pub fn theme_enabled(&self, file: &str) -> bool {
        self.settings.get("enabledThemes").and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|v| v.as_str() == Some(file)))
    }

    pub fn set_theme(&mut self, file: &str, on: bool) {
        let mut list: Vec<Value> = self.settings.get("enabledThemes").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        list.retain(|v| v.as_str() != Some(file));
        if on {
            list.push(json!(file));
        }
        self.settings["enabledThemes"] = Value::Array(list);
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        self.settings.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
    }

    pub fn set_flag(&mut self, key: &str, on: bool) {
        self.settings[key] = json!(on);
    }

    /// Starts plugins switched on and stops ones switched off, right away (plugins.rs)
    pub fn sync_plugins(&self) {
        if self.read_only {
            return;
        }
        crate::plugins::sync(&self.settings);
    }

    /// Sets one top-level key here and in settings.json on disk, leaving the rest of the file as it
    /// is there (the pop-ups' memory, notices.rs: written while a page may have its own changes)
    pub fn save_key(&mut self, key: &str, value: Value) {
        self.settings[key] = value.clone();
        if self.read_only {
            return;
        }
        let path = dir().join("settings.json");
        let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut on_disk = read(&path).and_then(|s| serde_json::from_str::<Value>(&s).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
        on_disk[key] = value;
        let text = serde_json::to_string_pretty(&on_disk).unwrap_or_default();
        if let Err(e) = write_atomic_locked(&path, &text) {
            self.error = Some(format!("Couldn't save settings: {e}"));
        }
    }

    pub fn save(&mut self) {
        if self.read_only {
            return;
        }
        self.sync_plugins();
        let text = serde_json::to_string_pretty(&self.settings).unwrap_or_default();
        self.error = write_atomic(&dir().join("settings.json"), &text).err().map(|e| format!("Couldn't save settings: {e}"));
        // Themes and Quick CSS switched on or off: Phoenix's colours follow
        crate::colours::refresh();
    }
}

/// Evi's files read again on a thread of their own (13 ms with a few dozen plugins: a page would
/// open that much later). Evi on Discord's desktop app may have changed them
pub struct Reading {
    found: std::sync::mpsc::Receiver<Data>,
    /// `CHANGES` when it began
    since: u64,
}

impl Reading {
    /// Has the page drawn again when there's something new
    pub fn start(now: &Data) -> Reading {
        let since = CHANGES.load(std::sync::atomic::Ordering::Acquire);
        let was = Data { settings: now.settings.clone(), plugins: now.plugins.clone(), themes: now.themes.clone(), error: None, read_only: now.read_only };
        let (tx, found) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new().name("evi data".into()).spawn(move || {
            let data = Data::read_all();
            if data.same(&was) {
                // (a plugin's file can be another one all the same)
                if !was.read_only {
                    crate::plugins::resync();
                }
            } else if tx.send(data).is_ok() {
                drop(tx);
                crate::render::wake();
            }
        });
        Reading { found, since }
    }

    /// Puts what was found into `data`. Whether that's all: false while it's still being read
    pub fn done(&mut self, data: &mut Data) -> bool {
        use std::sync::mpsc::TryRecvError;
        let new = match self.found.try_recv() {
            Ok(new) => new,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => return true,
        };
        if CHANGES.load(std::sync::atomic::Ordering::Acquire) != self.since {
            // Something was switched meanwhile: that stays, and the files are read again
            *self = Reading::start(data);
            return false;
        }
        *data = Data { read_only: data.read_only, error: data.error.take(), ..new };
        if !data.read_only {
            crate::plugins::follow(&data.settings);
        }
        true
    }
}

pub fn open_url(url: &str) {
    if url.starts_with("https://") {
        open_path(Path::new(url));
    }
}

pub fn open_path(p: &Path) {
    try_open(p);
}

pub(crate) fn try_open(p: &Path) -> bool {
    crate::sys::open(p)
}

// Another window may have saved settings since this panel opened.
pub(crate) fn save_plugin_changes(path: &Path, changes: &[(String, String, Value)]) -> Result<Value, String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<Value>(&text).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e.to_string()),
    };
    for (id, key, value) in changes {
        let mut entry = &mut settings;
        for name in ["plugins", id.as_str(), "settings"] {
            entry = entry.as_object_mut().ok_or("Invalid settings object")?.entry(name).or_insert_with(|| json!({}));
        }
        entry.as_object_mut().ok_or("Invalid plugin settings")?.insert(key.clone(), value.clone());
    }
    write_atomic_locked(path, &serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?)?;
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_settings_can_still_be_written_to() {
        for text in ["", "{\"plugins\":", "[]", "null", "7", "\"text\"", "{\"plugins\":[1],\"theme\":[]}", "{\"plugins\":{\"a\":7}}"] {
            let settings = settings_in(text).unwrap_or(json!({}));
            let mut data = Data { settings, plugins: Vec::new(), themes: Vec::new(), error: None, read_only: true };
            data.set_enabled("a", true);
            data.set_plugin_setting("a", "size", json!(3));
            assert_eq!(data.settings.pointer("/plugins/a"), Some(&json!({ "enabled": true, "settings": { "size": 3 } })), "{text}");
        }
    }

    fn all(mut r: Reading, data: &mut Data) {
        let t = std::time::Instant::now();
        while !r.done(data) {
            assert!(t.elapsed().as_secs() < 20, "never read");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn a_page_gets_whats_on_disk_and_keeps_what_was_switched_meanwhile() {
        let root = std::env::temp_dir().join(format!("evi-reading-{}", std::process::id()));
        let _env = EnvGuard::set(&[(crate::sys::EVI_DIR_VAR, root.as_path())]);
        std::fs::create_dir_all(dir()).unwrap();
        let file = dir().join("settings.json");
        let mut data = Data { settings: json!({ "a": 1 }), plugins: vec![], themes: vec![], error: None, read_only: true };
        // Another Evi wrote it: it's here a moment later
        std::fs::write(&file, r#"{ "a": 2 }"#).unwrap();
        let r = Reading::start(&data);
        all(r, &mut data);
        assert_eq!(data.settings, json!({ "a": 2 }));
        // Switched here while the files are being read: what was read is from before that
        std::fs::write(&file, r#"{ "a": 3 }"#).unwrap();
        let r = Reading::start(&data);
        std::thread::sleep(std::time::Duration::from_millis(50));
        data.settings["a"] = json!(4);
        write_atomic(&file, &data.settings.to_string()).unwrap();
        all(r, &mut data);
        assert_eq!(data.settings, json!({ "a": 4 }));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_test_leaves_the_environment_as_it_was() {
        const KEY: &str = "EVI_ENV_GUARD_TEST";
        let failed = std::panic::catch_unwind(|| {
            let mut env = EnvGuard::set(&[(KEY, Path::new("one"))]);
            env.put(KEY, "two");
            assert_eq!(std::env::var(KEY).as_deref(), Ok("two"));
            panic!("as a failing test does");
        });
        // (the panic was meant: the lock is fine for the tests after this one)
        TEST_APPDATA.clear_poison();
        assert!(failed.is_err());
        assert_eq!(std::env::var_os(KEY), None);
    }
}
