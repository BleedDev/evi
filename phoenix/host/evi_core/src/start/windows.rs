//! Evi's start on Windows: the DLL's entry, and the order everything goes in.

use std::ffi::c_void;

use crate::phoenix::gateway::{string_clone, unpacker};
use crate::scan::{self, Image};
use crate::settings_section::{evi_sections, find_header, find_party_badge, find_subnav, install, locate};
use crate::{
    backdrop, badges, bars, chain, colours, comp, cost, data, frame, gateway, glass, gpui_text, history, host, in_frame, inject, label, log, log_panics, menus, native_commands, native_ui, notices, page_body, page_element, pages, pulls, redraw, render, scans,
    sounds, stand_in, stream, sys, tint, trace, under, update,
};

/// Everything Evi looks for in a Phoenix build, each as found or why not: run on a new build
/// (bin/probe.rs maps its exe without running it) to see what still works before anyone updates.
/// (what it is, the plugin features it brings, the result)
pub unsafe fn check_build(img: &Image, exe: &std::path::Path) -> Vec<(&'static str, &'static str, Result<(), String>)> {
    let answers = badges::find(img);
    let way = match &answers {
        Ok(badges::Way::Seeds(s)) => {
            log(&format!("badges: every answer read at {:#x}", s.text - img.base));
            "Discord's answers, read by one function for every type"
        }
        Ok(badges::Way::Readers(_)) => "Discord's answers, read by a function for each type",
        Err(_) => "Discord's answers",
    };
    let answers = || answers.as_ref().map_err(String::clone);
    let mut checks = vec![
        ("Evi's settings section", "", locate(img).and_then(|f| evi_sections(img, f.table, &f.borrowed, f.billing_page)).map(|_| ())),
        ("Phoenix saying which settings page it shows", "", locate(img).and_then(|f| find_header(img, f.label_fn)).map(|h| log(&format!("settings header: {:#x}", h - img.base)))),
        ("Evi's rows' own pages", "", page_body::find(img).map(|b| b.iter().for_each(|b| log(&format!("page body: {:#x}, box {:#x}, id {:#x}, styles {:x?}", b.at - img.base, b.new - img.base, b.id - img.base, b.styles.iter().map(|s| s - img.base).collect::<Vec<_>>()))))),
        ("Evi's pages in GPUI's own frame", "", in_frame::find(img).map(|a| log(&format!("in frame: {}", in_frame::said(img, &a))))),
        ("no sub-rows under Evi's rows", "", find_subnav(img).map(|h| log(&format!("sidebar sub-rows: {:#x}", h - img.base)))),
        ("Developers' icon, not Party Mode's badge", "", find_party_badge(img).map(|at| log(&format!("party badge checks: {}", at.iter().map(|a| format!("{:#x}", a - img.base)).collect::<Vec<_>>().join(", "))))),
        ("Evi's element in Phoenix's pages", "", page_element::find(img).map(|t| log(&format!("page children: {:x?}", t.iter().map(|t| t - img.base).collect::<Vec<_>>())))),
        ("Evi's pages in Phoenix's windows", "", comp::check(img)),
        ("gateway events", "gateway, me", unpacker(img).map(|_| ())),
        ("replacing gateway events", "rewrite", string_clone(img).map(|_| ())),
        ("colouring text (GPUI shape_text)", "", gpui_text::find(img).map(|_| ())),
        ("colouring text (GPUI line painter)", "colour", gpui_text::find_painter(img).map(|(f, at)| log(&format!("line painter: {:#x}, text at {at:#x}", f - img.base)))),
        ("deleted messages' red bar (GPUI Scene::batches)", "", bars::find(img).map(|_| ())),
        ("messages on screen", "chat, here", img.find_rdata(b"chat-messages-").map(|_| ()).ok_or_else(|| "no \"chat-messages-\" ids".to_string())),
        ("row tints", "tint", tint::check(img)),
        ("themes (Phoenix's colours)", "", colours::check(img)),
        ("message labels and notes", "labels, notes", label::check(img)),
        ("drawing all of Phoenix's window again", "", redraw::find(img).map(|(f, _)| log(&format!("redraw: everything {:#x}", f - img.base)))),
        ("wallpaper under Phoenix's frames", "", glass::find(img).map(|f| log(&format!("wallpaper: frames drawn at {:#x}", f - img.base)))),
        ("drawing in GPUI's frame", "", frame::find(img).map(|f| log(&format!("frame: {:x?}", f.iter().map(|a| a - img.base).collect::<Vec<_>>())))),
        ("sending Phoenix events", "dispatch", inject::find(img).map(|f| log(&format!("inject: send {:#x}", f - img.base)))),
        ("Enter running plugins' commands", "", native_commands::find(img).and_then(|f| match (f.trigger, f.empties) {
            (Some(_), true) => Ok(()),
            (at, empties) => Err(format!("list closes: {}, message box empties: {empties}", at.is_some())),
        })),
        ("right-click menus", "", menus::find(img).map(|f| log(&format!("menus: to_leyline {:#x}", f - img.base)))),
        ("making plugins' menu items", "", menus::find_make(img).map(|f| log(&format!("menus: row new, with_id, subtext, tone {:x?}", f.iter().map(|a| a - img.base).collect::<Vec<_>>())))),
        ("greying out plugins' menu items", "", menus::find_off(img).map(|f| log(&format!("menus: enabled {:#x}", f - img.base)))),
        ("Discord's sounds by name", "", sounds::check(img)),
        ("lines under names in the DM list", "under_names", under::find(img).map(|(l, r)| log(&format!("under names: line {:#x}, row {:#x}", l - img.base, r - img.base)))),
        ("plugins' menu items", "", menus::find_views(img).map(|(c, r)| log(&format!("menus: views {:#x}, reserve {:#x}", c - img.base, r - img.base)))),
        ("kept attachments standing in", "", stand_in::find(img).map(|f| log(&format!("stand-in: Request::new {:#x}", f - img.base)))),
        (way, "", answers().map(|_| ())),
        ("Evi's badges on profiles", "decorate_profiles", answers().and_then(|w| w.of(img, badges::Kind::Profile)).map(|f| log(&format!("badges: profiles read at {}", badges::offsets(img, &f))))),
        ("Evi's badges in Phoenix's badge list", "", answers().and_then(|w| w.of(img, badges::Kind::Badges)).and_then(|r| badges::find_path(img).map(|p| (r, p))).map(|(r, p)| log(&format!("badges: lists read at {}, path {:#x}", badges::offsets(img, &r), p - img.base)))),
        ("loaded messages to plugins", "", answers().and_then(|w| history::find(img, w)).map(|r| log(&format!("history: messages read at {}", badges::offsets(img, &r))))),
        ("hiding and ordering Evi's badges", "", badges::find_save(img).map(|(f, o, h)| log(&format!("badges: settings lists {:#x} (order {:#x}, hidden {:#x})", f - img.base, o - img.base, h - img.base)))),
    ];
    checks.extend(native_ui::check(img, exe));
    checks
}

