//! A store on this PC, and what Evi does with what it answers

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use super::*;
use crate::plugins;

type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Serves files over HTTP: its address, and what it has
fn store() -> (String, Files) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let files = Files::default();
    let has = files.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
            let path = lines.next().and_then(|l| l.split(' ').nth(1).map(String::from)).unwrap_or_default();
            let _ = lines.take_while(|l| !l.is_empty()).count();
            let file = has.lock().unwrap().get(&path).cloned();
            let status = if file.is_some() { "200 OK" } else { "410 Gone" };
            let body = file.unwrap_or_else(|| br#"{"error":"This plugin's Phoenix part was pulled"}"#.to_vec());
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).and_then(|_| stream.write_all(&body));
        }
    });
    (at, files)
}

/// Evi's folder, empty, for one test at a time
struct Folder(PathBuf, #[allow(dead_code)] MutexGuard<'static, ()>);

impl Folder {
    fn new() -> Self {
        let alone = data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("evi-install-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_var(crate::sys::EVI_DIR_VAR, &root);
        std::fs::create_dir_all(data::dir()).unwrap();
        Self(root, alone)
    }

    /// The files of a plugin's folder, in order
    fn has(&self, id: &str) -> Vec<String> {
        let mut l: Vec<String> = std::fs::read_dir(plugins::dir().join(id)).into_iter().flatten().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        l.sort();
        l
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// As much of a library as `check` looks at, `what` in it
fn library(what: &str) -> Vec<u8> {
    #[cfg(windows)]
    return format!("MZ{what}").into_bytes();
    #[cfg(not(windows))]
    {
        let mut b = vec![0u8; 64 + 56];
        b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        (b[16], b[18], b[32], b[54], b[56]) = (3, 0x3e, 64, 56, 1);
        b.extend_from_slice(what.as_bytes());
        let size = b.len() as u64;
        b[64] = 1;
        b[64 + 32..64 + 40].copy_from_slice(&size.to_le_bytes());
        b
    }
}

/// A registry entry's `phoenix` for this system, and the store having its file
fn publish(at: &str, files: &Files, id: &str, version: &str, library: &[u8]) -> Value {
    let path = format!("/store/plugins/{id}/{version}/{STORE_FILE}");
    files.lock().unwrap().insert(path.clone(), library.to_vec());
    let file = json!({ "url": format!("{at}{path}"), "sha256": sha256(library), "size": library.len() });
    let mut phoenix = json!({ "version": version, "abi": evi_plugin::ABI, "size": library.len(), "file": file });
    if !cfg!(windows) {
        phoenix["file"] = json!({ "url": "https://evi.rest/store/plugins/x/phoenix.dll", "sha256": "0".repeat(64) });
        phoenix["files"] = json!({ STORE_TARGET: file });
    }
    json!({ "id": id, "phoenix": phoenix })
}

fn get(id: &str, entry: &Value) -> Result<bool, String> {
    let b = build_of(entry, STORE_TARGET).unwrap();
    let (url, sha) = b.file.unwrap();
    let manifest = json!({ "id": id, "name": id, "description": "", "version": b.version, "authors": ["Evi"], "enabledByDefault": false });
    install(&Wanted { id, version: &b.version, file: (&url, &sha), manifest: &manifest, registry_url: "https://evi.rest/registry.json" }, &|_| {})
}

/// A pipe, a folder or something huge where a plugin's file should be: that plugin is left out, and the
/// others are found
#[cfg(unix)]
#[test]
fn odd_files_dont_hold_up_the_others() {
    let folder = Folder::new();
    let make = |id: &str| {
        let dir = plugins::dir().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("p.so"), "").unwrap();
        dir
    };
    let pipe = |path: PathBuf| {
        let path = std::ffi::CString::new(path.into_os_string().into_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    };
    let manifest = |id: &str| json!({ "id": id, "dll": "p.so" }).to_string();
    pipe(make("a-pipe").join("manifest.json"));
    std::fs::create_dir(make("a-folder").join("manifest.json")).unwrap();
    std::fs::write(make("huge").join("manifest.json"), manifest("huge") + &" ".repeat(data::MOST_MANIFEST as usize)).unwrap();
    let good = make("good");
    std::fs::write(good.join("manifest.json"), manifest("good")).unwrap();
    pipe(good.join(".options"));
    pipe(good.join(STORE_MARKER));
    // (with a time limit: reading one of these pipes would never end)
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let found: Vec<String> = plugins::installed().into_iter().map(|p| p.id).collect();
        let _ = done.send((found, plugins::ui("good").len(), read_json(&good.join(STORE_MARKER))));
    });
    let got = wait.recv_timeout(Duration::from_secs(20)).expect("a pipe was waited for");
    assert_eq!(got, (vec!["good".into()], 0, None));
    drop(folder);
}

#[test]
fn each_system_gets_its_file() {
    let file = |name: &str, c: &str| json!({ "url": format!("https://evi.rest/store/plugins/x/{name}?v=1"), "sha256": c.repeat(64), "size": 5 });
    let entry = |files: Value| json!({ "phoenix": { "version": "1.2.0", "abi": evi_plugin::ABI, "size": 5, "file": file("phoenix.dll", "a"), "files": files } });
    let of = |e: &Value, target: &str| build_of(e, target).unwrap().file.map(|f| f.0);
    let both = entry(json!({ "linux-x64": file("phoenix-linux-x64.so", "b") }));
    assert_eq!(of(&both, "windows-x64").as_deref(), Some("https://evi.rest/store/plugins/x/phoenix.dll?v=1"));
    assert_eq!(of(&both, "linux-x64").as_deref(), Some("https://evi.rest/store/plugins/x/phoenix-linux-x64.so?v=1"));
    assert_eq!(of(&both, "macos-arm64"), None);
    // Not built, or not readable: there's no file here, and Windows' isn't taken for it
    for files in [Value::Null, json!({}), json!([]), json!({ "linux-x64": null }), json!({ "linux-x64": { "url": "http://evi.rest/x.so", "sha256": "b".repeat(64) } }), json!({ "linux-x64": { "url": "https://evi.rest/x.so", "sha256": "B".repeat(64) } })] {
        let e = entry(files);
        assert_eq!(of(&e, "linux-x64"), None);
        assert!(of(&e, "windows-x64").is_some());
    }
    // Made for another plugin interface, or with nothing Windows' Evi could read
    let mut other = both.clone();
    other["phoenix"]["abi"] = json!(99);
    assert!(build_of(&other, "linux-x64").is_none() && build_of(&json!({}), "linux-x64").is_none());
    other = both;
    other["phoenix"]["file"]["sha256"] = json!("x");
    assert!(build_of(&other, "windows-x64").is_none());
}

#[test]
fn a_download_is_checked_before_anything_changes() {
    let here = Folder::new();
    let (at, files) = store();
    let good = library("one");
    let entry = publish(&at, &files, "checked", "1.0.0", &good);
    let path = format!("/store/plugins/checked/1.0.0/{STORE_FILE}");

    files.lock().unwrap().insert(path.clone(), library("two"));
    assert!(get("checked", &entry).unwrap_err().contains("doesn't match the registry"));
    files.lock().unwrap().remove(&path);
    assert!(get("checked", &entry).unwrap_err().contains("was pulled"));
    // The hash is right, the file isn't: something else, or cut off
    for bad in [b"#!/bin/sh".to_vec(), Vec::new(), if cfg!(windows) { b"\x7fELF".to_vec() } else { good[..good.len() - 1].to_vec() }] {
        let entry = publish(&at, &files, "checked", "1.0.0", &bad);
        assert!(get("checked", &entry).unwrap_err().starts_with("The download isn't a "));
    }
    assert!(!plugins::dir().join("checked").exists());

    let entry = publish(&at, &files, "checked", "1.0.0", &good);
    assert_eq!(get("checked", &entry), Ok(true));
    let file = format!("checked-1.0.0-{}.{}", &sha256(&good)[..8], crate::sys::LIBRARY);
    assert_eq!(here.has("checked"), [STORE_MARKER, &file, "manifest.json"]);
    assert_eq!(std::fs::read(plugins::dir().join("checked").join(&file)).unwrap(), good);
    let marker = read_json(&plugins::dir().join("checked").join(STORE_MARKER)).unwrap();
    assert_eq!(marker["files"], json!({ STORE_FILE: sha256(&good) }));
    // One that was damaged on the disk is put right
    std::fs::write(plugins::dir().join("checked").join(&file), b"x").unwrap();
    assert_eq!(get("checked", &entry), Ok(false));
    assert_eq!(std::fs::read(plugins::dir().join("checked").join(&file)).unwrap(), good);
}

#[test]
fn an_update_leaves_only_the_new_file() {
    let here = Folder::new();
    let (at, files) = store();
    get("swapped", &publish(&at, &files, "swapped", "1.0.0", &library("one"))).unwrap();
    // An update that fails leaves the version that's there
    let broken = publish(&at, &files, "swapped", "1.1.0", b"not a library");
    assert!(get("swapped", &broken).is_err());
    assert_eq!(plugins::installed()[0].version, "1.0.0");
    let two = library("two");
    assert_eq!(get("swapped", &publish(&at, &files, "swapped", "1.1.0", &two)), Ok(false));
    let folder = plugins::dir().join("swapped");
    // Two installs that were stopped: one just now, maybe still going
    let one = format!("swapped-1.0.0-{}.{}", &sha256(&library("one"))[..8], crate::sys::LIBRARY);
    for (name, hours) in [("old.tmp", 2), ("new.tmp", 0), (&*one, 1)] {
        let f = std::fs::File::create(folder.join(name)).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(hours * 3600)).unwrap();
    }
    plugins::sync(&json!({}));
    let file = format!("swapped-1.1.0-{}.{}", &sha256(&two)[..8], crate::sys::LIBRARY);
    assert_eq!(here.has("swapped"), [STORE_MARKER, "manifest.json", "new.tmp", &file]);
    let p = &plugins::installed()[0];
    assert_eq!((p.version.as_str(), p.dll.file_name().unwrap().to_str().unwrap()), ("1.1.0", file.as_str()));

    // One that's there but isn't the store's is the user's own
    std::fs::create_dir_all(plugins::dir().join("own")).unwrap();
    std::fs::write(plugins::dir().join("own/manifest.json"), "{}").unwrap();
    assert!(get("own", &publish(&at, &files, "own", "1.0.0", &two)).unwrap_err().contains("wasn't installed from the store"));

    uninstall("swapped").unwrap();
    assert!(!folder.exists());
    let removed = || read_json(&data::dir().join("removed-plugins.json")).unwrap();
    assert_eq!(removed(), json!(["swapped"]));
    assert!(uninstall("swapped").unwrap_err().contains("isn't installed"));
    // Installed again, it isn't a removed one any more
    get("swapped", &publish(&at, &files, "swapped", "1.1.0", &two)).unwrap();
    assert_eq!(removed(), json!([]));
}

/// Settings that change while a plugin is put in place: the new file isn't taken for a leftover
#[test]
fn an_install_and_a_sync_at_once() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    let _here = Folder::new();
    let (done, manifest) = (AtomicBool::new(false), json!({ "id": "busy", "name": "busy", "description": "", "authors": ["Evi"], "enabledByDefault": false }));
    std::thread::scope(|s| {
        s.spawn(|| while !done.load(SeqCst) { plugins::sync(&json!({})) });
        let missing = (0..40).find(|i| {
            let library = library(&i.to_string());
            let mut manifest = manifest.clone();
            manifest["version"] = json!(format!("1.0.{i}"));
            place(&Wanted { id: "busy", version: &format!("1.0.{i}"), file: ("", &sha256(&library)), manifest: &manifest, registry_url: "" }, &library, &|_| {}).unwrap();
            // (without its file it isn't listed)
            plugins::installed().first().is_none_or(|p| p.version != format!("1.0.{i}"))
        });
        done.store(true, SeqCst);
        assert_eq!(missing, None);
    });
}

