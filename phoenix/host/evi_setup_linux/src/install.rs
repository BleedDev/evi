//! Putting Evi in and taking it out.
//!
//! ~/.local/share/evi/versions/<version>/{libevi.so,evi}, and `current`, a link to one of them. Discord
//! is started with current/libevi.so. An update is a new folder and the link moved to it, so the
//! Discord that's open keeps the files it has.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ask::Ask;
use crate::discord::{self, Client, Discord};
use crate::entries;
use crate::place::{self, folder, link, put, Folders};

pub const VERSION: &str = env!("EVI_VERSION");
const LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libevi.so"));
const ICON: &[u8] = include_bytes!("../evi.png");

/// Where Evi has the key to its secrets on a PC without a keyring (evi_core's sys/linux/secrets.rs)
const KEY: &str = "secret.key";

fn icon(f: &Folders) -> PathBuf {
    f.data.join("icons/hicolor/256x256/apps/evi.png")
}

/// `evi` for the terminal
fn command(f: &Folders) -> PathBuf {
    f.home.join(".local/bin/evi")
}

/// The version installed now
pub fn installed(f: &Folders) -> Option<String> {
    let current = f.evi().ok()?.join("current");
    let to = std::fs::read_link(&current).ok()?;
    current.join("libevi.so").is_file().then(|| to.file_name().map(|n| n.to_string_lossy().into_owned()))?
}

/// One install, update or removal at a time: held until the file is dropped
fn lock(evi: &Path) -> Result<std::fs::File, String> {
    let f = std::fs::File::create(evi.join("lock")).map_err(|e| format!("Evi's folder can't be written to ({}): {e}", evi.display()))?;
    f.lock().map_err(|e| e.to_string())?;
    Ok(f)
}

/// What's written for this version: its files, the link, the command and Evi's own menu entry. Evi works
/// without the last two, so it returns what's wrong with those (a tool run as root once can own a folder)
fn files(f: &Folders, evi: &Path, library: &[u8], me: &[u8], version: &str) -> Result<Vec<String>, String> {
    let dir = evi.join("versions").join(version);
    folder(evi, &dir)?;
    put(&dir.join("libevi.so"), library, 0o755)?;
    put(&dir.join("evi"), me, 0o755)?;
    link(&evi.join("current"), &Path::new("versions").join(version))?;
    let program = evi.join("current/evi");
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Evi\nComment=Plugins, themes and settings for Discord\nExec={0} settings\nIcon=evi\nStartupWMClass=Evi\nStartupNotify=false\nCategories=Network;InstantMessaging;\nKeywords=discord;plugins;themes;settings;\nActions=remove;\n\n[Desktop Action remove]\nName=Remove Evi\nExec={0} uninstall\n",
        program.display()
    );
    let command = command(f);
    let in_its_folder = |path: &Path| folder(evi, path.parent().unwrap_or(evi));
    let done = [
        in_its_folder(&icon(f)).and_then(|_| put(&icon(f), ICON, 0o644)),
        in_its_folder(&f.applications().join("evi.desktop")).and_then(|_| put(&f.applications().join("evi.desktop"), entry.as_bytes(), 0o644)),
        // (a program of the user's with this name stays)
        match ours(&command, evi) || std::fs::symlink_metadata(&command).is_err() {
            true => in_its_folder(&command).and_then(|_| link(&command, &program)),
            false => Ok(()),
        },
    ];
    Ok(done.into_iter().filter_map(Result::err).collect())
}

/// Evi's folders, but for the key to what plugins keep secret when the settings stay: those would be
/// unreadable for the next Evi without it
fn empty(f: &Folders, evi: &Path, keep_the_key: bool) -> Vec<String> {
    let made = place::made(evi);
    let kept = f.kept();
    let mut failed = Vec::new();
    for dir in [Some(evi), Some(kept.as_path()).filter(|k| *k != evi)].into_iter().flatten() {
        if !keep_the_key || !dir.join(KEY).is_file() {
            failed.extend(gone(std::fs::remove_dir_all(dir), dir));
            continue;
        }
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_name() != KEY) {
            let folder = e.file_type().is_ok_and(|t| t.is_dir());
            failed.extend(gone(if folder { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) }, &e.path()));
        }
    }
    // (only those with nothing in them: that's all `remove_dir` does)
    for dir in made {
        let _ = std::fs::remove_dir(dir);
    }
    failed
}

/// The command is Evi's
fn ours(command: &Path, evi: &Path) -> bool {
    std::fs::read_link(command).is_ok_and(|t| t == evi.join("current/evi"))
}

