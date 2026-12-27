//! Phoenix's "is typing" request, skipped while a plugin asks for it (`Resource::HideTyping`).
//!
//! Every message box calls one function of libdiscord's `ops/typing.rs` with the draft on each
//! keystroke (0xc9ae480 on 2.0.102170). It keeps the typing state, tells Phoenix's own stores you're
//! typing, and spawns the `POST /channels/{id}/typing`. It returns nothing and owns none of its
//! arguments, so not calling it is all it takes: nothing is scheduled, and its counterpart for
//! "stopped typing" finds nothing to stop. (The same on Linux and on the Mac, all of it checked there too.)
//!
//! Where it is: phoenix/typing.rs.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub(crate) use crate::phoenix::typing::find;
use crate::scan::Image;

/// `(client: &Client, kind, channel, draft ptr, draft len, bool)`. Two stack slots more than it
/// takes are passed along, so an argument added by a Phoenix update still arrives.
type NoteTypingFn = unsafe extern "C" fn(usize, usize, usize, usize, usize, usize, usize, usize);

#[cfg(windows)]
static HOOK: OnceLock<retour::GenericDetour<NoteTypingFn>> = OnceLock::new();
#[cfg(not(windows))]
static HOOK: OnceLock<NoteTypingFn> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);
/// Said once each time it starts hiding, not on every key
static HIDING: AtomicBool = AtomicBool::new(false);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let f = find(img)?;
    #[cfg(windows)]
    crate::hook::install(&HOOK, std::mem::transmute::<usize, NoteTypingFn>(f), note_typing as NoteTypingFn).map_err(|e| format!("typing {e}"))?;
    #[cfg(not(windows))]
    crate::hook::install(&HOOK, img, f, note_typing as NoteTypingFn).map_err(|e| format!("typing {e}"))?;
    READY.store(true, Ordering::Release);
    Ok(())
}

unsafe extern "C" fn note_typing(client: usize, kind: usize, channel: usize, draft: usize, len: usize, flag: usize, x: usize, y: usize) {
    let hide = std::panic::catch_unwind(crate::plugins::services::hides_typing).unwrap_or(false);
    if HIDING.swap(hide, Ordering::Relaxed) != hide {
        crate::log(if hide { "typing: hidden from Discord" } else { "typing: shown again" });
    }
    if hide {
        return;
    }
    if let Some(hook) = HOOK.get() {
        #[cfg(windows)]
        hook.call(client, kind, channel, draft, len, flag, x, y);
        #[cfg(not(windows))]
        hook(client, kind, channel, draft, len, flag, x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins;

    static CAME: std::sync::Mutex<Vec<[usize; 8]>> = std::sync::Mutex::new(Vec::new());

    /// Phoenix's request, as far as Evi goes
    #[inline(never)]
    unsafe extern "C" fn phoenix(client: usize, kind: usize, channel: usize, draft: usize, len: usize, flag: usize, x: usize, y: usize) {
        CAME.lock().unwrap().push([client, kind, channel, draft, len, flag, x, y]);
    }
    /// Phoenix calls it through this (on Linux; on Windows the function itself is changed)
    static THROUGH: [NoteTypingFn; 1] = [phoenix];

    #[test]
    #[ignore = "set EVI_PLUGIN to Silent Typing's DLL"]
    fn a_key_reaches_phoenix_only_while_nothing_hides_it() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("evi-typing-test-{}", std::process::id()));
        std::env::set_var(crate::sys::EVI_DIR_VAR, &root);
        std::env::set_var(crate::sys::EVI_LOCAL_VAR, &root);
        let through = || unsafe { std::ptr::read_volatile(&THROUGH[0]) };
        #[cfg(windows)]
        unsafe { crate::hook::install(&HOOK, through(), note_typing as NoteTypingFn) }.unwrap();
        #[cfg(not(windows))]
        unsafe { crate::hook::install(&HOOK, &Image::current().unwrap(), through() as usize, note_typing as NoteTypingFn) }.unwrap();
        let key = |n: usize| unsafe { through()(n, 1, 7001, 0x5000, 12, 1, 77, 88) };
        let came = || std::mem::take(&mut *CAME.lock().unwrap());
        key(1);
        assert_eq!(came(), [[1, 1, 7001, 0x5000, 12, 1, 77, 88]], "no plugin");
        let id = "silent-typing";
        plugins::load(id, std::path::Path::new(&std::env::var_os("EVI_PLUGIN").unwrap())).unwrap();
        plugins::sync_preview(id, "{}");
        key(2);
        assert!(came().is_empty(), "hidden");
        plugins::sync_preview(id, r#"{"enabled":false}"#);
        key(3);
        assert_eq!(came(), [[3, 1, 7001, 0x5000, 12, 1, 77, 88]], "switched off");
        plugins::sync_preview(id, r#"{"enabled":true}"#);
        key(4);
        assert!(came().is_empty());
        plugins::unload(id);
        key(5);
        assert_eq!(came()[0][0], 5, "stopped");
        let _ = std::fs::remove_dir_all(root);
    }
}
