//! Phoenix's own colours: read from its program, and rewritten there and in the tables it keeps.

use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use super::{apply_css, sheets, THEMES};
#[cfg(not(windows))]
use crate::absent::{backdrop, glass};
#[cfg(windows)]
use crate::{backdrop, glass};
use crate::log;
#[cfg(not(target_os = "macos"))]
use memory::unlock;
use memory::{read, writable, write};

/// Where mana.json starts
const MANA: &[u8] = b"{\n  \"name\": \"Mana\",\n  \"author\": \"Discord\"";

struct Mana {
    /// The file in Phoenix's read-only data, and its length
    at: usize,
    len: usize,
    names: Vec<String>,
    /// Each theme's colours as Phoenix has them (0xRRGGBBAA), and where each one's 8 hex digits are
    original: Vec<Vec<u32>>,
    spots: Vec<Vec<usize>>,
}

static FILE: OnceLock<Mana> = OnceLock::new();
/// What Phoenix's tables hold now
static NOW: Mutex<Option<Vec<Vec<u32>>>> = Mutex::new(None);

/// mana.json in Phoenix's read-only data, read
unsafe fn file(img: &crate::scan::Image) -> Option<&'static Mana> {
    if let Some(m) = FILE.get() {
        return Some(m);
    }
    let at = img.find_rdata(MANA)?;
    // At most the rest of its section: the file ends at its own closing brace
    let max = img.rdata_left(at).min(4 << 20);
    let bytes = std::slice::from_raw_parts(at as *const u8, max);
    let mut it = serde_json::Deserializer::from_slice(bytes).into_iter::<Value>();
    let v = it.next()?.ok()?;
    let len = it.byte_offset();
    let themes = v.get("themes")?.as_array()?;
    let ids: Vec<&str> = themes.iter().filter_map(|t| t.get("id")?.as_str()).collect();
    if ids != THEMES {
        log(&format!("themes: Phoenix's themes are {ids:?}, not the four Evi knows"));
        return None;
    }
    let names: Vec<String> = themes[0].get("colors")?.as_object()?.keys().cloned().collect();
    let text = std::str::from_utf8(&bytes[..len]).ok()?;
    let mut original = Vec::new();
    let mut spots = Vec::new();
    let mut from = 0;
    for t in themes {
        let colors = t.get("colors")?.as_object()?;
        let keys: Vec<&String> = colors.keys().collect();
        if keys.len() != names.len() || keys.iter().zip(&names).any(|(a, b)| *a != b) {
            return None;
        }
        // This theme's block in the text, then each token's value in it, in order
        let id = format!("\"id\": \"{}\"", t.get("id")?.as_str()?);
        let start = from + text[from..].find(&id)?;
        let mut pos = start + text[start..].find("\"colors\": {")?;
        let mut vals = Vec::new();
        let mut at_list = Vec::new();
        for k in &names {
            let key = format!("\"{k}\": \"#");
            pos += text[pos..].find(&key)? + key.len();
            let hex = text.get(pos..pos + 8)?;
            vals.push(u32::from_str_radix(hex, 16).ok()?);
            at_list.push(at + pos);
        }
        from = pos;
        original.push(vals);
        spots.push(at_list);
    }
    let _ = FILE.set(Mana { at, len, names, original, spots });
    FILE.get()
}

#[cfg(not(target_os = "macos"))]
unsafe fn write_file(m: &Mana, colours: &[Vec<u32>]) -> Result<(), String> {
    unlock(m.at, m.len, || {
        for (t, list) in m.spots.iter().enumerate() {
            for (i, &spot) in list.iter().enumerate() {
                let hex = format!("{:08x}", colours[t][i]);
                std::ptr::copy_nonoverlapping(hex.as_ptr(), spot as *mut u8, 8);
            }
        }
    })
}

/// Phoenix's colours with the themes on, and the panels see-through over a wallpaper
/// (kept without the wallpaper too: settings and Evi's pages stay solid, glass.rs and `solid`)
fn compute(m: &Mana, sheets: &[String], early: bool) -> (Vec<Vec<u32>>, [usize; 4], [usize; 4], usize) {
    let (mut now, set, follow) = apply_css(&m.names, &m.original, sheets);
    // From DllMain Phoenix's frame isn't made yet: it has its alpha, or gets it when a wallpaper is on
    let clear = if early { glass::ready() } else { backdrop::under_panels() };
    let solid = now.clone();
    let panels = match backdrop::wall().filter(|_| clear) {
        Some(w) => backdrop::see_through(&m.names, &mut now, &w),
        None => 0,
    };
    glass::colours(&m.names, &now, &solid, panels > 0);
    *PANELS_SOLID.lock().unwrap_or_else(|e| e.into_inner()) = if panels > 0 { solid } else { Vec::new() };
    (now, set, follow, panels)
}