/// A real plugin from the store: installed, started, swapped for a newer one while it runs, taken away
#[test]
#[ignore = "set EVI_PLUGINS to a phoenix-plugins folder (tools/linux/plugins.sh) with last-seen and silent-typing"]
fn a_real_plugin_runs() {
    let here = Folder::new();
    let (at, files) = store();
    let built = |id: &str| std::fs::read(PathBuf::from(std::env::var_os("EVI_PLUGINS").unwrap()).join(id).join(format!("{id}.{}", crate::sys::LIBRARY))).unwrap();
    let on = json!({ "plugins": { "from-store": { "enabled": true } } });
    get("from-store", &publish(&at, &files, "from-store", "1.0.0", &built("last-seen"))).unwrap();
    plugins::sync(&on);
    assert!(plugins::any_running("from-store"));
    // (another plugin's library stands in for the newer version)
    get("from-store", &publish(&at, &files, "from-store", "1.1.0", &built("silent-typing"))).unwrap();
    plugins::sync(&on);
    assert!(plugins::any_running("from-store"));
    assert_eq!(here.has("from-store").iter().filter(|f| f.ends_with(crate::sys::LIBRARY)).count(), 1);
    uninstall("from-store").unwrap();
    assert!(!plugins::any_running("from-store") && here.has("from-store").is_empty());
}
