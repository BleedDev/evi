//! Putting the store's plugins on this PC, apart from the page that shows them (tabs/store.rs): which
//! file this system gets, its checks, and putting it in place of the one before or taking it away.
//!
//! A registry entry's `phoenix` has Windows' DLL as `file` (all that Evi 0.4.0 and older read) and the
//! other systems' under `files`, by system: `{"linux-x64": {url, sha256, size}}`. A system without one
//! has no build yet: the plugin is listed there, and can't be installed.
//!
//! A plugin's file is written whole under a name of its own (version and hash in it), then the manifest
//! names it: whatever stops it part way, the version before still works. `plugins::sync` starts it, or
//! swaps it for the one that's running, and deletes what nothing uses any more.

use std::io::Write;
use std::path::Path;

use serde_json::{json, Value};

use crate::data;
use crate::net::{agent, describe, is_version, read_capped};
use evi_shared::sha256;
use crate::sys::{STORE_FILE, STORE_TARGET};

pub(crate) const STORE_MARKER: &str = ".evi-store.json";
/// A plugin's library, as evi.rest caps it
const MAX_LIBRARY_BYTES: u64 = 8 * 1024 * 1024;

/// A plugin's Phoenix part, as the registry has it
#[derive(Debug, PartialEq)]
pub(crate) struct Build {
    pub version: String,
    /// This system's file (URL, sha256); None: not built for it yet
    pub file: Option<(String, String)>,
}

/// The `phoenix` of a registry entry for this Evi and `target`; None when there's none it can use
pub(crate) fn build_of(entry: &Value, target: &str) -> Option<Build> {
    let p = entry.get("phoenix")?;
    if p.get("abi")?.as_u64()? != evi_plugin::ABI as u64 {
        return None;
    }
    let version = p.get("version")?.as_str().filter(|v| is_version(v))?.to_string();
    let file = |f: &Value| {
        let sha = f.get("sha256")?.as_str().filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)))?;
        Some((file_url(f.get("url"))?, sha.to_string()))
    };
    let file = if target == "windows-x64" {
        Some(file(p.get("file")?)?)
    } else {
        // Missing or unreadable: as good as not built
        p.get("files").and_then(|f| f.get(target)).and_then(file)
    };
    Some(Build { version, file })
}

pub(crate) fn https(v: Option<&Value>) -> Option<String> {
    v.and_then(|v| v.as_str()).filter(|s| s.starts_with("https://") && s.len() <= 2048 && !s.contains('@')).map(String::from)
}

#[cfg(not(test))]
use https as file_url;

/// Tests have a store on this PC
#[cfg(test)]
fn file_url(v: Option<&Value>) -> Option<String> {
    https(v).or_else(|| v?.as_str().filter(|s| s.starts_with("http://127.0.0.1:")).map(String::from))
}

pub(crate) fn read_json(p: &Path) -> Option<Value> {
    data::read_text(p, data::MOST_MANIFEST).and_then(|s| serde_json::from_str(&s).ok())
}