/// Phoenix's colours without the wallpaper, while its panels are see-through
static PANELS_SOLID: Mutex<Vec<Vec<u32>>> = Mutex::new(Vec::new());

/// The panels' colours in a theme as they are without a wallpaper: Evi's pages are drawn with those, as
/// settings around them is solid too. (token, 0xRRGGBBAA)
pub fn solid(theme: &str) -> Vec<(String, u32)> {
    let g = PANELS_SOLID.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(m), Some(t)) = (FILE.get(), THEMES.iter().position(|x| *x == theme).and_then(|t| g.get(t))) else { return Vec::new() };
    let names = backdrop::PANELS.iter().flat_map(|p| p.1);
    names.filter_map(|n| Some((n.to_string(), t[m.names.iter().position(|x| x == n)?]))).collect()
}

/// The theme's frame colour as Phoenix shows it now (the wallpaper's dim takes it), 0-1
#[cfg(windows)]
pub fn frame_colour() -> [f32; 3] {
    let theme = crate::paint::appearance().0;
    let t = THEMES.iter().position(|x| *x == theme).unwrap_or(0);
    let v = FILE.get().and_then(|m| {
        let i = m.names.iter().position(|n| n == "app-frame-background")?;
        NOW.lock().ok()?.as_ref().map(|now| now[t][i])
    });
    let v = v.unwrap_or(0x000000ff);
    [(v >> 24) as f32 / 255.0, ((v >> 16) & 0xff) as f32 / 255.0, ((v >> 8) & 0xff) as f32 / 255.0]
}

#[cfg(any(test, not(target_os = "macos")))]
/// What Phoenix's settings window can be painted with. In any two themes these differ
const SETTINGS_WINDOW: [&str; 5] = ["background-base-low", "background-base-lower", "background-base-lowest", "app-frame-background", "modal-background"];

#[cfg(any(test, not(target_os = "macos")))]
/// The theme whose settings window has this colour (0xRRGGBB, give or take a rounding). `shown`
/// stays when it's one of them: a theme's CSS can make them alike
fn painted_in(names: &[String], now: &[Vec<u32>], rgb: u32, shown: Option<usize>) -> Option<usize> {
    let near = |v: u32| [24, 16, 8].iter().zip([16, 8, 0]).all(|(a, b)| ((v >> a) & 0xff).abs_diff((rgb >> b) & 0xff) <= 1);
    let spots: Vec<usize> = SETTINGS_WINDOW.iter().filter_map(|w| names.iter().position(|n| n == w)).collect();
    let has = |t: &usize| spots.iter().any(|&i| now[*t].get(i).is_some_and(|&v| near(v)));
    shown.filter(has).or_else(|| (0..now.len()).find(has))
}

#[cfg(not(target_os = "macos"))]
/// Phoenix drew its settings window in this colour (its UI thread, each frame: only a new colour is
/// looked up, and no lock is waited for)
pub fn settings_painted(rgb: u32) {
    static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
    if SEEN.load(std::sync::atomic::Ordering::Relaxed) == rgb {
        return;
    }
    let (Some(m), Ok(now)) = (FILE.get(), NOW.try_lock()) else { return };
    let Some(now) = now.as_ref() else { return };
    SEEN.store(rgb, std::sync::atomic::Ordering::Relaxed);
    if let Some(t) = painted_in(&m.names, now, rgb, crate::paint::drawn_theme()) {
        crate::paint::theme_drawn(t);
    }
}

/// For probe.rs: Phoenix's colours are found and read
pub unsafe fn check(img: &crate::scan::Image) -> Result<(), String> {
    let m = file(img).ok_or("themes/mana.json wasn't found or isn't as Evi knows it")?;
    let (_, set, follow) = apply_css(&m.names, &m.original, &sheets(&crate::data::dir()));
    log(&format!("themes: {} colours in each of {:?}; the themes on now set {set:?} (+{follow:?})", m.names.len(), THEMES));
    Ok(())
}

