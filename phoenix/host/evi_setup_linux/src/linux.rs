//! What each command does.

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::ask::Ask;
use crate::discord::{self, Channel, Client, Discord};
use crate::install::{self, VERSION};
use crate::place::Folders;
use crate::surface::control;
use crate::{entries, log};

const HELP: &str = "\
  evi settings [tab]   opens Evi's settings (plugins, themes, general, ...)
  evi run [-- args]    starts Discord with Evi
  evi status           what's installed, and what Discord runs now
  evi update           gets the newest Evi
  evi install          puts Evi in, or repairs it (--discord FOLDER: a Discord you unpacked yourself)
  evi uninstall        takes Evi out again (--all: with its settings and plugins)";

pub fn main() -> i32 {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // (what's after -- is Discord's)
    let words: Vec<String> = args.iter().take_while(|a| *a != "--").map(|a| a.to_string_lossy().into_owned()).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let f = Folders::here();
    let ask = match &f {
        Ok(f) if !words.contains(&"--quiet") => Ask::here(f),
        _ => Ask::Quiet,
    };
    let done = f.and_then(|f| run(&f, ask, &words, &args));
    match done {
        Ok(text) => {
            if !text.is_empty() {
                ask.say(&text);
            }
            0
        }
        Err(e) => {
            ask.fail(&e);
            1
        }
    }
}

fn run(f: &Folders, ask: Ask, words: &[&str], args: &[OsString]) -> Result<String, String> {
    let has = |flag: &str| words.contains(&flag);
    // ("evi --quiet uninstall" doesn't install)
    let command = words.iter().copied().find(|w| !["--quiet", "--all"].contains(w)).filter(|w| !w.starts_with("--"));
    // Root's home isn't where the user's Discord looks
    if unsafe { libc::geteuid() } == 0 && !matches!(command, Some("help" | "version")) {
        return Err("Run this as yourself, without sudo: Evi goes into your own home folder and needs no more rights.".into());
    }
    match command {
        _ if has("--help") || has("-h") => Ok(format!("Evi {VERSION} for Discord\n\n{HELP}")),
        _ if has("--version") => Ok(VERSION.into()),
        Some("help") => Ok(format!("Evi {VERSION} for Discord\n\n{HELP}")),
        Some("version") => Ok(VERSION.into()),
        None => {
            // From where it's installed: there's nothing to install
            if from_its_place(f) {
                return Ok(format!("{}\n\n{HELP}", status(f)));
            }
            if ask != Ask::Quiet && !ask.yes(&format!("Install Evi {VERSION} for Discord?"), true) {
                return Ok(String::new());
            }
            install::install(f, ask, None)
        }
        Some("install") => {
            let also = words.iter().position(|w| *w == "--discord").map(|i| args.get(i + 1).ok_or("Say where Discord is: evi install --discord /path/to/Discord")).transpose()?;
            if let Some(p) = also {
                let p = Path::new(p);
                let real = p.canonicalize().map_err(|e| format!("{}: {e}", p.display()))?;
                if discord::all(f, Some(&real)).first().is_none_or(|d| !d.real().starts_with(&real)) {
                    return Err(format!("There's no Discord in {}. It has a file named launcher.conf.", p.display()));
                }
                return install::install(f, ask, Some(&real));
            }
            install::install(f, ask, None)
        }
        Some("uninstall") => {
            // (in a window it was one click)
            if matches!(ask, Ask::Zenity | Ask::Kdialog) && !ask.yes("Remove Evi from Discord?", false) {
                return Ok(String::new());
            }
            let said = install::uninstall(f, ask, if has("--all") { Some(true) } else if has("--quiet") { Some(false) } else { None })?;
            // Where a running Evi is asked, which one that ended can leave
            let asked = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.is_absolute()).map(|d| d.join("evi"));
            if let Some(dir) = asked.filter(|_| discord::running().evis.is_empty()) {
                let _ = std::fs::remove_dir_all(dir);
            }
            Ok(said)
        }
        Some("update") => {
            let current = install::installed(f).ok_or("Evi isn't installed. Run: evi install")?;
            evi_shared::update::set_folders(f.config.join("evi"), f.kept().join("updates"));
            let said = evi_shared::update::newest(&current, beta(f))?;
            log(&format!("setup: update: {said}"));
            Ok(match install::installed(f) {
                Some(new) if new != current => format!("Evi {new} is installed. It starts with Discord next time."),
                _ => format!("Evi {current} is the newest."),
            })
        }
        Some("settings") => settings(f, words.get(1).copied().filter(|w| !w.starts_with("--"))),
        Some("status") => Ok(status(f)),
        Some("run") => {
            let d = pick(f, words.get(1).copied().filter(|w| !w.starts_with("--")))?;
            Err(format!("Discord couldn't be started: {}", start(f, &d)?.args(args.iter().skip(words.len() + 1)).exec()))
        }
        // Evi runs this one as it starts, and when autostart changed
        Some("heal") => {
            for c in install::heal(f)? {
                log(&format!("setup: {} {}", c.path.display(), c.failed.map_or("starts Evi again".into(), |e| format!("couldn't be changed: {e}"))));
            }
            Ok(String::new())
        }
        Some("left-out") => {
            left_out(f, ask);
            Ok(String::new())
        }
        Some(other) => Err(format!("Evi doesn't know \"{other}\". What it can do:\n\n{HELP}")),
    }
}