/// JSON as Evi's main process writes its own files: four spaces
pub(crate) fn pretty4(v: &Value) -> String {
    // JSON strings never hold a raw newline, so a line's leading spaces are all indentation
    serde_json::to_string_pretty(v)
        .unwrap_or_default()
        .lines()
        .map(|l| {
            let n = l.len() - l.trim_start_matches(' ').len();
            format!("{}{}", " ".repeat(n * 2), &l[n..])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Writes a file whole or not at all: beside it first, then renamed
pub(crate) fn write_atomic(p: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut name = p.file_name().ok_or("no file name")?.to_os_string();
    name.push(".tmp");
    let tmp = p.with_file_name(name);
    let write = || {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        // On the disk before it has its name: a power cut mustn't leave a named, empty file
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, p)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// The removed plugins list: Evi's updates don't put back a plugin the user removed
pub(crate) fn set_removed(id: &str, removed: bool) {
    let path = data::dir().join("removed-plugins.json");
    let mut list: Vec<String> = read_json(&path).and_then(|v| Some(v.as_array()?.iter().filter_map(|s| s.as_str().map(String::from)).collect())).unwrap_or_default();
    if list.iter().any(|x| x == id) == removed {
        return;
    }
    list.retain(|x| x != id);
    if removed {
        list.push(id.to_string());
    }
    list.sort();
    let _ = write_atomic(&path, pretty4(&json!(list)).as_bytes());
}

pub(crate) fn get_bytes(url: &str, max: u64) -> Result<Vec<u8>, String> {
    let resp = agent().get(url).call().map_err(describe)?;
    read_capped(resp, max)
}

pub(crate) fn download_verified(name: &str, url: &str, sha: &str, max: u64) -> Result<Vec<u8>, String> {
    let body = get_bytes(url, max).map_err(|e| format!("{name}: {e}"))?;
    let actual = sha256(&body);
    if actual != sha.to_lowercase() {
        return Err(format!(
            "{name} doesn't match the registry (sha256 {}\u{2026}, expected {}\u{2026}). Nothing was installed.",
            &actual[..12],
            sha.get(..12).unwrap_or(sha)
        ));
    }
    Ok(body)
}

/// Whether these bytes are a library for this system
fn check(bytes: &[u8]) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if let Err(why) = crate::image::whole_bytes(bytes) {
        crate::log(&format!("store: not a library: {why}"));
        return Err("The download isn't a Linux library. Nothing was installed.".into());
    }
    #[cfg(windows)]
    if !bytes.starts_with(b"MZ") {
        return Err("The download isn't a Windows DLL. Nothing was installed.".into());
    }
    let _ = bytes;
    Ok(())
}

/// A version to install: the registry's entry for it, as the store page read it
pub(crate) struct Wanted<'a> {
    pub id: &'a str,
    pub version: &'a str,
    /// The file's URL and sha256
    pub file: (&'a str, &'a str),
    /// What goes in its manifest.json, but for the file's name
    pub manifest: &'a Value,
    pub registry_url: &'a str,
}

/// Downloads a version and puts it in place; true when it wasn't installed before. `say`: what it's doing
pub(crate) fn install(w: &Wanted, say: &dyn Fn(&str)) -> Result<bool, String> {
    // Download and check it in memory first: a failure leaves the disk untouched
    say("Downloading\u{2026}");
    let library = download_verified(STORE_FILE, w.file.0, w.file.1, MAX_LIBRARY_BYTES)?;
    place(w, &library, say)
}

/// Puts a file whose hash matched in place; the settings sync after it starts (or swaps) it
pub(crate) fn place(w: &Wanted, library: &[u8], say: &dyn Fn(&str)) -> Result<bool, String> {
    let (id, sha) = (w.id, w.file.1);
    // Nothing starts, stops or removes plugins meanwhile: `sweep` would take the new file for a leftover
    // until the manifest names it
    let _life = super::LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = super::dir().join(id);
    let existing = dir.join("manifest.json").exists();
    if existing && read_json(&dir.join(STORE_MARKER)).and_then(|m| m.get("id").and_then(|v| v.as_str()).map(String::from)).as_deref() != Some(id) {
        return Err(format!("A plugin named {id} is already there and wasn't installed from the store. Remove it to install this one."));
    }
    say("Checking files\u{2026}");
    check(library)?;

    say("Installing\u{2026}");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // A new file per build: the running one stays loaded (and locked, on Windows) until Evi swaps it,
    // and the manifest names the new one last, so a failure part way keeps the old version working
    let file = format!("{id}-{}-{}.{}", w.version, sha.get(..8).unwrap_or(sha), crate::sys::LIBRARY);
    let path = dir.join(&file);
    // One that's there already may have been damaged since
    if !data::read_file(&path, MAX_LIBRARY_BYTES).is_ok_and(|there| there == library) {
        write_atomic(&path, library)?;
    }
    let mut manifest = w.manifest.clone();
    manifest["dll"] = json!(file);
    let marker = json!({ "id": id, "version": w.version, "registryUrl": w.registry_url, "files": { STORE_FILE: sha } });
    write_atomic(&dir.join(STORE_MARKER), pretty4(&marker).as_bytes())?;
    write_atomic(&dir.join("manifest.json"), pretty4(&manifest).as_bytes())?;
    set_removed(id, false);
    crate::log(&format!("pages: store {} {id} {} for Phoenix ({STORE_TARGET})", if existing { "updated" } else { "installed" }, w.version));
    Ok(!existing)
}

/// Stops a plugin and takes it away, with what it saved
pub(crate) fn uninstall(id: &str) -> Result<(), String> {
    super::remove(id)?;
    set_removed(id, true);
    crate::log(&format!("pages: store removed {id} from Phoenix"));
    Ok(())
}

/// Whether a file in a plugin's folder is left over from an install that was stopped. One being written
/// now is younger than this
pub(super) fn left_over(file: &Path) -> bool {
    file.extension().is_some_and(|x| x == "tmp")
        && std::fs::metadata(file).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 60 * 60))
}

#[cfg(test)]
mod tests;
