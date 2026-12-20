//! evi_pages: Evi's settings pages inside Discord Phoenix.
//!
//! Evi's rows in Phoenix's settings (added by evi_core) open an empty page. This process watches
//! Phoenix's settings through UI Automation and, while an Evi row is open, lays a WebView2 child
//! window with Evi's own pages (web/, built from Evi's renderer) over that page's content pane.
//!
//! Usage: evi_pages --pid <phoenix pid> [--exe Discord.exe] [--theme file.theme.css] [--web dir]

#[path = "../../launcher/src/mana.rs"]
#[allow(dead_code)]
mod mana;
#[path = "../../launcher/src/evitheme.rs"]
#[allow(dead_code)]
mod evitheme;
#[path = "../../launcher/src/theme.rs"]
#[allow(dead_code)]
mod theme;
mod bridge;
mod fonts;
mod watch;

use std::borrow::Cow;
use std::num::NonZeroIsize;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};

use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use serde_json::{json, Value};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{Rect, WebView, WebViewBuilder};

use watch::Event;

struct Parent(HWND);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let h = Win32WindowHandle::new(NonZeroIsize::new(self.0 .0 as isize).ok_or(HandleError::Unavailable)?);
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(h)) })
    }
}

/// Phoenix's appearance as it synced it: the theme its dark mode uses, and its zoom.
fn appearance() -> (String, f64) {
    let p = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"Discord\phoenix\electron-sync\synced.json");
    let text = std::fs::read_to_string(p).unwrap_or_default().replace('\\', "");
    let after = |key: &str| text.find(key).map(|i| &text[i + key.len()..]);
    let theme = after("mode_themes\":")
        .and_then(|s| s.find("\"dark\":\"").map(|i| &s[i + 8..]))
        .and_then(|s| s.split('"').next())
        .filter(|t| mana::THEME_IDS.contains(t))
        .unwrap_or("dark")
        .to_string();
    let zoom = after("appearance.zoom\":")
        .map(|s| s.trim_start_matches([' ', '"']))
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit() && c != '.').next())
        .and_then(|z| z.parse::<f64>().ok())
        .filter(|z| (50.0..=200.0).contains(z))
        .map_or(1.0, |z| z / 100.0);
    (theme, zoom)
}

/// Phoenix's colours (with Evi's Phoenix theme on top, as the launcher applies it) as Discord CSS
/// variables, one block per theme class.
fn tokens_css(exe: &Path, theme_file: Option<&Path>) -> (String, std::collections::HashMap<&'static str, std::collections::HashMap<String, String>>) {
    let Ok(mut json) = mana::locate(exe) else { return (String::new(), Default::default()) };
    let css = match theme_file {
        Some(p) => std::fs::read_to_string(p).ok(),
        None => evitheme::css().map(|(css, _)| css),
    };
    if let Some(css) = css {
        let base = json.colours();
        let (edits, _, _) = theme::resolve(&theme::parse(&css), &base);
        json.apply(&edits);
    }
    let colours = json.colours();
    let mut out = String::new();
    for id in mana::THEME_IDS {
        let Some(m) = colours.get(id) else { continue };
        let mut names: Vec<_> = m.keys().collect();
        names.sort();
        out.push_str(&format!(".theme-{id} {{\n"));
        for n in names {
            out.push_str(&format!("  --{n}: {};\n", m[n]));
        }
        out.push_str("}\n");
    }
    (out, colours)
}

fn rgba(hex: &str) -> (u8, u8, u8, u8) {
    let v = |i: usize| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0);
    (v(1), v(3), v(5), 255)
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, wp, lp)
}

type Requests = Arc<Mutex<Vec<(Value, String, Vec<Value>)>>>;

