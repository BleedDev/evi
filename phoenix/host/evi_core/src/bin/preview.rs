//! preview <out.png> <page> <tab> [--hover x,y] [--click x,y] [--type text] [--wheel n] [--theme id] [--scale n] [--phoenix program]
//! Evi's native page drawn offscreen with Phoenix's fonts and colours (from its program: on Windows
//! the newest one Discord has, unless another is named). The page `card` has all the painter can do.
//!
//! On Windows it looks for that in %LOCALAPPDATA%\Discord\phoenix-*. Run it with LOCALAPPDATA set to a folder of its
//! own that has Discord\phoenix-2.0.102170\Discord.exe as a hard link to a kept copy, so it stays out of
//! the real one. Not a junction to that: deleting the folder would delete Discord through it.
//!
//! On Windows: preview <out.png> window <plugin.dll> <dialog or popout id, - for none> [options and steps, in order]
//! A plugin's own window, without Discord and with an empty folder for the plugin's files. Positions
//! are CSS px from the window's top left.
//!   options  --size 1000x700  --scale 1  --theme midnight  --backdrop 1f1f23  --settings file.json
//!            --here channel | --here channel,dm  --icon-at x,y  --measure (prints every box)
//!   steps    --click x,y  --hover x,y  --down x,y (and holds it)  --wheel n  --type text  --key 9 (Tab; 13 Enter, 27 Escape)
//!            --icon (a click on its toolbar icon)  --show id  --wait ms  --frames n (to stop mid-movement)
//!            --events file (one gateway event a line)  --shot more.png  --bench n (times n frames)
#[cfg(windows)]
use evi_core::paint::Colour;
use evi_core::paint::Rect;
#[cfg(windows)]
use evi_core::preview::window::{self, Act};
use evi_core::preview::{render, Step};
use evi_core::scan::Image;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::{LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES};

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().expect("out.png");
    let page: &'static str = Box::leak(args.next().expect("page").into_boxed_str());
    #[cfg(windows)]
    if page == "window" {
        return plugin_window(&out, args);
    }
    let tab: usize = args.next().expect("tab").parse().unwrap();
    let mut scale: f32 = 1.125;
    let mut steps = Vec::new();
    let mut theme = "midnight".to_string();
    let mut phoenix = None;
    let xy = |s: String| {
        let (a, b) = s.split_once(',').unwrap();
        (a.parse::<f32>().unwrap(), b.parse::<f32>().unwrap())
    };
    let mut last = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--hover" => {
                last = Some(xy(args.next().unwrap()));
                steps.push(Step { mouse: last, click: false, chars: vec![], wheel: 0.0 });
            }
            "--click" => {
                last = Some(xy(args.next().unwrap()));
                steps.push(Step { mouse: last, click: true, chars: vec![], wheel: 0.0 });
            }
            "--type" => steps.push(Step { mouse: last, click: false, chars: args.next().unwrap().chars().collect(), wheel: 0.0 }),
            "--wheel" => steps.push(Step { mouse: last.or(Some((900.0, 400.0))), click: false, chars: vec![], wheel: args.next().unwrap().parse().unwrap() }),
            "--scale" => scale = args.next().unwrap().parse::<f32>().unwrap().clamp(0.5, 3.0),
            "--theme" => theme = args.next().unwrap(),
            "--phoenix" => phoenix = args.next().map(std::path::PathBuf::from),
            o => panic!("unknown {o}"),
        }
    }
    with_phoenix(phoenix, |img| {
        // Phoenix's settings at 1440x900 CSS px: sidebar 340 wide, the pane to the right
        let pane = Rect::new(340.0, 48.0, 1100.0, 852.0);
        let size = if page == "people" { (760.0, 516.0) } else { (1440.0, 900.0) };
        unsafe { render(img, &theme, page, tab, &steps, size, pane, scale, std::path::Path::new(&out)) }
    });
    println!("{out}");
}

