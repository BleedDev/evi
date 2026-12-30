//! macOS (see mod.rs). What only needs a Unix is as in linux.rs.

use std::ffi::{c_void, CStr, CString, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use evi_plugin::extensions::Error;

use super::Usage;

pub(crate) use super::dates::{day_name, first_day, month_name, region};
pub(crate) use super::pictures::decode_image;

/// Not yet, so what's only seen or heard in the window is refused. (Tests go through it as if it worked)
pub(crate) const IN_WINDOW: bool = cfg!(test);

/// The variable `evi_dir` is under
#[cfg(test)]
pub(crate) const EVI_DIR_VAR: &str = "HOME";
/// The variable `evi_local` is under
#[cfg(test)]
pub(crate) const EVI_LOCAL_VAR: &str = "HOME";

/// The user's folder as it was before Phoenix ran
static KEPT: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Keeps where the user's folder is, before Phoenix runs. Phoenix can change its environment later
/// while Evi's threads ask for it, and C's library isn't made for that: it can crash.
pub(crate) fn keep_folders() {
    KEPT.get_or_init(from_environment);
}

/// Makes Evi's folders, for this user alone: plugins keep messages there, and others can often look into
/// a home folder. False when there's no home folder to put them in.
pub(crate) fn make_folders() -> bool {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let (Some(support), Some(local)) = (support(), evi_local()) else { return false };
    for dir in [support.join("Evi"), local] {
        // (one that can't be made or changed: whatever is kept there says so itself)
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir);
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    true
}

fn from_environment() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute())
}

/// Where programs keep what's theirs
fn support() -> Option<PathBuf> {
    Some(home()?.join("Library/Application Support"))
}

/// Evi's data folder: settings, plugins, themes
pub(crate) fn evi_dir() -> PathBuf {
    support().unwrap_or_default().join("Evi")
}

/// Where Evi for Phoenix is installed (evi_setup_mac's store.rs), and what it keeps about this Mac
pub(crate) fn evi_local() -> Option<PathBuf> {
    Some(support()?.join("Evi for Phoenix"))
}

/// Where Evi's log goes: beside Evi, where the setup's is
pub(crate) fn log_dir() -> PathBuf {
    let Some(dir) = evi_local().filter(|_| !cfg!(test)) else { return std::env::temp_dir() };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// The user's folder
pub(crate) fn home() -> Option<PathBuf> {
    KEPT.get().cloned().unwrap_or_else(from_environment)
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
pub(crate) const LIBRARY: &str = "dylib";
/// This system, as evi.rest names it and as people do
pub(crate) const STORE_TARGET: &str = if cfg!(target_arch = "aarch64") { "macos-arm64" } else { "macos-x64" };
pub(crate) const NAME: &str = "Mac";
/// The store's name for a plugin's file here
pub(crate) const STORE_FILE: &str = if cfg!(target_arch = "aarch64") { "phoenix-macos-arm64.dylib" } else { "phoenix-macos-x64.dylib" };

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

/// The end of a log file that others write to as well
pub(crate) fn open_shared(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().create(true).append(true).open(path)
}

/// Opens a file, a folder or a link as if it was double-clicked
pub(crate) fn open(p: &Path) -> bool {
    opener(&[p.as_os_str()])
}

fn opener(args: &[&std::ffi::OsStr]) -> bool {
    let Ok(mut opener) = std::process::Command::new("/usr/bin/open").args(args).spawn() else { return false };
    // Its end has to be asked for or it stays as a zombie
    std::thread::spawn(move || opener.wait());
    true
}

/// Nothing encrypts for Evi here yet. Told so, Evi keeps no secrets rather than keeping them as they are
pub(crate) fn protect(_plain: &[u8]) -> Option<Vec<u8>> {
    None
}

pub(crate) fn unprotect(_sealed: &[u8]) -> Option<Vec<u8>> {
    None
}

/// Whether the person asked for less motion: not known here
pub(crate) fn reduced_motion() -> bool {
    false
}

/// The longest between a double click's two presses, as desktops come with it
pub(crate) fn double_click_time() -> std::time::Duration {
    std::time::Duration::from_millis(500)
}

pub(crate) fn thread_id() -> u32 {
    let mut id = 0;
    unsafe { libc::pthread_threadid_np(0, &mut id) };
    id as u32
}

pub(crate) fn usage() -> Option<Usage> {
    let mut own: libc::timespec = unsafe { std::mem::zeroed() };
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut own) } != 0 {
        return None;
    }
    let (idle, all) = pc_times()?;
    let tick = 10_000_000 / u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|&t| t > 0)?;
    Some(Usage { idle: idle * tick, all: all * tick, thread: own.tv_sec as u64 * 10_000_000 + own.tv_nsec as u64 / 100 })
}

