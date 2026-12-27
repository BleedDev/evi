//! The Discords on this PC: Discord's own launcher (what its packages and its .tar.gz have; the clients
//! themselves are in the user's folder, and the launcher keeps them up to date), and what each is set to.

use std::path::{Path, PathBuf};

use crate::entries;
use crate::place::{put, Folders};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Ptb,
    Canary,
    Development,
}

impl Channel {
    pub const ALL: [Channel; 4] = [Channel::Stable, Channel::Ptb, Channel::Canary, Channel::Development];

    /// What the launcher and its menu entry are called
    pub fn id(self) -> &'static str {
        ["discord", "discord-ptb", "discord-canary", "discord-development"][self as usize]
    }

    /// Its folder in ~/.config
    fn folder(self) -> &'static str {
        ["discord", "discordptb", "discordcanary", "discorddevelopment"][self as usize]
    }

    pub fn title(self) -> &'static str {
        ["Discord", "Discord PTB", "Discord Canary", "Discord Development"][self as usize]
    }

    fn named(name: &str) -> Option<Channel> {
        let name = name.to_ascii_lowercase().replace('-', "");
        Channel::ALL.into_iter().find(|c| c.folder() == name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Discord {
    pub channel: Channel,
    pub launcher: PathBuf,
}

/// What Discord's launcher is set to start
#[derive(Debug, PartialEq)]
pub enum Client {
    Phoenix,
    /// The classic app, with Phoenix there as well or not
    Classic { phoenix_is_here: bool },
}

impl Discord {
    fn at(launcher: PathBuf) -> Option<Discord> {
        let real = launcher.canonicalize().ok()?;
        // (beside the launcher: which Discord it is. A package can have given the program another name)
        let conf = std::fs::read_to_string(real.with_file_name("launcher.conf")).ok()?;
        let channel = key(&conf, "channel").and_then(|c| Channel::ALL.into_iter().find(|x| format!("{x:?}").eq_ignore_ascii_case(c)));
        let channel = channel.or_else(|| Channel::named(launcher.file_name()?.to_str()?)).unwrap_or(Channel::Stable);
        Some(Discord { channel, launcher })
    }

    pub fn real(&self) -> PathBuf {
        self.launcher.canonicalize().unwrap_or_else(|_| self.launcher.clone())
    }

    fn data(&self, f: &Folders) -> PathBuf {
        f.config.join(self.channel.folder())
    }

    /// The newest Phoenix it has
    pub fn phoenix(&self, f: &Folders) -> Option<String> {
        let numbers = |v: &String| v.split('.').map(|n| n.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
        let all = std::fs::read_dir(self.data(f)).ok()?.flatten().filter(|e| e.path().is_dir());
        all.filter_map(|e| e.file_name().to_str()?.strip_prefix("phoenix-").map(String::from)).max_by_key(numbers)
    }

    pub fn set_to(&self, f: &Folders) -> Client {
        let text = std::fs::read_to_string(self.data(f).join("launcher_settings.toml")).unwrap_or_default();
        match key(&text, "distribution") {
            Some("phoenix") => Client::Phoenix,
            _ => Client::Classic { phoenix_is_here: self.phoenix(f).is_some() },
        }
    }

    /// Has the launcher start Phoenix from now on, as Discord's own setting does
    pub fn choose_phoenix(&self, f: &Folders) -> Result<(), String> {
        let path = self.data(f).join("launcher_settings.toml");
        let text = match std::fs::read_to_string(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{} can't be read: {e}", path.display())),
            text => text.unwrap_or_default(),
        };
        let is_it = |l: &str| l.split_once('=').is_some_and(|(k, _)| k.trim() == "distribution");
        // (the file's own keys come before its first [group])
        let mut own = true;
        let rest: String = text.split_inclusive('\n').filter(|l| { own &= !l.trim_start().starts_with('['); !(own && is_it(l)) }).collect();
        // (one that's a link stays one)
        let path = path.canonicalize().unwrap_or(path);
        put(&path, format!("distribution = \"phoenix\"\n{rest}").as_bytes(), 0o644)
    }

    /// A menu entry for one that was only unpacked, from the one beside it
    pub fn entry(&self) -> Option<String> {
        let real = self.real();
        let dir = real.parent()?;
        let text = std::fs::read_to_string(dir.join("discord.desktop")).or_else(|_| std::fs::read_to_string(dir.join(format!("{}.desktop", self.channel.id())))).ok()?;
        let old = entries::program(&text)?;
        let (program, icon) = (entries::quoted(real.to_str()?), dir.join("discord.png"));
        let lines = text.lines().filter(|l| !l.starts_with("Path=")).map(|l| match l.split_once('=') {
            Some(("Exec", exec)) => format!("Exec={}\n", exec.replacen(&old, &program, 1)),
            Some(("Icon", _)) if icon.is_file() => format!("Icon={}\n", icon.display()),
            _ => format!("{l}\n"),
        });
        Some(lines.collect())
    }
}

/// A key's text in one of the launcher's small TOML files
fn key<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().take_while(|l| !l.trim_start().starts_with('[')).find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == name).then(|| v.split('#').next().unwrap_or(v).trim().trim_matches(['"', '\'']))
    })
}

