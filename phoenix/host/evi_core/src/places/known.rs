//! Where the hooks' places are in the Phoenix that's running, before it runs any of its own code.
//!
//! A build Evi hasn't seen is read by a program of its own (`evi_starter --places`, find.rs): this
//! can run while Windows is still loading Phoenix, when a DLL can't start threads. That takes about
//! two seconds, once per Phoenix build. Usually not even that: Discord downloads an update while
//! it's open, and `ahead` has it read by the time Phoenix restarts into it.
pub use super::answers::Places;
use super::answers::{file, key, parse};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The build of a Phoenix program file: as `scan::Image` has it for the running one
pub use crate::chain::inject::build_of;

/// Has the starter read `exe`, waiting for at most `most`
fn read(starter: &Path, exe: &Path, out: &Path, key: u64, most: Duration) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    if !starter.is_file() {
        return Err("evi_starter.exe isn't beside Evi".into());
    }
    let mut child = std::process::Command::new(starter).arg("--places").arg(exe).arg(out).arg(format!("{key:016x}")).creation_flags(NO_WINDOW).spawn().map_err(|e| e.to_string())?;
    let t = Instant::now();
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) if s.success() => return Ok(()),
            Some(s) => return Err(format!("the starter couldn't read it ({s})")),
            // It goes on by itself, so the next start finds its answer
            None if t.elapsed() > most => return Err(format!("not done in {} s, but it goes on", most.as_secs())),
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// The places in the build `exe` is, from this PC or found now
pub fn get(build: u64, exe: &Path, starter: &Path, wanted: &BTreeSet<u32>, most: Duration) -> Result<Places, String> {
    let key = key(wanted.iter().copied());
    let out = file(build, key).ok_or("no folder for Evi's files")?;
    let kept = || std::fs::read_to_string(&out).ok().and_then(|t| parse(&t));
    if let Some(p) = kept() {
        return Ok(p);
    }
    let on_disk = build_of(exe).ok_or("Phoenix's program file can't be read")?;
    if on_disk != build {
        return Err("Phoenix's program file isn't the build that's running".into());
    }
    std::fs::create_dir_all(out.parent().unwrap()).map_err(|e| e.to_string())?;
    let t = Instant::now();
    read(starter, exe, &out, key, most)?;
    crate::log(&format!("places: Phoenix build {build:016x} is new here; read in {} ms", t.elapsed().as_millis()));
    kept().ok_or_else(|| "the starter's answer isn't one".into())
}

/// Reads Phoenix builds Discord has downloaded beside this one, so the restart into them needs no wait
pub fn ahead(running: PathBuf, starter: PathBuf, wanted: BTreeSet<u32>, written_for: u64) {
    let Some(root) = running.parent().and_then(Path::parent).map(Path::to_path_buf) else { return };
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    loop {
        for dir in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            let exe = dir.path().join("Discord.exe");
            if !dir.file_name().to_string_lossy().starts_with("phoenix-") || exe == running || seen.contains(&exe) {
                continue;
            }
            // Still being written: at the next look
            let settled = std::fs::metadata(&exe).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e > Duration::from_secs(60));
            let Some(build) = settled.then(|| build_of(&exe)).flatten().filter(|&b| b != written_for) else { continue };
            seen.insert(exe.clone());
            if let Err(e) = get(build, &exe, &starter, &wanted, Duration::from_secs(60)) {
                crate::log(&format!("places: {} wasn't read ahead: {e}", exe.display()));
            }
        }
        std::thread::sleep(Duration::from_secs(300));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A finder that's slow doesn't hold Phoenix up, and still gets to write its answer
    #[test]
    fn a_slow_finder_goes_on_by_itself() {
        let dir = std::env::temp_dir().join(format!("evi-known-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (starter, out) = (dir.join("finder.cmd"), dir.join("out.txt"));
        std::fs::write(&starter, "@ping -n 3 127.0.0.1 >nul\r\n@echo done>%3\r\n").unwrap();
        let t = Instant::now();
        assert!(read(&starter, Path::new("x.exe"), &out, 1, Duration::from_millis(300)).unwrap_err().contains("goes on"));
        assert!(t.elapsed() < Duration::from_millis(1500) && !out.exists());
        while !out.exists() && t.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(out.exists());
        std::thread::sleep(Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
