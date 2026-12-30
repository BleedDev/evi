//! Linux (see mod.rs).

use std::ffi::{c_void, CStr, CString, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use evi_plugin::extensions::Error;

use super::Usage;

mod clipboard;
mod dbus;
mod dialogs;
mod fonts;
mod notify;
mod secrets;
mod shortcuts;
mod sound;
mod x11;

pub(crate) use super::dates::{day_name, first_day, month_name, region};
pub(crate) use super::pictures::decode_image;
pub(crate) use clipboard::{read_clipboard, write_clipboard};
pub(crate) use dialogs::{pick_backup, pick_open, pick_save_path, pick_wav};
pub(crate) use fonts::font_families;
pub(crate) use notify::notify;
pub(crate) use secrets::{protect, unprotect};
pub(crate) use shortcuts::Hotkey;
pub(crate) use sound::{play_notification, play_samples, play_wav};
pub(crate) use x11::{discord_in_front, foreground, held_modifiers, watch_foreground};

/// Not yet: Evi has a window of its own, so what's seen or heard in Phoenix's is refused. (Tests go
/// through it as if it worked)
pub(crate) const IN_WINDOW: bool = cfg!(test);

/// The variable `evi_dir` is under
#[cfg(test)]
pub(crate) const EVI_DIR_VAR: &str = "XDG_CONFIG_HOME";
/// The variable `evi_local` is under
#[cfg(test)]
pub(crate) const EVI_LOCAL_VAR: &str = "XDG_DATA_HOME";

/// The variables that say where the user's folders are, and how to reach the desktop
const KEPT_VARIABLES: [&str; 9] = ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "DISPLAY", "WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "PATH"];
/// They as they were before Phoenix ran
static KEPT: OnceLock<[Option<OsString>; 9]> = OnceLock::new();

/// Keeps where the user's folders and desktop are, before Phoenix runs. Phoenix can change its
/// environment later while Evi's threads ask for them, and C's library isn't made for that: it can crash.
pub(crate) fn keep_folders() {
    KEPT.get_or_init(|| KEPT_VARIABLES.map(|v| std::env::var_os(v)));
    if let Some(local) = evi_local() {
        evi_shared::update::set_folders(evi_dir(), local.join("updates"));
    }
}

/// One of `KEPT_VARIABLES`, when it's set to something
fn kept(var: &str) -> Option<OsString> {
    match KEPT.get() {
        Some(kept) => kept[KEPT_VARIABLES.iter().position(|k| *k == var)?].clone(),
        None => std::env::var_os(var),
    }.filter(|v| !v.is_empty())
}

fn variable(var: &str) -> Option<String> {
    kept(var)?.into_string().ok()
}

/// Whether Phoenix draws on Wayland (it does wherever there is one), not X11
pub(crate) fn on_wayland() -> bool {
    kept("WAYLAND_DISPLAY").is_some()
}

/// Makes Evi's folders, for this user alone: plugins keep messages there, and others can often look into
/// a home folder. False when there's no home folder to put them in.
pub(crate) fn make_folders() -> bool {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let (Some(config), Some(local)) = (config(), evi_local()) else { return false };
    for dir in [config.join("evi"), local] {
        // (one that can't be made or changed: whatever is kept there says so itself)
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir);
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    true
}

/// A folder from the environment (the specification says to leave out one that isn't absolute)
fn folder(var: &str) -> Option<PathBuf> {
    kept(var).map(PathBuf::from).filter(|p| p.is_absolute())
}

fn config() -> Option<PathBuf> {
    folder("XDG_CONFIG_HOME").or_else(|| Some(home()?.join(".config")))
}

fn data() -> Option<PathBuf> {
    folder("XDG_DATA_HOME").or_else(|| Some(home()?.join(".local/share")))
}

/// Evi's data folder: settings, plugins, themes
pub(crate) fn evi_dir() -> PathBuf {
    config().unwrap_or_default().join("evi")
}

/// Where Evi for Phoenix is installed, and what it keeps about this PC
pub(crate) fn evi_local() -> Option<PathBuf> {
    Some(data()?.join("evi"))
}

/// Where the programs started at sign-in are
pub(crate) fn autostart() -> Option<PathBuf> {
    Some(config()?.join("autostart"))
}

/// Where Evi's log goes. (/tmp is every user's: another could put a file or a link there first)
pub(crate) fn log_dir() -> PathBuf {
    let Some(dir) = evi_local().filter(|_| !cfg!(test)) else { return std::env::temp_dir() };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// The user's folder
pub(crate) fn home() -> Option<PathBuf> {
    folder("HOME")
}

/// A plugin's library, loaded (what dlopen gave)
#[derive(Clone, Copy)]
pub(crate) struct Library(*mut c_void);

impl Default for Library {
    fn default() -> Library {
        Library(std::ptr::null_mut())
    }
}

/// What plugins' files end in
pub(crate) const LIBRARY: &str = "so";
/// This system, as evi.rest names it and as people do
pub(crate) const STORE_TARGET: &str = "linux-x64";
pub(crate) const NAME: &str = "Linux";
/// The store's name for a plugin's file here
pub(crate) const STORE_FILE: &str = "phoenix-linux-x64.so";

pub(crate) unsafe fn load_library(path: &Path) -> Result<Library, String> {
    crate::image::whole(path)?;
    let name = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // Everything it needs is looked up now: a missing function would end Phoenix when it's first called
    let library = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
    if library.is_null() {
        let why = libc::dlerror();
        return Err(if why.is_null() { "dlopen failed".into() } else { CStr::from_ptr(why).to_string_lossy().into_owned() });
    }
    Ok(Library(library))
}

/// What the library exports as `name`
pub(crate) unsafe fn symbol(library: Library, name: &CStr) -> Option<*const c_void> {
    let at = libc::dlsym(library.0, name.as_ptr());
    (!at.is_null()).then_some(at.cast_const())
}

pub(crate) unsafe fn free_library(library: Library) {
    libc::dlclose(library.0);
}

/// Evi's own file (the library in Phoenix)
pub(crate) unsafe fn own_path() -> Option<PathBuf> {
    let mut info: libc::Dl_info = std::mem::zeroed();
    if libc::dladdr(own_path as *const c_void, &mut info) == 0 || info.dli_fname.is_null() {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(CStr::from_ptr(info.dli_fname).to_bytes().to_vec())))
}

/// One of the system's libraries, which this PC may not have. It stays loaded: what it made can run on
/// threads of its own
struct Lib(*mut c_void);

// What dlopen gives is the same for every thread
unsafe impl Send for Lib {}
unsafe impl Sync for Lib {}

impl Lib {
    unsafe fn open(name: &CStr) -> Option<Lib> {
        let lib = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        (!lib.is_null()).then_some(Lib(lib))
    }

    /// The function `name`, which has to be an `F`
    unsafe fn get<F: Copy>(&self, name: &CStr) -> Option<F> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        let at = libc::dlsym(self.0, name.as_ptr());
        (!at.is_null()).then(|| std::mem::transmute_copy(&at))
    }
}