#[cfg(not(target_os = "macos"))]
/// From DllMain (Linux: as the library is loaded), before Phoenix reads its themes: the themes switched on go in as Phoenix's colours
pub unsafe fn early(img: &crate::scan::Image) {
    let t = std::time::Instant::now();
    let m = match crate::pulls::hook(img, "themes", || file(img).ok_or("Phoenix's colours (themes/mana.json) weren't found".to_string())) {
        Ok(m) => m,
        Err(e) => {
            log(&format!("themes: {e}; themes don't apply"));
            return;
        }
    };
    let sheets = sheets(&crate::data::dir());
    let (now, set, follow, panels) = compute(m, &sheets, true);
    glass::clear(panels > 0);
    if now != m.original {
        if let Err(e) = write_file(m, &now) {
            log(&format!("themes: couldn't write Phoenix's colours: {e}"));
            return;
        }
    }
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
    log(&format!(
        "themes: {} stylesheets on; Phoenix's colours set {:?} (+{:?} that looked the same) for {:?}, {panels} panels see-through for a wallpaper, in {} ms",
        sheets.len(),
        set,
        follow,
        THEMES,
        t.elapsed().as_millis()
    ));
}

/// The table at `at`, rewritten to `to` if all of it is `from` (`table`: room to read it into)
fn rewrite_table(at: usize, from: &[u32], to: &[u32], table: &mut [u32]) -> bool {
    let bytes = from.len() * 4;
    read(at, table, bytes) == bytes && *table == *from && write(at, to)
}

/// Every table holding `from` (all of it) but Evi's own at `ours`, each rewritten to `to`: (theme, where)
fn rewrite_tables(from: &[Vec<u32>], to: &[Vec<u32>], ours: &[usize]) -> Vec<(usize, usize)> {
    let n = from[0].len();
    let bytes = n * 4;
    let heads: Vec<[u32; 4]> = from.iter().map(|t| [t[0], t[1], t[2], t[3]]).collect();
    let mut done = Vec::new();
    const CHUNK: usize = 4 << 20;
    let mut buf = vec![0u32; (CHUNK + bytes) / 4 + 1];
    let mut table = vec![0u32; n];
    let reading = buf.as_ptr() as usize..buf.as_ptr() as usize + buf.len() * 4;
    for (base, size) in writable() {
        let mut off = 0;
        while off < size {
            let want = (size - off).min(CHUNK + bytes);
            let got = read(base + off, &mut buf, want);
            if got < 16 {
                off += CHUNK;
                continue;
            }
            let words = &buf[..got / 4];
            let last = words.len().saturating_sub(3).min(CHUNK / 4);
            for w in 0..last {
                // (themes can begin alike: darker and midnight do)
                let begins = |t: &usize| heads[*t].iter().zip(&words[w..]).all(|(a, b)| a == b);
                for t in (0..heads.len()).filter(begins) {
                    let at = base + off + w * 4;
                    if !ours.contains(&at) && !reading.contains(&at) && to[t] != from[t] && rewrite_table(at, &from[t], &to[t], &mut table) {
                        done.push((t, at));
                        break;
                    }
                }
            }
            off += CHUNK;
        }
    }
    done
}

/// One at a time; and where Phoenix's tables were the last time: (theme, where)
static TABLES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Themes or Quick CSS changed: Phoenix's colours follow, now (on a worker thread)
pub fn refresh() {
    std::thread::spawn(|| {
        let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(m) = FILE.get() else { return };
        let Some(was) = NOW.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return };
        let t = std::time::Instant::now();
        let sheets = sheets(&crate::data::dir());
        let (now, set, _, panels) = compute(m, &sheets, false);
        if panels > 0 {
            glass::clear(true);
        }
        // The wallpaper draws again either way (its picture, crop or dim may be what changed): under the
        // panels before they're see-through, and gone only after they're solid
        if backdrop::wall().is_some() {
            backdrop::refresh();
        }
        if now == was {
            return backdrop::refresh();
        }
        // (the Mac: `when_ready`)
        #[cfg(not(target_os = "macos"))]
        if let Err(e) = unsafe { write_file(m, &now) } {
            log(&format!("themes: couldn't write Phoenix's colours: {e}"));
        }
        // Where they were first, so settings opens solid at once; then all of Phoenix's memory, for new
        // ones. Never Evi's own: `original` is what the panels go solid with
        let mut table = vec![0u32; m.names.len()];
        tables.retain(|&(t, at)| rewrite_table(at, &was[t], &now[t], &mut table));
        let known = tables.len();
        let old = NOW.lock().unwrap_or_else(|e| e.into_inner()).replace(now.clone());
        let show = || {
            crate::paint::recolour();
            crate::render::wake();
            crate::colours::repaint();
        };
        if known > 0 {
            show();
        }
        let first = t.elapsed().as_millis();
        // (NOW's stay where they are: only this, one at a time, puts others there)
        let ours: Vec<usize> = [&m.original, &was, &now].into_iter().chain(&old).chain(NOW.lock().unwrap_or_else(|e| e.into_inner()).as_ref()).flatten().map(|t| t.as_ptr() as usize).collect();
        let new = rewrite_tables(&was, &now, &ours);
        if known == 0 || !new.is_empty() {
            show();
        }
        log(&format!(
            "themes: {} stylesheets on; {set:?} colours set, {panels} panels see-through; {known} of Phoenix's colour tables rewritten in {first} ms, {} more in {} ms",
            sheets.len(),
            new.len(),
            t.elapsed().as_millis()
        ));
        tables.extend(new);
        backdrop::refresh();
    });
}

