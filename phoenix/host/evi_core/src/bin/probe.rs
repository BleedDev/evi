//! probe [Discord.exe]: maps Phoenix as an image (no code runs) and checks everything Evi looks
//! for in it: what works on this build and what a Discord update broke. Without a path it checks
//! the newest %LOCALAPPDATA%\Discord\phoenix-<version>. Exits 1 if anything is missing.
//! `probe <exe> --sections` also prints the settings sidebar as it is and as Evi makes it.
#[cfg(windows)]
use evi_core::{check_build, evi_sections, locate, scan::Image, Section};
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::{LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES};

#[cfg(windows)]
unsafe fn show(tag: &str, sections: &[Section]) {
    for (i, s) in sections.iter().enumerate() {
        let heading = if s.heading[0] == 0 {
            String::from_utf8_lossy(std::slice::from_raw_parts(s.heading[3] as *const u8, s.heading[4] as usize)).into_owned()
        } else {
            "-".into()
        };
        println!("  {tag} {i}: {heading:<14} {:?}", std::slice::from_raw_parts(s.pages, s.len));
    }
}

/// The newest Phoenix install's exe
#[cfg(windows)]
fn newest() -> Option<std::path::PathBuf> {
    let root = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Discord");
    let mut v: Vec<(Vec<u32>, std::path::PathBuf)> = std::fs::read_dir(&root)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let ver = name.strip_prefix("phoenix-")?.split('.').map(|n| n.parse().ok()).collect::<Option<Vec<u32>>>()?;
            Some((ver, e.path().join("Discord.exe")))
        })
        .filter(|(_, p)| p.is_file())
        .collect();
    v.sort();
    v.pop().map(|v| v.1)
}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // --update <version>: one update check as that Evi for Phoenix version would make it (update.rs)
    if let Some(i) = args.iter().position(|a| a == "--update") {
        println!("{}", evi_core::update::once(args.get(i + 1).map_or("0.0.0", |s| s.as_str())));
        return;
    }
    let sections = args.iter().any(|a| a == "--sections");
    let path = match args.iter().find(|a| !a.starts_with("--")) {
        Some(p) => std::path::PathBuf::from(p),
        None => newest().expect(r"no Phoenix in %LOCALAPPDATA%/Discord; pass its Discord.exe"),
    };
    println!("{}", path.display());
    let w: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
    unsafe {
        let h = LoadLibraryExW(PCWSTR(w.as_ptr()), None, DONT_RESOLVE_DLL_REFERENCES).expect("map image");
        let img = Image::at(h.0 as usize).unwrap();
        let t = std::time::Instant::now();
        let checks = check_build(&img, &path);
        let mut broken = Vec::new();
        for (what, features, r) in &checks {
            let brings = if features.is_empty() { String::new() } else { format!(" (plugins: {features})") };
            match r {
                Ok(()) => println!("  ok      {what}{brings}"),
                Err(e) => {
                    println!("  MISSING {what}{brings}: {e}");
                    broken.extend(features.split(", ").filter(|f| !f.is_empty()));
                }
            }
        }
        // Everything Evi looks for was looked for: this build is known from now on (scans.rs)
        let _ = evi_core::icon_ids(&img);
        evi_core::scans::finish(img.id, &[]);
        println!("checked in {} ms, {} searches of the whole image", t.elapsed().as_millis(), evi_core::scan::walks());
        if broken.is_empty() {
            println!("every plugin feature works on this build");
        } else {
            println!("plugins lose: {}", broken.join(", "));
        }
        if args.iter().any(|a| a == "--title") {
            let f = locate(&img).expect("locate");
            let b = img.base;
            let title = img.find_rdata(b"settings-page-title");
            let title_fns: Vec<usize> = title.map(|t| img.find_leas(&[t])).unwrap_or_default().into_iter().filter_map(|l| img.function_start(l)).collect();
            println!("settings-page-title at {:?}, used in functions {:x?}", title.map(|t| t - b), title_fns.iter().map(|f| f - b).collect::<Vec<_>>());
            for c in img.find_calls(f.label_fn) {
                let func = img.function_start(c);
                let tag = if func.is_some_and(|x| title_fns.contains(&x)) { "  <- title builder" } else { "" };
                println!("label() called at {:#x} in function {:#x?}{tag}", c - b, func.map(|x| x - b));
            }
        }
        if sections {
            println!("row icons {:?} for {:?}", evi_core::icon_ids(&img), evi_core::EVI_ICON_NAMES);
            println!("appearance (theme, zoom) {:?}", evi_core::paint::appearance());
            if let Ok(f) = locate(&img) {
                println!("label {:#x}, visible {:#x}, sidebar {:#x}, String::from {:#x}, table {:#x}", f.label_fn - img.base, f.visible_fn - img.base, f.sidebar_fn - img.base, f.string_from - img.base, f.table - img.base);
                println!("borrow pages {:?}, billing page {}", f.borrowed, f.billing_page);
                show("now", std::slice::from_raw_parts(f.table as *const Section, 6));
                if let Ok(new) = evi_sections(&img, f.table, &f.borrowed, f.billing_page) {
                    show("evi", &new);
                }
            }
        }
        std::process::exit(if checks.iter().all(|c| c.2.is_ok()) { 0 } else { 1 });
    }
}

