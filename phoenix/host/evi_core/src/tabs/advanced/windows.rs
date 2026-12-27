//! What the Advanced tabs read from Windows and from Phoenix's Discord.exe.

use std::path::PathBuf;

use windows::Win32::Foundation::{FILETIME, HANDLE, HMODULE};

use super::{log_line, log_path, read_tail, Health, Measured, NativePatch, Patches, Ui};

/// What `layer` is, for people: under the heading, and its row's name
pub(super) const LAYER: (&str, &str) = ("What Phoenix uses right now. Evi's pages draw into a layer of their own, which takes graphics memory while Phoenix is open.", "Evi's page layer (graphics)");

/// Where Evi's log is, for people
pub(super) const LOG_AT: &str = "in your temp folder";

/// Phoenix's Discord.exe as mapped in this process (Phoenix itself, or the preview's copy)
pub(super) fn image() -> Option<crate::scan::Image> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let h = unsafe { GetModuleHandleW(windows::core::w!("Discord.exe")) }.ok()?;
    unsafe { crate::scan::Image::at(h.0 as usize) }.ok()
}

/// How many of Phoenix's colour values in memory differ from its Discord.exe on disk: what the
/// launcher's theme changed before Phoenix started.
pub(super) fn theme_changes() -> Result<usize, String> {
    use std::io::{Read, Seek, SeekFrom};
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
    unsafe {
        let img = image().ok_or("Phoenix's image isn't loaded here")?;
        let start = img.find_rdata(b"{\n  \"name\": \"Mana\"").ok_or("Phoenix has no colour themes in this build")?;
        let mem = std::slice::from_raw_parts(start as *const u8, 1 << 20);
        let end = mem.windows(2).position(|w| w == b"\n}").ok_or("Phoenix's colour themes have no end")? + 2;
        let mem = &mem[..end];
        let mut name = [0u16; 1024];
        let n = GetModuleFileNameW(HMODULE(img.base as _), &mut name) as usize;
        let path = PathBuf::from(String::from_utf16_lossy(&name[..n]));
        // Its address in memory, as an offset in the file (the PE section table)
        let rva = start - img.base;
        let rd32 = |o: usize| std::ptr::read_unaligned((img.base + o) as *const u32) as usize;
        let rd16 = |o: usize| std::ptr::read_unaligned((img.base + o) as *const u16) as usize;
        let pe = rd32(0x3c);
        let (nsec, opt) = (rd16(pe + 6), rd16(pe + 20));
        let mut offset = None;
        for i in 0..nsec {
            let s = pe + 24 + opt + 40 * i;
            let (vsize, va, raw) = (rd32(s + 8), rd32(s + 12), rd32(s + 20));
            if rva >= va && rva < va + vsize {
                offset = Some(raw + rva - va);
            }
        }
        let offset = offset.ok_or("Phoenix's colour themes aren't in a section")?;
        let mut f = std::fs::File::open(&path).map_err(|e| format!("Couldn't open {}: {e}", path.display()))?;
        f.seek(SeekFrom::Start(offset as u64)).map_err(|e| e.to_string())?;
        let mut disk = vec![0u8; mem.len()];
        f.read_exact(&mut disk).map_err(|e| e.to_string())?;
        Ok(mem.split(|&b| b == b'\n').zip(disk.split(|&b| b == b'\n')).filter(|(a, b)| a != b).count())
    }
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationThread(thread: HANDLE, class: u32, info: *mut core::ffi::c_void, len: u32, ret: *mut u32) -> i32;
}

/// Evi's own module in this process: (base, size)
fn evi_module() -> Option<(usize, usize)> {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
    use windows::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut h = HMODULE::default();
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            windows::core::PCWSTR(evi_module as *const () as *const u16),
            &mut h,
        )
        .ok()?;
        let mut mi = MODULEINFO::default();
        GetModuleInformation(GetCurrentProcess(), h, &mut mi, std::mem::size_of::<MODULEINFO>() as u32).ok()?;
        Some((mi.lpBaseOfDll as usize, mi.SizeOfImage as usize))
    }
}