/// A program of the user's desktop, quiet. (Started in Phoenix it doesn't get Evi: evi_linux's children.rs)
fn program(name: &str) -> Command {
    let mut c = Command::new(name);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c
}

/// Runs it to its end: its code (-1: ended by a signal) and what it printed. None when it isn't there, or
/// goes on for longer than `limit`: it's ended then
fn run_tool(mut c: Command, limit: Duration) -> Option<(i32, Vec<u8>)> {
    use std::io::Read;
    let mut running = c.stdout(Stdio::piped()).spawn().ok()?;
    let out = running.stdout.take()?;
    let (done, printed) = std::sync::mpsc::channel();
    // (with no thread to be had, nothing comes and the program is ended)
    let _ = std::thread::Builder::new().spawn(move || {
        let mut b = Vec::new();
        let _ = out.take(1 << 20).read_to_end(&mut b);
        let _ = done.send(b);
    });
    let printed = printed.recv_timeout(limit);
    if printed.is_err() {
        let _ = running.kill();
    }
    let code = running.wait().ok()?.code().unwrap_or(-1);
    Some((code, printed.ok()?))
}

/// `%20` and the like as the bytes they stand for
fn unescape(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut b = s.bytes();
    while let Some(c) = b.next() {
        let mut digit = || (b.next()? as char).to_digit(16);
        out.push(if c == b'%' { (digit()? << 4 | digit()?) as u8 } else { c });
    }
    Some(out)
}

/// The end of a log file that others write to as well
pub(crate) fn open_shared(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().create(true).append(true).open(path)
}

/// Opens a file, a folder or a link as if it was double-clicked
pub(crate) fn open(p: &Path) -> bool {
    // (it would be taken for an option)
    if p.as_os_str().as_bytes().first().is_none_or(|b| *b == b'-') {
        return false;
    }
    for (name, first) in [("xdg-open", None), ("gio", Some("open"))] {
        let Ok(mut opener) = program(name).args(first).arg(p).spawn() else { continue };
        // It can go on for as long as what it opened; its end has to be asked for or it stays as a zombie
        let _ = std::thread::Builder::new().spawn(move || opener.wait());
        return true;
    }
    crate::log("couldn't open it: this PC has no xdg-open");
    false
}

