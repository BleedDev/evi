//! Evi's start on Linux. The library's own entry (evi_linux) calls it before Phoenix runs any of its
//! own code.

use std::hash::{Hash, Hasher};

use super::{crashes, upkeep};
use crate::phoenix::gateway::{string_clone, unpacker};
use crate::phoenix::{client, memory, typing, views};
use crate::scan::Image;
use crate::{badges, colours, cost, data, frame, gateway, gpui_text, history, host, inject, log, log_panics, menus, native_commands, native_ui, pages, plugins, pulls, rows, scans, settings_section, stand_in, stream, surface, sys, under};

/// Not on Linux yet: what each would let plugins do (evi_plugin's `Feature::name`), and why it's off
const NOT_YET: [(&[&str], &str); 2] = [
    (&["chat"], "Phoenix's drawing isn't followed"),
    // (nor on Windows, where a hook that keeps it out of the edit box is still to come)
    (&["hide"], "hidden text would show while a message is edited"),
];

/// Runs these searches (what it is, the plugin features it brings, the search) all at once, each on a
/// thread of its own: on a build Evi doesn't know they have to be done before Phoenix connects
macro_rules! at_once {
    [$(($what:expr, $brings:expr, $find:expr)),* $(,)?] => {
        std::thread::scope(|s| {
            let asked = vec![$(($what, $brings, s.spawn(|| { crate::places::quiet(); $find }))),*];
            asked.into_iter().map(|(what, brings, t)| (what, brings, t.join().unwrap_or_else(|_| Err("its search failed".into())))).collect()
        })
    };
}