/// CPU time of every thread started in Evi's module (its render, pages and network
/// threads), and how many there are
fn evi_threads_cpu(module: (usize, usize)) -> (u64, usize) {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetThreadTimes, OpenThread, THREAD_QUERY_INFORMATION};
    let mut total = 0;
    let mut count = 0;
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return (0, 0) };
        let pid = GetCurrentProcessId();
        let mut e = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut ok = Thread32First(snap, &mut e).is_ok();
        while ok {
            if e.th32OwnerProcessID == pid {
                if let Ok(t) = OpenThread(THREAD_QUERY_INFORMATION, false, e.th32ThreadID) {
                    let mut start: usize = 0;
                    let st = NtQueryInformationThread(t, 9, &mut start as *mut usize as *mut _, std::mem::size_of::<usize>() as u32, std::ptr::null_mut());
                    if st == 0 && start >= module.0 && start < module.0 + module.1 {
                        let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
                        if GetThreadTimes(t, &mut c, &mut x, &mut k, &mut u).is_ok() {
                            total += ft(k) + ft(u);
                            count += 1;
                        }
                    }
                    let _ = windows::Win32::Foundation::CloseHandle(t);
                }
            }
            ok = Thread32Next(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    (total, count)
}

pub(super) fn measure() -> Measured {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    static MODULE: std::sync::OnceLock<Option<(usize, usize)>> = std::sync::OnceLock::new();
    let mut out = Measured::default();
    unsafe {
        let mut m = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, m.cb).is_ok() {
            out.working = m.WorkingSetSize as u64;
            out.private = m.PrivateUsage as u64;
            out.peak = m.PeakWorkingSetSize as u64;
        }
        let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        if GetProcessTimes(GetCurrentProcess(), &mut c, &mut x, &mut k, &mut u).is_ok() {
            out.phoenix = ft(k) + ft(u);
        }
    }
    (out.evi, out.evi_threads) = MODULE.get_or_init(evi_module).map_or((0, 0), evi_threads_cpu);
    out
}

/// Evi's layer is as big as the window it draws in (render.rs resizes it to the client area)
pub(super) fn layer() -> Option<u64> {
    crate::pages::open().map(|o| {
        let (w, h) = crate::comp::client_size(o.hwnd);
        2 * 4 * w as u64 * h as u64
    })
}

