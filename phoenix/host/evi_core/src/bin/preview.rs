//! preview <out.png> <page> <tab> [--hover x,y] [--click x,y] [--type text] [--wheel n] [--theme id] [--scale n] [--phoenix program]
//! Evi's native page drawn offscreen with Phoenix's fonts and colours (from its program: on Windows
//! the newest one Discord has, unless another is named). The page `card` has all the painter can do.
use evi_core::paint::Rect;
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
    unsafe {
        let img = map(phoenix).expect("map Phoenix's program");
        // Phoenix's settings at 1440x900 CSS px: sidebar 340 wide, the pane to the right
        let pane = Rect::new(340.0, 48.0, 1100.0, 852.0);
        let size = if page == "people" { (760.0, 516.0) } else { (1440.0, 900.0) };
        if let Err(e) = render(&img, &theme, page, tab, &steps, size, pane, scale, std::path::Path::new(&out)) {
            eprintln!("preview: {e}");
            std::process::exit(1);
        }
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