/// (idle, in all) of the whole Mac so far, in clock ticks
fn pc_times() -> Option<(u64, u64)> {
    extern "C" {
        fn mach_host_self() -> u32;
        fn host_statistics(host: u32, what: i32, to: *mut u32, n: *mut u32) -> i32;
    }
    // HOST_CPU_LOAD_INFO: user, system, idle, nice. (The host's name is kept: asking for it each time
    // would count up in the system)
    static HOST: OnceLock<u32> = OnceLock::new();
    let (mut t, mut n) = ([0u32; 4], 4);
    let said = unsafe { host_statistics(*HOST.get_or_init(|| mach_host_self()), 3, t.as_mut_ptr(), &mut n) };
    (said == 0 && n == 4).then(|| (t[2] as u64, t.iter().map(|&x| x as u64).sum()))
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

/// Where the data of the Phoenix that's running can be: the first when Discord's launcher started it (as
/// on the other systems; not seen yet), the second when it was started by itself
pub(crate) fn phoenix_data() -> Option<[PathBuf; 2]> {
    Some([support()?.join("discord/phoenix"), support()?.join("libdiscord")])
}

/// More places Phoenix's settings can be in
pub(crate) fn settings_folders() -> Vec<PathBuf> {
    phoenix_data().map_or(Vec::new(), Vec::from)
}

/// Phoenix's crash reporter's note of who's signed in (discord.rs): not found on the Mac so far
pub(crate) fn crash_reporter_note() -> Option<PathBuf> {
    None
}

/// The Mac's own dialog for a file, which Phoenix's main thread shows. `ends`: the file endings to choose
/// from. None: the user chose nothing. Waits for them: not for the main thread
fn choose(save: bool, title: &str, name: &str, ends: &[&str]) -> Result<Option<PathBuf>, String> {
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel, NSSavePanel};
    use objc2_foundation::{NSArray, NSString};
    if objc2::MainThreadMarker::new().is_some() {
        return Err("Evi can\u{2019}t ask for a file here".into());
    }
    let (tell, told) = std::sync::mpsc::sync_channel(1);
    let (title, name, ends) = (title.to_string(), name.to_string(), ends.iter().map(|e| e.to_string()).collect::<Vec<_>>());
    crate::surface::cocoa::on_main(move |mtm| {
        let panel = if save { NSSavePanel::savePanel(mtm) } else { objc2::rc::Retained::into_super(NSOpenPanel::openPanel(mtm)) };
        // (an open panel shows no title of its own)
        panel.setMessage(Some(&NSString::from_str(&title)));
        if save {
            panel.setNameFieldStringValue(&NSString::from_str(&name));
        }
        let ends: Vec<_> = ends.iter().map(|e| NSString::from_str(e)).collect();
        // (none would mean none may be chosen)
        if !ends.is_empty() {
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&ends)));
        }
        let asked = panel.clone();
        let done = block2::RcBlock::new(move |said| {
            let path = (said == NSModalResponseOK).then(|| asked.URL()?.path()).flatten();
            let _ = tell.try_send(path.map(|p| PathBuf::from(p.to_string())));
        });
        panel.beginWithCompletionHandler(&done);
    });
    // (an hour: the dialog may be behind something)
    told.recv_timeout(std::time::Duration::from_secs(3600)).map_err(|_| "Discord doesn\u{2019}t answer".into())
}

pub(crate) fn pick_save_path(_owner: isize, plugin_id: &str, suggested: &str, ext: &str) -> Result<PathBuf, Error> {
    let title = if plugin_id.is_empty() { "Save file".to_string() } else { format!("Save file ({plugin_id})") };
    choose(true, &title, suggested, &[ext]).map_err(Error::Failed)?.ok_or(Error::Refused)
}

/// Shows a file in the Finder
pub(crate) fn reveal(path: &Path) {
    opener(&["-R".as_ref(), path.as_os_str()]);
}

pub(crate) fn pick_wav(_owner: isize) -> Result<String, Error> {
    let path = choose(false, "Choose a short alert sound for this session", "", &["wav"]).map_err(Error::Failed)?;
    path.and_then(|p| p.into_os_string().into_string().ok()).ok_or(Error::Refused)
}

/// A file to open, asked for in a window of the system's
pub(crate) fn pick_open(_owner: isize, title: &str, _kind: &str, patterns: &str) -> Result<Option<PathBuf>, String> {
    let ends: Vec<&str> = patterns.split(';').filter_map(|p| p.strip_prefix("*.")).collect();
    choose(false, title, "", &ends)
}