/// Phoenix's windows draw again: all of the main one (redraw.rs), also what GPUI keeps between frames in
/// the colours it had; others when something in them changes (input, mostly)
#[cfg(windows)]
pub fn repaint() {
    crate::redraw::everything();
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::Graphics::Gdi::{InvalidateRect, RedrawWindow, RDW_ALLCHILDREN, RDW_INVALIDATE};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible};
    unsafe extern "system" fn each(h: HWND, _: LPARAM) -> BOOL {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == GetCurrentProcessId() && IsWindowVisible(h).as_bool() {
            let _ = InvalidateRect(h, None, false);
            let _ = RedrawWindow(h, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(0));
    }
}

/// Phoenix's windows draw all of themselves again, each with its next frame
#[cfg(target_os = "linux")]
pub fn repaint() {
    crate::frame::redraw();
}

#[cfg(target_os = "macos")]
pub fn repaint() {
    crate::surface::cocoa::redraw_phoenix();
}

/// The Mac's `early`: Phoenix's program is signed there, and its colours in it stay as they are. So the
/// tables Phoenix makes of them are changed, once they're there
#[cfg(target_os = "macos")]
pub unsafe fn when_ready(img: &crate::scan::Image) {
    let m = match crate::pulls::hook(img, "themes", || file(img).ok_or("Phoenix's colours (themes/mana.json) weren't found".to_string())) {
        Ok(m) => m,
        Err(e) => return log(&format!("themes: {e}; themes don't apply")),
    };
    *NOW.lock().unwrap() = Some(m.original.clone());
    log(&format!("themes: Phoenix's {} colours read", m.names.len()));
    for wait in [1, 2, 3, 6, 12, 24] {
        std::thread::sleep(std::time::Duration::from_secs(wait));
        // (`refresh` holds it to its end)
        if !TABLES.lock().unwrap().is_empty() || sheets(&crate::data::dir()).is_empty() {
            return;
        }
        *NOW.lock().unwrap() = Some(m.original.clone());
        refresh();
    }
}

/// This process's memory, through the system: what was freed meanwhile fails, and crashes nothing
#[cfg(windows)]
mod memory {
    use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
    use windows::Win32::System::Memory::{VirtualProtect, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
    use windows::Win32::System::Threading::GetCurrentProcess;

    /// Read-only data is writable while `f` runs
    pub unsafe fn unlock(at: usize, len: usize, f: impl FnOnce()) -> Result<(), String> {
        let mut old = PAGE_PROTECTION_FLAGS(0);
        VirtualProtect(at as *const _, len, PAGE_READWRITE, &mut old).map_err(|e| format!("VirtualProtect: {e}"))?;
        f();
        let mut tmp = PAGE_PROTECTION_FLAGS(0);
        let _ = VirtualProtect(at as *const _, len, old, &mut tmp);
        Ok(())
    }

    /// Writable memory in this process: (start, size)
    pub fn writable() -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut addr = 0usize;
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        unsafe {
            while VirtualQuery(Some(addr as *const _), &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) != 0 {
                let (base, size) = (mbi.BaseAddress as usize, mbi.RegionSize);
                if mbi.State == MEM_COMMIT && mbi.Protect == PAGE_READWRITE && (mbi.Protect & PAGE_GUARD).0 == 0 {
                    out.push((base, size));
                }
                addr = base + size;
                if size == 0 || addr >= 1 << 47 {
                    break;
                }
            }
        }
        out
    }

