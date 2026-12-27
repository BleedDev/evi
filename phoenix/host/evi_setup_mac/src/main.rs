//! `evi` for the Mac: puts Evi into Discord Phoenix and takes it out again.
//!
//! macOS starts Discord only if its signature fits its files, and Discord's allows no other library.
//! So the user's own copy gets one more library to load and a new signature, made on this Mac. Each
//! update of Discord brings Discord's own back, and a launch agent then does it again.

mod app;
mod mac;
mod macho;
mod patch;
mod sign;
mod store;
#[cfg(test)]
mod tests;

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use app::App;
use macho::{Result, Signature};
use patch::{Done, Judge, NOT_ALLOWED};
use store::Store;

const HELP: &str = "evi install                 put Evi into Discord
evi uninstall               put Discord back as it was
evi status                  where Evi is
evi try FOLDER              a copy of Discord with Evi in FOLDER; your Discord stays as it is
evi check APP               what an app loads and how it's signed

  --app APP                 this Discord, not the ones in Applications
  --library FILE            this libevi.dylib, not the one beside evi
  --plain                   without the hardened runtime, if Discord closes at once with it
  --quiet                   ask nothing";

const PERMISSION: &str = "macOS asks before a program may change another app:
  1. Open System Settings, Privacy & Security, App Management.
  2. Turn on the program you ran this from (Terminal, for most), and \"evi\" if it's listed.
  3. Run this again.";

const WHAT_CHANGES: &str = "Evi changes one file of Discord and signs it anew on this Mac. That means:
  - You may have to log in to Discord again.
  - macOS asks again for the microphone, the camera and screen recording, also after each Discord update.
  - Passkeys don't work in the app. Log in with your password or a QR code.
  - Discord's crash reports name Evi's library.
evi uninstall puts Discord's own file back.";

#[derive(Default)]
struct Args {
    command: String,
    what: Option<PathBuf>,
    app: Option<PathBuf>,
    library: Option<PathBuf>,
    plain: bool,
    quiet: bool,
}

fn args(mut all: impl Iterator<Item = String>) -> Result<Args> {
    let mut a = Args { command: all.next().unwrap_or_else(|| "help".into()), ..Args::default() };
    while let Some(x) = all.next() {
        let mut path = || all.next().map(PathBuf::from).ok_or(format!("{x} needs a path"));
        match x.as_str() {
            "--app" => a.app = Some(path()?),
            "--library" => a.library = Some(path()?),
            "--plain" => a.plain = true,
            "--quiet" => a.quiet = true,
            _ if !x.starts_with('-') && a.what.is_none() => a.what = Some(x.into()),
            _ => return Err(format!("{x} isn't known here.\n\n{HELP}")),
        }
    }
    Ok(a)
}

fn main() {
    let r = args(std::env::args().skip(1)).and_then(|a| match a.command.as_str() {
        "check" => check(a.what.as_deref().ok_or("evi check needs an app or a program")?),
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            Ok(())
        }
        "install" | "uninstall" | "status" | "heal" | "try" if !cfg!(target_os = "macos") => Err("This only works on a Mac.".into()),
        "install" => install(&a),
        "uninstall" => uninstall(),
        "status" => status(),
        "heal" => heal(),
        "try" => try_out(&a),
        other => Err(format!("{other} isn't known here.\n\n{HELP}")),
    });
    if let Err(e) = r {
        eprintln!("{e}");
        if e.contains(NOT_ALLOWED) {
            eprintln!("{PERMISSION}");
            mac::open_app_management();
        }
        std::process::exit(1);
    }
}

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute()).ok_or("There's no home folder.".into())
}

fn judge() -> Judge<'static> {
    Judge { discords: &mac::discords, whole: &mac::whole }
}