/// Versions other than `keep` go, but for those a Discord has open
fn clean(evi: &Path, keep: &str, open: &[PathBuf]) {
    let here = evi.canonicalize().unwrap_or_else(|_| evi.to_path_buf());
    for e in std::fs::read_dir(here.join("versions")).into_iter().flatten().flatten() {
        let dir = e.path();
        if e.file_name() != keep && !open.iter().any(|l| l.starts_with(&dir)) {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    // What installs that were ended half way left
    for e in std::fs::read_dir(here.join("versions").join(keep)).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with('.') {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Tells the desktop which programs open which links now (the entry for discord://)
fn tell_desktop(f: &Folders) {
    let dir = f.applications();
    let run = || Command::new(f.program("update-desktop-database")?).arg("-q").arg(&dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().ok();
    if dir.is_dir() {
        run();
    }
    // It leaves a list with nothing in it
    let list = dir.join("mimeinfo.cache");
    if std::fs::read_to_string(&list).is_ok_and(|t| t.trim() == "[MIME Cache]") {
        let _ = std::fs::remove_file(list);
    }
}

fn failures(changes: &[entries::Change], others: &[String]) -> String {
    let entries = changes.iter().filter_map(|c| c.failed.as_ref().map(|e| format!("\n\n{} couldn't be changed: {e}", c.path.display())));
    entries.chain(others.iter().map(|e| format!("\n\n{e}"))).collect()
}

/// `also`: a Discord the user names. Returns what to tell
pub fn install(f: &Folders, ask: Ask, also: Option<&Path>) -> Result<String, String> {
    if LIBRARY.is_empty() {
        return Err("There's no Evi in this build of the installer. Get it from evi.rest.".into());
    }
    let me = std::fs::read("/proc/self/exe").map_err(|e| format!("This program can't read itself: {e}"))?;
    let evi = f.evi()?;
    folder(&evi, &evi)?;
    let _lock = lock(&evi)?;
    let before = installed(f);
    let failed = match files(f, &evi, LIBRARY, &me, VERSION) {
        Ok(failed) => failed,
        // (no space, mostly: what's there of it only takes some more)
        Err(e) => {
            match before {
                Some(v) => clean(&evi, &v, &discord::running().evis),
                None => drop(empty(f, &evi, f.config.join("evi").exists())),
            }
            return Err(e);
        }
    };
    let discords = discord::all(f, also);
    let changes = entries::set(f, &evi, &f.library()?, &discords);
    tell_desktop(f);
    let open = discord::running();
    clean(&evi, VERSION, &open.evis);

    let mut text = format!("Evi {VERSION} is installed.");
    let packaged = entries::packaged(f);
    if discords.is_empty() {
        text.push_str(&match packaged[..] {
            [] => "\n\nDiscord wasn't found. Get it from discord.com (the .deb, .rpm or .tar.gz), then run this again. If you unpacked it yourself, say where: evi install --discord /path/to/Discord".to_string(),
            _ => format!("\n\nDiscord is here as a {} app, which Evi can't get into. Install Discord from discord.com (the .deb, .rpm or .tar.gz) instead, then run this again.", packaged.join(" and a ")),
        });
        return Ok(text + &failures(&changes, &failed));
    }
    let ready = discords.iter().filter(|d| phoenix_chosen(f, ask, d, &mut text)).count();
    if ready > 0 {
        text.push_str("\n\nOpen Discord from your apps like you always do: Evi starts with it. Its settings are in your apps too, as Evi.");
        if open.phoenix {
            text.push_str("\n\nDiscord is open now. Quit it and open it again to start Evi.");
        }
        text.push_str("\n\nFrom a terminal, start Discord with \"evi run\": \"discord\" opens it without Evi.");
        if !f.path.contains(&f.home.join(".local/bin")) {
            text.push_str(&format!(" (Your terminal doesn't look in ~/.local/bin yet, so for now that's {} run)", command(f).display()));
        }
    }
    if !packaged.is_empty() {
        text.push_str(&format!("\n\nDiscord is also here as a {} app. Evi can't get into that one.", packaged.join(" and a ")));
    }
    Ok(text + &failures(&changes, &failed))
}

/// Whether this Discord starts Phoenix, asked for if it could
fn phoenix_chosen(f: &Folders, ask: Ask, d: &Discord, text: &mut String) -> bool {
    let title = d.channel.title();
    match d.set_to(f) {
        Client::Phoenix => return true,
        Client::Classic { phoenix_is_here: true } => {
            if ask.yes(&format!("{title} opens its classic app now. Evi needs Discord's new one (Phoenix), which is on this PC already.\n\nSwitch {title} to Phoenix?"), false) {
                match d.choose_phoenix(f) {
                    Ok(()) => return true,
                    Err(e) => text.push_str(&format!("\n\n{title} couldn't be switched to Phoenix: {e}")),
                }
            } else {
                text.push_str(&format!("\n\n{title} opens its classic app now, without Evi. Evi starts once {title} is set to Phoenix."));
            }
        }
        Client::Classic { phoenix_is_here: false } => {
            text.push_str(&format!("\n\n{title} doesn't have its new app (Phoenix) yet, and Evi needs it. Once {title} has it and opens it, Evi starts with it."));
        }
    }
    false
}

/// Points Discord's entries at Evi again where Discord made new ones (Evi runs this as it starts)
pub fn heal(f: &Folders) -> Result<Vec<entries::Change>, String> {
    let evi = f.evi()?;
    let library = f.library()?;
    // (not once Evi is gone)
    if !library.is_file() {
        return Ok(Vec::new());
    }
    let _lock = lock(&evi)?;
    // (it can have been removed while this waited)
    if !library.is_file() {
        return Ok(Vec::new());
    }
    let changes = entries::set(f, &evi, &library, &discord::all(f, std::env::var_os("DISCORD_LAUNCHER_PATH").map(PathBuf::from).as_deref()));
    if !changes.is_empty() {
        tell_desktop(f);
    }
    Ok(changes)
}

/// `all`: the settings and plugins as well (None: asks)
pub fn uninstall(f: &Folders, ask: Ask, all: Option<bool>) -> Result<String, String> {
    let evi = f.evi()?;
    let settings = f.config.join("evi");
    if installed(f).is_none() && !evi.exists() {
        return Ok("Evi isn't installed.".into());
    }
    let all = settings.exists() && all.unwrap_or_else(|| ask.yes("Remove Evi's settings and plugins as well, with what the plugins kept?", false));
    let _lock = lock(&evi)?;
    let changes = entries::unset(f);
    let mut failed = Vec::new();
    if ours(&command(f), &evi) {
        failed.extend(gone(std::fs::remove_file(command(f)), &command(f)));
    }
    for file in [icon(f), f.applications().join("evi.desktop")] {
        failed.extend(gone(std::fs::remove_file(&file), &file));
    }
    tell_desktop(f);
    if all {
        failed.extend(gone(std::fs::remove_dir_all(&settings), &settings));
    }
    failed.extend(empty(f, &evi, settings.exists() && !all));
    let mut text = "Evi is removed. Discord opens without it from now on.".to_string();
    if settings.exists() && !all {
        text.push_str(&format!("\n\nIts settings and plugins are still in {}.", settings.display()));
    }
    if !discord::running().evis.is_empty() {
        text.push_str("\n\nEvi stays in the Discord that's open until you quit it.");
    }
    Ok(text + &failures(&changes, &failed))
}

/// Why something is still there
fn gone(removed: std::io::Result<()>, path: &Path) -> Option<String> {
    removed.err().filter(|e| e.kind() != std::io::ErrorKind::NotFound).map(|e| format!("{} couldn't be removed: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discord::tests::unpacked;
    use crate::place::tests::throwaway;

    fn tree(dir: &Path) -> Vec<String> {
        let mut all = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            all.push(format!("{} {:?}", e.path().display(), std::fs::read(e.path()).ok().filter(|_| !e.path().is_symlink())));
            if e.path().is_dir() && !e.path().is_symlink() {
                all.extend(tree(&e.path()));
            }
        }
        all.sort();
        all
    }

    /// (LIBRARY is empty in a test, so this does what `install` does with one)
    fn put_in(f: &Folders, version: &str) {
        let evi = f.evi().unwrap();
        folder(&evi, &evi).unwrap();
        assert!(files(f, &evi, version.as_bytes(), b"#!/bin/sh\n", version).unwrap().is_empty());
        entries::set(f, &evi, &f.library().unwrap(), &discord::all(f, None));
    }

    #[test]
    fn nothing_is_left_after_removing_it() {
        let t = throwaway("leaves");
        let f = &t.0;
        let share = f.system[0].join("discord");
        unpacked(&share, "discord", "stable");
        std::fs::write(f.system[0].join("applications/discord.desktop"), format!("[Desktop Entry]\nExec={}/discord --url -- %u\n", share.display())).unwrap();
        std::fs::create_dir_all(f.config.join("autostart")).unwrap();
        std::fs::write(f.config.join("autostart/discord-stable.desktop"), "[Desktop Entry]\nExec=/x/Discord\n").unwrap();
        let before = tree(&t.1);
        assert_eq!(uninstall(f, Ask::Quiet, None).unwrap(), "Evi isn't installed.");
        put_in(f, "0.4.0");
        assert_eq!(installed(f).as_deref(), Some("0.4.0"));
        assert_eq!(std::fs::read(command(f)).unwrap(), b"#!/bin/sh\n");
        assert_eq!(std::fs::read_to_string(f.library().unwrap()).unwrap(), "0.4.0");
        assert!(heal(f).unwrap().is_empty());
        // A Discord update brought its own autostart back
        std::fs::write(f.config.join("autostart/discord-stable.desktop"), "[Desktop Entry]\nExec=/x/Discord\n").unwrap();
        assert_eq!(heal(f).unwrap().len(), 1);
        std::fs::create_dir_all(f.config.join("evi/phoenix-plugins")).unwrap();
        // Settings stay unless they're asked to go
        put_in(f, "0.4.0");
        let text = uninstall(f, Ask::Quiet, None).unwrap();
        assert!(text.contains("still in"), "{text}");
        assert!(f.config.join("evi").exists() && !f.data.exists());
        put_in(f, "0.4.0");
        let text = uninstall(f, Ask::Quiet, Some(true)).unwrap();
        // (a Discord with Evi can be open on the PC the tests run on)
        assert_eq!(text.split("\n\nEvi stays in").next().unwrap(), "Evi is removed. Discord opens without it from now on.");
        assert_eq!(tree(&t.1), before);
        assert!(heal(f).unwrap().is_empty() && !f.data.exists());
    }

    #[test]
    fn an_update_keeps_what_is_open() {
        let t = throwaway("update");
        let f = &t.0;
        let evi = f.evi().unwrap();
        for v in ["0.4.0", "0.4.1", "0.4.2"] {
            put_in(f, v);
        }
        assert_eq!(std::fs::read_to_string(f.library().unwrap()).unwrap(), "0.4.2");
        clean(&evi, "0.4.2", &[evi.canonicalize().unwrap().join("versions/0.4.0/libevi.so")]);
        let mut left: Vec<_> = std::fs::read_dir(evi.join("versions")).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["0.4.0", "0.4.2"]);
        clean(&evi, "0.4.2", &[]);
        assert_eq!(std::fs::read_dir(evi.join("versions")).unwrap().count(), 1);
    }

    #[test]
    fn secrets_outlive_an_evi_whose_settings_stay() {
        let t = throwaway("key");
        let f = &t.0;
        std::fs::create_dir_all(f.config.join("evi")).unwrap();
        put_in(f, "0.4.0");
        std::fs::write(f.kept().join(KEY), "key").unwrap();
        std::fs::write(f.kept().join("evi.log"), "log").unwrap();
        uninstall(f, Ask::Quiet, None).unwrap();
        let left: Vec<_> = std::fs::read_dir(f.kept()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!((left, installed(f)), (vec![KEY.into()], None));
        assert!(!f.applications().exists() && heal(f).unwrap().is_empty());
        put_in(f, "0.4.1");
        uninstall(f, Ask::Quiet, Some(true)).unwrap();
        assert!(!f.kept().exists() && !f.config.join("evi").exists());
    }

    #[test]
    fn a_folder_of_another_doesnt_stop_an_install() {
        let t = throwaway("others");
        let f = &t.0;
        let evi = f.evi().unwrap();
        folder(&evi, &evi).unwrap();
        // (files where folders should be: rights don't stop a test that runs as root)
        std::fs::write(f.data.join("icons"), "").unwrap();
        std::fs::write(f.home.join(".local/bin"), "").unwrap();
        let failed = files(f, &evi, b"evi", b"", "0.4.0").unwrap();
        assert_eq!((failed.len(), installed(f).as_deref()), (2, Some("0.4.0")), "{failed:?}");
        assert!(f.applications().join("evi.desktop").is_file());
        // One that was ended half way
        std::fs::write(evi.join("versions/0.4.0/.libevi.so.evi-7"), "half").unwrap();
        clean(&evi, "0.4.0", &[]);
        assert_eq!(std::fs::read_dir(evi.join("versions/0.4.0")).unwrap().count(), 2);
    }

    #[test]
    fn a_program_of_the_users_named_evi_stays() {
        let t = throwaway("command");
        let f = &t.0;
        std::fs::create_dir_all(f.home.join(".local/bin")).unwrap();
        std::fs::write(command(f), "mine").unwrap();
        put_in(f, "0.4.0");
        uninstall(f, Ask::Quiet, Some(true)).unwrap();
        assert_eq!(std::fs::read_to_string(command(f)).unwrap(), "mine");
    }
}