/// Everything Evi looks for in a Phoenix build, each as found or why not, as Windows' (start/windows.rs):
/// (what it is, the plugin features it brings, the result)
pub unsafe fn check_build(img: &Image, exe: &std::path::Path) -> Vec<(&'static str, &'static str, Result<(), String>)> {
    crate::places::known::read_from(exe);
    // Found, and a hook could go in
    let hook = |what: &str, f: Result<usize, String>| {
        let f = f?;
        log(&format!("{what}: {:#x}, {}", f - img.base, crate::hook::way(img, f)?));
        Ok(())
    };
    let at = |f: usize| f - img.base;
    // Read by a function for each type
    let answers = std::sync::LazyLock::new(|| badges::find(img));
    let read = |kind: badges::Kind| {
        let way = answers.as_ref().map_err(String::clone)?;
        way.of(img, kind)?.into_iter().try_for_each(|f| hook(&format!("{kind:?} read"), Ok(f)))
    };
    let mut all: Vec<(&'static str, &'static str, Result<(), String>)> = at_once![
        ("gateway events", "gateway, me", hook("gateway unpacker", unpacker(img))),
        ("replacing gateway events", "rewrite", hook("String::clone", string_clone(img))),
        ("sending Phoenix events", "dispatch", hook("event send", inject::find(img))),
        ("Phoenix's typing request", "", hook("typing request", typing::find(img))),
        ("the messages' sound", "", hook("message sound", views::message_sound(img))),
        ("what Discord is told about this app", "identify_properties", hook("IDENTIFY", views::identify(img))),
        ("fonts", "", views::fonts(img).and_then(|[id, resolve, window]| {
            hook("font_id", Ok(id))?;
            hook("resolve_font", Ok(resolve))?;
            hook("a window's fonts", Ok(window))
        })),
        ("opening a chat", "", views::open_link(img).map(|f| log(&format!("link opener: {:#x}", at(f))))),
        ("blurry previews", "", hook("previews", views::preview(img))),
        ("the picture viewer's zoom", "", views::viewer(img).and_then(|v| {
            log(&format!("viewer: its zoom at +{:#x}", v.zoom));
            [("limit", v.limit), ("clamp", v.clamp), ("wheel", v.wheel), ("minus", v.minus)].into_iter().try_for_each(|(what, f)| hook(what, Ok(f)))
        })),
        ("open chat, account, loading history", "here, me", client::find(img).and_then(|c| {
            hook("a chat's messages", Ok(c.ensure_window))?;
            hook("user panel", Ok(c.panel))?;
            log(&format!("chat's layout: {:#x}, loading a channel: {:#x}, slow unlock: {:#x}, a client's {:x?}", at(c.chat.0), at(c.preload), at(c.unlock), c.fields));
            Ok(())
        })),
        ("marking channels read", "", client::mark_read(img).map(|m| log(&format!("mark read: {:#x}, {:#x}", at(m.stop_timer), at(m.apply))))),
        ("what a menu was opened on", "", native_ui::targets::find(img).map(|h| log(&format!("menu handlers: {:x?}", h.map(at))))),
        ("colouring text (GPUI shape_text)", "", hook("shape_text", gpui_text::find(img))),
        ("colouring text (GPUI line painter)", "colour", gpui_text::find_painter(img).and_then(|(f, text)| {
            log(&format!("line painter: its text at {text:#x}"));
            hook("line painter", Ok(f))
        })),
        ("Phoenix's allocator", "", memory::find(img).map(|[a, r]| log(&format!("allocator: {:#x}, {:#x}", at(a), at(r))))),
        ("drawing in GPUI's frame", "", frame::find(img).and_then(|[draw, finish]| {
            hook("Window::draw", Ok(draw))?;
            hook("Scene::finish", Ok(finish))?;
            let [size, scale] = frame::find_sizes(img, draw)?;
            log(&format!("GPUI's window: size at +{size:#x}, scale at +{scale:#x}"));
            Ok(())
        })),
        ("drawing a window again", "", frame::find_refresh(img).map(|[f, cell, flag]| log(&format!("Window::refresh: {:#x} (+{cell:#x}, +{flag:#x})", at(f))))),
        ("themes (Phoenix's colours)", "", colours::check(img)),
        ("Evi's settings section", "", settings_section::check(img)),
        ("Enter running plugins' commands", "", native_commands::check(img)),
        ("row tints, message labels and notes", "tint, labels, notes", rows::check(img)),
        ("right-click menus", "menus", hook("menus: to_leyline", menus::find(img))),
        ("making plugins' menu items", "", menus::find_make(img).map(|f| log(&format!("menus: row new, with_id, subtext, tone {:x?}", f.map(at))))),
        ("greying out plugins' menu items", "", menus::find_off(img).map(|f| log(&format!("menus: enabled {:#x}", at(f))))),
        ("plugins' menu items", "", menus::find_views(img).and_then(|(c, r)| {
            log(&format!("menus: reserve {:#x}", at(r)));
            hook("menus: views", Ok(c))
        })),
        ("plugins' submenus", "", menus::find_tree(img).map(|d| log(&format!("menus: an item is freed at {:#x}", at(d))))),
        ("lines under names in the DM list", "under_names", under::find(img).and_then(|(line, row)| {
            hook("under names: the line", Ok(line))?;
            log(&format!("under names: row {:#x}, its model at [rsp+{:#x}]", at(row), under::find_model(img, line, row)?));
            Ok(())
        })),
        ("kept attachments standing in", "", hook("stand-in: Request::new", stand_in::find(img))),
        ("Evi's badges on profiles", "decorate_profiles", read(badges::Kind::Profile)),
        ("Evi's badges in Phoenix's badge list", "", read(badges::Kind::Badges).and_then(|_| hook("badge list request", badges::find_path(img)))),
        ("loaded messages to plugins", "", read(badges::Kind::Messages)),
        ("hiding and ordering Evi's badges", "", hook("badge settings lists", badges::find_save(img).map(|f| f.0))),
    ];
    all.extend(native_ui::check(img));
    all
}

/// What has to be there before Phoenix connects: its first events say who's signed in, and which
/// channels there are to send it events of Evi's. Loaded messages next: Phoenix asks for the first
/// channel's right away
fn connect(img: &Image) {
    let ok = pulls::hook(img, "gateway", || unsafe { gateway::install(img) }).map_err(|e| log(&format!("plugins: no gateway events: {e}"))).is_ok();
    host::able("gateway", ok);
    host::able("me", ok);
    let ok = pulls::hook(img, "dispatch", || unsafe { inject::install(img) }).map_err(|e| log(&format!("plugins: can't send Phoenix events: {e}"))).is_ok();
    host::able("dispatch", ok);
    if let Err(e) = pulls::hook(img, "history", || unsafe { history::install(img) }) {
        log(&format!("history: plugins don't see loaded messages: {e}"));
    }
}

