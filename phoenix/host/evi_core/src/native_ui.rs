//! Phoenix 2.0.101989 (stable, Windows x64). Each integration owns its own
//! set of call sites. Verify the entire set *before* redirecting any of them.
//! An incomplete set only forwards to Phoenix. Never hand a DLL an app pointer.
use crate::{scan::Image, tint};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use windows::Win32::System::{Diagnostics::Debug::FlushInstructionCache, Threading::GetCurrentProcess};

pub(crate) mod channels;
pub(crate) mod fonts;
pub(crate) mod gifs;
pub(crate) mod labels;
pub(crate) mod menu;
pub(crate) mod navigation;
pub(crate) mod notifications;
pub(crate) mod sidebar;
pub(crate) mod targets;
pub(crate) mod viewer;
pub(crate) mod voice;

const BUILD: u64 = 0x12b9_0a00_ca39_6af2;
static BASE: AtomicUsize = AtomicUsize::new(0);
fn base() -> usize {
    BASE.load(Ordering::Acquire)
}

type Check = (usize, &'static [u8]);
struct Site {
    at: usize,
    target: usize,
    adapter: *const (),
}
struct Group {
    name: &'static str,
    active: &'static AtomicBool,
    evidence: &'static [Check],
    data: &'static [Check],
    sites: Vec<Site>,
}
impl Group {
    fn verify(&self, build: u64, start: usize, text: &[u8]) -> Result<(), String> {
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

    unsafe fn install(&self, img: &Image, text: &[u8]) -> Result<(), String> {
        self.verify(img.id, img.text.0 - img.base, text)?;
        for &(at, expected) in self.data {
            let address = img.base + at;
            if img.rdata_left(address) < expected.len() || std::slice::from_raw_parts(address as *const u8, expected.len()) != expected {
                return Err(format!("{} read-only data differs at +{at:#x}", self.name));
            }
        }
        // Some adapters share an already-installed host hook and only need
        // validation of their constructors, layouts and ownership convention.
        if self.sites.is_empty() && !self.evidence.is_empty() {
            self.active.store(true, Ordering::Release);
            return Ok(());
        }
        if self.sites.len() > 256 || self.sites.is_empty() {
            return Err("invalid site count".into());
        }
        let stubs = tint::alloc_near(img.base).ok_or("no space for native UI adapters")?;
        for (n, site) in self.sites.iter().enumerate() {
            let slot = stubs.add(n * 16);
            tint::rel32(img.base + site.at + 5, slot as usize).ok_or("adapter out of range")?;
            // jmp [rip] preserves every argument, including stack arguments.
            slot.cast::<[u8; 6]>().write([0xff, 0x25, 0, 0, 0, 0]);
            slot.add(6).cast::<*const ()>().write_unaligned(site.adapter);
        }
        // No further writes to this page. Keep read/execute permission only.
        use windows::Win32::System::Memory::{VirtualProtect, PAGE_EXECUTE_READ, PAGE_PROTECTION_FLAGS};
        let mut old = PAGE_PROTECTION_FLAGS(0);
        VirtualProtect(stubs.cast(), 4096, PAGE_EXECUTE_READ, &mut old).map_err(|e| e.to_string())?;
        FlushInstructionCache(GetCurrentProcess(), Some(stubs.cast()), self.sites.len() * 16).map_err(|e| e.to_string())?;
        for (n, site) in self.sites.iter().enumerate() {
            tint::recall(img.base + site.at, stubs.add(n * 16) as usize)?;
        }
        self.active.store(true, Ordering::Release);
        Ok(())
    }
}
fn groups() -> Vec<Group> {
    vec![
        sidebar::group(),
        channels::group(),
        voice::group(),
        menu::group(),
        navigation::group(),
        gifs::group(),
        viewer::group(),
        notifications::group(),
        fonts::group(),
        labels::group(),
        targets::group(),
    ]
}

pub(crate) unsafe fn install(img: &Image) {
    if img.id != BUILD || BASE.compare_exchange(0, img.base, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;
    }
    for group in groups() {
        let result = group.install(img, std::slice::from_raw_parts(img.text.0 as *const u8, img.text.1));
        crate::host::able(group.name, result.is_ok());
        match result {
            Ok(()) => crate::log(&format!("Phoenix: {} ready", group.name)),
            Err(e) => crate::log(&format!("Phoenix: {} off ({e})", group.name)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unique_calls_and_version_gate() {
        let mut seen = std::collections::HashSet::new();
        for group in groups() {
            assert!(group.verify(0, 0, &[]).is_err());
            assert!(group.verify(BUILD, 0, &[]).is_err());
            for site in group.sites {
                assert!(seen.insert(site.at));
                assert!(!site.adapter.is_null());
            }
        }
    }
    #[test]
    #[ignore = "set EVI_PHOENIX_STATIC to a disposable, unmodified 2.0.101989 file"]
    fn offline_image() {
        // Read bytes as data. No loader, client code, hooks or installed paths.
        let file = std::fs::read(std::env::var_os("EVI_PHOENIX_STATIC").unwrap()).unwrap();
        let u32_at = |i: usize| u32::from_le_bytes(file[i..i + 4].try_into().unwrap()) as usize;
        let u16_at = |i: usize| u16::from_le_bytes(file[i..i + 2].try_into().unwrap()) as usize;
        let pe = u32_at(0x3c);
        assert_eq!(u32_at(pe), 0x4550);
        let first = pe + 24 + u16_at(pe + 20);
        let end = first + 40 * u16_at(pe + 6);
        let mut build = 0xcbf29ce484222325u64;
        for bytes in [
            &file[pe + 8..pe + 12],
            &file[pe + 80..pe + 84],
            &file[pe + 88..pe + 92],
            &file[first..end],
        ] {
            for &b in bytes {
                build = (build ^ b as u64).wrapping_mul(0x100000001b3);
            }
        }
        assert_eq!(build, BUILD);
        let section = (first..end).step_by(40).find(|&i| file[i..].starts_with(b".text\0")).unwrap();
        let start = u32_at(section + 12);
        let offset = u32_at(section + 20);
        let mut text = file[offset..offset + u32_at(section + 8)].to_vec();
        for group in groups() {
            group.verify(build, start, &text).unwrap();
            for &(rva, expected) in group.evidence {
                let i = rva - start;
                text[i] ^= 1;
                assert!(group.verify(build, start, &text).is_err(), "unchanged at {rva:x}");
                text[i] ^= 1;
                assert!(!expected.is_empty());
            }
            for &(rva, expected) in group.data {
                let h = (first..end)
                    .step_by(40)
                    .find(|&i| (u32_at(i + 12)..u32_at(i + 12) + u32_at(i + 16)).contains(&rva))
                    .unwrap();
                let offset = u32_at(h + 20) + rva - u32_at(h + 12);
                assert_eq!(file[offset..offset + expected.len()], *expected, "+{rva:#x}");
            }
            for site in &group.sites {
                let i = site.at - start + 1;
                text[i] ^= 1;
                assert!(group.verify(build, start, &text).is_err());
                text[i] ^= 1;
            }
            println!(
                "{}: {} calls, {} additional layout checks",
                group.name,
                group.sites.len(),
                group.evidence.len() + group.data.len()
            );
        }
    }
}
