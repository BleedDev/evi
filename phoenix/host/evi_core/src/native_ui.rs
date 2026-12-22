//! Phoenix 2.0.101989 (stable, Windows x64). Each integration owns its own call sites and
//! verifies the entire set before redirecting any of them onto a single `PAGE_EXECUTE_READ` page.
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
pub(crate) mod targets;
pub(crate) mod viewer;
pub(crate) mod voice;

pub(crate) const BUILD: u64 = 0x12b9_0a00_ca39_6af2;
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
    pub(crate) sites: Vec<Site>,
    /// Deferred detour installer run on the worker thread before plugins load.
    pub(crate) hook: Option<unsafe fn(&Image) -> Result<(), String>>,
}

impl Group {
    pub(crate) fn verify_text(&self, build: u64, start: usize, text: &[u8]) -> Result<(), String> {
        if build != BUILD {
            return Err("unknown Phoenix image".into());
        }
        let check = |at: usize, bytes: &[u8]| {
            if at.checked_sub(start).and_then(|i| text.get(i..)?.get(..bytes.len())) != Some(bytes) {
                return Err(format!("{} differs at +{at:#x}", self.name));
            }
            Ok(())
        };
        for &(at, bytes) in self.evidence {
            check(at, bytes)?;
        }
        for site in &self.sites {
            check(site.at, &[0xe8])?;
            let delta = tint::rel32(site.at + 5, site.target).ok_or("invalid relative call")?;
            check(site.at + 1, &delta)?;
        }
        Ok(())
    }

    unsafe fn verify_image(&self, img: &Image, text: &[u8]) -> Result<(), String> {
        self.verify_text(img.id, img.text.0 - img.base, text)?;
        for &(at, expected) in self.data {
            let address = img.base + at;
            if img.rdata_left(address) < expected.len()
                || std::slice::from_raw_parts(address as *const u8, expected.len()) != expected
            {
                return Err(format!("{} read-only data differs at +{at:#x}", self.name));
            }
        }
        if self.sites.is_empty() && self.evidence.is_empty() && self.hook.is_none() {
            return Err("empty integration group".into());
        }
        Ok(())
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

/// Runs in `DllMain` before Phoenix starts threads: verifies all exact-build groups and
/// patches verified call sites onto one `PAGE_EXECUTE_READ` page. Defers I/O, `host::able`,
/// and `retour` detours to `finalize()` on the worker thread.
pub(crate) unsafe fn install(img: &Image) {
    if img.id != BUILD || BASE.compare_exchange(0, img.base, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;
    }
    let text = std::slice::from_raw_parts(img.text.0 as *const u8, img.text.1);
    let mut verified: Vec<_> = groups().into_iter().map(|g| { let r = g.verify_image(img, text); (g, r) }).collect();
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

/// For `lib.rs::check_build` / `bin/probe.rs`: verifies scanned + exact-build integrations without patching.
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
        let res = g.verify_image(img, text);
        (g.name, features, res)
    }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_calls_and_version_gate() {
        let mut seen = std::collections::HashSet::new();
        let mut total_sites = 0usize;
        for group in groups() {
            assert!(group.verify_text(0, 0, &[]).is_err(), "{}", group.name);
            assert!(group.verify_text(BUILD, 0, &[]).is_err(), "{}", group.name);
            total_sites += group.sites.len();
            for site in group.sites {
                assert!(seen.insert(site.at), "duplicate site +{:#x}", site.at);
                assert!(!site.adapter.is_null());
            }
        }
        assert!(total_sites <= 256, "all stubs must fit in one 4KB page");
    }

    #[test]
    #[ignore = "set EVI_PHOENIX_STATIC to a disposable, unmodified 2.0.101989 file"]
    fn offline_image() {
        let file = std::fs::read(std::env::var_os("EVI_PHOENIX_STATIC").unwrap()).unwrap();
        let u32_at = |i: usize| u32::from_le_bytes(file[i..i + 4].try_into().unwrap()) as usize;
        let u16_at = |i: usize| u16::from_le_bytes(file[i..i + 2].try_into().unwrap()) as usize;
        let pe = u32_at(0x3c);
        assert_eq!(u32_at(pe), 0x4550);
        let first = pe + 24 + u16_at(pe + 20);
        let end = first + 40 * u16_at(pe + 6);
        let mut build = 0xcbf29ce484222325u64;
        for bytes in [&file[pe + 8..pe + 12], &file[pe + 80..pe + 84], &file[pe + 88..pe + 92], &file[first..end]] {
            for &b in bytes {
                build = (build ^ b as u64).wrapping_mul(0x100000001b3);
            }
        }
        assert_eq!(build, BUILD);
        let section = (first..end).step_by(40).find(|&i| file[i..].starts_with(b".text\0")).unwrap();
        let (start, offset) = (u32_at(section + 12), u32_at(section + 20));
        let mut text = file[offset..offset + u32_at(section + 8)].to_vec();
        for group in groups() {
            group.verify_text(build, start, &text).unwrap();
            for &(rva, expected) in group.evidence {
                let i = rva - start;
                text[i] ^= 1;
                assert!(group.verify_text(build, start, &text).is_err(), "unchanged at {rva:x}");
                text[i] ^= 1;
                assert!(!expected.is_empty());
            }
            for &(rva, expected) in group.data {
                let h = (first..end).step_by(40).find(|&i| (u32_at(i + 12)..u32_at(i + 12) + u32_at(i + 16)).contains(&rva)).unwrap();
                let off = u32_at(h + 20) + rva - u32_at(h + 12);
                assert_eq!(file[off..off + expected.len()], *expected, "+{rva:#x}");
            }
            for site in &group.sites {
                let i = site.at - start + 1;
                text[i] ^= 1;
                assert!(group.verify_text(build, start, &text).is_err());
                text[i] ^= 1;
            }
            println!("{}: {} calls, {} additional layout checks", group.name, group.sites.len(), group.evidence.len() + group.data.len());
        }
    }
}
