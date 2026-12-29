//! `evi`: installs Evi for Phoenix on Linux (it has libevi.so inside), updates and removes it, and opens
//! its settings. For one user, without root; Discord's own files stay as they are.

#[cfg(target_os = "linux")]
mod ask;
#[cfg(target_os = "linux")]
mod discord;
#[cfg(target_os = "linux")]
mod entries;
#[cfg(target_os = "linux")]
mod install;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod place;

#[cfg(target_os = "linux")]
#[allow(dead_code)]
mod surface;
/// What that has from evi_core
#[cfg(target_os = "linux")]
#[allow(dead_code)]
mod host {
    pub fn features() -> Vec<(&'static str, bool)> {
        Vec::new()
    }
}

#[cfg(target_os = "linux")]
#[allow(dead_code)]
mod sys {
    pub(crate) fn evi_local() -> Option<std::path::PathBuf> {
        crate::place::Folders::here().ok().map(|f| f.kept())
    }
}
/// A line in Evi's log
#[cfg(target_os = "linux")]
pub(crate) fn log(text: &str) {
    use std::io::Write;
    let Some(dir) = sys::evi_local() else { return };
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    // (not made: Evi can be gone already)
    let _ = std::fs::OpenOptions::new().append(true).open(dir.join("evi_phoenix.log")).and_then(|mut f| f.write_all(format!("[{ms}] {text}\n").as_bytes()));
}

fn main() {
    #[cfg(target_os = "linux")]
    std::process::exit(linux::main());
}
