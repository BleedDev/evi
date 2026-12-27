//! Navigation in the active GPUI app. Found via Phoenix's deep-link strings (scans.rs);
//! only a validated numeric destination opens synchronously.
use crate::scan::Image;
use evi_plugin::links::Destination;
#[cfg(windows)]
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

#[cfg(target_os = "linux")]
pub(crate) use crate::phoenix::views::open_link as find;

static READY: AtomicBool = AtomicBool::new(false);
static OPEN_FN: OnceLock<usize> = OnceLock::new();

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}

#[cfg(windows)]
pub(crate) fn find(img: &Image) -> Result<usize, String> {
    let mut err = String::new();
    let found = img.memo_found(
        "nav:open1",
        |f| img.function_start(f) == Some(f),
        || match scan_open(img) {
            Ok(f) => vec![f],
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    match found[..] {
        [open] => Ok(open),
        _ => Err(if err.is_empty() { "deep-link opener not found".into() } else { err }),
    }
}

#[cfg(windows)]
fn scan_open(img: &Image) -> Result<usize, String> {
    let bg = img.fns_referencing(b"a background launch: the app stays as it is");
    let dl = img.fns_referencing(b"deep link: nothing in the app");
    if bg.is_empty() || dl.is_empty() {
        return Err(format!("missing deep-link strings (bg {}, dl {})", bg.len(), dl.len()));
    }
    let bg_callees: HashSet<usize> = bg
        .iter()
        .filter_map(|&f| img.function_bounds(f))
        .flat_map(|(s, e)| img.calls_in(s, e))
        .collect();
    let dl_callers: HashSet<usize> = dl
        .iter()
        .flat_map(|&f| img.find_calls(f))
        .filter_map(|c| img.function_start(c))
        .collect();
    let both: Vec<usize> = bg_callees.intersection(&dl_callers).copied().collect();
    match both[..] {
        [open] => Ok(open),
        _ => Err(format!("deep-link opener ambiguous ({} candidates)", both.len())),
    }
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let open = find(img)?;
    let _ = OPEN_FN.set(open);
    READY.store(true, Ordering::Release);
    Ok(())
}

fn route(d: Destination) -> String {
    let guild = d.guild.map_or_else(|| "@me".to_owned(), |id| id.to_string());
    let mut link = format!("discord://-/channels/{guild}/{}", d.channel);
    if let Some(id) = d.message {
        link.push_str(&format!("/{id}"));
    }
    link
}

pub(crate) unsafe fn open(app: usize, d: Destination) {
    let Some(&addr) = OPEN_FN.get() else { return };
    if cfg!(test) || !available() || app == 0 || crate::discord::confirmed().is_none() {
        return;
    }
    let current = crate::sys::foreground();
    if current == 0 || crate::pages::MAIN.try_lock().ok().and_then(|m| *m) != Some(current) {
        return;
    }
    let link = route(d);
    let go: unsafe extern "C" fn(*const u8, usize, usize) = std::mem::transmute(addr);
    go(link.as_ptr(), link.len(), app);
}

#[test]
fn paths_only_contain_numeric_components_or_me() {
    use std::num::NonZeroU64 as N;
    let mut d = Destination { guild: None, channel: N::new(45).unwrap(), message: None };
    assert_eq!(route(d), "discord://-/channels/@me/45");
    d.guild = N::new(123);
    d.message = N::new(76);
    assert_eq!(route(d), "discord://-/channels/123/45/76");
}