struct Host {
    phoenix: HWND,
    container: HWND,
    webview: WebView,
    page: &'static str,
    shown: bool,
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html",
        Some("js") => "text/javascript",
        Some("css") => "text/css",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

unsafe fn create_host(phoenix: HWND, web: &Path, tokens: &str, fonts: Arc<Vec<(&'static str, Vec<u8>)>>, theme: &str, zoom: f64, bg: (u8, u8, u8, u8), requests: Requests) -> Result<Host, String> {
    let module = GetModuleHandleW(None).map_err(|e| e.to_string())?;
    let class = w!("EviPhoenixPages");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(host_proc),
        hInstance: module.into(),
        lpszClassName: class,
        hbrBackground: HBRUSH(CreateSolidBrush(windows::Win32::Foundation::COLORREF(
            bg.0 as u32 | (bg.1 as u32) << 8 | (bg.2 as u32) << 16,
        ))
        .0),
        ..Default::default()
    };
    RegisterClassW(&wc);
    // Owned by Phoenix's window (not its child: Phoenix draws through DirectComposition, above any
    // child window): it stays right above Phoenix, minimises with it and has no taskbar button
    let container = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        class,
        w!("Evi"),
        WS_POPUP | WS_CLIPCHILDREN,
        0,
        0,
        100,
        100,
        phoenix,
        None,
        module,
        None,
    )
    .map_err(|e| format!("create window: {e}"))?;

