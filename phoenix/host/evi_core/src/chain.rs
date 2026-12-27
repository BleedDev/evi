//! Follows in-app Discord restarts from inside Phoenix: hooks KernelBase's
//! `CreateProcessInternalW` and queues:
//! - `evi_core.dll` (this DLL) on Phoenix children (`<Discord>\phoenix-*\Discord.exe`),
//! - `evi_chain.dll` (next to this DLL) on launcher children (an `.exe` right in `<Discord>`),
//!
//! while leaving everything else (media/hook/crash helpers, browsers, `evi_starter.exe --heal`,
//! the classic Electron app) untouched.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use retour::GenericDetour;
use windows::core::{s, w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HANDLE};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    ResumeThread, CREATE_SUSPENDED, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
};

#[path = "../../evi_chain/src/inject.rs"]
#[allow(dead_code)]
pub(crate) mod inject;
/// Not `evi_core.dll` where it just crashed twice in a row
#[path = "../../evi_chain/src/guard.rs"]
#[allow(dead_code)]
mod guard;

type CreateFn = unsafe extern "system" fn(
    HANDLE,
    PCWSTR,
    PWSTR,
    *const c_void,
    *const c_void,
    BOOL,
    PROCESS_CREATION_FLAGS,
    *const c_void,
    PCWSTR,
    *const STARTUPINFOW,
    *mut PROCESS_INFORMATION,
    *mut HANDLE,
) -> BOOL;

