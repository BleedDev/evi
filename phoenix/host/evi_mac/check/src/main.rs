//! What Evi looks for in the Mac's Phoenix, found in its file without a Mac:
//!   evi_mac_check <Discord>        each thing's place, or why it wasn't found. Exits 1 if anything is missing
//!   evi_mac_check <Discord> run    and hooks in them, with Phoenix's own code running (real.rs)
//!   evi_mac_check <a .dylib> whole whether Evi would load it
//!   evi_mac_check <Discord> writes what every 97th instruction changes, to compare with a disassembler
//!
//! The files of evi_core that do it are built in here as they are; what they ask of the rest of Evi is below.
#![allow(dead_code, unused_imports)]

#[cfg(unix)]
#[path = "../../../evi_core/src/image/mod.rs"]
pub mod image;
#[cfg(unix)]
pub use image as scan;

#[cfg(unix)]
#[path = "../../../evi_core/src/hook/arm64.rs"]
mod hook;

#[cfg(unix)]
#[path = "../../../evi_core/src/phoenix/mod.rs"]
mod phoenix;

/// Discord's fonts in its program, as Evi's pages look for them (paint/theme.rs)
#[cfg(unix)]
#[path = "../../../evi_core/src/paint/fonts.rs"]
mod fonts;

/// What Evi's pages and themes take from Phoenix's program: its colours and fonts
#[cfg(unix)]
fn looks(img: &image::Image) -> Result<String, String> {
    let at = img.find_rdata(b"{\n  \"name\": \"Mana\",\n  \"author\": \"Discord\"").ok_or("themes/mana.json isn't there")?;
    let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, img.rdata_left(at).min(4 << 20)) };
    let mana = serde_json::Deserializer::from_slice(bytes).into_iter::<serde_json::Value>().next().ok_or("no colours")?.map_err(|e| e.to_string())?;
    let themes: Vec<(&str, usize)> = mana["themes"].as_array().ok_or("no themes")?.iter().filter_map(|t| Some((t["id"].as_str()?, t["colors"].as_object()?.len()))).collect();
    if themes.iter().map(|t| t.0).ne(["dark", "light", "midnight", "darker"]) {
        return Err(format!("its themes are {themes:?}"));
    }
    let data = img.data_sections();
    let found: usize = data.iter().map(|&(at, len)| fonts::scan(unsafe { std::slice::from_raw_parts(at as *const u8, len) }).len()).sum();
    if found == 0 {
        return Err("Discord's fonts aren't there".into());
    }
    Ok(format!("{} colours in each of {} themes, {found} fonts", themes[0].1, themes.len()))
}

/// Evi's hooks themselves, as they are, and what they ask of the rest of Evi
#[cfg(all(target_os = "linux", target_arch = "aarch64", not(test)))]
#[path = "../../../evi_core/src/gateway.rs"]
mod gateway;
#[cfg(all(target_os = "linux", target_arch = "aarch64", not(test)))]
#[path = "../../../evi_core/src/inject.rs"]
mod inject;
#[cfg(all(target_os = "linux", target_arch = "aarch64", not(test)))]
#[path = "../../../evi_core/src/native_ui/typing.rs"]
mod typing;
#[cfg(all(target_os = "linux", target_arch = "aarch64", not(test)))]
mod real;

fn log(_: &str) {}

mod frame {
    pub fn probe() -> bool {
        false
    }
}

mod host {
    pub fn able(_: &str, _: bool) {}
}

mod discord {
    pub static READY_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    pub fn ready_seq_of(_user: &str) -> Option<u64> {
        None
    }
}

/// One plugin, which changes some messages and hides typing
mod plugins {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    pub static SEEN: AtomicUsize = AtomicUsize::new(0);
    pub static HIDES: AtomicBool = AtomicBool::new(false);

    pub fn changed(message: &str) -> String {
        format!("{message} and more than there's room for: {}", "y".repeat(message.len()))
    }

    pub fn gateway_on(_connection: usize, message: &mut [u8]) -> Option<Vec<u8>> {
        SEEN.fetch_add(1, Ordering::Relaxed);
        let message = std::str::from_utf8(message).unwrap();
        message.contains("CHANGE").then(|| changed(message).into_bytes())
    }

    pub mod services {
        pub fn hides_typing() -> bool {
            super::HIDES.load(std::sync::atomic::Ordering::Relaxed)
        }
    }
}

/// Nothing is kept: everything is looked for each time
mod scans {
    pub const MOST: usize = 2000;

    pub fn known(_id: u64) -> bool {
        false
    }

    pub fn get(_id: u64, _key: &str, check: impl Fn(&[u64]) -> bool, find: impl FnOnce() -> Vec<u64>) -> Vec<u64> {
        let v = find();
        // (what Evi keeps has to pass this at its next start)
        assert!(check(&v), "{_key}");
        v
    }

    pub fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
}

#[cfg(unix)]
fn main() {
    let mut args = std::env::args_os().skip(1);
    let path = std::path::PathBuf::from(args.next().expect("the path of a Mac's Discord"));
    let what = args.next().unwrap_or_default();
    #[cfg(all(target_os = "linux", target_arch = "aarch64", not(test)))]
    if what == "run" {
        return real::run(&path);
    }
    if what == "whole" {
        match image::whole(&path) {
            Ok(()) => return println!("  ok      {}: all of it is there", path.display()),
            Err(e) => panic!("{}: {e}", path.display()),
        }
    }
    let img = unsafe { image::Image::map(&path) }.expect("map image");
    if what == "writes" {
        use std::io::Write;
        let mut out = std::io::BufWriter::new(std::io::stdout().lock());
        for w in img.words(img.text.0, usize::MAX).iter().step_by(97) {
            let all = (0..31).filter(|&r| image::code_arm64::writes(*w, r)).fold(0u32, |a, r| a | 1 << r);
            writeln!(out, "{w:08x} {all:08x}").unwrap();
        }
        return;
    }
    println!("{} (build {:016x})", path.display(), img.id);
    let t = std::time::Instant::now();
    let all = [
        ("gateway events", unsafe { phoenix::gateway::unpacker(&img) }),
        ("replacing gateway events (String::clone)", phoenix::gateway::string_clone(&img)),
        ("Phoenix's typing request", phoenix::typing::find(&img)),
        ("sending Phoenix events", phoenix::event_send::find(&img)),
    ];
    let mut missing = false;
    for (what, found) in all {
        match found.and_then(|f| Ok((f, hook::way(&img, f)?))) {
            Ok((f, way)) => println!("  ok      {what}: {:#x}, {way}", f - img.base),
            Err(e) => {
                println!("  MISSING {what}: {e}");
                missing = true;
            }
        }
    }
    match looks(&img) {
        Ok(what) => println!("  ok      what Evi's window and themes read: {what}"),
        Err(e) => {
            println!("  MISSING what Evi's window and themes read: {e}");
            missing = true;
        }
    }
    println!("checked in {} ms, {} searches of the whole image", t.elapsed().as_millis(), image::walks());
    std::process::exit(missing as i32);
}

#[cfg(not(unix))]
fn main() {
    eprintln!("on Windows this runs in WSL");
}