    /// How many bytes were read (`want` of them, which `into` has room for)
    pub fn read(at: usize, into: &mut [u32], want: usize) -> usize {
        let mut got = 0usize;
        let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, into.as_mut_ptr() as *mut _, want.min(size_of_val(into)), Some(&mut got)) }.is_ok();
        if ok { got } else { 0 }
    }

    pub fn write(at: usize, words: &[u32]) -> bool {
        unsafe { WriteProcessMemory(GetCurrentProcess(), at as *mut _, words.as_ptr() as *const _, size_of_val(words), None) }.is_ok()
    }
}

/// This process's memory, through the system: what was freed meanwhile fails, and crashes nothing
#[cfg(target_os = "macos")]
mod memory {
    use libc::{c_int, mach_vm_address_t, mach_vm_size_t};

    extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_region(task: u32, at: *mut mach_vm_address_t, size: *mut mach_vm_size_t, what: c_int, info: *mut Extended, count: *mut u32, object: *mut u32) -> c_int;
        fn mach_vm_read_overwrite(task: u32, at: mach_vm_address_t, size: mach_vm_size_t, to: mach_vm_address_t, got: *mut mach_vm_size_t) -> c_int;
        fn mach_vm_write(task: u32, at: mach_vm_address_t, from: usize, size: u32) -> c_int;
    }

    /// `vm_region_extended_info`
    #[repr(C)]
    #[derive(Default)]
    struct Extended {
        protection: c_int,
        tag: u32,
        resident: u32,
        shared_now_private: u32,
        swapped: u32,
        dirtied: u32,
        references: u32,
        shadows: u16,
        external: u8,
        share: u8,
        reusable: u32,
    }
    const EXTENDED: c_int = 13;
    const READ_WRITE: c_int = 3;
    /// SM_COW and SM_PRIVATE: what's shared with the graphics card or other programs isn't
    const OWN: [u8; 2] = [1, 2];

    /// Writable memory of this process's own, where anything was written yet: (start, size)
    pub fn writable() -> Vec<(usize, usize)> {
        let (mut out, mut at) = (Vec::new(), 0);
        loop {
            let (mut size, mut info, mut object) = (0, Extended::default(), 0);
            let mut count = (size_of::<Extended>() / 4) as u32;
            if unsafe { mach_vm_region(mach_task_self_, &mut at, &mut size, EXTENDED, &mut info, &mut count, &mut object) } != 0 || size == 0 {
                return out;
            }
            if info.protection == READ_WRITE && OWN.contains(&info.share) && info.external == 0 && info.resident + info.swapped > 0 {
                out.push((at as usize, size as usize));
            }
            at += size;
        }
    }

    /// How many bytes were read (`want` of them, which `into` has room for)
    pub fn read(at: usize, into: &mut [u32], want: usize) -> usize {
        let (want, mut got) = (want.min(size_of_val(into)), 0);
        let said = unsafe { mach_vm_read_overwrite(mach_task_self_, at as u64, want as u64, into.as_mut_ptr() as u64, &mut got) };
        if said == 0 { got as usize } else { 0 }
    }

    pub fn write(at: usize, words: &[u32]) -> bool {
        unsafe { mach_vm_write(mach_task_self_, at as u64, words.as_ptr() as usize, size_of_val(words) as u32) == 0 }
    }

    #[test]
    fn writes_only_what_is_there() {
        let mut words = vec![1u32, 2, 3, 4];
        let mut got = [0u32; 4];
        let at = words.as_mut_ptr() as usize;
        assert_eq!((read(at, &mut got, 16), got), (16, [1, 2, 3, 4]));
        assert!(write(at, &[5, 6]));
        assert_eq!((read(at, &mut got, 100), got), (16, [5, 6, 3, 4]));
        assert_eq!(read(8, &mut got, 16), 0);
        assert!(!write(8, &got));
        assert!(writable().iter().any(|w| at >= w.0 && at < w.0 + w.1));
        assert_eq!(size_of::<Extended>(), 36);
    }
}

#[cfg(target_os = "linux")]
mod memory {
    use std::ffi::c_void;
    use std::os::unix::fs::FileExt;