/// Every Discord here: from its menu entries, PATH, the usual folders for an unpacked one, and `also` (a
/// launcher, or its folder)
pub fn all(f: &Folders, also: Option<&Path>) -> Vec<Discord> {
    let mut found: Vec<Discord> = Vec::new();
    let mut add = |launcher: PathBuf| {
        if let Some(d) = Discord::at(launcher).filter(|d| !found.iter().any(|x| x.real() == d.real())) {
            found.push(d);
        }
    };
    if let Some(p) = also {
        add(p.to_path_buf());
        Channel::ALL.iter().for_each(|c| add(p.join(c.id())));
    }
    for (_, text) in entries::all(f) {
        if let Some(p) = entries::program(&text).and_then(|p| f.program(&p)) {
            add(p);
        }
    }
    let home = ["", "Downloads", "Applications", "Apps", "apps", "opt", ".local/share", ".local/opt", ".local/lib"].map(|d| f.home.join(d));
    let system = ["/opt", "/usr/share", "/usr/lib", "/usr/lib64", "/usr/local/share", "/usr/local/lib"].map(PathBuf::from);
    for c in Channel::ALL {
        if let Some(p) = f.program(c.id()) {
            add(p);
        }
        let title = c.title().replace(' ', "");
        for d in home.iter().chain(system.iter().filter(|_| !cfg!(test))) {
            for folder in [&title, c.id()] {
                add(d.join(folder).join(c.id()));
                add(d.join(folder).join("discord"));
            }
        }
    }
    found
}

/// How Discord runs now
#[derive(Debug, Default, PartialEq)]
pub struct Running {
    pub phoenix: bool,
    /// The Evis in it, by the file each has
    pub evis: Vec<PathBuf>,
}

/// Looks at the user's own processes (others' can't be read)
pub fn running() -> Running {
    let mut r = Running::default();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let p = e.path();
        if !std::fs::read_link(p.join("exe")).is_ok_and(|x| is_phoenix(&x)) {
            continue;
        }
        r.phoenix = true;
        let maps = std::fs::read_to_string(p.join("maps")).unwrap_or_default();
        for evi in maps.lines().filter_map(library_in) {
            if !r.evis.contains(&evi) {
                r.evis.push(evi);
            }
        }
    }
    r
}

/// (an update of Phoenix can have removed the file since)
fn is_phoenix(exe: &Path) -> bool {
    exe.file_name().is_some_and(|n| n == "discord-phoenix" || n == "discord-phoenix (deleted)")
}

