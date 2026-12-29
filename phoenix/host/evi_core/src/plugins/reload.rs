//! Hot reload: notices that a plugin's manifest names another DLL, and keeps a build that doesn't work from
//! replacing one that does. The swap itself is `sync_locked`'s.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use super::{dir, installed, resync, sys, Installed, LOADED};
use crate::log;

const RETRY: Duration = Duration::from_secs(5);

/// Builds that didn't work, so a running one isn't stopped for them again
static REFUSED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

pub(super) fn refuse(p: &Installed) {
    REFUSED.lock().unwrap_or_else(|e| e.into_inner()).push(p.dll.clone());
}

/// Whether to stop the running build for this one. One that loads and still can't start is refused
/// afterwards (`sync_locked`)
pub(super) fn accepts(p: &Installed) -> bool {
    if REFUSED.lock().unwrap_or_else(|e| e.into_inner()).contains(&p.dll) {
        return false;
    }
    let Err(e) = is_plugin(&p.dll) else { return true };
    log(&format!("plugins: {} keeps its running build, the new one can't be used: {e}", p.id));
    crate::pulls::report(&p.id, &p.version, "load", &e);
    refuse(p);
    false
}

fn is_plugin(dll: &Path) -> Result<(), String> {
    unsafe {
        let module = sys::load_library(dll).map_err(|e| format!("couldn't load {}: {e}", dll.display()))?;
        let exported = sys::symbol(module, c"evi_plugin").is_some();
        sys::free_library(module);
        exported.then_some(()).ok_or_else(|| "it isn't an Evi plugin (no evi_plugin export)".into())
    }
}

#[cfg(windows)]
mod watch {
    use std::path::Path;

    use windows::core::HSTRING;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Storage::FileSystem::{
        FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
        FILE_NOTIFY_CHANGE_LAST_WRITE,
    };
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};

    /// Installs write several files in a row
    const SETTLE_MS: u32 = 200;
    /// A folder that never goes quiet is read anyway after this many changes
    const SETTLE_TRIES: u32 = 25;

    pub(super) struct Watch(HANDLE);

    impl Watch {
        pub(super) fn open(folder: &Path) -> Option<Watch> {
            let what = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE;
            unsafe { FindFirstChangeNotificationW(&HSTRING::from(folder.as_os_str()), true, what) }.ok().map(Watch)
        }

        /// Returns once something changed and settled; false when the folder can't be watched any more
        pub(super) fn wait(&self) -> bool {
            unsafe {
                if WaitForSingleObject(self.0, INFINITE) != WAIT_OBJECT_0 {
                    return false;
                }
                for _ in 0..SETTLE_TRIES {
                    if FindNextChangeNotification(self.0).is_err() {
                        return false;
                    }
                    if WaitForSingleObject(self.0, SETTLE_MS) != WAIT_OBJECT_0 {
                        break;
                    }
                }
            }
            true
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            let _ = unsafe { FindCloseChangeNotification(self.0) };
        }
    }
}

/// Looks at the manifests every few seconds
#[cfg(not(windows))]
mod watch {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    const EVERY: Duration = Duration::from_secs(3);

    type Manifests = Vec<(PathBuf, SystemTime, u64)>;

    pub(super) struct Watch {
        folder: PathBuf,
        seen: RefCell<Manifests>,
    }

    fn manifests(folder: &Path) -> Option<Manifests> {
        let of = |plugin: PathBuf| {
            let file = plugin.join("manifest.json");
            let about = file.metadata().ok()?;
            Some((file, about.modified().ok()?, about.len()))
        };
        let mut all: Manifests = std::fs::read_dir(folder).ok()?.flatten().filter_map(|e| of(e.path())).collect();
        all.sort();
        Some(all)
    }

    impl Watch {
        pub(super) fn open(folder: &Path) -> Option<Watch> {
            Some(Watch { folder: folder.into(), seen: RefCell::new(manifests(folder)?) })
        }

        /// Returns once a manifest changed and stayed as it is; false when the folder can't be read any more
        pub(super) fn wait(&self) -> bool {
            let mut before = self.seen.borrow().clone();
            loop {
                std::thread::sleep(EVERY);
                let Some(now) = manifests(&self.folder) else { return false };
                if now == before && now != *self.seen.borrow() {
                    self.seen.replace(now);
                    return true;
                }
                before = now;
            }
        }
    }
}

use watch::Watch;

/// Id, version and DLL
type Builds = Vec<(String, String, PathBuf)>;

fn builds(installed: &[Installed]) -> Builds {
    installed.iter().map(|p| (p.id.clone(), p.version.clone(), p.dll.clone())).collect()
}

/// A running plugin's manifest can't be read, most likely half written: it isn't stopped for that, as
/// writing the rest is another change
fn half_written(installed: &[Installed]) -> bool {
    let Ok(running) = LOADED.read() else { return true };
    running.iter().any(|l| !installed.iter().any(|p| p.id == l.id) && l.dll.with_file_name("manifest.json").exists())
}

/// Only for a changed manifest: `sweep` would delete a new DLL that its manifest doesn't name yet
fn follow_changes(seen: &mut Builds) {
    let installed = installed();
    if half_written(&installed) {
        return;
    }
    let now = builds(&installed);
    if *seen != now {
        *seen = now;
        resync();
    }
}

pub(super) fn start() {
    let _ = std::thread::Builder::new().name("evi plugin files".into()).spawn(|| {
        let mut seen = builds(&installed());
        loop {
            if let Some(watch) = Watch::open(&dir()) {
                follow_changes(&mut seen);
                while watch.wait() {
                    follow_changes(&mut seen);
                }
            }
            std::thread::sleep(RETRY);
        }
    });
}