/// All other hooks, in the order Windows has (start/windows.rs says why)
fn put_in(img: &Image) {
    let hook = |id: &'static str, install: unsafe fn(&Image) -> Result<(), String>| {
        let r = pulls::hook(img, id, || unsafe { install(img) });
        log(&match &r {
            Ok(()) => format!("Phoenix: {id} ready"),
            Err(e) => format!("Phoenix: {id} off ({e})"),
        });
        host::able(id, r.is_ok());
        r.is_ok()
    };
    if let Err(e) = memory::install(img) {
        log(&format!("Phoenix: nothing of Evi's can be handed to it: {e}"));
    }
    hook("native_typing", native_ui::typing::install);
    hook("native_font_families", native_ui::fonts::install);
    hook("native_message_sound", native_ui::notifications::install);
    hook("native_navigation", native_ui::navigation::install);
    hook("native_identify", native_ui::identify::install);
    hook("native_blur", native_ui::blur::install);
    hook("native_viewer_zoom", native_ui::viewer::install);
    log("Phoenix: native_gif_picker off (the GIF picker's tiles and their menu aren't followed on Linux yet)");
    let here = hook("native_history_ops", native_ui::history_ops::install);
    host::able("here", here);
    hook("native_menu_targets", native_ui::targets::install);
    // (marks with the client the other one saw)
    let marks = hook("native_discord_ops", native_ui::discord_ops::install) && here;
    for feature in ["native_discord_ops", "discord_ops", "ext.discord_ops"] {
        host::able(feature, marks);
    }
    unsafe { native_ui::install(img) };
    match pulls::hook(img, "settings", || unsafe { settings_section::install(img) }) {
        Ok(()) => log("settings section ready"),
        Err(e) => log(&format!("settings section skipped: {e}")),
    }
    if let Err(e) = pulls::hook(img, "native_commands", || unsafe { native_commands::install(img) }) {
        native_commands::is_off();
        log(&format!("Phoenix: native_commands off ({e})"));
    }
    if let Err(e) = pulls::hook(img, "frame", || unsafe { frame::install(img) }) {
        log(&format!("pages: no drawing in GPUI's frame: {e}"));
    }
    let ok = pulls::hook(img, "colour", || unsafe { gpui_text::install(img) }).map_err(|e| log(&format!("pages: plugins' text isn't coloured: {e}"))).is_ok();
    host::able("colour", ok);
    // After the frame: with it, tinted rows carry which message they are
    let ok = pulls::hook(img, "tint", || unsafe { rows::install_tint(img) }).map_err(|e| log(&format!("pages: deleted messages aren't tinted by Phoenix: {e}"))).is_ok();
    host::able("tint", ok);
    let ok = pulls::hook(img, "labels", || unsafe { rows::install_labels(img) }).map_err(|e| log(&format!("pages: plugins' message labels aren't drawn by Phoenix: {e}"))).is_ok();
    host::able("labels", ok);
    host::able("notes", ok);
    let ok = pulls::hook(img, "badges", || unsafe { badges::install(img) }).map_err(|e| log(&format!("badges: Evi's badges aren't on profiles: {e}"))).is_ok();
    host::able("decorate_profiles", ok);
    let ok = pulls::hook(img, "menus", || unsafe { menus::install(img) }).map_err(|e| log(&format!("menus: Phoenix's menus aren't watched: {e}"))).is_ok();
    host::able("menus", ok && menus::makes_items());
    let ok = pulls::hook(img, "under-names", || unsafe { under::install(img) }).map_err(|e| log(&format!("under names: {e}"))).is_ok();
    host::able("under_names", ok);
    if let Err(e) = pulls::hook(img, "stand-in", || unsafe { stand_in::install(img) }) {
        log(&format!("stand-in: kept attachments can't stand in: {e}"));
    }
}

