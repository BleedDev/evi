//! Discord's entry points: the menu entry (which is also what opens discord:// links), autostart, and
//! icons on the desktop. Each is a .desktop file whose Exec lines get `env LD_PRELOAD=<libevi.so>` in
//! front, and are read back from that alone.
//!
//! - One of the system's (Discord's package brings it) isn't changed: the user's folder gets a copy with
//!   the same name, which counts instead of it.
//! - One the user has already is changed where it is. A link stays known, to be put back.
//! - A Discord that was only unpacked (its .tar.gz) has none that works: it gets one.
//!
//! `X-Evi` in a file says it's a copy or was a link. A copy the user changed since is the user's.

use std::ops::Range;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::discord::Discord;
use crate::place::{folder, put, Folders};

/// What Discord's programs are called: the launcher, and the clients it starts (autostart has those)
const NAMES: [&str; 9] = ["discord", "discord-ptb", "discord-canary", "discord-development", "Discord", "DiscordPTB", "DiscordCanary", "DiscordDevelopment", "discord-phoenix"];
/// What can stand before the program in an Exec line, besides `NAME=value` and options
const BEFORE: [&str; 11] = ["env", "nice", "ionice", "nohup", "setsid", "exec", "gamemoderun", "mangohud", "prime-run", "optirun", "primusrun"];
const MARK: &str = "X-Evi=";

pub struct Change {
    pub path: PathBuf,
    /// Why it couldn't be changed
    pub failed: Option<String>,
}

/// A value's characters, each with where it is. `\\\\` is one backslash in every value of these files, before
/// an Exec line's own quoting is looked at
fn characters(value: &str) -> Vec<(usize, char)> {
    let mut all = Vec::new();
    let mut chars = value.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let stands_for = match chars.peek().filter(|_| c == '\\') {
            Some((_, '\\')) => '\\',
            Some((_, 's')) => ' ',
            Some((_, 't')) => '\t',
            _ => {
                all.push((i, c));
                continue;
            }
        };
        chars.next();
        all.push((i, stands_for));
    }
    all
}

/// The words of an Exec line, each with where it is
fn words(exec: &str) -> Vec<(Range<usize>, String)> {
    let mut all = Vec::new();
    let (mut word, mut start, mut quoted) = (String::new(), None, false);
    let mut chars = characters(exec).into_iter();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                start.get_or_insert(i);
            }
            '\\' => {
                start.get_or_insert(i);
                word.extend(chars.next().map(|n| n.1));
            }
            ' ' | '\t' if !quoted => {
                if let Some(s) = start.take() {
                    all.push((s..i, std::mem::take(&mut word)));
                }
            }
            _ => {
                start.get_or_insert(i);
                word.push(c);
            }
        }
    }
    if let Some(s) = start {
        all.push((s..exec.len(), word));
    }
    all
}

/// The word that is Discord, in an Exec line that runs it. Snap's isn't one: it can't be given a library
fn discord_in(words: &[(Range<usize>, String)]) -> Option<usize> {
    let at = words.iter().position(|(_, w)| !(BEFORE.contains(&name(w)) || w.starts_with('-') || w.split_once('=').is_some_and(|(k, _)| !k.contains('/'))))?;
    let w = words[at].1.as_str();
    (NAMES.contains(&name(w)) && !w.starts_with("/snap/") && !w.starts_with("/var/lib/snapd/")).then_some(at)
}

fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

const PRELOAD: &str = "LD_PRELOAD=";

fn is_ours(library: &str) -> bool {
    library.ends_with("/current/libevi.so")
}

/// An Exec line as it was without Evi
fn exec_without(exec: &str) -> String {
    if let Some((library, rest)) = exec.strip_prefix("env LD_PRELOAD=").and_then(|r| r.split_once(' ')) {
        if is_ours(library) {
            return rest.to_string();
        }
    }
    // First of others in the list
    if let Some((before, (library, rest))) = exec.split_once(PRELOAD).and_then(|(b, r)| Some((b, r.split_once(':')?))) {
        if is_ours(library) {
            return format!("{before}{PRELOAD}{rest}");
        }
    }
    exec.to_string()
}

/// The same with Evi (None: it doesn't run Discord)
fn exec_with(exec: &str, library: &str) -> Option<String> {
    let exec = exec_without(exec);
    let words = words(&exec);
    let at = discord_in(&words)?;
    // A library the user has there already stays
    if let Some((r, _)) = words[..at].iter().find(|(_, w)| w.starts_with(PRELOAD)) {
        let in_word = exec[r.clone()].find(PRELOAD)?;
        let (before, after) = exec.split_at(r.start + in_word + PRELOAD.len());
        return Some(format!("{before}{library}:{after}"));
    }
    Some(format!("env LD_PRELOAD={library} {exec}"))
}