/// probe <discord-phoenix>: the same for Linux's Phoenix (on a Mac: Discord.app/Contents/MacOS/Discord).
/// EVI_SCAN_FRESH=1 leaves aside what's known of it. Its answers are in $XDG_DATA_HOME/evi/scans then:
/// tools/linux/probes.sh makes what Evi ships of them
#[cfg(not(windows))]
fn main() {
    let path = std::path::PathBuf::from(std::env::args_os().nth(1).expect("the path of a discord-phoenix"));
    let img = unsafe { evi_core::scan::Image::map(&path) }.expect("map image");
    println!("{} (build {:016x})", path.display(), img.id);
    let t = std::time::Instant::now();
    let checks = unsafe { evi_core::check_build(&img, &path) };
    let mut broken = Vec::new();
    for (what, features, r) in &checks {
        let brings = if features.is_empty() { String::new() } else { format!(" (plugins: {features})") };
        match r {
            Ok(()) => println!("  ok      {what}{brings}"),
            Err(e) => {
                println!("  MISSING {what}{brings}: {e}");
                broken.extend(features.split(", ").filter(|f| !f.is_empty()));
            }
        }
    }
    println!("checked in {} ms, {} searches of the whole image", t.elapsed().as_millis(), evi_core::scan::walks());
    // What needs places named in another build (places/linux.rs)
    let t = std::time::Instant::now();
    #[cfg(target_os = "linux")]
    let unsure = named_elsewhere(&img);
    #[cfg(not(target_os = "linux"))]
    let unsure = false;
    evi_core::scans::finish(img.id, &[]);
    println!("places named in another build: {} ms", t.elapsed().as_millis());
    if broken.is_empty() {
        println!("every plugin feature this system has works on this build");
    } else {
        println!("plugins lose: {}", broken.join(", "));
    }
    std::process::exit(if checks.iter().all(|c| c.2.is_ok()) && !unsure { 0 } else { 1 });
}

/// Says whether each place named in another build is found here, and whether any isn't or could be two
#[cfg(target_os = "linux")]
fn named_elsewhere(img: &evi_core::scan::Image) -> bool {
    let mut unsure = false;
    for (hook, missing) in evi_core::places::known::missing(img) {
        unsure |= !missing.is_empty();
        println!("  {} {hook}'s places{}", if missing.is_empty() { "ok     " } else { "MISSING" }, missing.iter().map(|m| format!("; {m}")).collect::<String>());
    }
    for (what, named, ruled) in unsafe { evi_core::places::known::both_ways(img) } {
        match (named, ruled) {
            (Ok(a), Ok(b)) if a == b => println!("  ok      {what} is at {:#x}, by its rule and by its code", a - img.base),
            (a, b) => {
                unsure = true;
                println!("  DIFFERS {what}: {:x?} by its rule, {:x?} by its code", b.map(|b| b - img.base), a.map(|a| a - img.base));
            }
        }
    }
    unsure
}
