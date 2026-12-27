//! The desktop's own file dialogs, through its portal (what GNOME, KDE and the others all have), else
//! the small programs they come with.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use evi_plugin::extensions::Error;

use super::dbus::{Bus, Failed, Kind, Value};

/// How long the user has to choose
const CHOOSING: Duration = Duration::from_secs(15 * 60);
/// How long the portal has to say it's there (the first call can start it)
const STARTING: Duration = Duration::from_secs(10);

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";

/// What to ask for
struct Ask<'a> {
    save: bool,
    title: &'a str,
    name: &'a str,
    /// The file endings, and what such files are called
    ends: &'a [&'a str],
    kind: &'a str,
}

pub(crate) fn pick_save_path(_owner: isize, plugin_id: &str, suggested: &str, ext: &str) -> Result<PathBuf, Error> {
    let title = if plugin_id.is_empty() { "Save file".to_string() } else { format!("Save file ({plugin_id})") };
    let kind = format!("{} files (*.{ext})", ext.to_ascii_uppercase());
    let ask = Ask { save: true, title: &title, name: suggested, ends: &[ext], kind: &kind };
    with_ending(choose(&ask).map_err(Error::Failed)?.ok_or(Error::Refused)?, ext).map_err(Error::Failed)
}

pub(crate) fn pick_wav(_owner: isize) -> Result<String, Error> {
    let ask = Ask { save: false, title: "Choose a short alert sound for this session", name: "", ends: &["wav"], kind: "16-bit PCM WAV" };
    choose(&ask).map_err(Error::Failed)?.and_then(|p| p.into_os_string().into_string().ok()).ok_or(Error::Refused)
}

/// Asks for a file: `kind` ("Images") is what `patterns` ("*.png;*.jpg") are called. None when canceled
pub(crate) fn pick_open(_owner: isize, title: &str, kind: &str, patterns: &str) -> Result<Option<PathBuf>, String> {
    let ends: Vec<&str> = patterns.split(';').filter_map(|p| p.strip_prefix("*.")).collect();
    choose(&Ask { save: false, title, name: "", ends: &ends, kind })
}

/// Asks where to save or open a backup file
pub(crate) fn pick_backup(save: bool, name: &str, _owner: isize) -> Result<Option<PathBuf>, String> {
    let title = if save { "Save Evi backup" } else { "Restore Evi backup" };
    let path = choose(&Ask { save, title, name, ends: &["json"], kind: "Evi backup" })?;
    if save { path.map(|p| with_ending(p, "json")).transpose() } else { Ok(path) }
}

/// These dialogs don't add the ending when it was typed away
fn with_ending(path: PathBuf, ext: &str) -> Result<PathBuf, String> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
        return Ok(path);
    }
    let mut whole = path.into_os_string();
    whole.push(format!(".{ext}"));
    let whole = PathBuf::from(whole);
    // The dialog asked about replacing the name without it, not this one
    if whole.symlink_metadata().is_ok() {
        return Err("There\u{2019}s already a file with that name".into());
    }
    Ok(whole)
}

/// None: the user chose nothing
fn choose(ask: &Ask) -> Result<Option<PathBuf>, String> {
    let start = Instant::now();
    match Bus::session(STARTING).and_then(|mut bus| portal(&mut bus, &parent(), ask)) {
        Ok(path) => return Ok(path),
        // It was open all this time: not a second one after it
        Err(_) if start.elapsed() >= CHOOSING => return Ok(None),
        Err(Failed::Said(e) | Failed::Lost(e)) => crate::log(&format!("dialogs: no portal ({e})")),
    }
    for tool in [zenity(ask), kdialog(ask)] {
        match super::run_tool(tool, CHOOSING) {
            Some((0, out)) => return Ok(path_in(&out)),
            Some((1, _)) => return Ok(None),
            _ if start.elapsed() >= CHOOSING => return Ok(None),
            _ => {}
        }
    }
    Err("Evi can\u{2019}t open a file chooser on this PC".into())
}

/// The window the dialog belongs to, as portals name it. (On Wayland its own code would have to ask for
/// a name)
fn parent() -> String {
    match super::x11::front() {
        0 | u32::MAX => String::new(),
        window => format!("x11:{window:x}"),
    }
}

