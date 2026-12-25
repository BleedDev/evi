//! Evi's parts inside Phoenix's own UI (Windows x64). Each integration names its places by their
//! offsets in one build; `sigs` finds them in whichever build runs. A group checks its entire set
//! before redirecting any call onto a single `PAGE_EXECUTE_READ` page, and stays off if one fails.
use crate::{scan::Image, tint};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    OnceLock,
};
use windows::Win32::System::{
    Diagnostics::Debug::FlushInstructionCache,
    Memory::{VirtualProtect, PAGE_EXECUTE_READ, PAGE_PROTECTION_FLAGS},
    Threading::GetCurrentProcess,
};

pub(crate) mod channels;
pub(crate) mod composer_actions;
pub(crate) mod custom_status;
pub(crate) mod discord_ops;
pub(crate) mod fonts;
pub(crate) mod gifs;
pub(crate) mod header;
pub(crate) mod history_ops;
pub(crate) mod identify;
pub(crate) mod labels;
pub(crate) mod menu;
pub(crate) mod messages_http;
pub(crate) mod navigation;
pub(crate) mod notifications;
pub(crate) mod quests;
pub(crate) mod sidebar;
pub(crate) mod sigs;
pub(crate) mod spotify;
pub(crate) mod targets;
pub(crate) mod viewer;
pub(crate) mod voice;

pub(crate) use sigs::{at, Slot};

static BASE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn base() -> usize {
    BASE.load(Ordering::Acquire)
}