struct Paths {
    root: PathBuf,
    core: PathBuf,
    chain: PathBuf,
    self_name: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Target {
    Phoenix,
    Launcher,
}

static HOOK: OnceLock<GenericDetour<CreateFn>> = OnceLock::new();
static PATHS: OnceLock<Paths> = OnceLock::new();

/// If `exe` is `<Discord>\phoenix-<version>\Discord.exe`, returns `<Discord>`.
fn discord_root_from_exe(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let root = dir.parent()?;
    inject::is_phoenix(root, exe).then(|| root.to_path_buf())
}

fn classify(root: &Path, exe: &Path) -> Option<Target> {
    if inject::is_phoenix(root, exe) {
        Some(Target::Phoenix)
    } else if inject::is_launcher(root, exe) {
        Some(Target::Launcher)
    } else {
        None
    }
}

unsafe extern "system" fn create(
    token: HANDLE,
    app: PCWSTR,
    cmd: PWSTR,
    pa: *const c_void,
    ta: *const c_void,
    inherit: BOOL,
    flags: PROCESS_CREATION_FLAGS,
    env: *const c_void,
    cwd: PCWSTR,
    si: *const STARTUPINFOW,
    pi: *mut PROCESS_INFORMATION,
    new_token: *mut HANDLE,
) -> BOOL {
    let hook = HOOK.get().expect("CreateProcessInternalW hook installed before enable");
    let wanted_suspended = flags.contains(CREATE_SUSPENDED);
    let ok = hook.call(token, app, cmd, pa, ta, inherit, flags | CREATE_SUSPENDED, env, cwd, si, pi, new_token);
    if !ok.as_bool() || pi.is_null() {
        return ok;
    }
    let p = &*pi;
    if let (Some(paths), Some(exe)) = (PATHS.get(), inject::image_path(p.hProcess)) {
        let what = match classify(&paths.root, &exe) {
            Some(Target::Phoenix) if paths.core.is_file() => Some(("Evi", &paths.core)),
            Some(Target::Launcher) if paths.chain.is_file() => Some(("the chain", &paths.chain)),
            _ => None,
        };
        if let Some((label, dll)) = what {
            let put = if *dll == paths.core { guard::load(p, dll, &exe) } else { inject::queue_dll(p.hProcess, p.hThread, dll) };
            match put {
                Ok(()) => inject::log(&format!(
                    "starter: {} starts {} (pid {}) with {label}",
                    paths.self_name,
                    exe.display(),
                    p.dwProcessId
                )),
                Err(e) => inject::log(&format!(
                    "starter: can't load {label} into {} ({e}); it starts without",
                    exe.display()
                )),
            }
        }
    }
    if !wanted_suspended {
        ResumeThread(p.hThread);
    }
    ok
}

pub unsafe fn install() -> Result<(), String> {
    if HOOK.get().is_some() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let Some(root) = discord_root_from_exe(&exe) else {
        return Ok(());
    };
    let core = crate::sys::own_path().ok_or("no evi_core path")?;
    let chain = core.with_file_name("evi_chain.dll");
    let self_name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let _ = PATHS.set(Paths { root, core, chain, self_name });
    let kb = GetModuleHandleW(w!("kernelbase.dll")).map_err(|e| e.to_string())?;
    let f = GetProcAddress(kb, s!("CreateProcessInternalW")).ok_or("KernelBase has no CreateProcessInternalW")?;
    let target: CreateFn = std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateFn>(f);
    let d = GenericDetour::<CreateFn>::new(target, create).map_err(|e| e.to_string())?;
    let _ = HOOK.set(d);
    HOOK.get().unwrap().enable().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_discord_root_only_from_phoenix_exe() {
        let phoenix = Path::new(r"C:\Users\Test\AppData\Local\Discord\phoenix-2.0.101989\Discord.exe");
        assert_eq!(
            discord_root_from_exe(phoenix),
            Some(PathBuf::from(r"C:\Users\Test\AppData\Local\Discord"))
        );
        let launcher = Path::new(r"C:\Users\Test\AppData\Local\Discord\Discord.exe");
        assert_eq!(discord_root_from_exe(launcher), None);
        let app = Path::new(r"C:\Users\Test\AppData\Local\Discord\app-1.0.9275\Discord.exe");
        assert_eq!(discord_root_from_exe(app), None);
        let helper = Path::new(r"C:\Users\Test\AppData\Local\Discord\phoenix-2.0.101989\discord_media.exe");
        assert_eq!(discord_root_from_exe(helper), None);
    }

    #[test]
    fn classifies_only_phoenix_and_launchers() {
        let root = Path::new(r"C:\Users\Test\AppData\Local\Discord");
        assert_eq!(classify(root, Path::new(r"C:\Users\Test\AppData\Local\Discord\phoenix-2.0.101989\Discord.exe")), Some(Target::Phoenix));
        assert_eq!(classify(root, Path::new(r"C:\Users\Test\AppData\Local\Discord\phoenix-2.0.102000\discord.exe")), Some(Target::Phoenix));
        assert_eq!(classify(root, Path::new(r"C:\Users\Test\AppData\Local\Discord\Discord.exe")), Some(Target::Launcher));
        assert_eq!(classify(root, Path::new(r"C:\Users\Test\AppData\Local\Discord\Update.exe")), Some(Target::Launcher));
        assert_eq!(classify(root, Path::new(r"C:\Users\Test\AppData\Local\Discord\updater_bootstrap.exe")), Some(Target::Launcher));

        // Ignored processes
        for ignored in [
            r"C:\Users\Test\AppData\Local\Discord\phoenix-2.0.101989\discord_media.exe",
            r"C:\Users\Test\AppData\Local\Discord\phoenix-2.0.101989\Discord Helper (Crash Handler).exe",
            r"C:\Users\Test\AppData\Local\Discord\phoenix-2.0.101989\DiscordHookHelper64.exe",
            r"C:\Users\Test\AppData\Local\Discord\phoenix-2.0.101989\modules\discord_clips-0\discord_clips\discord_clips.exe",
            r"C:\Users\Test\AppData\Local\Discord\app-1.0.9275\Discord.exe",
            r"C:\Users\Test\AppData\Local\Discord\phoenix\Discord.exe",
            r"C:\Users\Test\AppData\Local\Evi\phoenix\evi_starter.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Windows\System32\cmd.exe",
        ] {
            assert_eq!(classify(root, Path::new(ignored)), None, "{ignored} should be ignored");
        }
    }
}