/// Installed by Setup (this DLL in %LOCALAPPDATA%\Evi\phoenix, beside evi_starter.exe): points
/// Discord's shortcuts, autostart and discord:// links at the starter again, as Discord can put its
/// own back when it updates. Changes nothing that's already so. Returns whether this is the
/// installed Evi (which then also keeps itself up to date, update.rs).
fn heal() -> bool {
    let Some(dir) = unsafe { sys::own_path() }.and_then(|p| p.parent().map(std::path::Path::to_path_buf)) else { return false };
    let starter = dir.join("evi_starter.exe");
    let installed = std::env::var_os("LOCALAPPDATA").map(|l| std::path::PathBuf::from(l).join(r"Evi\phoenix"));
    let same = installed.as_ref().and_then(|i| std::fs::canonicalize(i).ok()) == std::fs::canonicalize(&dir).ok();
    if same && starter.is_file() {
        if let Err(e) = std::process::Command::new(&starter).arg("--heal").spawn() {
            log(&format!("evi_core: can't check Discord's shortcuts: {e}"));
        }
        return true;
    }
    false
}

#[no_mangle]
#[allow(non_snake_case)]
extern "system" fn DllMain(_h: *mut c_void, reason: u32, _r: *mut c_void) -> i32 {
    if reason == 1 {
        log_panics();
        // Before Phoenix runs any of its own code (the launcher loads Evi first): watch it set up
        // its windows' composition, so Evi's pages can draw inside them
        let base = unsafe { Image::current() }.map(|img| {
            // Before the panels are glass: under them Phoenix's frames have to be see-through too
            if backdrop::on_at_start() && img.known() {
                if let Err(e) = pulls::hook(&img, "wallpaper", || unsafe { glass::install(&img) }) {
                    log(&format!("wallpaper: can't show: {e}"));
                }
            }
            // Themes first: Phoenix reads its colours early
            unsafe { colours::early(&img) };
            // These small, versioned UI call sites include hot text layout paths.
            // Verify and bind them before the launcher lets Phoenix draw a frame.
            unsafe { native_ui::install(&img) };
            // Before Phoenix makes anything: each row, header and call then has the box covers go by
            if img.known() {
                match pulls::hook(&img, "frame", || unsafe { frame::install(&img) }) {
                    Ok(()) => native_ui::entries::frames_read(true),
                    Err(e) => log(&format!("pages: no drawing in GPUI's frame: {e}")),
                }
                native_ui::covers_settled(false);
            }
            if let Err(e) = unsafe { comp::hook_imports(&img) } {
                log(&format!("pages: can't draw in Phoenix's windows: {e}"));
            }
            img.base
        });
        // (No DISCORD_GPUI_DAMAGE=verify, even in probe mode: Phoenix then draws every frame twice
        // and reads it back, 114% CPU; it made the user's Discord lag on 2026-12-19)
        if let Ok(base) = base {
            pages::start();
            render::start(base);
        }
        std::thread::spawn(|| {
            log(&format!("evi_core {} ({}) loaded", env!("CARGO_PKG_VERSION"), env!("EVI_BUILD")));
            let started = std::time::Instant::now();
            let answers = unsafe { Image::current() }.ok().filter(|img| !img.known()).map(|img| scans::ask(img.id));
            if let Err(e) = unsafe { chain::install() } {
                log(&format!("starter: can't follow restarts: {e}"));
            }
            // Complete deferred native detours and publish capabilities before loading plugins
            // so Feature::NativePersonRows and scanned native_ui::* are accurate in new().
            if let Ok(img) = unsafe { Image::current() } {
                unsafe { native_ui::finalize(&img) };
                native_ui::read_ahead();
                // A Phoenix build that came out after this Evi: evi.rest usually knows it by now, and
                // the hooks below then need no scanning. Not waited for long: the gateway hook has to
                // be in before Phoenix connects
                if let Some(a) = &answers {
                    let _ = a.recv_timeout(std::time::Duration::from_millis(1500).saturating_sub(started.elapsed()));
                }
                // Before the plugins, which loading Evi's settings starts: that can take over a second,
                // and READY, which says who you are, comes once. The hook holds events until they run
                let gw_ok = pulls::hook(&img, "gateway", || unsafe { gateway::install(&img) }).map_err(|e| log(&format!("plugins: no gateway events: {e}"))).is_ok();
                host::able("gateway", gw_ok);
                host::able("me", gw_ok);
                host::able("ext.stream_cover", gw_ok);
                unsafe { native_ui::install_scanned(&img, true) };
            }
            data::Data::load();
            // evi.rest counts Evi for Phoenix as online while this is open (and says when badges change)
            cost::start();
            stream::start();
            pulls::start();
            notices::start();
            badges::start();
            if let Ok(img) = unsafe { Image::current() } {
                let ok = pulls::hook(&img, "dispatch", || unsafe { inject::install(&img) }).map_err(|e| log(&format!("plugins: can't send Phoenix events: {e}"))).is_ok();
                host::able("dispatch", ok);
                gateway::plugins_started();
                if let Err(e) = pulls::hook(&img, "stand-in", || unsafe { stand_in::install(&img) }) {
                    log(&format!("stand-in: kept attachments can't stand in: {e}"));
                }
                // The rest reads all of Phoenix's code (hundreds of MB): after Phoenix's first
                // frame, so it never holds up the window (on 2026-12-16, with the PC short on
                // memory, it held the first frame 2.5 s and Phoenix kept its startup size, the rest
                // of the window black)
                // A build Evi knows (scans.rs: shipped, from evi.rest, or scanned here before) needs
                // no reading, so everything goes in at once, before Phoenix shows settings
                let t = std::time::Instant::now();
                let mut known = img.known();
                if !known {
                    while comp::FRAMES.load(std::sync::atomic::Ordering::SeqCst) == 0 && t.elapsed() < std::time::Duration::from_secs(20) {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    // (evi.rest's answers, if they're still on their way)
                    if let Some(a) = &answers {
                        let _ = a.recv_timeout(std::time::Duration::from_secs(5).saturating_sub(started.elapsed()));
                    }
                    known = img.known();
                }
                if heal() {
                    std::thread::spawn(update::run);
                }
                if known {
                    log(&format!("scans: Phoenix build {:016x} is known; nothing to scan", img.id));
                } else {
                    log(&format!("pages: Phoenix's first frame is out ({} ms); finding the rest (build {:016x}, scanned once)", t.elapsed().as_millis(), img.id));
                }
                // Evi's settings section first: it's what people look for, and the chat features
                // below took 2.4 s more, so settings showed Phoenix's own sidebar until 4-5 s in
                match pulls::hook(&img, "settings", || unsafe { install() }) {
                    Ok(()) => log("settings section ready"),
                    Err(e) => log(&format!("settings section skipped: {e}")),
                }
                if let Err(e) = pulls::hook(&img, "redraw", || redraw::install(&img)) {
                    log(&format!("themes: new colours show as Phoenix draws things again: {e}"));
                }
                if !glass::ready() && !glass::failed() {
                    match pulls::hook(&img, "wallpaper", || unsafe { glass::install(&img) }) {
                        Ok(()) => backdrop::can_show(),
                        Err(e) => log(&format!("wallpaper: can't show: {e}")),
                    }
                }
                // Before the tint: with it, tinted rows carry which message they are (frame.rs)
                let in_frame = frame::on() || !frame::failed() && pulls::hook(&img, "frame", || unsafe { frame::install(&img) }).map_err(|e| log(&format!("pages: no drawing in GPUI's frame: {e}"))).is_ok();
                let ok = pulls::hook(&img, "tint", || unsafe { tint::install(&img) }).map_err(|e| log(&format!("pages: deleted messages aren't tinted by Phoenix: {e}"))).is_ok();
                host::able("tint", ok);
                let ok = pulls::hook(&img, "labels", || unsafe { label::install(&img) }).map_err(|e| log(&format!("pages: plugins' message labels aren't drawn by Phoenix: {e}"))).is_ok();
                host::able("labels", ok);
                host::able("notes", ok);
                // The red bar: in GPUI's frame (frame.rs), else after the sort
                if !in_frame {
                    if let Err(e) = pulls::hook(&img, "bars", || unsafe { bars::install(&img) }) {
                        log(&format!("pages: deleted messages have no red bar: {e}"));
                    }
                }
                let ok = pulls::hook(&img, "under-names", || unsafe { under::install(&img) }).map_err(|e| log(&format!("under names: off: {e}"))).is_ok();
                host::able("under_names", ok);
                let ok = pulls::hook(&img, "badges", || unsafe { badges::install(&img) }).map_err(|e| log(&format!("badges: Evi's badges aren't on profiles: {e}"))).is_ok();
                host::able("decorate_profiles", ok);
                // Loaded history to plugins (Message Logger keeps deleted messages in it)
                if let Err(e) = pulls::hook(&img, "history", || unsafe { history::install(&img) }) {
                    log(&format!("history: plugins don't see loaded messages: {e}"));
                }
                let ok = pulls::hook(&img, "menus", || unsafe { menus::install(&img) }).map_err(|e| log(&format!("menus: not watched: {e}"))).is_ok();
                host::able("menus", ok);
                unsafe { native_ui::install_scanned(&img, false) };
                native_ui::covers_settled(true);
                if let Err(e) = unsafe { trace::install(&img) } {
                    log(&format!("trace: {e}"));
                }
                // Not yet: a hook keeping HIDE's text out of the edit box. While tracing, on, to find it
                host::able("hide", trace::on());
                let ok = pulls::hook(&img, "colour", || unsafe { gpui_text::install(&img) }).map_err(|e| log(&format!("pages: plugins' text isn't coloured: {e}"))).is_ok();
                host::able("colour", ok);
                let on: Vec<&str> = host::features().into_iter().filter(|f| f.1).map(|f| f.0).collect();
                log(&format!("plugins: features on this Phoenix: {}", on.join(", ")));
                log(&format!("scans: everything in place ({} ms for settings and the chat features, {} searches of Phoenix's code)", t.elapsed().as_millis(), scan::walks()));
                // (a hook left out didn't look for its places)
                scans::finish(img.id, &pulls::left_out());
                // A build this PC scanned: evi.rest gets the answers (if this Evi is one of Evi's developers')
                let id = img.id;
                std::thread::spawn(move || scans::upload(id));
                pulls::tell_hooks();
            }
        });
    }
    1
}