/// Whether these `n` bytes can be read. The system is asked to copy a byte from each of their pages,
/// and says no where a program that did it itself would crash
pub(crate) fn readable(p: usize, n: usize) -> bool {
    const PAGE: usize = 0x1000;
    // Not a list of pages anyone could mean
    let Some(end) = p.checked_add(n).filter(|&e| p >= 0x10000 && e <= 0x7fff_ffff_ffff && n <= 1 << 32) else { return false };
    if n == 0 {
        return true;
    }
    let mut into = [0u8; 64];
    let mut from: Vec<libc::iovec> = Vec::with_capacity(1);
    let mut at = p;
    while at < end {
        from.clear();
        while at < end && from.len() < into.len() {
            from.push(libc::iovec { iov_base: at as *mut c_void, iov_len: 1 });
            at = (at & !(PAGE - 1)) + PAGE;
        }
        let to = libc::iovec { iov_base: into.as_mut_ptr().cast(), iov_len: from.len() };
        if unsafe { libc::process_vm_readv(libc::getpid(), &to, 1, from.as_ptr(), from.len() as _, 0) } != from.len() as isize {
            return false;
        }
    }
    true
}

/// Whether the person asked for less motion: not known here
pub(crate) fn reduced_motion() -> bool {
    false
}

/// The longest between a double click's two presses, as desktops come with it
pub(crate) fn double_click_time() -> std::time::Duration {
    std::time::Duration::from_millis(400)
}

pub(crate) fn thread_id() -> u32 {
    unsafe { libc::gettid() as u32 }
}

pub(crate) fn usage() -> Option<Usage> {
    let mut own: libc::timespec = unsafe { std::mem::zeroed() };
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut own) } != 0 {
        return None;
    }
    let (idle, all) = pc_times(&std::fs::read_to_string("/proc/stat").ok()?)?;
    let tick = 10_000_000 / u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|&t| t > 0)?;
    Some(Usage { idle: idle * tick, all: all * tick, thread: own.tv_sec as u64 * 10_000_000 + own.tv_nsec as u64 / 100 })
}

/// (idle, in all) of the whole PC from /proc/stat, in clock ticks
fn pc_times(stat: &str) -> Option<(u64, u64)> {
    // user nice system idle iowait irq softirq steal (and guest, which is in user already)
    let line = stat.lines().next()?.strip_prefix("cpu ")?;
    let t: Vec<u64> = line.split_whitespace().take(8).map(|n| n.parse().ok()).collect::<Option<_>>()?;
    Some((t.get(3)? + t.get(4)?, t.iter().sum()))
}

/// The time here at `secs` (since 1970)
fn local(secs: i64) -> Option<libc::tm> {
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    (!unsafe { libc::localtime_r(&secs, &mut t) }.is_null()).then_some(t)
}