fn from_its_place(f: &Folders) -> bool {
    let place = f.evi().and_then(|e| e.canonicalize().map_err(|e| e.to_string()));
    std::env::current_exe().is_ok_and(|me| place.is_ok_and(|p| me.starts_with(p.join("versions"))))
}

fn beta(f: &Folders) -> bool {
    let text = std::fs::read_to_string(f.config.join("evi/settings.json")).unwrap_or_default();
    serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|s| s["betaUpdates"] == true)
}

/// The Discord to start: the named one (`discord-canary`, `canary`), else one that's set to Phoenix, else
/// the first
fn pick(f: &Folders, named: Option<&str>) -> Result<Discord, String> {
    let all = discord::all(f, None);
    if let Some(n) = named {
        let c = Channel::ALL.into_iter().find(|c| c.id() == n || c.id().strip_prefix("discord-") == Some(n) || (n == "stable" && *c == Channel::Stable));
        return all.into_iter().find(|d| Some(d.channel) == c).ok_or(format!("There's no {n} here."));
    }
    let set = all.iter().find(|d| d.set_to(f) == Client::Phoenix).cloned();
    set.or_else(|| all.into_iter().next()).ok_or("Discord wasn't found. Get it from discord.com, then run: evi install".into())
}

/// Discord's launcher, with Evi
fn start(f: &Folders, d: &Discord) -> Result<Command, String> {
    let library = f.library()?;
    if !library.is_file() {
        return Err("Evi isn't installed. Run: evi install".into());
    }
    // (libraries the user has there already stay)
    let mut list = library.into_os_string();
    if let Some(others) = std::env::var_os("LD_PRELOAD").filter(|o| !o.is_empty() && !o.to_string_lossy().contains("/current/libevi.so")) {
        list.push(":");
        list.push(others);
    }
    let mut c = Command::new(&d.launcher);
    c.env("LD_PRELOAD", list);
    Ok(c)
}