/// Every Exec line of a file through `change`; None when it leaves all of them. All else in the file stays
/// as it is, to the last space
fn each_exec(text: &str, change: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut any = false;
    let new = text.split_inclusive('\n').map(|l| {
        let bare = l.trim_end_matches(['\n', '\r']);
        let exec = bare.split_once('=').filter(|(k, _)| k.trim_end() == "Exec").map(|(_, v)| v.trim_start());
        let new = exec.and_then(|e| Some((&bare[..bare.len() - e.len()], change(e)?)));
        any |= new.is_some();
        new.map_or(l.to_string(), |(key, n)| format!("{key}{n}{}", &l[bare.len()..]))
    });
    let new: String = new.collect();
    any.then_some(new)
}

/// The value of a key in the entry's own group
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    main_group(text).find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim()))
}

fn main_group(text: &str) -> impl Iterator<Item = &str> {
    text.lines().skip_while(|l| l.trim() != "[Desktop Entry]").skip(1).take_while(|l| !l.starts_with('['))
}

/// Discord's program as an entry's text names it, when that's what it runs
pub fn program(text: &str) -> Option<String> {
    let exec = exec_without(value(text, "Exec")?);
    let words = words(&exec);
    // (a % alone would stand for a file or link)
    discord_in(&words).map(|i| words[i].1.replace("%%", "%"))
}

/// `lines` right after the head of the entry's own group
fn insert(text: &str, lines: &str) -> String {
    const HEAD: &str = "[Desktop Entry]";
    let Some(i) = text.find(HEAD) else { return text.to_string() };
    let i = text[i..].find('\n').map_or(text.len(), |n| i + n + 1);
    let before = if text[..i].ends_with('\n') { "" } else { "\n" };
    format!("{}{before}{lines}\n{}", &text[..i], &text[i..])
}

/// What `X-Evi` says of a file
#[derive(Debug, PartialEq)]
enum Mark {
    /// Made by Evi from another; that text's `sum`
    Copy(u64),
    /// It was a link to this
    Link(PathBuf),
}

fn sum(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// A file's text without Evi, and what it's marked as
fn without(text: &str) -> (String, Option<Mark>) {
    let mark = value(text, MARK.trim_end_matches('=')).and_then(|v| match v.split_once(' ')? {
        ("copy", n) => u64::from_str_radix(n, 16).ok().map(Mark::Copy),
        ("link", to) => Some(Mark::Link(to.into())),
        _ => None,
    });
    let bare: String = text.split_inclusive('\n').filter(|l| !l.starts_with(MARK)).collect();
    (each_exec(&bare, |e| Some(exec_without(e))).unwrap_or(bare), mark)
}

/// `without` for the file at `path`. Evi's copies are only among the menu's entries: a desktop's tools copy
/// those to autostart or the desktop with the mark in them, and such a one is the user's
fn without_at(f: &Folders, path: &Path, text: &str) -> (String, Option<Mark>) {
    let (body, mark) = without(text);
    (body, mark.filter(|m| matches!(m, Mark::Link(_)) || path.parent().is_some_and(|d| d == f.applications())))
}

/// The text with Evi (None: it doesn't run Discord)
fn with(body: &str, library: &str, mark: Option<&Mark>) -> Option<String> {
    let text = each_exec(body, |e| exec_with(e, library))?;
    Some(match mark {
        Some(Mark::Copy(n)) => insert(&text, &format!("{MARK}copy {n:016x}")),
        Some(Mark::Link(to)) => insert(&text, &format!("{MARK}link {}", to.display())),
        None => text,
    })
}

/// A copy for the user: gone from the menu when Discord is, as the system's own would be
fn copy_of(text: &str) -> String {
    match program(text) {
        Some(p) if value(text, "TryExec").is_none() && !p.contains(['\\', '"']) => insert(text, &format!("TryExec={p}")),
        _ => text.to_string(),
    }
}

/// The .desktop files in a folder
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "desktop") && p.is_file()).collect();
    all.sort();
    all
}

fn read(path: &Path) -> Option<String> {
    // (a menu entry is small; whatever else has its name isn't read into memory)
    std::fs::metadata(path).ok().filter(|m| m.len() < 1 << 20)?;
    std::fs::read_to_string(path).ok()
}

