//! The installed Evi looks after itself: Discord's entries (autostart is made new when it's switched on),
//! and updates. An Evi started from anywhere else, as while working on it, does nothing of this.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use super::crashes;
use crate::{log, pulls, sys, update};

/// The installer beside this Evi's file (`versions/<version>/evi`), when it's an installed one
fn installer() -> Option<PathBuf> {
    // (Phoenix has it by the link to the newest)
    let own = unsafe { sys::own_path() }?.canonicalize().ok()?;
    let dir = own.parent()?;
    let installed = dir.parent()?.file_name()? == "versions";
    Some(dir.join("evi")).filter(|p| installed && p.is_file())
}

/// Runs it and waits for its end
fn ask(installer: &Path, command: &str) {
    // (gone: Evi was removed while Discord is open)
    if !installer.is_file() {
        return;
    }
    if let Err(e) = Command::new(installer).args([command, "--quiet"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status() {
        log(&format!("setup: \"evi {command}\" didn't start: {e}"));
    }
}

/// When the autostart entries were last written
fn autostart() -> Option<SystemTime> {
    let dir = sys::autostart()?;
    let files = std::fs::read_dir(&dir).ok()?.flatten().filter_map(|e| e.metadata().ok()?.modified().ok());
    files.chain(std::fs::metadata(&dir).ok()?.modified()).max()
}

fn updates(installer: &Path) {
    let installer = installer.to_path_buf();
    std::thread::spawn(move || update::run_while(|| installer.is_file()));
}

/// On a thread of its own, for as long as Phoenix runs
pub(super) fn run() {
    let Some(installer) = installer() else { return };
    updates(&installer);
    loop {
        ask(&installer, "heal");
        // (as it is after that)
        let now = autostart();
        while autostart() == now {
            std::thread::sleep(Duration::from_secs(30));
        }
    }
}

/// Discord was started to show Evi's settings (`evi settings`): "settings", "settings <tab>". Asked once,
/// while no other thread reads the environment: a Phoenix that restarts itself doesn't show them again
pub(super) fn asked_to_open() -> Option<Option<String>> {
    let asked = std::env::var("EVI_OPEN").ok()?;
    std::env::remove_var("EVI_OPEN");
    let tab = asked.strip_prefix("settings")?.trim();
    Some((!tab.is_empty()).then(|| tab.to_string()))
}

/// Evi stays out of this Phoenix: says so once, and looks for what gets it back in
pub(super) fn left_out(dir: &Path, pair: crashes::Pair) {
    let Some(installer) = installer() else { return };
    updates(&installer);
    if crashes::to_be_told(dir, pair) {
        let installer = installer.clone();
        std::thread::spawn(move || {
            // (not --quiet: this one is for the user)
            let _ = Command::new(installer).arg("left-out").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        });
    }
    let mut failed = 0;
    while installer.is_file() {
        match pulls::news() {
            Ok(true) => {
                crashes::forgiven(dir);
                return log("start: evi.rest turned one of Evi's hooks off, so Evi is back the next time Discord starts");
            }
            Ok(false) => failed = 0,
            Err(e) => {
                failed += 1;
                log(&format!("start: couldn't ask what's turned off: {e}"));
            }
        }
        std::thread::sleep(update::wait(failed));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_installed_evi_looks_after_itself() {
        // (a test program isn't in a folder of versions)
        assert_eq!(installer(), None);
    }
}