    const PAGE: usize = 0x1000;

    /// What's mapped in this process: (start, end, permissions)
    fn maps(text: &str) -> Vec<(usize, usize, &str)> {
        fn line(l: &str) -> Option<(usize, usize, &str)> {
            let (span, rest) = l.split_once(' ')?;
            let (s, e) = span.split_once('-')?;
            Some((usize::from_str_radix(s, 16).ok()?, usize::from_str_radix(e, 16).ok()?, rest.get(..4)?))
        }
        text.lines().filter_map(line).collect()
    }

    fn now() -> String {
        std::fs::read_to_string("/proc/self/maps").unwrap_or_default()
    }

    /// Read-only data is writable while `f` runs. Only where the program's data is by itself: pages
    /// that are code as well have to stay as they are
    pub unsafe fn unlock(at: usize, len: usize, f: impl FnOnce()) -> Result<(), String> {
        let (start, end) = (at & !(PAGE - 1), at + len);
        if !maps(&now()).iter().any(|m| m.0 <= start && m.1 >= end && m.2 == "r--p") {
            return Err("they aren't in read-only data".into());
        }
        let protect = |how| match libc::mprotect(start as *mut c_void, end - start, how) {
            0 => Ok(()),
            _ => Err(format!("mprotect: {}", std::io::Error::last_os_error())),
        };
        protect(libc::PROT_READ | libc::PROT_WRITE)?;
        f();
        let _ = protect(libc::PROT_READ);
        Ok(())
    }

    /// Writable memory of this process's own, where anything was written yet (each thread has 8 MB for
    /// its stack, most of them never used): (start, size)
    pub fn writable() -> Vec<(usize, usize)> {
        let pages = std::fs::File::open("/proc/self/pagemap").ok();
        let mut out = Vec::new();
        for &(start, end, _) in maps(&now()).iter().filter(|m| m.2 == "rw-p") {
            let mut entries = vec![0u8; (end - start) / PAGE * 8];
            match pages.as_ref().map(|f| f.read_exact_at(&mut entries, (start / PAGE * 8) as u64)) {
                Some(Ok(())) => out.extend(used(start, &entries)),
                _ => out.push((start, end - start)),
            }
        }
        out
    }

