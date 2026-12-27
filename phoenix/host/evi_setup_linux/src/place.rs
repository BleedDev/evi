//! Where things are for this user, and writing them so that nothing in use is ever half there.

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The user's folders and the system's (a test has its own)
#[derive(Clone, Debug)]
pub struct Folders {
    pub home: PathBuf,
    /// ~/.config
    pub config: PathBuf,
    /// ~/.local/share
    pub data: PathBuf,
    /// Where programs of the whole system have their menu entries, the first counting most
    pub system: Vec<PathBuf>,
    /// PATH
    pub path: Vec<PathBuf>,
}

impl Folders {
    pub fn here() -> Result<Folders, String> {
        // (the specification says to leave out folders that aren't absolute)
        let list = |v: OsString| std::env::split_paths(&v).filter(|p| p.is_absolute()).collect::<Vec<_>>();
        let one = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let home = one("HOME").ok_or("There's no home folder (HOME) to install Evi in.")?;
        let data = one("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        let mut system = std::env::var_os("XDG_DATA_DIRS").map(list).filter(|l| !l.is_empty()).unwrap_or_else(|| vec!["/usr/local/share".into(), "/usr/share".into()]);
        // Flatpak's and Snap's, which a terminal's environment doesn't always have
        for more in [data.join("flatpak/exports/share"), "/var/lib/flatpak/exports/share".into(), "/var/lib/snapd/desktop".into()] {
            if !system.contains(&more) {
                system.push(more);
            }
        }
        Ok(Folders { config: one("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")), system, path: std::env::var_os("PATH").map(list).unwrap_or_default(), home, data })
    }

    /// Evi's own folder. LD_PRELOAD's list is split at spaces and colons, and a menu entry has characters
    /// with a meaning, so a folder with one of those can't be used
    pub fn evi(&self) -> Result<PathBuf, String> {
        let usual = self.data.join("evi");
        [usual.clone(), self.home.join(".local/share/evi")].into_iter().find(|p| plain(p)).ok_or_else(|| {
            format!("Evi can't be installed in {}: Linux can't load a library from a folder with a space, a colon or another special character in its name.", usual.display())
        })
    }

    /// What Evi keeps besides itself (its log, downloads): in the same folder, unless that one can't be used
    pub fn kept(&self) -> PathBuf {
        self.data.join("evi")
    }

    /// The library Discord is started with. The link in it is moved to a new Evi, so this stays the same
    pub fn library(&self) -> Result<PathBuf, String> {
        Ok(self.evi()?.join("current/libevi.so"))
    }

    pub fn applications(&self) -> PathBuf {
        self.data.join("applications")
    }

    /// The user's own menu entries, autostart, and what's on the desktop
    pub fn entries(&self) -> Vec<PathBuf> {
        let mut all = vec![self.applications(), self.config.join("autostart")];
        all.extend(self.desktop().filter(|d| *d != self.home));
        all
    }

    /// The desktop's folder, by the name it has in the user's language
    fn desktop(&self) -> Option<PathBuf> {
        let text = std::fs::read_to_string(self.config.join("user-dirs.dirs")).unwrap_or_default();
        let named = text.lines().find_map(|l| l.trim().strip_prefix("XDG_DESKTOP_DIR=")).map(|v| v.trim_matches('"'));
        Some(match named {
            Some(v) => v.strip_prefix("$HOME").map_or_else(|| PathBuf::from(v), |rest| self.home.join(rest.trim_matches('/'))),
            None => self.home.join("Desktop"),
        })
    }

    /// A program by its name or path
    pub fn program(&self, name: &str) -> Option<PathBuf> {
        let runs = |p: &PathBuf| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        if name.starts_with('/') {
            return Some(PathBuf::from(name)).filter(runs);
        }
        self.path.iter().map(|d| d.join(name)).find(runs)
    }
}

/// Fit for LD_PRELOAD and a menu entry's Exec, as it is
fn plain(p: &Path) -> bool {
    p.to_str().is_some_and(|s| s.chars().all(|c| c.is_alphanumeric() || "/._-+@,=".contains(c)))
}

/// The folders this makes on the way, for `forget_folders`
const MADE: &str = "folders.txt";

/// Makes a folder and those above it, for the user alone. `evi`: Evi's own folder, which notes the others
pub fn folder(evi: &Path, dir: &Path) -> Result<(), String> {
    let new: Vec<&Path> = dir.ancestors().take_while(|d| !d.exists()).collect();
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| format!("{} can't be made: {e}", dir.display()))?;
    let new: String = new.iter().rev().filter(|d| !d.starts_with(evi)).map(|d| format!("{}\n", d.display())).collect();
    if !new.is_empty() {
        let _ = std::fs::OpenOptions::new().create(true).append(true).open(evi.join(MADE)).and_then(|mut f| f.write_all(new.as_bytes()));
    }
    Ok(())
}

