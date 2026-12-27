//! Evi's start on the Mac. The library's own entry (evi_mac) calls it before Phoenix runs any of its
//! own code. (As linux.rs, which has more by now)

use std::hash::{Hash, Hasher};

use super::crashes;
use crate::phoenix::gateway::{string_clone, unpacker};
use crate::phoenix::typing;
use crate::scan::Image;
use crate::{colours, cost, data, gateway, host, inject, log, log_panics, native_ui, pages, plugins, pulls, scans, stream, sys};

/// Not on the Mac yet: what each would let plugins do (evi_plugin's `Feature::name`), and why it's off
const NOT_YET: [(&[&str], &str); 2] = [
    (&["here", "chat", "tint", "labels", "notes", "colour", "hide", "under_names", "decorate_profiles"], "Phoenix's drawing isn't followed"),
    (&["menus"], "Phoenix's menus aren't followed"),
];

/// Everything Evi looks for in a Phoenix build, each as found or why not, as Windows' (start/windows.rs):
/// (what it is, the plugin features it brings, the result)
pub unsafe fn check_build(img: &Image, _exe: &std::path::Path) -> Vec<(&'static str, &'static str, Result<(), String>)> {
    // Found, and a hook could go in
    let hook = |what: &str, f: Result<usize, String>| {
        let f = f?;
        log(&format!("{what}: {:#x}, {}", f - img.base, crate::hook::way(img, f)?));
        Ok(())
    };
    vec![
        ("gateway events", "gateway, me", hook("gateway unpacker", unpacker(img))),
        ("replacing gateway events", "rewrite", hook("String::clone", string_clone(img))),
        ("sending Phoenix events", "dispatch", hook("event send", inject::find(img))),
        ("Phoenix's typing request", "", hook("typing request", typing::find(img))),
    ]
}

/// Whether this process is Discord's program. Only that one is told to load the library (evi_setup_mac),
/// and only when it's Phoenix: not its helpers, nor anything it starts
pub fn in_phoenix() -> bool {
    std::env::current_exe().is_ok_and(|p| is_discord(&p))
}

/// `Discord.app/Contents/MacOS/Discord`, and the other ones there are (Discord PTB)
fn is_discord(exe: &std::path::Path) -> bool {
    let named = |n: &std::ffi::OsStr| n.to_str().is_some_and(|n| n.starts_with("Discord") && !n.contains("Helper"));
    exe.parent().is_some_and(|p| p.ends_with("Contents/MacOS")) && exe.file_name().is_some_and(named)
}

/// Only for `in_phoenix`
pub fn start() {
    sys::keep_folders();
    // Without a home folder Evi's would be wherever Phoenix was started, plugins to load included
    if !sys::make_folders() {
        return log("start: nothing goes in: there's no home folder (HOME)");
    }
    log_panics();
    log(&format!("evi_core {} ({}) loaded", env!("CARGO_PKG_VERSION"), env!("EVI_BUILD")));
    if !cfg!(target_arch = "aarch64") {
        return log("start: nothing goes in: Evi is only for Macs with Apple's own processors so far");
    }
    for (features, why) in NOT_YET {
        for f in features {
            host::able(f, false);
        }
        log(&format!("plugins: no {} on the Mac yet: {why}", features.join(", ")));
    }
    let img = match unsafe { Image::current() } {
        Ok(img) => img,
        Err(e) => return log(&format!("start: nothing goes in: Phoenix's program can't be read: {e}")),
    };
    if let Some(dir) = sys::evi_local() {
        let goes_in = crashes::begin(&dir, crashes::Pair { evi: this_evi(), phoenix: img.id });
        // Phoenix closing (not a crash: that ends it without coming here. Nor does Phoenix ending itself
        // because closing took too long: that counts as one, if it's in the first minute)
        extern "C" fn closing() {
            crashes::over();
        }
        unsafe { libc::atexit(closing) };
        std::thread::spawn(move || {
            std::thread::sleep(crashes::HEALTHY);
            if goes_in { crashes::healthy(&dir) } else { crashes::over() }
        });
        if !goes_in {
            return log("start: Evi stays out: Phoenix crashed right after starting with it, twice in a row. It's tried again in a few hours, or with a new Evi or a new Phoenix");
        }
    }
    // (reads what's known of this build, and with it the environment, while nothing else runs)
    let known = img.known();
    std::thread::spawn(move || {
        let t = std::time::Instant::now();
        // In the order Windows has (start/windows.rs says why). Before the plugins: they ask what works
        // as they start
        let typing = pulls::hook(&img, "native_typing", || unsafe { native_ui::typing::install(&img) });
        host::able("native_typing", typing.is_ok());
        match typing {
            Ok(()) => log("Phoenix: native_typing ready"),
            Err(e) => log(&format!("Phoenix: native_typing off ({e})")),
        }
        // Starts the plugins switched on, then the gateway reaches them
        data::Data::load();
        plugins::watch();
        cost::start();
        stream::start();
        pulls::start();
        pages::start();
        let ok = pulls::hook(&img, "gateway", || unsafe { gateway::install(&img) }).map_err(|e| log(&format!("plugins: no gateway events: {e}"))).is_ok();
        host::able("gateway", ok);
        host::able("me", ok);
        let ok = pulls::hook(&img, "dispatch", || unsafe { inject::install(&img) }).map_err(|e| log(&format!("plugins: can't send Phoenix events: {e}"))).is_ok();
        host::able("dispatch", ok);
        let on: Vec<&str> = host::features().into_iter().filter(|f| f.1).map(|f| f.0).collect();
        log(&format!("plugins: features on this Phoenix: {}", on.join(", ")));
        scans::finish(img.id, &pulls::left_out());
        pulls::tell_hooks();
        let known = if known { "known" } else { "new here" };
        log(&format!("scans: Phoenix build {:016x} ({known}) read in {} ms, {} searches of it", img.id, t.elapsed().as_millis(), crate::scan::walks()));
        // Themes: waits for Phoenix to have made its colours
        unsafe { colours::when_ready(&img) };
    });
}

/// This Evi among others, for the crash guard
fn this_evi() -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    (env!("CARGO_PKG_VERSION"), env!("EVI_BUILD")).hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_off_has_the_sdks_names() {
        for f in NOT_YET.iter().flat_map(|n| n.0) {
            assert!(evi_plugin::Feature::ALL.iter().any(|x| x.name() == *f), "{f}");
        }
    }

    #[test]
    fn only_phoenix_is_phoenix() {
        assert!(!in_phoenix());
        let is = |p: &str| is_discord(std::path::Path::new(p));
        assert!(is("/Applications/Discord.app/Contents/MacOS/Discord") && is("/Users/a b/Discord PTB.app/Contents/MacOS/Discord PTB"));
        assert!(!is("/Applications/Discord.app/Contents/Frameworks/Discord Helper.app/Contents/MacOS/Discord Helper") && !is("/usr/local/bin/Discord"));
    }
}
