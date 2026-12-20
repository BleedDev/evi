//! Loading a DLL into a process that was just made suspended, before any of its own code runs:
//! LoadLibraryW queued as an APC on its first thread runs as the loader finishes the process's
//! imports, before its entry point (an "early-bird" APC). Shared by the starter and evi_chain.

use std::ffi::c_void;
use std::path::Path;

use windows::core::s;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows::Win32::System::Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};
use windows::Win32::System::Threading::QueueUserAPC;

/// Queues LoadLibraryW(dll) on the suspended `thread` of `process`
pub unsafe fn queue_dll(process: HANDLE, thread: HANDLE, dll: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = dll.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let bytes = path.len() * 2;
    let mem = VirtualAllocEx(process, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if mem.is_null() {
        return Err("VirtualAllocEx failed".into());
    }
    WriteProcessMemory(process, mem, path.as_ptr() as *const c_void, bytes, None).map_err(|e| format!("WriteProcessMemory: {e}"))?;
    // kernel32 is at the same address in every process of a boot
    let k32 = GetModuleHandleA(s!("kernel32.dll")).map_err(|e| e.to_string())?;
    let load = GetProcAddress(k32, s!("LoadLibraryW")).ok_or("no LoadLibraryW")?;
    if QueueUserAPC(Some(std::mem::transmute(load)), thread, mem as usize) == 0 {
        return Err("QueueUserAPC failed".into());
    }
    Ok(())
}

/// The full path of a process's image
pub unsafe fn image_path(process: HANDLE) -> Option<std::path::PathBuf> {
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{QueryFullProcessImageNameW, PROCESS_NAME_WIN32};
    let mut buf = vec![0u16; 1024];
    let mut n = buf.len() as u32;
    QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).ok()?;
    Some(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
}

/// Discord's Phoenix: `<Discord>\phoenix-<version>\Discord.exe`, where `<Discord>` is the folder of
/// Discord's launcher (`root`)
pub fn is_phoenix(root: &Path, exe: &Path) -> bool {
    let name_ok = exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Discord.exe"));
    let dir = exe.parent();
    let in_phoenix = dir.and_then(|d| d.file_name()).and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().starts_with("phoenix-"));
    let under_root = dir.and_then(|d| d.parent()).is_some_and(|p| same_dir(p, root));
    name_ok && in_phoenix && under_root
}

/// One of Discord's launchers: an .exe right in `<Discord>` (Discord.exe, Update.exe, updater_bootstrap.exe)
pub fn is_launcher(root: &Path, exe: &Path) -> bool {
    exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) && exe.parent().is_some_and(|p| same_dir(p, root))
}

pub fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_ascii_lowercase();
    norm(a) == norm(b)
}

/// Appends a line to Evi's log (%TEMP%\evi_phoenix.log)
pub fn log(line: &str) {
    use std::io::Write;
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(std::env::temp_dir().join("evi_phoenix.log")) {
        let _ = writeln!(f, "[{ms}] {line}");
    }
}