/// Whether this process is Phoenix. The library is in all it starts too (its helpers, a browser), and
/// in what starts it (Discord's launcher, a shell): nothing is done there.
pub fn in_phoenix() -> bool {
    std::fs::read_link("/proc/self/exe").is_ok_and(|p| p.file_name().is_some_and(|n| n == "discord-phoenix"))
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
    for (features, why) in NOT_YET {
        for f in features {
            host::able(f, false);
        }
        log(&format!("plugins: no {} on Linux yet: {why}", features.join(", ")));
    }
    let img = match unsafe { Image::current() } {
        Ok(img) => img,
        Err(e) => return log(&format!("start: nothing goes in: Phoenix's program can't be read: {e}")),
    };
    if let Some(dir) = sys::evi_local() {
        let pair = crashes::Pair { evi: this_evi(), phoenix: img.id };
        let goes_in = crashes::begin(&dir, pair);
        // Phoenix closing (not a crash: that ends it without coming here)
        extern "C" fn closing() {
            goodbye();
        }
        unsafe { libc::atexit(closing) };
        crashes::may_be_ended();
        let folder = dir.clone();
        std::thread::spawn(move || {
            std::thread::sleep(crashes::HEALTHY);
            if goes_in { crashes::healthy(&folder) } else { crashes::over() }
        });
        if !goes_in {
            std::thread::spawn(move || upkeep::left_out(&dir, pair));
            return log("start: Evi stays out: Phoenix crashed right after starting with it, twice in a row. It's tried again in a few hours, or with a new Evi or a new Phoenix");
        }
    }
    // (reads what's known of this build, and with it the environment, while nothing else runs)
    let known = img.known();
    // Now: Phoenix reads its themes when its own code runs
    unsafe { colours::early(&img) };
    let settings = upkeep::asked_to_open();
    sys::watch_foreground();
    // Threads have the name of the one that started them: Advanced > Performance counts Evi's by it
    let _ = std::thread::Builder::new().name("evi".into()).spawn(move || {
        let t = std::time::Instant::now();
        if known {
            connect(&img);
        } else {
            // A build that came out after this Evi: evi.rest usually has its answers by now. Not waited
            // for long, and Phoenix's program is read meanwhile, in case it hasn't
            let there = std::thread::scope(|s| {
                s.spawn(|| img.read());
                scans::ask(img.id).recv_timeout(std::time::Duration::from_millis(600)).unwrap_or(false)
            });
            // Everything at once here, then the hooks find it done. (With one turned off its own search
            // mustn't run either, so each looks for its own)
            let look = !there && !pulls::any_off(img.id);
            std::thread::scope(|s| {
                if look {
                    s.spawn(|| unsafe { check_build(&img, std::path::Path::new("/proc/self/exe")) });
                }
                connect(&img);
                log(&format!("scans: the first hooks were in after {} ms", t.elapsed().as_millis()));
            });
        }
        // Before the plugins: they ask what works as they start. (What Phoenix is told by then is kept
        // for them: who's signed in, its channels)
        put_in(&img);
        // Starts the plugins switched on
        data::Data::load();
        plugins::watch();
        cost::start();
        stream::start();
        pulls::start();
        pages::start();
        badges::start();
        let on: Vec<&str> = host::features().into_iter().filter(|f| f.1).map(|f| f.0).collect();
        log(&format!("plugins: features on this Phoenix: {}", on.join(", ")));
        scans::finish(img.id, &pulls::left_out());
        img.searched();
        // A build this PC read: evi.rest gets the answers (if this Evi is one of Evi's developers')
        let id = img.id;
        std::thread::spawn(move || scans::upload(id));
        pulls::tell_hooks();
        std::thread::spawn(upkeep::run);
        if let Some(tab) = settings {
            surface::open(tab.as_deref());
        }
        let known = if known { "known" } else { "new here" };
        log(&format!("scans: Phoenix build {:016x} ({known}) read in {} ms, {} searches of it", img.id, t.elapsed().as_millis(), crate::scan::walks()));
    });
}

/// Phoenix ends on purpose, or is about to become another program: this start didn't crash. Does nothing
/// in a process that isn't the Phoenix that started
pub fn goodbye() {
    crashes::over();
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
    }
}