/// Asks the running Evi for its settings, or starts Discord so that it opens them
fn settings(f: &Folders, tab: Option<&str>) -> Result<String, String> {
    let ask = tab.map_or("settings".to_string(), |t| format!("settings {t}"));
    let Err(mut why) = control::ask(&ask) else { return Ok(String::new()) };
    let open = discord::running();
    // A Discord that has just started doesn't listen yet
    let by = Instant::now() + Duration::from_secs(10);
    while why == control::NOT_RUNNING && !open.evis.is_empty() && Instant::now() < by {
        std::thread::sleep(Duration::from_millis(500));
        match control::ask(&ask) {
            Ok(_) => return Ok(String::new()),
            Err(e) => why = e,
        }
    }
    if open.phoenix {
        return Err(match open.evis.is_empty() {
            true => "Discord is open without Evi. Quit it, open it again from your apps, then try once more.".into(),
            false => format!("Evi's settings didn't open: {why}"),
        });
    }
    let d = pick(f, None)?;
    if d.set_to(f) != Client::Phoenix {
        return Err(format!("{} opens its classic app now, and Evi isn't in that one. Run \"evi install\" to switch it to Phoenix.", d.channel.title()));
    }
    // On its own: closing the terminal doesn't close Discord
    let mut c = start(f, &d)?;
    c.env("EVI_OPEN", &ask).process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.spawn().map_err(|e| format!("Discord couldn't be started: {e}"))?;
    Ok(String::new())
}

fn status(f: &Folders) -> String {
    let short = |p: &Path| p.strip_prefix(&f.home).map_or(p.display().to_string(), |r| format!("~/{}", r.display()));
    let mut lines = vec![match (install::installed(f), f.evi()) {
        (Some(v), Ok(evi)) => format!("Evi {v} is installed in {}", short(&evi)),
        _ => "Evi isn't installed".into(),
    }];
    let discords = discord::all(f, None);
    for d in &discords {
        let client = match d.set_to(f) {
            Client::Phoenix => format!("opens Phoenix{}", d.phoenix(f).map_or(", not downloaded yet".into(), |v| format!(" {v}"))),
            Client::Classic { phoenix_is_here } => format!("opens its classic app, without Evi{}", if phoenix_is_here { "" } else { " (Phoenix isn't here yet)" }),
        };
        lines.push(format!("{} ({}) {client}", d.channel.title(), short(&d.launcher)));
    }
    if discords.is_empty() {
        lines.push("Discord wasn't found".into());
    }
    for p in entries::packaged(f) {
        lines.push(format!("There's a {p} Discord too, which can't have Evi"));
    }
    let with: Vec<String> = entries::with_evi(f).iter().map(|p| short(p)).collect();
    if !with.is_empty() {
        lines.push(format!("Starts with Evi from: {}", with.join(", ")));
    }
    let open = discord::running();
    let version = |p: &PathBuf| p.parent().and_then(|d| d.file_name()).map_or("?".into(), |n| n.to_string_lossy().into_owned());
    lines.push(match (open.phoenix, open.evis.first()) {
        (_, Some(p)) => format!("Discord is open with Evi {}", version(p)),
        (true, None) => "Discord is open without Evi".into(),
        _ => "Discord isn't open".into(),
    });
    if crashed_twice(f) {
        lines.push("Discord crashed right after starting with Evi, twice in a row, so Evi stays out for a few hours".into());
    }
    lines.join("\n")
}

/// As evi_chain's guard.rs notes it
fn crashed_twice(f: &Folders) -> bool {
    std::fs::read_to_string(f.kept().join("crashes.txt")).is_ok_and(|t| t.lines().filter(|l| l.starts_with("crash ")).count() >= 2)
}

/// Evi told once that it stays out of a Discord that crashed with it
fn left_out(f: &Folders, ask: Ask) {
    let text = "Discord crashed right after starting, twice in a row, so Evi stays out of it for now. Discord opens without Evi.\n\nThere's nothing you need to do. Evi looks for an update by itself, and comes back with the next version or in a few hours.";
    if let Some(p) = f.program("notify-send") {
        if Command::new(p).args(["--app-name=Evi", "--icon=evi", "Evi stays out for now", text]).status().is_ok_and(|s| s.success()) {
            return;
        }
    }
    ask.say(text);
}
