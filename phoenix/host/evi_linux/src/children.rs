//! The programs Phoenix starts (its crash handler, its browser parts, the user's browser for a link)
//! get its environment, `LD_PRELOAD` included, and would all load Evi for nothing. So it's left out
//! for them, and only for them: Phoenix's own environment stays as it is, and so does what Phoenix
//! starts Discord again with (after an update, from its settings), or Evi would be gone then.
//!
//! These functions have the names of the C library's, which is how a preloaded library gets asked
//! first: Phoenix's own calls and those of the libraries in it come here, and go on to the real ones.
//! (Not a call the C library makes itself, as in `system`: that program loads Evi, which does nothing
//! in it.)
//!
//! Between a fork and the new program little is allowed: no memory from the allocator, no locks. So
//! all that takes one is made ready as the library is loaded (`ready`, `watch`).

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::sync::OnceLock;

type Strings = *const *const c_char;
type Exec = unsafe extern "C" fn(*const c_char, Strings, Strings) -> c_int;
type Spawn = unsafe extern "C" fn(*mut libc::pid_t, *const c_char, *const c_void, *const c_void, Strings, Strings) -> c_int;

extern "C" {
    static environ: Strings;
}

/// The C library's own
struct Real {
    execve: Option<Exec>,
    /// As execve, but looks for the program in PATH
    execvpe: Option<Exec>,
    posix_spawn: Option<Spawn>,
    posix_spawnp: Option<Spawn>,
}

static REAL: OnceLock<Real> = OnceLock::new();

fn real() -> &'static Real {
    // None is a function's null
    unsafe fn next<F>(name: &CStr) -> F {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        std::mem::transmute_copy(&libc::dlsym(libc::RTLD_NEXT, name.as_ptr()))
    }
    REAL.get_or_init(|| unsafe { Real { execve: next(c"execve"), execvpe: next(c"execvpe"), posix_spawn: next(c"posix_spawn"), posix_spawnp: next(c"posix_spawnp") } })
}

/// Looks the C library's own up, in every program: not left to the first call, which can come in a fork,
/// where the loader's lock can be held by a thread that isn't there any more
pub fn ready() {
    real();
}

/// Set in Phoenix only: everywhere else calls go on as they came
struct Phoenix {
    /// `LD_PRELOAD=...` as Phoenix got it, and without Evi (None: nothing else is in it)
    with: CString,
    without: Option<CString>,
    /// Discord's launcher, when it started this Phoenix
    launcher: Option<CString>,
}

static PHOENIX: OnceLock<Phoenix> = OnceLock::new();

/// From here on what Phoenix starts doesn't get Evi
pub fn watch() {
    let (Some(value), Some(own)) = (std::env::var_os("LD_PRELOAD"), own_path()) else { return };
    let variable = |value: &[u8]| CString::new([b"LD_PRELOAD=", value].concat()).ok();
    let (Some(with), rest) = (variable(value.as_bytes()), without(value.as_bytes(), own.to_bytes())) else { return };
    let without = if rest.is_empty() { None } else { variable(&rest) };
    let launcher = std::env::var_os("DISCORD_LAUNCHER_PATH").and_then(|p| CString::new(p.into_vec()).ok());
    let _ = PHOENIX.set(Phoenix { with, without, launcher });
}

/// This library as LD_PRELOAD names it
fn own_path() -> Option<&'static CStr> {
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        let found = libc::dladdr(own_path as *const c_void, &mut info) != 0 && !info.dli_fname.is_null();
        found.then(|| CStr::from_ptr(info.dli_fname))
    }
}

/// A list of libraries without `own`. They're apart by colons or spaces
fn without(list: &[u8], own: &[u8]) -> Vec<u8> {
    list.split(|b| matches!(b, b':' | b' ')).filter(|l| !l.is_empty() && *l != own).collect::<Vec<_>>().join(&b':')
}

fn name(path: &[u8]) -> &[u8] {
    path.rsplit(|&b| b == b'/').next().unwrap_or(path)
}

/// Discord itself: Phoenix, the script beside it that starts it, and the launcher
fn is_discord(p: &Phoenix, path: &[u8]) -> bool {
    [&b"discord-phoenix"[..], b"Discord", b"discord"].contains(&name(path)) || p.launcher.as_ref().is_some_and(|l| l.to_bytes() == path)
}

/// Whether this starts Discord again: Discord itself, or a program given Discord's path to run (to
/// restart, Phoenix has a shell or a helper wait for its end first)
unsafe fn restarts(p: &Phoenix, program: &CStr, args: Strings) -> bool {
    is_discord(p, program.to_bytes()) || strings(args).skip(1).any(|a| a.to_bytes().starts_with(b"/") && is_discord(p, a.to_bytes()))
}

unsafe fn strings<'a>(list: Strings) -> impl Iterator<Item = &'a CStr> {
    (0..).map_while(move |i| (!list.is_null() && !(*list.add(i)).is_null()).then(|| CStr::from_ptr(*list.add(i))))
}

/// The environment for a program Phoenix starts
struct Environment {
    list: Strings,
    /// The size of the copy it's in (0: as it came)
    copy: usize,
}