impl Ui {
    pub(super) fn adv_read_patches(&mut self, recheck_theme: bool) -> Patches {
        let text = read_tail(&log_path(), 512 * 1024).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter_map(log_line).map(|(_, m)| m).collect();
        // This run of Phoenix: from Evi's last start
        let start = lines.iter().rposition(|m| m.starts_with("evi_core ") && m.ends_with(" loaded"));
        let session: Vec<&str> = start.map_or(Vec::new(), |s| lines[s..].to_vec());
        let has = |p: &str| session.iter().any(|m| m.starts_with(p));
        let last = |p: &str| session.iter().rev().find(|m| m.starts_with(p)).map(|m| m[p.len()..].to_string());
        let any = !session.is_empty();
        let mut rows = Vec::new();
        let mut push = |name: &'static str, key: &'static str, what: String, health: Health, hint: Option<String>, detail: Option<String>, error: Option<String>| {
            rows.push(NativePatch { number: rows.len() + 1, name, key, what, health, hint, detail, error });
        };
        let waiting = |hint: &str| (Health::Waiting, Some(hint.to_string()));

        // 1. The settings section (lib.rs install)
        let section_failed = last("settings section skipped: ");
        let found = last("found everything in ").map(|s| {
            let ms = s.split(' ').next().unwrap_or("?").to_string();
            let pick = |k: &str| s.split(&format!("{k} ")).nth(1).and_then(|r| r.split([',', ' ']).next()).map(|v| format!("{k} {v}"));
            let parts: Vec<String> = ["label", "visible", "sidebar"].iter().filter_map(|k| pick(k)).collect();
            format!("{} \u{b7} found in {ms} ms", parts.join(" \u{b7} "))
        });
        let (h, hint, err) = if let Some(e) = section_failed.clone() {
            (Health::Failed, Some("Phoenix changed the code Evi looks for. Its settings work as usual, without Evi's section.".into()), Some(e))
        } else if has("Evi section added above Billing") || has("settings section ready") {
            (Health::Applied, None, None)
        } else {
            (Health::NotApplied, any.then(|| "Evi hasn't added its section in this run yet.".to_string()), None)
        };
        push("Evi settings section", "hooks", "label() \u{b7} is_visible() \u{b7} the sidebar list builder".into(), h, hint, found.filter(|_| h == Health::Applied), err);

        // 2. Row icons
        let icons = crate::EVI_ICON_NAMES.join(" \u{b7} ");
        let (h, hint, detail, err) = if let Some(e) = last("row icons skipped: ") {
            (Health::Failed, Some("Evi's rows show without their icons.".into()), None, Some(e))
        } else if let Some(s) = last("row icons set in ") {
            let tables = s.split(' ').next().unwrap_or("?").to_string();
            let ids = s.split(": ").nth(1).unwrap_or("").trim_matches(['[', ']']).to_string();
            (Health::Applied, None, Some(format!("Icons {ids} in {tables} tables")), None)
        } else if section_failed.is_some() {
            (Health::NotApplied, Some("They come with the settings section.".into()), None, None)
        } else {
            (Health::NotApplied, None, None, None)
        };
        push("Row icons", "writes", icons, h, hint, detail, err);

        // 3. The composition layer (comp.rs)
        let comp_err = last("pages: can't draw in Phoenix's windows: ")
            .or_else(|| last("composition: couldn't add Evi's layer: "))
            .or_else(|| session.iter().rev().find(|m| m.starts_with("composition: can't hook vtable slot")).map(|m| m.to_string()));
        let layer = last("composition: Evi's layer is on window ");
        let (h, hint, detail, err) = if let Some(l) = layer.clone() {
            let (win, size) = l.split_once(' ').unwrap_or((&l, ""));
            (Health::Applied, None, Some(format!("Window {win} \u{b7} {}", size.trim_matches(['(', ')']))), None)
        } else if let Some(e) = comp_err.clone() {
            (Health::Failed, Some("Evi's pages can't show in Phoenix's window.".into()), None, Some(e))
        } else if has("composition: watching ") {
            let (h, hint) = waiting("Evi adds it when Phoenix sets up its window.");
            (h, hint, None, None)
        } else {
            (Health::NotApplied, any.then(|| "Evi loaded after Phoenix set up its window. Start Phoenix with Evi's launcher.".to_string()), None, None)
        };
        push("Composition layer for Evi's pages", "hooks", "DCompositionCreateDevice \u{2192} CreateTargetForHwnd \u{2192} SetRoot".into(), h, hint, detail, err);

        // 4. Input over the pages (render.rs)
        let (h, hint, err) = if let Some(e) = last("pages: render thread stopped: ") {
            (Health::Failed, Some("Evi's pages stopped drawing.".into()), Some(e))
        } else if has("pages: listening to the mouse over Evi's pages") {
            (Health::Applied, None, None)
        } else {
            let (h, hint) = waiting("Evi takes the mouse over its page the first time one opens.");
            (h, hint, None)
        };
        push("Input over Evi's pages", "hooks", "Phoenix's window procedure".into(), h, hint, None, err);

        // 5. Page detection (pages.rs): while this tab shows, it works
        let open = crate::pages::open();
        let (h, hint, detail, err) = if let Some(e) = last("settings: Phoenix won't say which page it shows: ").or_else(|| last("pages: no drawing in GPUI's frame: ")) {
            (Health::Failed, Some("Evi can't tell when one of its pages is open.".into()), None, Some(e))
        } else if let Some(o) = open {
            (Health::Applied, None, Some(format!("Open now: {}", o.page)), None)
        } else {
            let (h, hint) = waiting("Evi reads Phoenix's settings while they're open.");
            (h, hint, None, None)
        };
        push("Page detection", "reads", "Phoenix's settings header and its frames".into(), h, hint, detail, err);

        // 6. Fonts (paint.rs)
        let fonts = last("pages: ").and(session.iter().rev().find(|m| m.starts_with("pages: ") && m.contains(" of Discord's fonts loaded")).map(|m| m.to_string()));
        let (h, hint, detail, err) = if let Some(e) = last("pages: fonts: ") {
            (Health::Failed, Some("Evi's pages use Segoe UI and Consolas instead.".into()), None, Some(e))
        } else if let Some(f) = fonts {
            let n: usize = f.trim_start_matches("pages: ").split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
            if n > 0 {
                (Health::Applied, None, Some(format!("{n} fonts")), None)
            } else {
                (Health::NotApplied, Some("Phoenix's image had no fonts Evi knows, so its pages use Segoe UI.".into()), None, None)
            }
        } else {
            let (h, hint) = waiting("They load when Evi first draws a page.");
            (h, hint, None, None)
        };
        push("Discord's fonts", "reads", "gg sans \u{b7} gg mono from Phoenix's image".into(), h, hint, detail, err);

        // 7. The theme (the launcher, before Phoenix starts)
        let sources = self.adv_theme_sources();
        let (h, hint, detail, err) = if sources.is_empty() {
            (Health::Off, Some("No theme or Quick CSS is on, so Phoenix keeps its own colours.".into()), None, None)
        } else {
            if recheck_theme || self.tabs.advanced.theme.is_none() {
                self.tabs.advanced.theme = Some(theme_changes());
            }
            let from = format!("From {}", sources.join(" + "));
            match self.tabs.advanced.theme.clone().unwrap() {
                Ok(n) if n > 0 => (Health::Applied, None, Some(format!("{from} \u{b7} {n} colours changed")), None),
                Ok(_) => (Health::NotApplied, Some("Phoenix started without Evi's launcher, so it has its own colours.".into()), Some(from), None),
                Err(e) => (Health::NotApplied, Some(format!("Couldn't compare Phoenix's colours: {e}")), Some(from), None),
            }
        };
        push("Theme", "rewrites", "themes/mana.json in Phoenix's memory, before it starts".into(), h, hint, detail, err);

        rows.sort_by_key(|r| r.health.order());
        Patches { rows, session: any }
    }
}