/// The system's entry with this name
fn of_the_system(f: &Folders, name: &std::ffi::OsStr) -> Option<String> {
    f.system.iter().find_map(|d| read(&d.join("applications").join(name)))
}

/// Discord's entries as they are without Evi: the user's, then the system's the user has none instead of
pub fn all(f: &Folders) -> Vec<(PathBuf, String)> {
    let mut found: Vec<(PathBuf, String)> = Vec::new();
    for p in f.entries().iter().flat_map(|d| files(d)) {
        if let Some(text) = read(&p).map(|t| without(&t).0).filter(|t| program(t).is_some()) {
            found.push((p, text));
        }
    }
    for p in f.system.iter().flat_map(|d| files(&d.join("applications"))) {
        let Some(name) = p.file_name() else { continue };
        if f.applications().join(name).exists() || found.iter().any(|(q, _)| q.file_name() == Some(name) && !f.entries().iter().any(|d| q.starts_with(d))) {
            continue;
        }
        if let Some(text) = read(&p).filter(|t| program(t).is_some()) {
            found.push((p, text));
        }
    }
    found
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    let mode = std::fs::metadata(path).map_or(0o644, |m| m.permissions().mode() & 0o777);
    put(path, text.as_bytes(), mode)
}

/// Every way to start Discord starts it with Evi from now on. Changes nothing that already does. Returns
/// what was changed. `evi`: Evi's own folder. `discords`: the Discords there are, for those without an entry
pub fn set(f: &Folders, evi: &Path, library: &Path, discords: &[Discord]) -> Vec<Change> {
    let library = library.to_string_lossy();
    let mut changes = Vec::new();
    let mut to = |path: PathBuf, text: Option<String>, old: Option<&str>| {
        if text.as_deref() == old {
            return;
        }
        let done = match &text {
            Some(t) => path.parent().map_or(Ok(()), |d| folder(evi, d)).and_then(|_| write(&path, t)),
            None => std::fs::remove_file(&path).map_err(|e| e.to_string()),
        };
        changes.push(Change { path, failed: done.err() });
    };
    for path in f.entries().iter().flat_map(|d| files(d)) {
        let Some(old) = read(&path) else { continue };
        let (body, mark) = without_at(f, &path, &old);
        let copy = matches!(mark, Some(Mark::Copy(n)) if sum(&body) == n);
        let new = match mark {
            Some(Mark::Copy(n)) if sum(&body) == n => {
                // The system's may be another since, or gone with Discord. (One for an unpacked Discord
                // has none in the system, and goes with that Discord too)
                let now = path.file_name().and_then(|n| of_the_system(f, n)).map(|t| copy_of(&t)).or_else(|| program(&body).and_then(|p| f.program(&p)).map(|_| body));
                now.and_then(|b| with(&b, &library, Some(&Mark::Copy(sum(&b)))))
            }
            // The user changed it
            Some(Mark::Copy(_)) => with(&body, &library, None),
            Some(link) => with(&body, &library, Some(&link)),
            None => {
                let link = std::fs::read_link(&path).ok().map(Mark::Link);
                let Some(new) = with(&body, &library, link.as_ref()) else { continue };
                // (a mark for a link only once it's a file of its own)
                Some(new)
            }
        };
        // (only a copy of Evi's own is ever removed)
        if new.is_none() && !copy {
            continue;
        }
        to(path, new, Some(&old));
    }
    let mine = f.entries();
    for (path, text) in all(f).into_iter().filter(|(p, _)| !mine.iter().any(|d| p.starts_with(d))) {
        let body = copy_of(&text);
        let Some(name) = path.file_name() else { continue };
        to(f.applications().join(name), with(&body, &library, Some(&Mark::Copy(sum(&body)))), None);
    }
    let known: Vec<PathBuf> = all(f).iter().filter_map(|(_, t)| f.program(&program(t)?)?.canonicalize().ok()).collect();
    for d in discords.iter().filter(|d| !known.contains(&d.real())) {
        let Some(body) = d.entry() else { continue };
        // (an entry with the usual name can be there, for a Discord that isn't)
        let id = d.channel.id();
        let path = [format!("{id}.desktop"), format!("evi-{id}.desktop")].map(|n| f.applications().join(n)).into_iter().find(|p| !p.exists());
        if let Some(path) = path {
            to(path, with(&body, &library, Some(&Mark::Copy(sum(&body)))), None);
        }
    }
    changes
}