/// Evi's library in a line of /proc/<id>/maps, replaced since or not
fn library_in(line: &str) -> Option<PathBuf> {
    let path = &line[line.find('/')?..];
    let path = path.strip_suffix(" (deleted)").unwrap_or(path);
    path.ends_with("/libevi.so").then(|| PathBuf::from(path))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::place::tests::throwaway;
    use std::os::unix::fs::PermissionsExt;

    /// An unpacked Discord, as its .tar.gz has it. The launcher says how it was started
    pub fn unpacked(dir: &Path, name: &str, channel: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("launcher.conf"), format!("channel = \"{channel}\"\nexecutable = \"Discord\"\nversion = \"0.1.3\"\n")).unwrap();
        std::fs::write(dir.join("discord.desktop"), format!("[Desktop Entry]\nName=Discord\nExec=/usr/bin/{name} --url -- %u\nIcon=discord\nType=Application\nMimeType=x-scheme-handler/discord;\nPath=/usr/bin\n")).unwrap();
        std::fs::write(dir.join("discord.png"), "").unwrap();
        std::fs::write(dir.join(name), "#!/bin/sh\necho \"$0 $* LD_PRELOAD=$LD_PRELOAD EVI_OPEN=$EVI_OPEN\"\n").unwrap();
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn discords_are_found_once_each() {
        let t = throwaway("find");
        let f = &t.0;
        assert!(all(f, None).is_empty());
        let share = f.system[0].join("discord-ptb");
        unpacked(&share, "discord-ptb", "ptb");
        std::os::unix::fs::symlink(share.join("discord-ptb"), f.path[0].join("discord-ptb")).unwrap();
        std::fs::write(f.system[0].join("applications/discord-ptb.desktop"), format!("[Desktop Entry]\nExec={} --url -- %u\n", f.path[0].join("discord-ptb").display())).unwrap();
        unpacked(&f.home.join("Downloads/Discord"), "discord", "stable");
        unpacked(&t.1.join("else/where"), "discord", "canary");
        let found: Vec<Channel> = all(f, Some(&t.1.join("else/where"))).iter().map(|d| d.channel).collect();
        assert_eq!(found, [Channel::Canary, Channel::Ptb, Channel::Stable]);
        assert_eq!(all(f, Some(&t.1.join("else/where/discord")))[0].channel, Channel::Canary);
        assert_eq!(all(f, Some(Path::new("/none"))).len(), 2);
    }

    #[test]
    fn an_unpacked_one_gets_an_entry() {
        let t = throwaway("unpacked");
        let f = &t.0;
        let (evi, dir) = (f.evi().unwrap(), f.home.join("Apps/Discord"));
        std::fs::create_dir_all(&evi).unwrap();
        unpacked(&dir, "discord", "stable");
        let set = || entries::set(f, &evi, Path::new("/x/evi/current/libevi.so"), &all(f, None));
        assert_eq!(set().len(), 1);
        let made = f.applications().join("discord.desktop");
        let text = std::fs::read_to_string(&made).unwrap();
        assert!(text.contains(&format!("\nExec=env LD_PRELOAD=/x/evi/current/libevi.so {}/discord --url -- %u\nIcon={}/discord.png\n", dir.display(), dir.display())), "{text}");
        assert!(!text.contains("Path=/usr"));
        assert!(set().is_empty());
        // It's gone with its Discord
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(set().len(), 1);
        assert!(!made.exists());
        // An entry that's there, but for no Discord there is
        unpacked(&dir, "discord", "stable");
        std::fs::create_dir_all(f.applications()).unwrap();
        std::fs::write(&made, "[Desktop Entry]\nExec=/none/discord\n").unwrap();
        assert_eq!(set().len(), 2);
        assert!(f.applications().join("evi-discord.desktop").exists() && set().is_empty());
        assert_eq!(entries::unset(f).len(), 2);
        assert_eq!(std::fs::read_to_string(&made).unwrap(), "[Desktop Entry]\nExec=/none/discord\n");
    }

    #[test]
    fn discords_setting_is_read_and_changed() {
        let t = throwaway("setting");
        let f = &t.0;
        let d = Discord { channel: Channel::Ptb, launcher: "/x".into() };
        let (dir, file) = (f.config.join("discordptb"), f.config.join("discordptb/launcher_settings.toml"));
        assert_eq!(d.set_to(f), Client::Classic { phoenix_is_here: false });
        std::fs::create_dir_all(dir.join("phoenix-2.0.9")).unwrap();
        std::fs::create_dir_all(dir.join("phoenix-2.0.10")).unwrap();
        assert_eq!((d.set_to(f), d.phoenix(f).as_deref()), (Client::Classic { phoenix_is_here: true }, Some("2.0.10")));
        for (text, is) in [("distribution = \"app\"\nother = 1\n[x]\ny = 2\n", "distribution = \"phoenix\"\nother = 1\n[x]\ny = 2\n"), ("[x]\ndistribution = 2\n", "distribution = \"phoenix\"\n[x]\ndistribution = 2\n"), ("distribution='app' # mine", "distribution = \"phoenix\"\n")] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(d.set_to(f), Client::Classic { phoenix_is_here: true });
            d.choose_phoenix(f).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), is);
            assert_eq!(d.set_to(f), Client::Phoenix);
        }
        // One that can't be read isn't written over
        std::fs::write(&file, b"theme = \"\xff\"\n").unwrap();
        assert!(d.choose_phoenix(f).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"theme = \"\xff\"\n");
    }

    #[test]
    fn evi_is_seen_in_a_process() {
        let line = "7f1000000000-7f1000001000 r-xp 00000000 08:20 1234                       /home/me/.local/share/evi/versions/0.4.0/libevi.so";
        assert_eq!(library_in(line).unwrap(), Path::new("/home/me/.local/share/evi/versions/0.4.0/libevi.so"));
        assert_eq!(library_in(&format!("{line} (deleted)")), library_in(line));
        assert_eq!(library_in("7f1000000000-7f1000001000 r-xp 00000000 08:20 1234 /usr/lib/libc.so.6"), None);
        assert_eq!(library_in("7f1000000000-7f1000001000 rw-p 00000000 00:00 0"), None);
        assert!(is_phoenix(Path::new("/x/discord-phoenix")) && is_phoenix(Path::new("/x/discord-phoenix (deleted)")) && !is_phoenix(Path::new("/x/discord")));
    }
}
