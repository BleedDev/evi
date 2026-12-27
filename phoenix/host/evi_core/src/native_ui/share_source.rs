//! What a Go Live stream is asked to show, seen by the one function that looks the source up as a
//! stream starts or changes to another source (state-core `go_live.rs`).
use super::*;
use evi_plugin::extensions::cover::Sharing;
use retour::GenericDetour;

/// `cmp byte [rdx],1; jne ..; mov r14,[rdx+8]; mov rbx,[rdx+0x10]`: the source is a game's process
/// (its id at +4) or, tagged 1, a str (pointer at +8, length at +0x10)
const SOURCE: &str = "80 3a 01 75 ?? 4c 8b 72 08 48 8b 5a 10";
const SOURCE_AT: usize = 0x1e;
/// The function compares the id's start with this: the bytes above alone could be another's
const PICKED: &[u8] = b"prepicked:";

type LookUp = unsafe extern "win64" fn(*mut u8, *const u8, u32, *const u8, usize, *const u8, u32, u32) -> *mut u8;
static HOOK: OnceLock<GenericDetour<LookUp>> = OnceLock::new();

pub(crate) fn find(img: &Image) -> Result<usize, String> {
    match img.find_text_hex(SOURCE)[..] {
        [at] if img.function_start(at) != Some(at - SOURCE_AT) => Err("the stream's source isn't read where it was".into()),
        [at] if !loads(img, at - SOURCE_AT, PICKED) => Err("what reads a stream's source doesn't know picked ones".into()),
        [at] => Ok(at - SOURCE_AT),
        ref many => Err(format!("{} places read a stream's source", many.len())),
    }
}

/// Whether a function takes the address of this text (`lea reg,[rip+..]`)
fn loads(img: &Image, f: usize, text: &[u8]) -> bool {
    let Some((start, end)) = img.function_bounds(f) else { return false };
    let code = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
    code.windows(7).enumerate().any(|(i, w)| {
        let at = img.rel32_target(start + i + 3);
        w[0] & 0xfb == 0x48 && w[1] == 0x8d && w[2] & 0xc7 == 5 && img.contains(at) && img.contains(at + text.len()) && unsafe { std::slice::from_raw_parts(at as *const u8, text.len()) } == text
    })
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    crate::hook::install(&HOOK, std::mem::transmute::<usize, LookUp>(find(img)?), look_up as LookUp)
}

unsafe extern "win64" fn look_up(out: *mut u8, source: *const u8, a: u32, b: *const u8, c: usize, d: *const u8, e: u32, f: u32) -> *mut u8 {
    let _ = std::panic::catch_unwind(|| crate::cover::starting(shown(source)));
    HOOK.get().unwrap().call(out, source, a, b, c, d, e, f)
}

unsafe fn shown(source: *const u8) -> Sharing {
    let own = std::process::id();
    if source.is_null() || *source != 1 {
        let game = !source.is_null() && source.add(4).cast::<u32>().read_unaligned() != own;
        return if game { Sharing::OtherWindow } else { Sharing::Unknown };
    }
    let (at, len) = (source.add(8).cast::<*const u8>().read_unaligned(), source.add(16).cast::<usize>().read_unaligned());
    if at.is_null() || len > 256 {
        return Sharing::Unknown;
    }
    named(&String::from_utf8_lossy(std::slice::from_raw_parts(at, len)), |window| {
        let mut pid = 0;
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(windows::Win32::Foundation::HWND(window as _), Some(&mut pid));
        (pid != 0).then_some(pid == own)
    })
}

/// `screen-handle:<monitor>`, `screen:...`, `window:<handle>...`, or `prepicked:...` from Windows' own
/// picker, which doesn't say which window it is. `discords`: whether a window is one of Discord's,
/// None when it isn't there
fn named(id: &str, discords: impl Fn(isize) -> Option<bool>) -> Sharing {
    let id = id.strip_prefix("prepicked:").unwrap_or(id);
    if matches!(id.split(':').next(), Some("screen" | "screen-handle")) {
        return Sharing::Screen;
    }
    let window = id.strip_prefix("window:").and_then(|w| w.split(':').next()?.parse().ok());
    match window.and_then(discords) {
        Some(true) => Sharing::DiscordWindow,
        Some(false) => Sharing::OtherWindow,
        None => Sharing::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "set EVI_PHOENIX_STATIC to a Phoenix exe (mapped, never run)"]
    fn found_in_an_image() {
        use windows::core::HSTRING;
        use windows::Win32::System::LibraryLoader::{LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES};
        let path = HSTRING::from(std::env::var_os("EVI_PHOENIX_STATIC").unwrap().as_os_str());
        let img = unsafe { Image::at(LoadLibraryExW(&path, None, DONT_RESOLVE_DLL_REFERENCES).unwrap().0 as usize) }.unwrap();
        let f = find(&img).unwrap();
        println!("build {:016x}: share source {:#x}", img.id, f - img.base);
        assert!(!loads(&img, f, b"prepicked?") && !loads(&img, crate::composer::find_open(&img).unwrap(), PICKED));
    }

    #[test]
    fn only_a_known_source_is_taken_for_one() {
        let kind = |id: &str| named(id, |w| match w {
            100 => Some(true),
            200 => Some(false),
            _ => None,
        });
        for id in ["screen-handle:65537", "screen:0:0", "screen:65537", "prepicked:screen"] {
            assert_eq!(kind(id), Sharing::Screen, "{id}");
        }
        assert_eq!((kind("window:100"), kind("window:200:1")), (Sharing::DiscordWindow, Sharing::OtherWindow));
        for id in ["", "prepicked:0", "prepicked:window", "window:", "window:abc", "window:300", "activity:1", "screenshot", "screen-handles:1"] {
            assert_eq!(kind(id), Sharing::Unknown, "{id}");
        }
    }

    #[test]
    fn a_source_is_read_from_phoenix_s_record() {
        let id = "screen-handle:65537";
        let mut text = [1usize, id.as_ptr() as usize, id.len()];
        assert_eq!(unsafe { shown(text.as_ptr().cast()) }, Sharing::Screen);
        text[2] = 1 << 20;
        assert_eq!(unsafe { shown(text.as_ptr().cast()) }, Sharing::Unknown);
        let game = [(4242usize) << 32, 0, 0];
        assert_eq!(unsafe { shown(game.as_ptr().cast()) }, Sharing::OtherWindow);
        let own = [(std::process::id() as usize) << 32, 0, 0];
        assert_eq!(unsafe { shown(own.as_ptr().cast()) }, Sharing::Unknown);
        assert_eq!(unsafe { shown(std::ptr::null()) }, Sharing::Unknown);
    }
}