    let boot = bridge::boot("plugins");
    let init = format!(
        "window.__eviPhoenixBoot = {boot};\ndocument.documentElement.className = 'theme-{theme}';",
    );
    let web = web.to_path_buf();
    let tokens = tokens.to_string();
    let webview = WebViewBuilder::new()
        .with_bounds(Rect { position: PhysicalPosition::new(0, 0).into(), size: PhysicalSize::new(100u32, 100u32).into() })
        .with_background_color(bg)
        .with_initialization_script(&init)
        .with_custom_protocol("evi".into(), move |_id, req| {
            let path = req.uri().path().trim_start_matches('/').to_string();
            let body: Option<Vec<u8>> = if path == "tokens.css" {
                Some(format!("{}
{tokens}", fonts::css(&fonts)).into_bytes())
            } else if let Some(name) = path.strip_prefix("fonts/").and_then(|f| f.strip_suffix(".otf")) {
                fonts.iter().find(|(n, _)| *n == name).map(|(_, b)| b.clone())
            } else if path.contains("..") {
                None
            } else {
                std::fs::read(web.join(if path.is_empty() { "index.html" } else { &path })).ok()
            };
            match body {
                Some(b) => wry::http::Response::builder()
                    .header("Content-Type", content_type(&path))
                    .body(Cow::Owned(b))
                    .unwrap(),
                None => wry::http::Response::builder().status(404).body(Cow::Borrowed(&b""[..])).unwrap(),
            }
        })
        .with_ipc_handler(move |req| {
            let Ok(msg) = serde_json::from_str::<Value>(req.body()) else { return };
            let id = msg.get("id").cloned().unwrap_or(Value::Null);
            let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string();
            let args = msg.get("args").and_then(|a| a.as_array()).cloned().unwrap_or_default();
            requests.lock().unwrap().push((id, method, args));
        })
        .with_url("http://evi.localhost/index.html")
        .build_as_child(&Parent(container))
        .map_err(|e| format!("webview: {e}"))?;
    let _ = webview.zoom(zoom);
    Ok(Host { phoenix, container, webview, page: "plugins", shown: false })
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut pid: Option<u32> = None;
    let mut exe: Option<PathBuf> = None;
    let mut theme_file: Option<PathBuf> = None;
    let mut web: Option<PathBuf> = None;
    let mut dump: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--pid" => pid = args.next().and_then(|p| p.parse().ok()),
            "--exe" => exe = args.next().map(PathBuf::from),
            "--theme" => theme_file = args.next().map(PathBuf::from),
            "--web" => web = args.next().map(PathBuf::from),
            // Writes what the page is served (tokens, fonts, boot) into a folder, for previews
            "--dump" => dump = args.next().map(PathBuf::from),
            other => return Err(format!("unknown option {other}")),
        }
    }
    if let Some(dir) = dump {
        let (theme, zoom) = appearance();
        let exe = exe.ok_or("--dump needs --exe")?;
        let (tokens, _) = tokens_css(&exe, theme_file.as_deref());
        let found = fonts::extract(&exe);
        std::fs::create_dir_all(dir.join("fonts")).map_err(|e| e.to_string())?;
        for (n, b) in &found {
            std::fs::write(dir.join("fonts").join(format!("{n}.otf")), b).map_err(|e| e.to_string())?;
        }
        let css = fonts::css(&found).replace("url(/fonts/", "url(fonts/");
        std::fs::write(dir.join("tokens.css"), format!("{css}
{tokens}")).map_err(|e| e.to_string())?;
        let boot = bridge::boot("plugins");
        std::fs::write(
            dir.join("dev-boot.js"),
            format!("window.__eviPhoenixBoot = {boot};
document.documentElement.className = 'theme-{theme}';
document.documentElement.style.zoom = '{zoom}';"),
        )
        .map_err(|e| e.to_string())?;
        println!("dumped {} fonts, theme {theme}, zoom {zoom}", found.len());
        return Ok(());
    }
    let pid = pid.ok_or("--pid is required")?;
    let web = web.unwrap_or_else(|| std::env::current_exe().unwrap().parent().unwrap().join("web"));
    let (theme, zoom) = appearance();
    let (tokens, colours) = match &exe {
        Some(e) => tokens_css(e, theme_file.as_deref()),
        None => (String::new(), Default::default()),
    };
    let bg = colours
        .get(theme.as_str())
        .and_then(|m| m.get("background-base-lower"))
        .map(|h| rgba(h))
        .unwrap_or((0x32, 0x33, 0x39, 255));
    let t = std::time::Instant::now();
    let fonts = Arc::new(exe.as_deref().map(fonts::extract).unwrap_or_default());
    println!("evi_pages: {} fonts from Phoenix in {} ms", fonts.len(), t.elapsed().as_millis());
    println!("evi_pages: Phoenix {pid}, theme {theme}, zoom {zoom}, pages from {}", web.display());

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || watch::run(pid, tx));
    let requests: Requests = Arc::new(Mutex::new(Vec::new()));
    let mut host: Option<Host> = None;

    unsafe {
        SetTimer(None, 0, 15, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_TIMER && msg.hwnd.0.is_null() {
                while let Ok(ev) = rx.try_recv() {
                    match ev {
                        Event::Gone => return Ok(()),
                        Event::Window(h) => {
                            if host.is_none() {
                                match create_host(HWND(h as _), &web, &tokens, fonts.clone(), &theme, zoom, bg, requests.clone()) {
                                    Ok(h) => host = Some(h),
                                    Err(e) => eprintln!("evi_pages: {e}"),
                                }
                            }
                        }
                        Event::Show { page, rect } => {
                            let Some(h) = host.as_mut() else { continue };
                            // Screen coordinates: the window is top-level
                            let p = POINT { x: rect.left, y: rect.top };
                            let (w, ht) = (rect.right - rect.left, rect.bottom - rect.top);
                            let _ = SetWindowPos(h.container, None, p.x, p.y, w, ht, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
                            let _ = h.webview.set_bounds(Rect {
                                position: PhysicalPosition::new(0, 0).into(),
                                size: PhysicalSize::new(w as u32, ht as u32).into(),
                            });
                            if page != h.page {
                                h.page = page;
                                let _ = h.webview.evaluate_script(&format!("window.__eviPhoenix && window.__eviPhoenix.show({page:?})"));
                            }
                            h.shown = true;
                        }
                        Event::Hide => {
                            if let Some(h) = host.as_mut() {
                                if h.shown {
                                    let _ = ShowWindow(h.container, SW_HIDE);
                                    h.shown = false;
                                }
                            }
                        }
                    }
                }
                let pending: Vec<_> = std::mem::take(&mut *requests.lock().unwrap());
                if let Some(h) = host.as_ref() {
                    for (id, method, args) in pending {
                        let result = bridge::call(&method, &args)
                            .unwrap_or_else(|| json!({ "ok": false, "error": "This isn't on Evi for Phoenix yet", "reason": "phoenix" }));
                        let _ = h.webview.evaluate_script(&format!("window.__eviPhoenixReply({})", json!({ "id": id, "result": result })));
                    }
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("evi_pages: {e}");
        std::process::exit(1);
    }
}