/// Every entry as it was before Evi
pub fn unset(f: &Folders) -> Vec<Change> {
    let mut changes = Vec::new();
    for path in f.entries().iter().flat_map(|d| files(d)) {
        let Some(old) = read(&path) else { continue };
        let (body, mark) = without_at(f, &path, &old);
        let done = match mark {
            Some(Mark::Copy(n)) if sum(&body) == n => std::fs::remove_file(&path).map_err(|e| e.to_string()),
            Some(Mark::Link(to)) => crate::place::link(&path, &to),
            _ if body != old => write(&path, &body),
            _ => continue,
        };
        changes.push(Change { path, failed: done.err() });
    }
    changes
}

/// The user's entries that start Discord with Evi
pub fn with_evi(f: &Folders) -> Vec<PathBuf> {
    f.entries().iter().flat_map(|d| files(d)).filter(|p| read(p).is_some_and(|t| without(&t).0 != t && program(&t).is_some())).collect()
}

/// Discords that can't have Evi: "Flatpak", "Snap"
pub fn packaged(f: &Folders) -> Vec<&'static str> {
    let mut found = Vec::new();
    for p in f.system.iter().map(|d| d.join("applications")).chain([f.applications()]).flat_map(|d| files(&d)) {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let kind = if name.starts_with("com.discordapp.Discord") {
            "Flatpak"
        } else if name.starts_with("discord") && read(&p).is_some_and(|t| t.contains("X-SnapInstanceName") || t.contains("/snap/bin/")) {
            "Snap"
        } else {
            continue;
        };
        if !found.contains(&kind) {
            found.push(kind);
        }
    }
    found
}