/// Asks the portal. Ok(None): the user chose nothing
fn portal(bus: &mut Bus, parent: &str, ask: &Ask) -> Result<Option<PathBuf>, Failed> {
    let mut options = vec![
        ("modal", Value::Bool(true)),
        ("filters", Value::Array("(sa(us))".into(), vec![Value::Struct(vec![Value::str(ask.kind), Value::Array("(us)".into(), ask.ends.iter().map(|e| Value::Struct(vec![Value::U32(0), Value::str(&any_case(e))])).collect())])])),
    ];
    if ask.save {
        options.push(("current_name", Value::str(ask.name)));
    }
    let member = if ask.save { "SaveFile" } else { "OpenFile" };
    let (code, results) = request(bus, "FileChooser", member, |options| vec![Value::str(parent), Value::str(ask.title), options], options, CHOOSING)?;
    if code != 0 {
        return Ok(None);
    }
    Ok(results.get("uris").and_then(|v| v.items().first()).and_then(Value::text).and_then(from_uri))
}

/// One question to the portal: what's asked for comes later, as a signal. Its code (0: done, else the
/// user said no) and results
pub(super) fn request(bus: &mut Bus, interface: &str, member: &str, args: impl FnOnce(Value) -> Vec<Value>, mut options: Vec<(&str, Value)>, limit: Duration) -> Result<(u32, Value), Failed> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEQ: AtomicU32 = AtomicU32::new(1);
    let token = format!("evi{}_{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
    bus.listen("type='signal',interface='org.freedesktop.portal.Request',member='Response'", STARTING)?;
    options.push(("handle_token", Value::str(&token)));
    let handle = bus.call(PORTAL, DESKTOP, &format!("org.freedesktop.portal.{interface}"), member, args(Value::options(options)), STARTING)?;
    // (its answer can be here before the handle is)
    let handle = handle.first().and_then(Value::text).unwrap_or_default().to_string();
    let answer = bus.wait(Some(limit), |m| m.kind == Kind::Signal && m.member == "Response" && m.path == handle)?;
    let code = answer.body.first().and_then(Value::number).unwrap_or(2);
    Ok((code, answer.body.into_iter().nth(1).unwrap_or(Value::Other)))
}

/// `*.[wW][aA][vV]`: these filters mind the case
fn any_case(ext: &str) -> String {
    let letters: String = ext.chars().map(|c| if c.is_ascii_alphabetic() { format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase()) } else { c.into() }).collect();
    format!("*.{letters}")
}

pub(super) fn from_uri(uri: &str) -> Option<PathBuf> {
    let path = PathBuf::from(OsString::from_vec(super::unescape(uri.strip_prefix("file://")?)?));
    (path.is_absolute() && !path.as_os_str().as_bytes().contains(&0)).then_some(path)
}

/// A file as a link to it
pub(super) fn to_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) }
    }
    out
}

/// What such a program printed: the path, a line end after it
fn path_in(out: &[u8]) -> Option<PathBuf> {
    let path = PathBuf::from(OsString::from_vec(out.strip_suffix(b"\n").unwrap_or(out).to_vec()));
    path.is_absolute().then_some(path)
}

fn patterns(ask: &Ask) -> String {
    ask.ends.iter().map(|e| any_case(e)).collect::<Vec<_>>().join(" ")
}

fn zenity(ask: &Ask) -> Command {
    let mut c = super::program("zenity");
    c.args(["--file-selection", &format!("--title={}", ask.title), &format!("--file-filter={} | {}", ask.kind.replace('|', " "), patterns(ask))]);
    if ask.save {
        c.args(["--save", "--confirm-overwrite", &format!("--filename={}", ask.name)]);
    }
    c
}

fn kdialog(ask: &Ask) -> Command {
    let mut c = super::program("kdialog");
    let start = super::home().unwrap_or_else(|| "/".into());
    c.args(["--title", ask.title]);
    if ask.save { c.arg("--getsavefilename").arg(start.join(ask.name)) } else { c.arg("--getopenfilename").arg(start) };
    c.arg(format!("{} ({})", ask.kind.split(" (").next().unwrap_or_default(), patterns(ask)));
    c
}