fn yes(question: &str, quiet: bool) -> bool {
    if quiet {
        return true;
    }
    if !std::io::stdin().is_terminal() {
        return false;
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).is_ok() && matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn library(a: &Args) -> Result<Vec<u8>> {
    let beside = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("libevi.dylib");
    let from = a.library.clone().unwrap_or(beside);
    std::fs::read(&from).map_err(|e| format!("Evi's library isn't there: {}: {e}", from.display()))
}

fn discords(a: &Args) -> Result<Vec<App>> {
    let found = match &a.app {
        Some(p) => App::at(p).into_iter().collect(),
        None => app::find(&app::places(&home()?)),
    };
    match found.is_empty() {
        true => Err("Discord Phoenix isn't here. Evi for Phoenix only goes into Discord's new client: switch to it in Discord first, then run this again.".into()),
        false => Ok(found),
    }
}

fn install(a: &Args) -> Result<()> {
    let (home, bytes, found) = (home()?, library(a)?, discords(a)?);
    if let Some(open) = found.iter().find(|d| mac::running(d)) {
        return Err(format!("Discord is open ({}). Quit it with Command-Q, then run this again.", open.path.display()));
    }
    for d in &found {
        println!("{} {}", d.path.display(), d.version);
    }
    println!("\n{WHAT_CHANGES}\n");
    if !yes("Put Evi into Discord?", a.quiet) {
        return Err("Nothing was changed.".into());
    }
    let store = Store::of(&home);
    store.make()?;
    store.put_library(env!("CARGO_PKG_VERSION"), &bytes)?;
    // Only when it's another one: macOS ties App Management to exactly these bytes
    let me = std::fs::read(std::env::current_exe().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if !std::fs::read(store.program()).is_ok_and(|b| b == me) {
        store.write(&store.program(), &me, 0o755)?;
    }
    store.forget();
    let mut on = store.discords();
    for d in &found {
        let done = patch::put_in(d, &store, &store.library(), !a.plain, &judge())?;
        println!("{}: {}", d.path.display(), if done == Done::Already { "Evi is in it already" } else { "Evi is in" });
        store.log(&format!("{} {}: {done:?}", d.id, d.version));
        if done == Done::PutIn {
            on.retain(|x| x.0 != d.id);
            on.push((d.id.clone(), a.plain));
        }
        store.set_discords(&on)?;
    }
    if a.app.is_none() {
        mac::agent_on(&home, &store, &watched(&home, &found))?;
    }
    println!("Open Discord as always.");
    Ok(())
}

/// Where a new Discord shows
fn watched(home: &Path, found: &[App]) -> Vec<PathBuf> {
    let mut all: Vec<_> = app::places(home).into_iter().map(|p| p.0).filter(|p| p.is_dir()).collect();
    for d in found {
        all.push(d.program.clone());
        all.extend(d.path.parent().map(Path::to_owned).filter(|p| !all.contains(p)));
    }
    all
}

fn uninstall() -> Result<()> {
    let home = home()?;
    let store = Store::of(&home);
    let mut left = Vec::new();
    let mut apps = app::find(&app::places(&home));
    // One given with --app is somewhere else
    for e in std::fs::read_dir(store.0.join("originals")).into_iter().flatten().flatten() {
        let there = std::fs::read_to_string(e.path().join("app")).ok().and_then(|p| App::at(Path::new(&p)));
        apps.extend(there.filter(|a| !apps.contains(a)).into_iter().collect::<Vec<_>>());
    }
    if let Some(open) = apps.iter().find(|d| mac::running(d) && d.head().is_ok_and(|h| h.evi().is_some())) {
        return Err(format!("Discord is open ({}). Quit it with Command-Q, then run this again.", open.path.display()));
    }
    // First, so that it doesn't put Evi in again
    let _ = mac::agent_off(&home);
    for d in &apps {
        match patch::take_out(d, &store) {
            Ok(Done::TakenOut) => println!("{}: as Discord made it", d.path.display()),
            Ok(_) => {}
            Err(e) => left.push(format!("{}: {e}", d.path.display())),
        }
    }
    if !left.is_empty() {
        return Err(left.join("\n"));
    }
    // By name: Evi's settings can be in this folder too
    for f in ["evi", "current", "discords.txt", "put-in.txt", "evi_setup.log"] {
        let _ = std::fs::remove_file(store.0.join(f));
    }
    for d in ["versions", "originals"] {
        let _ = std::fs::remove_dir_all(store.0.join(d));
    }
    let _ = std::fs::remove_dir(&store.0);
    println!("Evi is out of Discord.");
    Ok(())
}

fn status() -> Result<()> {
    let home = home()?;
    let store = Store::of(&home);
    let found = app::find(&app::places(&home));
    if found.is_empty() {
        println!("Discord Phoenix isn't here.");
    }
    for d in &found {
        let evi = match d.head() {
            Ok(h) if h.evi().is_some() => "with Evi",
            Ok(h) if h.uuid.is_some_and(|u| store.tired_of(&u)) => "without Evi: something keeps putting Discord's own file back. evi install tries again",
            Ok(_) => "without Evi",
            Err(e) => &e.clone(),
        };
        println!("{} {}: {evi}{}", d.path.display(), d.version, if mac::running(d) { ", open" } else { "" });
        if let Err(e) = mac::whole(&d.path) {
            println!("  macOS wouldn't open it: {e}");
        }
    }
    println!("After Discord updates: {}", if mac::agent_runs() { "Evi goes in again by itself" } else { "run evi install again" });
    println!("Evi's library: {}", if store.library().is_file() { "there" } else { "missing" });
    Ok(())
}

/// Started by launchd: an updated Discord gets Evi again, as soon as it's closed
fn heal() -> Result<()> {
    let home = home()?;
    let store = Store::of(&home);
    let on = store.discords();
    if on.is_empty() || !store.library().is_file() {
        return Ok(());
    }
    let (mut told, mut tries) = (false, 0);
    loop {
        let mut wait = false;
        for d in app::find(&app::places(&home)) {
            let Some((_, plain)) = on.iter().find(|x| x.0 == d.id) else { continue };
            let Ok(head) = d.head() else { continue };
            let Some(uuid) = head.uuid.filter(|u| head.evi().is_none() && !store.tired_of(u)) else { continue };
            if mac::running(&d) {
                // Changed under a running Discord, macOS could take its microphone away in a call
                if !told {
                    mac::notify("Discord updated itself. Evi is back the next time you quit and open Discord.");
                    told = true;
                }
                wait = true;
                continue;
            }
            match patch::put_in(&d, &store, &store.library(), !plain, &judge()) {
                Ok(done) => {
                    store.log(&format!("{} {}: {done:?} after an update", d.id, d.version));
                    store.remember(&uuid)?;
                }
                Err(e) if e == NOT_ALLOWED => {
                    store.log(&e);
                    mac::notify("Discord updated itself. To put Evi back, turn on \"evi\" in System Settings, Privacy & Security, App Management.");
                    return Err(e);
                }
                // (an update that's still being written looks damaged)
                Err(e) => {
                    store.log(&format!("{} {}: {e}", d.id, d.version));
                    tries += 1;
                    wait |= tries < 6;
                }
            }
        }
        if !wait {
            patch::sweep(&store);
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// For testing: nothing outside FOLDER and Evi's own folder changes
fn try_out(a: &Args) -> Result<()> {
    let folder = a.what.as_ref().ok_or("evi try needs a folder")?;
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let folder = folder.canonicalize().map_err(|e| e.to_string())?;
    let from = discords(a)?.remove(0);
    let to = folder.join(from.path.file_name().unwrap_or_default());
    if to.exists() {
        return Err(format!("{} is there already. Delete it first.", to.display()));
    }
    if from.head()?.evi().is_some() {
        return Err("That Discord has Evi in it already. Run evi uninstall first.".into());
    }
    let (kept, library) = (Store(folder.join("evi")), library(a)?);
    kept.make()?;
    kept.put_library("try", &library)?;
    mac::copy_app(&from.path, &to)?;
    let copy = App::at(&to).ok_or("The copy isn't whole.")?;
    patch::put_in(&copy, &kept, &kept.library(), !a.plain, &judge())?;
    println!("{}\nQuit your own Discord, then: open -n \"{}\"\nTo remove it, delete {}.", to.display(), to.display(), folder.display());
    Ok(())
}

fn check(what: &Path) -> Result<()> {
    let program = match App::at(what) {
        Some(a) => {
            println!("{} {}", a.id, a.version);
            a.program
        }
        None => what.to_owned(),
    };
    let b = std::fs::read(&program).map_err(|e| format!("{}: {e}", program.display()))?;
    let h = macho::Head::read(&b)?;
    println!("loads {} libraries; Evi's: {}", h.libraries.len(), h.evi().unwrap_or("none"));
    let s = Signature::read(&b)?;
    println!("signed as {} by {}, flags {:#x}, every page as signed", s.id, s.team.as_deref().unwrap_or("nobody (ad hoc)"), s.flags);
    for (name, value) in &s.entitlements {
        println!("  {name}: {}", value.as_boolean().map_or("...".into(), |v| v.to_string()));
    }
    let lost = sign::lost(&s.entitlements);
    if !lost.is_empty() {
        println!("Evi's signature can't have: {}", lost.join(", "));
    }
    Ok(())
}