    /// The runs of pages that are in memory or swapped out, from their entries in pagemap: (start, size)
    fn used(start: usize, entries: &[u8]) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (i, e) in entries.chunks_exact(8).enumerate() {
            let at = start + i * PAGE;
            if e[7] & 0xc0 == 0 {
                continue;
            }
            match out.last_mut() {
                Some(run) if run.0 + run.1 == at => run.1 += PAGE,
                _ => out.push((at, PAGE)),
            }
        }
        out
    }

    /// How many bytes were read (`want` of them, which `into` has room for)
    pub fn read(at: usize, into: &mut [u32], want: usize) -> usize {
        let to = libc::iovec { iov_base: into.as_mut_ptr().cast(), iov_len: want.min(size_of_val(into)) };
        let from = libc::iovec { iov_base: at as *mut c_void, iov_len: to.iov_len };
        usize::try_from(unsafe { libc::process_vm_readv(libc::getpid(), &to, 1, &from, 1, 0) }).unwrap_or(0)
    }

    pub fn write(at: usize, words: &[u32]) -> bool {
        let from = libc::iovec { iov_base: words.as_ptr() as *mut c_void, iov_len: size_of_val(words) };
        let to = libc::iovec { iov_base: at as *mut c_void, iov_len: from.iov_len };
        unsafe { libc::process_vm_writev(libc::getpid(), &from, 1, &to, 1, 0) == from.iov_len as isize }
    }

    #[test]
    fn reads_what_is_mapped() {
        let text = "55d0-55e0 r--p 00000000 08:20 12  /opt/discord phoenix\n7f00-7f80 rw-p 00000000 00:00 0 \n7f80-7f90 rw-s 0 00:01 3 /memfd:x\nnonsense\n";
        assert_eq!(maps(text), [(0x55d0, 0x55e0, "r--p"), (0x7f00, 0x7f80, "rw-p"), (0x7f80, 0x7f90, "rw-s")]);
    }

    #[test]
    fn only_used_pages_are_read() {
        let mut entries = [0u8; 48];
        for (page, bits) in [(1, 0x80), (2, 0x40), (4, 0x81)] {
            entries[page * 8 + 7] = bits;
        }
        assert_eq!(used(0x10000, &entries), [(0x11000, 0x2000), (0x14000, 0x1000)]);
        assert_eq!(used(0x10000, &[0; 32]), []);
    }

    #[test]
    fn writes_only_what_is_there() {
        let mut words = vec![1u32, 2, 3, 4];
        let mut got = [0u32; 4];
        let at = words.as_mut_ptr() as usize;
        assert_eq!((read(at, &mut got, 16), got), (16, [1, 2, 3, 4]));
        assert!(write(at, &[5, 6]));
        assert_eq!(read(at, &mut got, 100), 16);
        assert_eq!(got, [5, 6, 3, 4]);
        assert_eq!(read(8, &mut got, 16), 0);
        assert!(!write(8, &got));
        assert!(writable().iter().any(|w| at >= w.0 && at < w.0 + w.1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_phoenixs_tables_change() {
        // Colours no other test has, the third theme beginning as the second
        let theme = |a: u32, b: u32| (0..700).map(|i| if i < 4 { a + i } else { b + i * 7 }).collect::<Vec<u32>>();
        let solid = vec![theme(0x5eed_1000, 0x5eed_2000), theme(0x5eed_3000, 0x5eed_4000), theme(0x5eed_3000, 0x5eed_8000)];
        let glass = vec![solid[0].clone(), theme(0x5eed_a000, 0x5eed_b000), theme(0x5eed_a000, 0x5eed_f000)];
        let (first, second, third, kept) = (solid[0].clone(), solid[1].clone(), solid[2].clone(), solid[2].clone());
        let ours: Vec<usize> = solid.iter().chain(&glass).chain([&kept]).map(|t| t.as_ptr() as usize).collect();
        let now = |t: &Vec<u32>| unsafe { t.as_ptr().add(600).read_volatile() };
        // (more than once: memory another test gives back just then can take what is beside it out of a look)
        let mut found = Vec::new();
        assert!((0..20).any(|_| {
            found.extend(rewrite_tables(&solid, &glass, &ours));
            [now(&second), now(&third)] == [0x5eed_b000 + 4200, 0x5eed_f000 + 4200]
        }));
        assert_eq!(now(&first), 0x5eed_2000 + 4200);
        for (t, table) in [(1, &second), (2, &third)] {
            assert!(found.contains(&(t, table.as_ptr() as usize)));
        }
        // Evi's own copies stay
        assert_eq!([now(&solid[1]), now(&solid[2]), now(&kept)], [0x5eed_4000 + 4200, 0x5eed_8000 + 4200, 0x5eed_8000 + 4200]);
        // Solid again, from where they were; a table that has become something else is left alone
        let mut room = vec![0; 700];
        for (t, table) in [(1, &second), (2, &third)] {
            let at = table.as_ptr() as usize;
            assert!(rewrite_table(at, &glass[t], &solid[t], &mut room));
            assert_eq!(now(table), now(&solid[t]));
            assert!(!rewrite_table(at, &glass[t], &solid[t], &mut room));
        }
    }

    #[test]
    fn the_theme_settings_is_drawn_in() {
        let names: Vec<String> = SETTINGS_WINDOW.iter().map(|s| s.to_string()).collect();
        // 2.0.102170's: dark, light, midnight, darker
        let now = vec![
            vec![0x36373eff, 0x323339ff, 0x2c2d32ff, 0x25262aff, 0x393a41ff],
            vec![0xfbfbfbff, 0xfbfbfbff, 0xf3f3f4ff, 0xe8e8eaff, 0xffffffff],
            vec![0x000000ff, 0x000000ff, 0x000000ff, 0x000000ff, 0x0a0a0cff],
            vec![0x202024ff, 0x1a1a1eff, 0x121214ff, 0x070709ff, 0x242429ff],
        ];
        for (t, colours) in now.iter().enumerate() {
            for c in colours {
                assert_eq!(painted_in(&names, &now, c >> 8, None), Some(t), "{c:x}");
            }
        }
        assert_eq!(painted_in(&names, &now, 0x202123, Some(0)), Some(3));
        // Halfway from one theme to another
        assert_eq!(painted_in(&names, &now, 0x1b1c1f, Some(0)), None);
        // The same in every theme: the one shown stays
        let same = vec![vec![0x112233ff; 5]; 4];
        assert_eq!(painted_in(&names, &same, 0x112233, Some(3)), Some(3));
    }
}
