//! Evi's own folder on a Mac: ~/Library/Application Support/Evi for Phoenix
//!   evi                  this program, which the launch agent starts
//!   versions/<version>/  libevi.dylib, and `current` -> one of them
//!   originals/<uuid>/    Discord's own program as it was, and `app`: where it belongs
//!   discords.txt         the Discords Evi goes into: "com.hnc.Discord" or "com.hnc.Discord plain"
//!   put-in.txt           when Evi went into which build, to notice one that doesn't keep it

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::macho::Result;

pub struct Store(pub PathBuf);

fn said<T>(what: &Path, r: std::io::Result<T>) -> Result<T> {
    r.map_err(|e| format!("{}: {e}", what.display()))
}

/// Often enough in a day that something puts Discord's own program back each time
const ENOUGH: usize = 3;

impl Store {
    pub fn of(home: &Path) -> Store {
        Store(home.join("Library/Application Support/Evi for Phoenix"))
    }

    /// Only the user's own programs may write here: Discord loads what's in it
    pub fn make(&self) -> Result<()> {
        said(&self.0, fs::create_dir_all(&self.0))?;
        #[cfg(unix)]
        said(&self.0, fs::set_permissions(&self.0, std::os::unix::fs::PermissionsExt::from_mode(0o700)))?;
        Ok(())
    }

    /// What Discord's program is told to load. The link stays, so a newer Evi needs no change to Discord
    pub fn library(&self) -> PathBuf {
        self.0.join("current/libevi.dylib")
    }

    pub fn program(&self) -> PathBuf {
        self.0.join("evi")
    }

    /// A new file under its final name only when it's whole; one in use keeps its old contents
    pub fn write(&self, to: &Path, bytes: &[u8], mode: u32) -> Result<()> {
        let dir = to.parent().ok_or("no folder")?;
        said(dir, fs::create_dir_all(dir))?;
        let new = dir.join(format!(".new-{}", std::process::id()));
        let r = (|| {
            let mut f = fs::File::create(&new)?;
            f.write_all(bytes)?;
            #[cfg(unix)]
            f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
            let _ = mode;
            f.sync_all()?;
            fs::rename(&new, to)
        })();
        if r.is_err() {
            let _ = fs::remove_file(&new);
        }
        said(to, r)
    }

    /// Evi itself, as the version `current` is from now on
    pub fn put_library(&self, version: &str, bytes: &[u8]) -> Result<()> {
        self.write(&self.0.join("versions").join(version).join("libevi.dylib"), bytes, 0o644)?;
        #[cfg(unix)]
        {
            let (now, new) = (self.0.join("current"), self.0.join(".current"));
            let _ = fs::remove_file(&new);
            said(&new, std::os::unix::fs::symlink(Path::new("versions").join(version), &new))?;
            said(&now, fs::rename(&new, &now))?;
        }
        Ok(())
    }

    pub fn original(&self, uuid: &[u8; 16]) -> PathBuf {
        self.0.join("originals").join(uuid.iter().map(|b| format!("{b:02x}")).collect::<String>())
    }

    /// The Discords Evi goes into, and whether without the hardened runtime
    pub fn discords(&self) -> Vec<(String, bool)> {
        let all = fs::read_to_string(self.0.join("discords.txt")).unwrap_or_default();
        all.lines().filter_map(|l| l.split_whitespace().next().map(|id| (id.to_owned(), l.ends_with(" plain")))).collect()
    }

    pub fn set_discords(&self, all: &[(String, bool)]) -> Result<()> {
        let text: String = all.iter().map(|(id, plain)| format!("{id}{}\n", if *plain { " plain" } else { "" })).collect();
        self.write(&self.0.join("discords.txt"), text.as_bytes(), 0o600)
    }

    /// Whether this build lost Evi so often today that putting it in again is pointless
    pub fn tired_of(&self, uuid: &[u8; 16]) -> bool {
        let (now, build) = (seconds(), self.original(uuid));
        let build = build.file_name().unwrap_or_default().to_string_lossy();
        self.put_in().iter().filter(|(at, b)| *b == build && now.saturating_sub(*at) < 24 * 3600).count() >= ENOUGH
    }

    fn put_in(&self) -> Vec<(u64, String)> {
        let all = fs::read_to_string(self.0.join("put-in.txt")).unwrap_or_default();
        all.lines().filter_map(|l| l.split_once(' ').and_then(|(at, b)| Some((at.parse().ok()?, b.to_owned())))).collect()
    }

    pub fn remember(&self, uuid: &[u8; 16]) -> Result<()> {
        let mut all = self.put_in();
        all.push((seconds(), self.original(uuid).file_name().unwrap_or_default().to_string_lossy().into_owned()));
        let from = all.len().saturating_sub(20);
        let text: String = all[from..].iter().map(|(at, b)| format!("{at} {b}\n")).collect();
        self.write(&self.0.join("put-in.txt"), text.as_bytes(), 0o600)
    }

    /// The user asked for it again: earlier tries don't count
    pub fn forget(&self) {
        let _ = fs::remove_file(self.0.join("put-in.txt"));
    }

    pub fn log(&self, text: &str) {
        let at = self.0.join("evi_setup.log");
        // (not made: Evi can be gone already)
        if fs::metadata(&at).is_ok_and(|m| m.len() > 1 << 20) {
            let _ = fs::remove_file(&at);
        }
        let _ = fs::OpenOptions::new().append(true).create(self.0.is_dir()).open(&at).and_then(|mut f| f.write_all(format!("[{}] {text}\n", seconds()).as_bytes()));
    }
}

fn seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