pub(crate) fn pick_backup(save: bool, name: &str, _owner: isize) -> Result<Option<PathBuf>, String> {
    choose(save, if save { "Save Evi backup" } else { "Restore Evi backup" }, name, &["json"])
}

/// Plays a file and waits for its end. One at a time: they don't sound over each other
fn play(file: &Path) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static PLAYING: AtomicBool = AtomicBool::new(false);
    if PLAYING.swap(true, Ordering::AcqRel) {
        return false;
    }
    let played = std::process::Command::new("/usr/bin/afplay").arg(file).stdin(std::process::Stdio::null()).status().is_ok_and(|s| s.success());
    PLAYING.store(false, Ordering::Release);
    played
}

pub(crate) fn play_wav(wav: &[u8]) {
    let Some(file) = random_id().zip(evi_local()).map(|(id, dir)| dir.join(format!("sound-{id:032x}.wav"))) else { return };
    if std::fs::write(&file, wav).is_ok() {
        play(&file);
    }
    let _ = std::fs::remove_file(&file);
}

/// Plays a file and waits for its end. (afplay's volume is 1 as the file has it)
pub(crate) fn play_file(file: &Path, volume: u8, longest: std::time::Duration) -> Result<(), String> {
    let mut c = std::process::Command::new("/usr/bin/afplay");
    c.arg("-v").arg((f32::from(volume.min(100)) / 100.0).to_string()).arg("-t").arg(longest.as_secs().to_string()).arg(file);
    let status = c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    match status.map_err(|e| e.to_string())? {
        s if s.success() => Ok(()),
        s => Err(format!("afplay: {s}")),
    }
}

pub(crate) fn play_notification() -> bool {
    std::thread::spawn(|| play(Path::new("/System/Library/Sounds/Ping.aiff")));
    true
}

/// The window in front (0: not known, or not Evi's)
pub(crate) fn foreground() -> isize {
    crate::render::foreground()
}

pub(crate) fn font_families() -> Option<Vec<String>> {
    None
}

pub(crate) fn write_clipboard(text: &str, _owner: isize) -> bool {
    use std::io::Write;
    // (without the variable it takes the text for another alphabet's)
    let copier = std::process::Command::new("/usr/bin/pbcopy").env("LC_CTYPE", "UTF-8").stdin(std::process::Stdio::piped()).spawn();
    let Ok(mut copier) = copier else { return false };
    let wrote = copier.stdin.take().is_some_and(|mut i| i.write_all(text.as_bytes()).is_ok());
    copier.wait().is_ok_and(|s| s.success()) && wrote
}

pub(crate) fn read_clipboard() -> String {
    let pasted = std::process::Command::new("/usr/bin/pbpaste").env("LC_CTYPE", "UTF-8").stdin(std::process::Stdio::null()).output();
    pasted.map_or(String::new(), |o| String::from_utf8_lossy(&o.stdout).into_owned())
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

/// Whether Ctrl (here Command), Alt and Shift are held now, as Evi's window heard last
pub(crate) fn held_modifiers() -> (bool, bool, bool) {
    crate::render::held()
}

/// A key asked of the whole system
pub(crate) struct Hotkey;

impl Hotkey {
    pub(crate) fn register(_vk: u16, _pressed: impl Fn() + Send + 'static) -> Result<Hotkey, Error> {
        Err(Error::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_macs_times() {
        let (a, b) = (usage().unwrap(), usage().unwrap());
        assert!(a.idle <= a.all && a.all <= b.all && a.thread <= b.thread);
    }

    #[test]
    fn evis_folders_are_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("evi-folders-test-{}", std::process::id()));
        std::env::set_var("HOME", &root);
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
            // Its own file: a program that's running is no library, but it's all there
            let own = std::env::current_exe().unwrap();
            assert_eq!(crate::image::whole(&own), Ok(()));
            // (the system's own libraries have no files any more)
            let l = Library(libc::dlopen(c"/usr/lib/libSystem.B.dylib".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL));
            assert!(symbol(l, c"getpid").is_some());
            assert!(symbol(l, c"evi_plugin").is_none());
            free_library(l);
            assert!(load_library(Path::new("/none/plugin.dylib")).is_err());
        }
    }

    #[test]
    fn knows_its_own_file() {
        assert_eq!(unsafe { own_path() }.and_then(|p| p.canonicalize().ok()), std::env::current_exe().ok().and_then(|p| p.canonicalize().ok()));
    }
}