#[cfg(test)]
mod tests {
    use super::super::dbus::service::Private;
    use super::*;

    #[test]
    fn files_and_links() {
        for name in ["/home/me/a b.txt", "/home/me/100% \u{e9}.txt", "/x"] {
            assert_eq!(from_uri(&to_uri(Path::new(name))).unwrap(), Path::new(name));
        }
        assert_eq!(to_uri(Path::new("/a b")), "file:///a%20b");
        for bad in ["http://x/y", "file://host", "file:///a%0", "file:///a%00b", ""] {
            assert_eq!(from_uri(bad), None, "{bad}");
        }
        assert_eq!(any_case("mp3"), "*.[mM][pP]3");
        assert_eq!(path_in(b"/a/b\n"), Some("/a/b".into()));
        assert_eq!(path_in(b"\n"), None);
    }

    #[test]
    fn the_ending_is_added_once() {
        assert_eq!(with_ending("/none/a.TXT".into(), "txt"), Ok("/none/a.TXT".into()));
        assert_eq!(with_ending("/none/a.b".into(), "txt"), Ok("/none/a.b.txt".into()));
        let there = std::env::temp_dir().join(format!("evi-ending-test-{}.txt", std::process::id()));
        std::fs::write(&there, b"").unwrap();
        assert!(with_ending(there.with_extension(""), "txt").is_err());
        std::fs::remove_file(&there).unwrap();
    }

    #[test]
    fn asks_the_portal() {
        let Some(private) = Private::new() else { return eprintln!("no dbus-daemon here") };
        let ask = |save| Ask { save, title: "Save file (test)", name: "chat.txt", ends: &["txt"], kind: "TXT files (*.txt)" };
        assert!(matches!(portal(&mut private.join(), "", &ask(true)), Err(Failed::Said(_))));
        private.serve(PORTAL, |m| {
            assert_eq!((&*m.interface, &*m.path), ("org.freedesktop.portal.FileChooser", DESKTOP));
            assert_eq!((m.body[0].text(), m.body[1].text()), (Some("x11:1a"), Some("Save file (test)")));
            let token = m.body[2].get("handle_token").and_then(Value::text).unwrap();
            let handle = format!("{DESKTOP}/request/{}/{token}", m.sender[1..].replace('.', "_"));
            let pattern = &m.body[2].get("filters").unwrap().items()[0].items()[1].items()[0].items()[1];
            assert_eq!(pattern.text(), Some("*.[tT][xX][tT]"));
            let save = m.member == "SaveFile";
            assert_eq!(m.body[2].get("current_name").and_then(Value::text), save.then_some("chat.txt"));
            let results = if save { Value::options(vec![("uris", Value::Array("s".into(), vec![Value::str("file:///home/me/my%20chat.txt")]))]) } else { Value::options(vec![]) };
            let answer = |path: &str, code| (path.to_string(), "org.freedesktop.portal.Request".to_string(), "Response".to_string(), vec![Value::U32(code), results.clone()]);
            // Another program's answer first
            (Ok(vec![Value::path(&handle)]), vec![answer("/org/freedesktop/portal/desktop/request/1_1/x", 1), answer(&handle, u32::from(!save))])
        });
        let mut bus = private.join();
        assert_eq!(portal(&mut bus, "x11:1a", &ask(true)), Ok(Some("/home/me/my chat.txt".into())));
        assert_eq!(portal(&mut bus, "x11:1a", &ask(false)), Ok(None));
    }

    #[test]
    fn several_endings() {
        let ask = Ask { save: false, title: "Choose an image", name: "", ends: &["png", "jpg"], kind: "Images" };
        let last = |c: Command| c.get_args().last().unwrap().to_string_lossy().into_owned();
        assert_eq!(last(zenity(&ask)), "--file-filter=Images | *.[pP][nN][gG] *.[jJ][pP][gG]");
        assert_eq!(last(kdialog(&ask)), "Images (*.[pP][nN][gG] *.[jJ][pP][gG])");
    }
}