fn now() -> Option<libc::tm> {
    local(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
}

/// The time of day here, in minutes
pub(crate) fn local_minutes() -> i32 {
    now().map_or(0, |t| t.tm_hour * 60 + t.tm_min)
}

/// How many minutes the time here is ahead of UTC
pub(crate) fn utc_offset() -> i32 {
    now().map_or(0, |t| (t.tm_gmtoff / 60) as i32)
}

/// The same at `ms` (since 1970), which can be on the other side of a clock change
pub(crate) fn offset_at(ms: u64) -> Option<i64> {
    Some(local(i64::try_from(ms).ok()? / 1000)?.tm_gmtoff / 60)
}

/// The day here at `ms` (since 1970): (year, month, day)
pub(crate) fn local_day(ms: f64) -> (i32, u32, u32) {
    local((ms / 1000.0) as i64).map_or((1970, 1, 1), |t| (t.tm_year + 1900, t.tm_mon as u32 + 1, t.tm_mday as u32))
}

/// Where the data of the Phoenix that's running can be: the first when Discord's launcher started it,
/// the second when it was started by itself
pub(crate) fn phoenix_data() -> Option<[PathBuf; 2]> {
    Some([config()?.join("discord/phoenix"), data()?.join("discord-phoenix")])
}

/// More places Phoenix's settings can be in
pub(crate) fn settings_folders() -> Vec<PathBuf> {
    phoenix_data().map_or(Vec::new(), Vec::from)
}

/// Phoenix's crash reporter's note of who's signed in (discord.rs): the one written last, as Phoenix can
/// have used both folders
pub(crate) fn crash_reporter_note() -> Option<PathBuf> {
    let written = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    phoenix_data()?.map(|d| d.join("crashes/sentry-user")).into_iter().filter(|p| written(p).is_some()).max_by_key(written)
}

/// Shows a file in the file manager
pub(crate) fn reveal(path: &Path) {
    use dbus::{Bus, Value};
    let wait = Duration::from_secs(5);
    // The file managers that can point at a file listen here; else its folder is opened
    let shown = Bus::session(wait).and_then(|mut bus| {
        let files = Value::Array("s".into(), vec![Value::str(&dialogs::to_uri(path))]);
        bus.call("org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1", "ShowItems", vec![files, Value::str("")], wait)
    });
    if shown.is_err() {
        if let Some(folder) = path.parent() {
            open(folder);
        }
    }
}

/// `text` with the line ends other programs here expect on the clipboard
pub(crate) fn native_lines(text: &str) -> String {
    text.to_string()
}

/// 128 random bits
pub(crate) fn random_id() -> Option<u128> {
    let mut b = [0; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut b).ok()?;
    Some(u128::from_ne_bytes(b))
}

/// Puts `text` on the clipboard (Copy buttons)
pub(crate) fn set_clipboard(text: &str) -> bool {
    write_clipboard(text, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_before_it_reads() {
        const PAGE: usize = 0x1000;
        let at = unsafe {
            let p = libc::mmap(std::ptr::null_mut(), 100 * PAGE, libc::PROT_READ, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
            assert_ne!(p, libc::MAP_FAILED);
            assert_eq!(libc::mprotect(p.byte_add(90 * PAGE), PAGE, libc::PROT_NONE), 0);
            p as usize
        };
        assert!(readable(at, 90 * PAGE) && readable(at + 5, 1) && readable(at, 0));
        assert!(!readable(at, 90 * PAGE + 1) && !readable(at + 90 * PAGE, 8));
        assert!(!readable(0, 8) && !readable(usize::MAX - 4, 8) && !readable(at, usize::MAX));
        unsafe { libc::munmap(at as *mut _, 100 * PAGE) };
        assert!(!readable(at, 1));
    }

    #[test]
    fn reads_the_pcs_times() {
        assert_eq!(pc_times("cpu  10 1 5 100 4 2 3 0 7 0\ncpu0 1 1 1 1\n"), Some((104, 125)));
        assert_eq!(pc_times("cpu  10 1 5\n"), None);
        assert_eq!(pc_times(""), None);
        let (a, b) = (usage().unwrap(), usage().unwrap());
        assert!(a.idle <= a.all && a.all <= b.all && a.thread <= b.thread);
    }

    #[test]
    fn tools_run_and_end() {
        let sh = |line: &str| {
            let mut c = program("sh");
            c.args(["-c", line]);
            c
        };
        assert_eq!(run_tool(sh("echo hi; exit 3"), Duration::from_secs(5)), Some((3, b"hi\n".to_vec())));
        let t = std::time::Instant::now();
        assert_eq!(run_tool(sh("exec sleep 5"), Duration::from_millis(100)), None);
        assert!(t.elapsed() < Duration::from_secs(3));
        assert_eq!(run_tool(program("evi-no-such-program"), Duration::from_secs(1)), None);
        assert_eq!(unescape("a%20b%"), None);
        assert_eq!(unescape("a%20b").unwrap(), b"a b");
        assert!(!open(Path::new("--help")) && !open(Path::new("")));
    }

    #[test]
    fn evis_folders_are_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("evi-folders-test-{}", std::process::id()));
        std::env::set_var(EVI_DIR_VAR, root.join("config"));
        std::env::set_var(EVI_LOCAL_VAR, root.join("data"));
        // One that's there already, open to all
        std::fs::create_dir_all(evi_dir()).unwrap();
        std::fs::set_permissions(evi_dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(make_folders());
        for dir in [evi_dir(), evi_local().unwrap()] {
            assert_eq!(std::fs::metadata(dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_library_is_loaded_and_asked() {
        unsafe {
            let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
            let libc = maps.lines().filter_map(|l| l.split_whitespace().nth(5)).find(|p| p.ends_with("/libc.so.6")).unwrap();
            let l = load_library(Path::new(libc)).unwrap();
            assert!(symbol(l, c"getpid").is_some());
            assert!(symbol(l, c"evi_plugin").is_none());
            free_library(l);
            assert!(load_library(Path::new("/none/plugin.so")).is_err());
        }
    }

    #[test]
    fn knows_its_own_file() {
        assert_eq!(unsafe { own_path() }.and_then(|p| p.canonicalize().ok()), std::env::current_exe().ok().and_then(|p| p.canonicalize().ok()));
    }
}