/// The folders `folder` made, the innermost first
pub fn made(evi: &Path) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(evi.join(MADE)).unwrap_or_default();
    text.lines().rev().map(PathBuf::from).filter(|p| p.is_absolute()).collect()
}

/// Writes a file whole or not at all, as a new one beside the old: a library that's loaded keeps its own
/// (written over, it would crash Discord)
pub fn put(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let same = |m: std::fs::Metadata| m.is_file() && m.permissions().mode() & 0o777 == mode;
    if std::fs::symlink_metadata(path).is_ok_and(same) && std::fs::read(path).is_ok_and(|b| b == bytes) {
        return Ok(());
    }
    let tmp = beside(path);
    // (left by one that was ended half way and had the same number)
    let _ = std::fs::remove_file(&tmp);
    let write = || {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
        f.write_all(bytes)?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        // On the disk before it takes the old one's place: a power cut can't leave an empty file
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{} can't be written: {e}", path.display())
    })
}

/// Points the link `path` at `target`, in one step
pub fn link(path: &Path, target: &Path) -> Result<(), String> {
    if std::fs::read_link(path).is_ok_and(|t| t == target) {
        return Ok(());
    }
    let tmp = beside(path);
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{} can't be written: {e}", path.display())
    })
}

/// A name no other file has (hidden, and no menu entry)
fn beside(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.evi-{}", std::process::id()))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// An empty home and system in a folder of their own, gone at the end
    pub struct Throwaway(pub Folders, pub PathBuf);

    impl Drop for Throwaway {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }

    pub fn throwaway(name: &str) -> Throwaway {
        let root = std::env::temp_dir().join(format!("evi-setup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (home, usr) = (root.join("home"), root.join("usr"));
        for d in [&home, &usr.join("share/applications"), &usr.join("bin")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let f = Folders { config: home.join(".config"), data: home.join(".local/share"), system: vec![usr.join("share")], path: vec![usr.join("bin")], home };
        Throwaway(f, root)
    }

    #[test]
    fn a_folder_with_a_space_is_gone_around_or_refused() {
        let mut f = throwaway("space").0.clone();
        assert_eq!(f.evi().unwrap(), f.home.join(".local/share/evi"));
        f.data = "/mnt/big disk/data".into();
        assert_eq!(f.evi().unwrap(), f.home.join(".local/share/evi"));
        assert_eq!(f.kept(), Path::new("/mnt/big disk/data/evi"));
        for home in ["/home/a b", "/home/a:b", "/home/a%b", "/home/a$b", "/home/a\"b"] {
            f.home = home.into();
            assert!(f.evi().unwrap_err().contains("can't load a library"), "{home}");
        }
        f.home = "/home/\u{e4}nna.k-2".into();
        assert!(f.evi().is_ok());
    }

    #[test]
    fn a_file_in_use_keeps_what_it_is() {
        let t = throwaway("put");
        let p = t.1.join("libevi.so");
        put(&p, b"old", 0o755).unwrap();
        let mut open = std::fs::File::open(&p).unwrap();
        put(&p, b"new one", 0o755).unwrap();
        let mut old = String::new();
        std::io::Read::read_to_string(&mut open, &mut old).unwrap();
        assert_eq!((old.as_str(), std::fs::read(&p).unwrap().as_slice()), ("old", &b"new one"[..]));
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(put(&t.1.join("none/x"), b"", 0o644).is_err());
        link(&t.1.join("current"), Path::new("versions/1")).unwrap();
        link(&t.1.join("current"), Path::new("versions/2")).unwrap();
        assert_eq!(std::fs::read_link(t.1.join("current")).unwrap(), Path::new("versions/2"));
        assert_eq!(std::fs::read_dir(&t.1).unwrap().count(), 4);
    }

    #[test]
    fn the_desktop_has_its_own_name() {
        let t = throwaway("desktop");
        assert_eq!(t.0.entries()[2], t.0.home.join("Desktop"));
        std::fs::create_dir_all(&t.0.config).unwrap();
        for (line, is) in [("XDG_DESKTOP_DIR=\"$HOME/Schreibtisch\"\n", Some(t.0.home.join("Schreibtisch"))), ("XDG_DESKTOP_DIR=\"/data/desk\"\n", Some("/data/desk".into())), ("XDG_DESKTOP_DIR=\"$HOME/\"\n", None)] {
            std::fs::write(t.0.config.join("user-dirs.dirs"), format!("# made by xdg\n{line}")).unwrap();
            assert_eq!(t.0.entries().get(2).cloned(), is);
        }
    }
}
