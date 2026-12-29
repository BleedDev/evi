//! evi_chain.dll: goes into Discord's launcher (the starter loads it there), and loads Evi into the
//! Phoenix that launcher starts, before Phoenix runs any of its own code.
//!
//! Discord's launcher (`%LOCALAPPDATA%\Discord\Discord.exe`, or `Update.exe` at sign-in) picks what
//! to run itself: the app or Phoenix, which version, a staged update. evi_chain doesn't guess any of
//! that; it watches the processes the launcher makes (KernelBase's CreateProcessInternalW, which
//! every way of starting a process goes through) and:
//! - Phoenix (`<Discord>\phoenix-*\Discord.exe`): made suspended, evi_core.dll (next to this DLL)
//!   is queued to load on its first thread, then it runs. Not when it just crashed there twice in a
//!   row (evi_shared's guard.rs).
//! - Another of Discord's launchers (an .exe right in `<Discord>`): the same with evi_chain.dll, so
//!   it's followed too.
//! - Anything else (the Electron app, its helpers): left alone.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::OnceLock;

use evi_shared::guard;
use evi_shared::inject::{self, log};
use retour::GenericDetour;
use windows::core::{s, w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{ResumeThread, CREATE_SUSPENDED, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW};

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

/// Filled before the hook goes on: another of the launcher's threads can start a process right then
static HOOK: OnceLock<GenericDetour<CreateFn>> = OnceLock::new();
/// (this DLL, evi_core.dll next to it, Discord's folder: this launcher's own)
static PATHS: OnceLock<(PathBuf, PathBuf, PathBuf)> = OnceLock::new();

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
    // Always there: install fills it before the hook goes on
    let Some(hook) = HOOK.get() else { return BOOL(0) };
    let wanted_suspended = flags.contains(CREATE_SUSPENDED);
    let ok = hook.call(token, app, cmd, pa, ta, inherit, flags | CREATE_SUSPENDED, env, cwd, si, pi, new_token);
    if !ok.as_bool() || pi.is_null() {
        return ok;
    }
    let p = &*pi;
    if let (Some((me, core, root)), Some(exe)) = (PATHS.get(), inject::image_path(p.hProcess)) {
        let what = if inject::is_phoenix(root, &exe) {
            Some(("Evi", core))
        } else if inject::is_launcher(root, &exe) {
            Some(("the chain", me))
        } else {
            None
        };
        if let Some((label, dll)) = what {
            let put = if dll == core { guard::load(p, core, &exe) } else { inject::queue_dll(p.hProcess, p.hThread, dll) };
            match put {
                Ok(()) => log(&format!("starter: {} starts {} (pid {}) with {label}", self_name(), exe.display(), p.dwProcessId)),
                Err(e) => log(&format!("starter: can't load {label} into {} ({e}); it starts without", exe.display())),
            }
        }
    }
    if !wanted_suspended {
        ResumeThread(p.hThread);
    }
    ok
}

fn self_name() -> String {
    std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default()
}

unsafe fn install(module: HMODULE) -> Result<(), String> {
    let mut buf = vec![0u16; 1024];
    let n = GetModuleFileNameW(module, &mut buf) as usize;
    let me = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    let core = me.with_file_name("evi_core.dll");
    let root = std::env::current_exe().map_err(|e| e.to_string())?.parent().ok_or("no folder")?.to_path_buf();
    let _ = PATHS.set((me, core, root));
    let kb = GetModuleHandleW(w!("kernelbase.dll")).map_err(|e| e.to_string())?;
    let f = GetProcAddress(kb, s!("CreateProcessInternalW")).ok_or("KernelBase has no CreateProcessInternalW")?;
    let d = GenericDetour::<CreateFn>::new(std::mem::transmute::<_, CreateFn>(f), create).map_err(|e| e.to_string())?;
    HOOK.set(d).map_err(|_| "the hook is already in")?;
    HOOK.get().ok_or("the hook wasn't kept")?.enable().map_err(|e| e.to_string())
}

#[no_mangle]
#[allow(non_snake_case)]
extern "system" fn DllMain(module: HMODULE, reason: u32, _r: *mut c_void) -> BOOL {
    if reason == 1 {
        if let Err(e) = unsafe { install(module) } {
            log(&format!("starter: can't follow {}: {e}", self_name()));
        }
    }
    true.into()
}