fn with_phoenix(named: Option<std::path::PathBuf>, draw: impl FnOnce(&Image) -> Result<(), String>) {
    unsafe {
        let img = map(named).expect("map Phoenix's program");
        if let Err(e) = draw(&img) {
            eprintln!("preview: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(windows)]
fn plugin_window(out: &str, mut args: impl Iterator<Item = String>) {
    let dll = std::path::PathBuf::from(args.next().expect("plugin.dll"));
    let dll = std::path::absolute(&dll).unwrap_or(dll);
    let id = args.next().expect("dialog id");
    let pair = |s: String, by: char| {
        let (a, b) = s.split_once(by).unwrap_or_else(|| panic!("expected two numbers, not {s}"));
        (a.parse::<f32>().expect("a number"), b.parse::<f32>().expect("a number"))
    };
    let (mut size, mut scale, mut theme) = ((1000.0, 700.0), 1.0f32, "midnight".to_string());
    let (mut settings, mut here, mut backdrop, mut measure, mut icon) = ("{}".to_string(), None, None, false, None);
    let mut acts = Vec::new();
    let mut last = None;
    let read = |path: String| std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    while let Some(a) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| panic!("{a} needs a value"));
        let mouse = |mouse, click, chars, wheel| Act::Mouse(Step { mouse, click, chars, wheel });
        match a.as_str() {
            "--size" => size = pair(value(), 'x'),
            "--scale" => scale = value().parse::<f32>().expect("a number").clamp(0.5, 3.0),
            "--theme" => theme = value(),
            "--backdrop" => backdrop = Some(Colour::hex(&value())),
            "--settings" => settings = read(value()),
            "--here" => here = Some(value()),
            "--icon-at" => icon = Some(pair(value(), ',')),
            "--measure" => measure = true,
            "--hover" | "--click" => {
                last = Some(pair(value(), ','));
                acts.push(mouse(last, a == "--click", vec![], 0.0));
            }
            "--down" => {
                last = Some(pair(value(), ','));
                acts.push(Act::Down(last.expect("a place")));
            }
            "--type" => acts.push(mouse(last, false, value().chars().collect(), 0.0)),
            "--wheel" => acts.push(mouse(last.or(Some((size.0 / 2.0, size.1 / 2.0))), false, vec![], value().parse().expect("a number"))),
            "--key" => acts.push(Act::Key(value().parse().expect("a key's number"))),
            "--wait" => acts.push(Act::Wait(value().parse().expect("ms"))),
            "--frames" => acts.push(Act::Frames(value().parse().expect("a number"))),
            "--icon" => acts.push(Act::Icon),
            "--show" => acts.push(Act::Show(value())),
            "--bench" => acts.push(Act::Bench(value().parse().expect("a number"))),
            "--shot" => acts.push(Act::Shot(value().into())),
            "--events" => acts.extend(read(value()).lines().filter(|l| !l.trim().is_empty()).map(|l| Act::Event(l.into()))),
            o => panic!("unknown {o}"),
        }
    }
    // The plugin's files and Evi's log go here instead of where the installed Evi has them
    let home = std::env::temp_dir().join(format!("evi-window-preview-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("a folder for its files");
    std::env::set_var("APPDATA", &home);
    let log = home.join("log.txt");
    std::env::set_var("EVI_PHOENIX_LOG", &log);
    let (x, y) = icon.unwrap_or((size.0 - 140.0, 8.0));
    let here = here.as_deref().map(|h: &str| h.split_once(',').map_or((h, false), |(channel, _)| (channel, true)));
    let job = window::Job { dll: &dll, window: &id, settings: &settings, here, backdrop, icon: Rect::new(x, y, 32.0, 32.0), measure };
    let mut result = Ok(());
    with_phoenix(None, |img| {
        result = unsafe { window::window(img, &theme, &job, &acts, size, scale, std::path::Path::new(out)) };
        Ok(())
    });
    for line in std::fs::read_to_string(&log).unwrap_or_default().lines().filter(|l| !l.contains("] pages: ")) {
        eprintln!("log {}", line.split_once("] ").map_or(line, |(_, said)| said));
    }
    let _ = std::fs::remove_dir_all(&home);
    if let Err(e) = result {
        eprintln!("preview: {e}");
        std::process::exit(1);
    }
    println!("{out}");
}

#[cfg(windows)]
unsafe fn map(named: Option<std::path::PathBuf>) -> Result<Image, String> {
    // The newest Phoenix Discord's launcher has
    let discord = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Discord");
    let mut builds: Vec<std::path::PathBuf> = std::fs::read_dir(&discord).unwrap().flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("phoenix-")) && p.join("Discord.exe").is_file()).collect();
    builds.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let exe = named.unwrap_or_else(|| builds.pop().expect("no Phoenix build").join("Discord.exe"));
    let w: Vec<u16> = exe.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
    let h = LoadLibraryExW(PCWSTR(w.as_ptr()), None, DONT_RESOLVE_DLL_REFERENCES).map_err(|e| e.to_string())?;
    Image::at(h.0 as usize)
}

#[cfg(not(windows))]
unsafe fn map(named: Option<std::path::PathBuf>) -> Result<Image, String> {
    Image::map(&named.ok_or("name it with --phoenix")?)
}