impl Environment {
    unsafe fn of(program: *const c_char, args: Strings, came: Strings) -> Environment {
        let as_it_came = Environment { list: came, copy: 0 };
        let Some(p) = PHOENIX.get() else { return as_it_came };
        let ours = |s: &CStr| s == p.with.as_c_str();
        if program.is_null() || !strings(came).any(ours) || restarts(p, CStr::from_ptr(program), args) {
            return as_it_came;
        }
        let copy = (strings(came).count() + 1) * size_of::<*const c_char>();
        let list = libc::mmap(std::ptr::null_mut(), copy, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
        if list == libc::MAP_FAILED {
            return as_it_came;
        }
        let list: *mut *const c_char = list.cast();
        // (new memory is zeros, so the list ends itself)
        for (i, s) in strings(came).filter_map(|s| if ours(s) { p.without.as_deref() } else { Some(s) }).enumerate() {
            list.add(i).write(s.as_ptr());
        }
        Environment { list, copy }
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        if self.copy > 0 {
            unsafe { libc::munmap(self.list.cast_mut().cast(), self.copy) };
        }
    }
}

fn missing() -> c_int {
    unsafe { *libc::__errno_location() = libc::ENOSYS };
    -1
}

unsafe fn exec(real: Option<Exec>, program: *const c_char, args: Strings, env: Strings) -> c_int {
    let Some(real) = real else { return missing() };
    // Phoenix itself can become another program: it doesn't close then, but it's no crash. (In a fork
    // of it this does nothing)
    evi_core::goodbye();
    let env = Environment::of(program, args, env);
    real(program, args, env.list)
}

#[no_mangle]
unsafe extern "C" fn execve(program: *const c_char, args: Strings, env: Strings) -> c_int {
    exec(real().execve, program, args, env)
}

#[no_mangle]
unsafe extern "C" fn execv(program: *const c_char, args: Strings) -> c_int {
    exec(real().execve, program, args, environ)
}

#[no_mangle]
unsafe extern "C" fn execvpe(program: *const c_char, args: Strings, env: Strings) -> c_int {
    exec(real().execvpe, program, args, env)
}

#[no_mangle]
unsafe extern "C" fn execvp(program: *const c_char, args: Strings) -> c_int {
    exec(real().execvpe, program, args, environ)
}

#[no_mangle]
unsafe extern "C" fn posix_spawn(pid: *mut libc::pid_t, program: *const c_char, files: *const c_void, how: *const c_void, args: Strings, env: Strings) -> c_int {
    let Some(real) = real().posix_spawn else { return libc::ENOSYS };
    let env = Environment::of(program, args, env);
    real(pid, program, files, how, args, env.list)
}

#[no_mangle]
unsafe extern "C" fn posix_spawnp(pid: *mut libc::pid_t, program: *const c_char, files: *const c_void, how: *const c_void, args: Strings, env: Strings) -> c_int {
    let Some(real) = real().posix_spawnp else { return libc::ENOSYS };
    let env = Environment::of(program, args, env);
    real(pid, program, files, how, args, env.list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn only_evi_leaves_the_list() {
        let own = b"/home/me/libevi.so";
        assert_eq!(without(b"/home/me/libevi.so", own), b"");
        assert_eq!(without(b"libfirst.so:/home/me/libevi.so /b/last.so:", own), b"libfirst.so:/b/last.so");
        assert_eq!(without(b"/home/me/libevi.so.old", own), b"/home/me/libevi.so.old");
    }

    /// What this process starts comes through the functions above, as in Phoenix
    #[test]
    fn helpers_dont_get_evi_and_discord_does() {
        let variable = |v: &str| CString::new(format!("LD_PRELOAD={v}")).unwrap();
        let _ = PHOENIX.set(Phoenix {
            with: variable("libevi-test.so:libother-test.so"),
            without: Some(variable("libother-test.so")),
            launcher: Some(c"/opt/chat/start".into()),
        });
        // (the loader says it can't find them, and goes on)
        let get = |mut c: Command| {
            let out = c.env("LD_PRELOAD", "libevi-test.so:libother-test.so").output().unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        let sh = |args: &[&str]| {
            let mut c = Command::new("sh");
            c.args(["-c", "echo $LD_PRELOAD"]).args(args);
            c
        };
        assert_eq!(get(sh(&[])), "libother-test.so");
        assert_eq!(get(sh(&["/x/lib/discord-phoenix/discord-desktop-crash-handler", "https://discord.com/discord"])), "libother-test.so");
        for restart in ["/x/phoenix-1.2.3/bin/discord-phoenix", "/x/phoenix-1.2.3/Discord", "/usr/bin/discord", "/opt/chat/start"] {
            assert_eq!(get(sh(&["123", restart])), "libevi-test.so:libother-test.so");
        }
        // Started the other way: a fork that becomes the program
        let mut forked = sh(&[]);
        unsafe { std::os::unix::process::CommandExt::pre_exec(&mut forked, || Ok(())) };
        assert_eq!(get(forked), "libother-test.so");
        // Another library list than Phoenix got is the caller's own
        let out = sh(&[]).env("LD_PRELOAD", "libmine-test.so").output().unwrap();
        assert_eq!(out.stdout, b"libmine-test.so\n");
    }
}
