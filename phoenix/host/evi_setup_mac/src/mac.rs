//! What only a Mac has: Apple's codesign, launchd, its settings. All through the programs every Mac
//! comes with; none of them needs Xcode.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::app::{App, TEAM};
use crate::macho::Result;
use crate::store::Store;

const LABEL: &str = "rest.evi.phoenix";

fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<Output> {
    Command::new(program).args(args).stdin(Stdio::null()).output().map_err(|e| format!("{program}: {e}"))
}

fn worked(program: &str, args: &[&std::ffi::OsStr]) -> Result<()> {
    let out = run(program, args)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
    }
}

fn codesign(app: &Path, more: &[String]) -> Result<()> {
    let mut args = vec!["--verify".to_owned(), "--deep".into(), "--strict".into()];
    args.extend_from_slice(more);
    let mut args: Vec<_> = args.iter().map(std::ffi::OsStr::new).collect();
    args.push(app.as_os_str());
    worked("/usr/bin/codesign", &args)
}

pub fn discords(app: &Path) -> Result<()> {
    let from = format!("-R=anchor apple generic and certificate leaf[subject.OU] = \"{TEAM}\"");
    codesign(app, &[from]).map_err(|e| format!("this Discord isn't as Discord made it, so Evi leaves it alone ({e})"))
}

pub fn whole(app: &Path) -> Result<()> {
    codesign(app, &[])
}

/// Whether this app's program runs now (the parts it starts don't count: they end with it)
pub fn running(app: &App) -> bool {
    let Ok(out) = run("/bin/ps", &["-axo", "comm="].map(std::ffi::OsStr::new)) else { return false };
    let all = String::from_utf8_lossy(&out.stdout);
    all.lines().any(|l| Path::new(l.trim()) == app.program)
}

pub fn open_app_management() {
    let _ = run("/usr/bin/open", &["x-apple.systempreferences:com.apple.preference.security?Privacy_AppBundles".as_ref()]);
}

pub fn notify(text: &str) {
    // The text goes in as an argument, not as part of the script
    let script = "on run a\ndisplay notification (item 1 of a) with title \"Evi\"\nend run";
    let _ = run("/usr/bin/osascript", &["-e".as_ref(), script.as_ref(), text.as_ref()]);
}

/// The app with all it has beside it, taking no space on the same disk
pub fn copy_app(from: &Path, to: &Path) -> Result<()> {
    worked("/bin/cp", &["-cR".as_ref(), from.as_os_str(), to.as_os_str()])
}

pub fn agent_file(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
}

/// Runs `evi heal` at login, when something near Discord changes, and every quarter of an hour
pub fn agent(store: &Store, watch: &[PathBuf]) -> Result<Vec<u8>> {
    use plist::{Dictionary, Value};
    let text = |p: &Path| p.to_str().map(|t| Value::String(t.into())).ok_or("a folder's name can't be used");
    let mut d = Dictionary::new();
    d.insert("Label".into(), LABEL.into());
    d.insert("ProgramArguments".into(), Value::Array(vec![text(&store.program())?, "heal".into()]));
    d.insert("RunAtLoad".into(), true.into());
    d.insert("StartInterval".into(), 900.into());
    d.insert("ThrottleInterval".into(), 10.into());
    d.insert("ProcessType".into(), "Background".into());
    d.insert("WatchPaths".into(), Value::Array(watch.iter().map(|p| text(p)).collect::<std::result::Result<_, _>>()?));
    let mut out = Vec::new();
    Value::Dictionary(d).to_writer_xml(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn domain() -> String {
    #[cfg(unix)]
    let id = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let id = 0;
    format!("gui/{id}")
}

pub fn agent_on(home: &Path, store: &Store, watch: &[PathBuf]) -> Result<()> {
    let file = agent_file(home);
    let plist = agent(store, watch)?;
    if agent_runs() && std::fs::read(&file).is_ok_and(|b| b == plist) {
        return Ok(());
    }
    let _ = agent_off(home);
    store.write(&file, &plist, 0o644)?;
    worked("/bin/launchctl", &["bootstrap".as_ref(), domain().as_ref(), file.as_os_str()])
}

pub fn agent_runs() -> bool {
    worked("/bin/launchctl", &["print".as_ref(), format!("{}/{LABEL}", domain()).as_ref()]).is_ok()
}

pub fn agent_off(home: &Path) -> Result<()> {
    let r = worked("/bin/launchctl", &["bootout".as_ref(), format!("{}/{LABEL}", domain()).as_ref()]);
    match std::fs::remove_file(agent_file(home)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => r,
    }
}