/// A program's path as a word of an Exec line
pub fn quoted(path: &str) -> String {
    let path = path.replace('%', "%%");
    if path.chars().all(|c| c.is_alphanumeric() || "/._-+@,:%".contains(c)) {
        return path;
    }
    // (a backslash is one more time doubled: every value in the file is read that way first)
    let inner: String = path.chars().map(|c| if "\"`$\\".contains(c) { format!("\\\\{c}") } else { c.to_string() }).collect();
    format!("\"{inner}\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::tests::throwaway;

    const LIB: &str = "/home/me/.local/share/evi/current/libevi.so";
    /// Discord's own
    pub const SYSTEM: &str = "[Desktop Entry]\nName=Discord\nStartupWMClass=discord\nComment=All-in-one voice and text chat for gamers that's free, secure, and works on both your desktop and phone.\nGenericName=Internet Messenger\nExec=/usr/bin/discord --url -- %u\nIcon=discord\nType=Application\nCategories=Network;InstantMessaging;\nMimeType=x-scheme-handler/discord;\nPath=/usr/bin\n";

    #[test]
    fn exec_lines_get_evi_and_lose_it() {
        let e = format!("env LD_PRELOAD={LIB} ");
        for (was, is) in [
            ("/usr/bin/discord --url -- %u", Some(format!("{e}/usr/bin/discord --url -- %u"))),
            ("discord-canary", Some(format!("{e}discord-canary"))),
            ("\"/home/me/My Apps/Discord/discord\" %U", Some(format!("{e}\"/home/me/My Apps/Discord/discord\" %U"))),
            ("env GTK_USE_PORTAL=1 mangohud /opt/discord/Discord --x", Some(format!("{e}env GTK_USE_PORTAL=1 mangohud /opt/discord/Discord --x"))),
            ("env LD_PRELOAD=/usr/lib/libz.so /usr/bin/discord", Some(format!("env LD_PRELOAD={LIB}:/usr/lib/libz.so /usr/bin/discord"))),
            ("env \"LD_PRELOAD=a.so b.so\" discord", Some(format!("env \"LD_PRELOAD={LIB}:a.so b.so\" discord"))),
            ("/snap/bin/discord %U", None),
            ("env BAMF_DESKTOP_FILE_HINT=/var/lib/snapd/x.desktop /snap/bin/discord %U", None),
            ("/usr/bin/flatpak run --branch=stable --command=discord com.discordapp.Discord @@u %U @@", None),
            ("vesktop %U", None),
            ("kate /home/me/discord", None),
            ("", None),
            ("env", None),
        ] {
            assert_eq!(exec_with(was, LIB), is, "{was}");
            if let Some(is) = is {
                assert_eq!(exec_without(&is), was);
                // Again, and with another folder: only one Evi is ever in it
                assert_eq!(exec_with(&is, LIB).as_deref(), Some(is.as_str()));
                assert_eq!(exec_without(&exec_with(&is, "/other/evi/current/libevi.so").unwrap()), was);
            }
        }
        assert_eq!(exec_without("env LD_PRELOAD=/usr/lib/libz.so /usr/bin/discord"), "env LD_PRELOAD=/usr/lib/libz.so /usr/bin/discord");
    }

    #[test]
    fn a_file_keeps_all_but_its_exec_lines() {
        let text = "# mine\n[Desktop Entry]\nName=Discord\nExec = /usr/bin/discord --url -- %u\nActions=quiet;\n\n[Desktop Action quiet]\nName=Quietly\nExec=/usr/bin/discord --start-minimized";
        let new = with(text, LIB, Some(&Mark::Copy(5))).unwrap();
        assert_eq!(new, format!("# mine\n[Desktop Entry]\nX-Evi=copy 0000000000000005\nName=Discord\nExec = env LD_PRELOAD={LIB} /usr/bin/discord --url -- %u\nActions=quiet;\n\n[Desktop Action quiet]\nName=Quietly\nExec=env LD_PRELOAD={LIB} /usr/bin/discord --start-minimized"));
        assert_eq!(without(&new), (text.into(), Some(Mark::Copy(5))));
        assert_eq!(with("[Desktop Entry]\r\nExec=discord\r\n", LIB, None).unwrap(), format!("[Desktop Entry]\r\nExec=env LD_PRELOAD={LIB} discord\r\n"));
        assert_eq!(with("[Desktop Entry]\nExec=vesktop\n", LIB, None), None);
        for odd in ["", "[Desktop Entry]", "Exec", "Exec=", "X-Evi=", "[Desktop Entry]\nX-Evi=copy zz\n", "[Desktop Entry]\nX-Evi=\nExec=\"discord"] {
            let _ = (without(odd), with(odd, LIB, Some(&Mark::Copy(1))), program(odd), copy_of(odd));
        }
    }

    #[test]
    fn the_systems_entry_is_copied_kept_up_and_removed() {
        let t = throwaway("system");
        let f = &t.0;
        let (sys, usr, evi) = (f.system[0].join("applications/discord.desktop"), f.applications().join("discord.desktop"), f.evi().unwrap());
        std::fs::create_dir_all(&evi).unwrap();
        std::fs::write(&sys, SYSTEM).unwrap();
        let set = || set(f, &evi, Path::new(LIB), &[]);
        assert_eq!(set().len(), 1);
        let copy = std::fs::read_to_string(&usr).unwrap();
        assert!(copy.contains(&format!("\nExec=env LD_PRELOAD={LIB} /usr/bin/discord --url -- %u\n")) && copy.contains("\nTryExec=/usr/bin/discord\n") && copy.contains("\nMimeType=x-scheme-handler/discord;\n"));
        assert_eq!(std::fs::read_to_string(&sys).unwrap(), SYSTEM);
        assert!(set().is_empty());
        assert_eq!(all(f).len(), 1);
        // Discord's package brought another
        std::fs::write(&sys, SYSTEM.replace("Name=Discord", "Name=Discord 2")).unwrap();
        assert_eq!(set().len(), 1);
        assert!(std::fs::read_to_string(&usr).unwrap().contains("Name=Discord 2"));
        // Discord put its own back
        std::fs::copy(&sys, &usr).unwrap();
        assert_eq!(set().len(), 1);
        std::fs::remove_file(&usr).unwrap();
        assert_eq!(set().len(), 1);
        assert_eq!(unset(f).len(), 1);
        assert!(!usr.exists());
        // One the user changed is the user's
        set();
        let changed = std::fs::read_to_string(&usr).unwrap().replace("Name=Discord 2", "Name=Chat");
        std::fs::write(&usr, changed).unwrap();
        assert_eq!(set().len(), 1);
        assert!(set().is_empty());
        unset(f);
        let left = std::fs::read_to_string(&usr).unwrap();
        assert!(left.contains("Name=Chat") && !left.contains("LD_PRELOAD") && !left.contains("X-Evi"));
        // Discord was removed: so is the copy
        std::fs::remove_file(&usr).unwrap();
        set();
        std::fs::remove_file(&sys).unwrap();
        assert_eq!(set().len(), 1);
        assert!(!usr.exists());
    }

    #[test]
    fn the_users_own_are_changed_in_place_and_put_back() {
        let t = throwaway("own");
        let f = &t.0;
        let evi = f.evi().unwrap();
        let auto = f.config.join("autostart/discord-stable.desktop");
        let (link, target) = (f.applications().join("discord-ptb.desktop"), t.1.join("dotfiles.desktop"));
        let other = f.applications().join("firefox.desktop");
        for d in [&evi, &f.applications(), &f.config.join("autostart")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let start = "[Desktop Entry]\nType=Application\nExec=/home/me/.config/discord/app-1.0.177/Discord\nX-GNOME-Autostart-enabled=true\n";
        std::fs::write(&auto, start).unwrap();
        std::fs::set_permissions(&auto, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&target, "[Desktop Entry]\nExec=/usr/bin/discord-ptb\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        std::fs::write(&other, "[Desktop Entry]\nExec = firefox  \n").unwrap();
        // The user's counts, not the system's with the same name
        std::fs::write(f.system[0].join("applications/discord-ptb.desktop"), "[Desktop Entry]\nExec=/usr/bin/discord-ptb --url\n").unwrap();
        assert_eq!(set(f, &evi, Path::new(LIB), &[]).len(), 2);
        assert!(set(f, &evi, Path::new(LIB), &[]).is_empty());
        assert!(std::fs::read_to_string(&auto).unwrap().contains(&format!("Exec=env LD_PRELOAD={LIB} /home/me")));
        assert_eq!(std::fs::metadata(&auto).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(!link.is_symlink() && std::fs::read_to_string(&link).unwrap().contains(LIB));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "[Desktop Entry]\nExec=/usr/bin/discord-ptb\n");
        assert_eq!(unset(f).len(), 2);
        assert_eq!(std::fs::read_to_string(&auto).unwrap(), start);
        assert_eq!(std::fs::read_link(&link).unwrap(), target);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "[Desktop Entry]\nExec = firefox  \n");
        assert!(unset(f).is_empty());
    }

    /// GNOME's Tweaks and KDE copy a menu entry as it is, Evi's mark with it
    #[test]
    fn a_copy_the_user_made_of_evis_entry_stays() {
        let t = throwaway("copied");
        let f = &t.0;
        let evi = f.evi().unwrap();
        let (sys, auto) = (f.system[0].join("applications/discord.desktop"), f.config.join("autostart/discord.desktop"));
        std::fs::create_dir_all(&evi).unwrap();
        std::fs::create_dir_all(auto.parent().unwrap()).unwrap();
        std::fs::write(&sys, SYSTEM).unwrap();
        set(f, &evi, Path::new(LIB), &[]);
        std::fs::copy(f.applications().join("discord.desktop"), &auto).unwrap();
        set(f, &evi, Path::new(LIB), &[]);
        assert!(set(f, &evi, Path::new(LIB), &[]).is_empty());
        assert!(std::fs::read_to_string(&auto).unwrap().contains(LIB));
        unset(f);
        assert!(!f.applications().join("discord.desktop").exists());
        let left = std::fs::read_to_string(&auto).unwrap();
        assert!(left.contains("\nExec=/usr/bin/discord --url -- %u\n") && !left.contains("X-Evi"), "{left}");
    }

    #[test]
    fn flatpak_and_snap_are_seen() {
        let t = throwaway("packaged");
        let apps = t.0.system[0].join("applications");
        assert!(packaged(&t.0).is_empty());
        std::fs::write(apps.join("com.discordapp.Discord.desktop"), "[Desktop Entry]\nExec=/usr/bin/flatpak run --command=com.discordapp.Discord com.discordapp.Discord\n").unwrap();
        std::fs::write(apps.join("discord_discord.desktop"), "[Desktop Entry]\nX-SnapInstanceName=discord\nExec=env BAMF_DESKTOP_FILE_HINT=/var/lib/snapd/desktop/applications/discord_discord.desktop /snap/bin/discord %U\n").unwrap();
        assert_eq!(packaged(&t.0), ["Flatpak", "Snap"]);
        assert!(set(&t.0, &t.0.evi().unwrap(), Path::new(LIB), &[]).is_empty() && all(&t.0).is_empty());
    }

    #[test]
    fn paths_become_words() {
        for p in ["/opt/Discord/discord", "/home/a b/discord", "/home/$x/\"q\"/discord", "/home/50%/discord", "/home/a\\b`c/discord"] {
            assert_eq!(program(&format!("[Desktop Entry]\nExec={} %u\n", quoted(p))).as_deref(), Some(p));
        }
    }
}