pub(crate) type Check = (usize, &'static [u8]);

pub(crate) struct Site {
    pub(crate) at: usize,
    pub(crate) target: usize,
    pub(crate) adapter: *const (),
}
impl Site {
    pub(crate) const fn new(at: usize, target: usize, adapter: *const ()) -> Self {
        Self { at, target, adapter }
    }
}

pub(crate) struct Group {
    pub(crate) name: &'static str,
    pub(crate) active: &'static AtomicBool,
    pub(crate) evidence: &'static [Check],
    pub(crate) data: &'static [Check],
    pub(crate) slots: &'static [Slot],
    pub(crate) sites: Vec<Site>,
    /// Deferred detour installer run on the worker thread before plugins load.
    pub(crate) hook: Option<unsafe fn(&Image) -> Result<(), String>>,
}

impl Group {
    /// Checks the code this group relies on, and reads the offsets it uses out of it
    pub(crate) fn verify_text(&self, places: &sigs::Places, start: usize, text: &[u8]) -> Result<Vec<(&'static AtomicUsize, usize)>, String> {
        let mut check = sigs::Checker::new(places, start, text, self.slots);
        check.group(self.name)?;
        for &(name, bytes) in self.evidence {
            check.evidence(name, bytes)?;
        }
        for site in &self.sites {
            check.call(site.at, site.target)?;
        }
        check.slots()
    }

    unsafe fn verify_image(&self, places: &sigs::Places, img: &Image, text: &[u8]) -> Result<Vec<(&'static AtomicUsize, usize)>, String> {
        let slots = self.verify_text(places, img.text.0 - img.base, text)?;
        for &(name, expected) in self.data {
            let address = img.base + places.get(name).ok_or_else(|| format!("{name:#x} isn't in this build"))?;
            if img.rdata_left(address) < expected.len()
                || std::slice::from_raw_parts(address as *const u8, expected.len()) != expected
            {
                return Err(format!("read-only data {name:#x} differs"));
            }
        }
        if self.sites.is_empty() && self.evidence.is_empty() && self.hook.is_none() {
            return Err("empty integration group".into());
        }
        Ok(slots)
    }
}

fn groups() -> Vec<Group> {
    vec![
        menu::group(),
        crate::native_rows::group(),
        sidebar::group(),
        channels::group(),
        header::group(),
        composer_actions::group(),
        gifs::group(),
        viewer::group(),
        labels::group(),
        targets::group(),
        history_ops::group(),
        discord_ops::group(),
        messages_http::group(),
        quests::group(),
    ]
}

struct Pending {
    name: &'static str,
    active: &'static AtomicBool,
    hook: Option<unsafe fn(&Image) -> Result<(), String>>,
    result: Result<(), String>,
}

static PENDING: OnceLock<Vec<Pending>> = OnceLock::new();

/// Runs in `DllMain` before Phoenix starts threads, on a build whose places are known already.
/// Another build is searched after its first frame (`install_new`).
pub(crate) unsafe fn install(img: &Image) {
    BASE.store(img.base, Ordering::Release);
    if let Some(places) = sigs::known(img.id) {
        place(img, sigs::set(places));
    }
}

/// On the worker thread, once Phoenix is drawing: a build Evi hasn't met is searched, once.
pub(crate) unsafe fn install_new(img: &Image) {
    if PENDING.get().is_none() {
        place(img, sigs::set(sigs::search(img)));
        finalize(img);
    }
}

/// Verifies every group and patches the verified call sites onto one `PAGE_EXECUTE_READ` page.
/// Leaves `host::able` and `retour` detours to `finalize()` on the worker thread.
unsafe fn place(img: &Image, places: &sigs::Places) {
    let text = std::slice::from_raw_parts(img.text.0 as *const u8, img.text.1);
    let mut verified: Vec<_> = groups()
        .into_iter()
        .map(|mut g| {
            let r = g.verify_image(places, img, text).map(|slots| slots.into_iter().for_each(|(slot, now)| slot.store(now, Ordering::Release)));
            if r.is_ok() {
                // From here on, where they are in this build
                for site in &mut g.sites {
                    site.at = places.get(site.at).unwrap_or(site.at);
                }
            }
            (g, r)
        })
        .collect();
    let fail_sites = |v: &mut [(Group, Result<(), String>)], msg: &str| {
        for (g, r) in v {
            if r.is_ok() && !g.sites.is_empty() {
                *r = Err(msg.into());
            }
        }
    };
    let total_sites: usize = verified.iter().filter(|(_, r)| r.is_ok()).map(|(g, _)| g.sites.len()).sum();
    let stubs = if total_sites == 0 {
        None
    } else if total_sites > 256 {
        fail_sites(&mut verified, "too many native UI sites");
        None
    } else if let Some(page) = tint::alloc_near(img.base) {
        Some(page)
    } else {
        fail_sites(&mut verified, "no space for native UI adapters");
        None
    };

    let mut group_slots = vec![Vec::new(); verified.len()];
    if let Some(page) = stubs {
        let mut cursor = 0usize;
        for ((g, r), slots) in verified.iter_mut().zip(&mut group_slots) {
            if r.is_err() || g.sites.is_empty() {
                continue;
            }
            let mut planned = Vec::with_capacity(g.sites.len());
            for site in &g.sites {
                let slot = page.add(cursor * 16);
                if tint::rel32(img.base + site.at + 5, slot as usize).is_none() {
                    *r = Err("adapter out of range".into());
                    planned.clear();
                    break;
                }
                // jmp [rip] preserves every argument, including stack arguments.
                slot.cast::<[u8; 6]>().write([0xff, 0x25, 0, 0, 0, 0]);
                slot.add(6).cast::<*const ()>().write_unaligned(site.adapter);
                planned.push((img.base + site.at, slot as usize));
                cursor += 1;
            }
            *slots = planned;
        }
        let mut old = PAGE_PROTECTION_FLAGS(0);
        if let Err(err) = VirtualProtect(page.cast(), 4096, PAGE_EXECUTE_READ, &mut old)
            .and_then(|()| FlushInstructionCache(GetCurrentProcess(), Some(page.cast()), cursor * 16))
        {
            fail_sites(&mut verified, &err.to_string());
            group_slots.iter_mut().for_each(Vec::clear);
        }
    }

    let pending = verified
        .into_iter()
        .zip(group_slots)
        .map(|((g, mut r), planned)| {
            if r.is_ok() {
                for (at, stub) in planned {
                    if let Err(e) = tint::recall(at, stub) {
                        r = Err(e);
                        break;
                    }
                }
                if r.is_ok() && g.hook.is_none() {
                    g.active.store(true, Ordering::Release);
                }
            }
            Pending { name: g.name, active: g.active, hook: g.hook, result: r }
        })
        .collect();
    let _ = PENDING.set(pending);
}

/// Runs on the worker thread before `Data::load()`: completes deferred detours (`fonts`,
/// `native_commands`), logs status, updates `host::able`, and finalizes `native_rows`.
pub(crate) unsafe fn finalize(img: &Image) {
    let Some(pending) = PENDING.get() else { return };
    let (
        mut rows_ready,
        mut channels_ready,
        mut header_ready,
        mut composer_ready,
        mut history_ops_ready,
        mut discord_ops_ready,
        mut quests_ready,
    ) = (false, false, false, false, false, false, false);
    for entry in pending {
        let result = match (&entry.result, entry.hook) {
            (Ok(()), Some(install_hook)) => {
                let r = install_hook(img);
                if r.is_ok() {
                    entry.active.store(true, Ordering::Release);
                }
                r
            }
            (Ok(()), None) => Ok(()),
            (Err(e), _) => Err(e.clone()),
        };
        let ok = result.is_ok();
        match entry.name {
            "native_person_rows" => rows_ready = ok,
            "native_channel_pins" => channels_ready = ok,
            "native_header_actions" => header_ready = ok,
            "native_composer_actions" => composer_ready = ok,
            "native_history_ops" => history_ops_ready = ok,
            "native_discord_ops" => discord_ops_ready = ok,
            "native_quests" => quests_ready = ok,
            _ => {}
        }
        if !matches!(
            entry.name,
            "native_channel_pins"
                | "native_header_actions"
                | "native_composer_actions"
                | "native_discord_ops"
                | "native_quests"
        ) {
            crate::host::able(entry.name, ok);
        }
        match result {
            Ok(()) => crate::log(&format!("Phoenix: {} ready", entry.name)),
            Err(e) => crate::log(&format!("Phoenix: {} off ({e})", entry.name)),
        }
    }
    let discord_ops_live = discord_ops_ready && history_ops_ready;
    let quests_live = quests_ready && history_ops_ready;
    let any_discord_ops = discord_ops_live || quests_live;
    crate::host::able("native_channel_pins", channels_ready && rows_ready);
    crate::host::able("native_header_actions", header_ready && rows_ready);
    crate::host::able("native_composer_actions", composer_ready && header_ready && rows_ready);
    crate::host::able("native_discord_ops", discord_ops_live);
    crate::host::able("native_quests", quests_live);
    crate::host::able("discord_ops", any_discord_ops);
    crate::host::able("ext.discord_ops", any_discord_ops);
    if rows_ready {
        crate::native_rows::finalize();
    }
}

static SCANNED_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Installs the 6 signature/string-scanned native integrations (`scans.rs` cached; build-independent).
pub(crate) unsafe fn install_scanned(img: &Image) {
    if SCANNED_INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    let items: [(&str, Result<(), String>); 6] = [
        ("native_commands", crate::native_commands::install(img)),
        ("native_font_families", fonts::install(img)),
        ("native_message_sound", notifications::install(img)),
        ("native_share_picker", voice::install(img)),
        ("native_navigation", navigation::install(img)),
        ("native_identify", identify::install(img)),
    ];
    for (name, res) in items {
        let ok = res.is_ok();
        crate::host::able(name, ok);
        if name == "native_identify" {
            crate::host::able("identify_properties", ok);
        }
        match res {
            Ok(()) => crate::log(&format!("Phoenix: {name} ready")),
            Err(e) => crate::log(&format!("Phoenix: {name} off ({e})")),
        }
    }
}

/// For `lib.rs::check_build` / `bin/probe.rs`: verifies every integration without patching.
pub(crate) unsafe fn check(img: &Image) -> Vec<(&'static str, &'static str, Result<(), String>)> {
    let mut out = vec![
        ("native_commands", "native_commands", crate::native_commands::find(img).map(|f| crate::log(&format!("commands: table {:#x} ({}), collect {:#x}, classify {:#x}, submit {:#x}", f.table - img.base, f.builtins, f.collect - img.base, f.classify - img.base, f.submit_site - img.base)))),
        ("native_command_options", "", crate::native_commands::find(img).and_then(|f| crate::native_commands::find_resolver(img, f.table)).map(|r| crate::log(&format!("commands: resolve {:#x}", r.resolve - img.base)))),
        ("native_font_families", "native_font_families", fonts::find(img).map(|(l, s)| crate::log(&format!("fonts: local {:#x}, shared {:#x}", l - img.base, s - img.base)))),
        ("native_message_sound", "native_message_sound", notifications::find(img).map(|f| crate::log(&format!("notifications: submit {:#x}", f - img.base)))),
        ("native_share_picker", "", voice::find(img).map(|f| crate::log(&format!("voice: stream label {:#x}", f - img.base)))),
        ("native_navigation", "native_navigation", navigation::find(img).map(|f| crate::log(&format!("navigation: open {:#x}", f - img.base)))),
        ("native_identify", "identify_properties", identify::find(img).map(|(f, d)| crate::log(&format!("identify: serialize {:#x}, dealloc {:?}", f - img.base, d.map(|a| a - img.base))))),
    ];
    let text = std::slice::from_raw_parts(img.text.0 as *const u8, img.text.1);
    let places = sigs::known(img.id).unwrap_or_else(|| sigs::search(img));
    out.extend(groups().into_iter().map(|g| {
        let features = match g.name {
            "native_person_rows" => "native_person_rows, chat_header, member_list, dm_list, friends_list",
            "native_dm_list" => "native_dm_list",
            "native_channel_pins" => "native_channel_pins",
            "native_header_actions" => "native_header_actions",
            "native_composer_actions" => "native_composer_actions",
            "native_gif_picker" => "native_gif_picker",
            "native_viewer_zoom" => "native_viewer_zoom",
            "native_menu_tree" => "attach_menu",
            "lookup" => "lookup",
            "native_history_ops" => "native_history_ops",
            "native_discord_ops" => "native_discord_ops, discord_ops, ext.discord_ops",
            "native_quests" => "native_quests, discord_ops, ext.discord_ops",
            _ => "",
        };
        let res = g.verify_image(&places, img, text).map(|_| ());
        (g.name, features, res)
    }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_calls_and_checks() {
        let mut seen = std::collections::HashSet::new();
        let mut total_sites = 0usize;
        for group in groups() {
            assert!(group.verify_text(&sigs::Places::reference(), 0, &[]).is_err(), "{}", group.name);
            total_sites += group.sites.len();
            for site in group.sites {
                assert!(seen.insert(site.at), "duplicate site +{:#x}", site.at);
                assert!(!site.adapter.is_null());
            }
        }
        assert!(total_sites <= 256, "all stubs must fit in one 4KB page");
    }

    /// Static files only; nothing is run. Several builds, separated by `;`.
    #[test]
    #[ignore = "set EVI_PHOENIX_STATIC to unmodified Discord.exe files"]
    fn offline_image() {
        use sigs::Code;
        for path in std::env::split_paths(&std::env::var_os("EVI_PHOENIX_STATIC").unwrap()) {
            let file = sigs::tests::File::open(&path);
            let t = std::time::Instant::now();
            let places = sigs::resolve(&file);
            println!("{} (build {:016x}): searched in {} ms", path.display(), file.id, t.elapsed().as_millis());
            if let Some(known) = sigs::known(file.id) {
                for name in sigs::named() {
                    assert_eq!(places.get(name), known.get(name), "{name:#x}");
                }
            }
            let (start, text) = file.text();
            let mut text = text.to_vec();
            for group in groups() {
                let slots = match group.verify_text(&places, start, &text) {
                    Ok(slots) => slots,
                    Err(e) => {
                        println!("  {} off: {e}", group.name);
                        assert!(sigs::known(file.id).is_none(), "{} is off on a build Evi knows", group.name);
                        continue;
                    }
                };
                for &(name, expected) in group.data {
                    assert_eq!(file.bytes(places.get(name).unwrap(), expected.len()), Some(expected), "{name:#x}");
                }
                // One changed byte anywhere in a call, or in evidence, turns the group off
                for site in &group.sites {
                    let i = places.get(site.at).unwrap() - start + 1;
                    text[i] ^= 1;
                    assert!(group.verify_text(&places, start, &text).is_err());
                    text[i] ^= 1;
                }
                for &(name, _) in group.evidence {
                    let i = places.get(name).unwrap() - start;
                    text[i] ^= 1;
                    assert!(group.verify_text(&places, start, &text).is_err(), "unchanged at {name:x}");
                    text[i] ^= 1;
                }
                let slots: Vec<String> = slots.iter().map(|s| format!("{:#x}", s.1)).collect();
                println!("  {} on: {} calls, {} checks, slots [{}]", group.name, group.sites.len(), group.evidence.len() + group.data.len(), slots.join(", "));
            }
        }
    }
}
