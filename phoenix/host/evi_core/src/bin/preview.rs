//! preview <out.png> <page> <tab> [--hover x,y] [--click x,y] [--type text] [--wheel n] [--theme id] [--scale n]
//! Evi's native page drawn offscreen with Phoenix's fonts and colours (from its Discord.exe).
use evi_core::paint::Rect;
use evi_core::preview::{render, Step};
use evi_core::scan::Image;
use windows::core::PCWSTR;
use windows::Win32::System::LibraryLoader::{LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES};

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().expect("out.png");
    let page: &'static str = Box::leak(args.next().expect("page").into_boxed_str());
    let tab: usize = args.next().expect("tab").parse().unwrap();
    let mut scale: f32 = 1.125;
    let mut steps = Vec::new();
    let mut theme = "midnight".to_string();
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
            o => panic!("unknown {o}"),
        }
    }
    // The newest Phoenix Discord's launcher has
    let discord = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Discord");
    let mut builds: Vec<std::path::PathBuf> = std::fs::read_dir(&discord).unwrap().flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("phoenix-")) && p.join("Discord.exe").is_file()).collect();
    builds.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let exe = builds.pop().expect("no Phoenix build").join("Discord.exe");
    let w: Vec<u16> = exe.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
    unsafe {
        let h = LoadLibraryExW(PCWSTR(w.as_ptr()), None, DONT_RESOLVE_DLL_REFERENCES).expect("map image");
        let img = Image::at(h.0 as usize).unwrap();
        // Phoenix's settings at 1440x900 CSS px: sidebar 340 wide, the pane to the right
        let pane = Rect::new(340.0, 48.0, 1100.0, 852.0);
        let size = if page == "measured" {
            // UI Automation reports physical pixels, even to a DPI-unaware preview.
            use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let hwnd = std::env::var("EVI_ROW_HWND").expect("Set EVI_ROW_HWND").parse::<isize>().unwrap();
            let hwnd = windows::Win32::Foundation::HWND(hwnd as _);
            let mut client = windows::Win32::Foundation::RECT::default();
            windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client).unwrap();
            scale = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) as f32 / 96.;
            (client.right as f32 / scale, client.bottom as f32 / scale)
        } else if page == "people" { (760.0, 516.0) } else { (1440.0, 900.0) };
        if let Err(e) = render(&img, &theme, page, tab, &steps, size, pane, scale, std::path::Path::new(&out)) {
            eprintln!("preview: {e}");
            std::process::exit(1);
        }
    }
    println!("{out}");
}
