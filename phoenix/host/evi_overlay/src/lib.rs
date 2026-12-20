// evi_overlay: injected into Discord Phoenix. Hooks IDXGISwapChain::Present /
// Present1 and draws a Direct2D/DirectWrite Evi panel on top of each frame.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};

use retour::GenericDetour;
use windows::core::{Interface, HRESULT, PCWSTR};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDeviceAndSwapChain, ID3D11Device, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_MODE_DESC, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGISurface, IDXGISwapChain, IDXGISwapChain1, DXGI_SWAP_CHAIN_DESC,
    DXGI_SWAP_EFFECT_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, EnumWindows, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsWindowVisible, RegisterClassW, SetWindowLongPtrW, GWLP_WNDPROC,
    HMENU, WNDCLASSW, WNDPROC, WM_LBUTTONDOWN, WM_MOUSEMOVE, WS_OVERLAPPEDWINDOW,
};

type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
type Present1Fn = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT;

static mut PRESENT: Option<GenericDetour<PresentFn>> = None;
static mut PRESENT1: Option<GenericDetour<Present1Fn>> = None;

fn log(msg: &str) {
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open("C:\\Users\\Public\\evi-phoenix\\overlay.log")
    {
        let _ = writeln!(f, "{msg}");
    }
}

fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

// Parse the poller's output file once into the shared settings-layout atomics.
fn apply_uia() {
        match std::fs::read_to_string("C:\\Users\\Public\\evi-phoenix\\uia.txt") {
            Ok(s) if s.starts_with("open=1") => {
                let (mut sx, mut sy, mut sw, mut sh) = (0, 0, 0, 0);
                let (mut lx, mut ly, mut lw, mut lh) = (0, 0, 0, 0);
                for kv in s.trim().split(';') {
                    let mut it = kv.split('=');
                    let k = it.next().unwrap_or("");
                    let v: i32 = it.next().unwrap_or("0").trim().parse().unwrap_or(0);
                    match k {
                        "sx" => sx = v,
                        "sy" => sy = v,
                        "sw" => sw = v,
                        "sh" => sh = v,
                        "lx" => lx = v,
                        "ly" => ly = v,
                        "lw" => lw = v,
                        "lh" => lh = v,
                        _ => {}
                    }
                }
                SBS_X.store(sx, Ordering::Relaxed);
                SBS_Y.store(sy, Ordering::Relaxed);
                SB_W.store(sw, Ordering::Relaxed);
                SB_H.store(sh, Ordering::Relaxed);
                LOS_X.store(lx, Ordering::Relaxed);
                LOS_Y.store(ly, Ordering::Relaxed);
                LO_W.store(lw, Ordering::Relaxed);
                LO_H.store(lh, Ordering::Relaxed);
                SETTINGS_OPEN.store(true, Ordering::Relaxed);
            }
            _ => {
                if SETTINGS_OPEN.swap(false, Ordering::Relaxed) {
                    EVI_PAGE.store(false, Ordering::Relaxed);
                }
            }
        }
}

// Event-driven reader: block on a directory change-notification so we pick up
// the poller's writes the instant they happen (no polling interval).
fn uia_reader_loop() {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_LAST_WRITE,
    };
    use windows::Win32::System::Threading::WaitForSingleObject;
    let dir: Vec<u16> = "C:\\Users\\Public\\evi-phoenix\0".encode_utf16().collect();
    let handle = unsafe {
        FindFirstChangeNotificationW(
            PCWSTR(dir.as_ptr()),
            windows::Win32::Foundation::BOOL(0),
            FILE_NOTIFY_CHANGE_LAST_WRITE,
        )
    }
    .ok();
    loop {
        apply_uia();
        match handle {
            Some(h) => unsafe {
                WaitForSingleObject(h, 500); // wake on change, or 500ms safety
                let _ = FindNextChangeNotification(h);
            },
            None => std::thread::sleep(std::time::Duration::from_millis(30)),
        }
    }
}

// Cached Direct2D state, one per distinct D3D11 device.
struct D2d {
    device_raw: *mut c_void,
    ctx: ID2D1DeviceContext,
    card: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    text: ID2D1SolidColorBrush,
    sub: ID2D1SolidColorBrush,
    panel: ID2D1SolidColorBrush,
    row: ID2D1SolidColorBrush,
    nav_sel: ID2D1SolidColorBrush, // subtle white overlay for a selected nav item
    nav_hov: ID2D1SolidColorBrush, // fainter overlay for hover
    title_fmt: IDWriteTextFormat,
    body_fmt: IDWriteTextFormat,
    nav_fmt: IDWriteTextFormat, // 15px label to match Discord's sidebar
}

static mut D2DS: Vec<D2d> = Vec::new();
static mut LOGGED: Vec<*mut c_void> = Vec::new();

// --- live settings layout, fed by the UIA poller ---
static SETTINGS_OPEN: AtomicBool = AtomicBool::new(false);
static SBS_X: AtomicI32 = AtomicI32::new(0); // sidebar origin in SCREEN coords (from UIA)
static SBS_Y: AtomicI32 = AtomicI32::new(0);
static SB_X: AtomicI32 = AtomicI32::new(0); // sidebar rect in CLIENT coords (published by draw)
static SB_Y: AtomicI32 = AtomicI32::new(0);
static SB_W: AtomicI32 = AtomicI32::new(0);
static SB_H: AtomicI32 = AtomicI32::new(0);
static LOS_X: AtomicI32 = AtomicI32::new(0); // "Log Out" nav item, SCREEN coords
static LOS_Y: AtomicI32 = AtomicI32::new(0);
static LO_W: AtomicI32 = AtomicI32::new(0);
static LO_H: AtomicI32 = AtomicI32::new(0);
static HOOK_HWND: AtomicIsize = AtomicIsize::new(0);

// launcher ("Evi" entry) + content-pane rects, published by the render thread
// each frame for the window proc to hit-test against.
static LA_X: AtomicI32 = AtomicI32::new(0);
static LA_Y: AtomicI32 = AtomicI32::new(0);
static LA_W: AtomicI32 = AtomicI32::new(0);
static LA_H: AtomicI32 = AtomicI32::new(0);
static CO_X: AtomicI32 = AtomicI32::new(0);
static CO_Y: AtomicI32 = AtomicI32::new(0);
static CO_W: AtomicI32 = AtomicI32::new(0);
static CO_H: AtomicI32 = AtomicI32::new(0);

static EVI_PAGE: AtomicBool = AtomicBool::new(false); // Evi settings page selected
static ROW0: AtomicBool = AtomicBool::new(true);
static ROW1: AtomicBool = AtomicBool::new(true);
static ROW2: AtomicBool = AtomicBool::new(true);
static ROW3: AtomicBool = AtomicBool::new(false);
static ROW4: AtomicBool = AtomicBool::new(true);
static ROW5: AtomicBool = AtomicBool::new(false);

const N_ROWS: i32 = 6;
const ROW_TOP: i32 = 156; // first card y offset inside content
const ROW_STEP: i32 = 76; // vertical pitch per card

fn get_row(i: i32) -> &'static AtomicBool {
    match i {
        0 => &ROW0,
        1 => &ROW1,
        2 => &ROW2,
        3 => &ROW3,
        4 => &ROW4,
        _ => &ROW5,
    }
}

// Pill (toggle) rect for page row `i`, derived from the published content rect
// so the window proc and renderer agree without extra shared state.
fn row_pill(i: i32) -> (i32, i32, i32, i32) {
    let cx = CO_X.load(Ordering::Relaxed);
    let cw = CO_W.load(Ordering::Relaxed);
    let cy = CO_Y.load(Ordering::Relaxed);
    let ix = cx + 40;
    let iw = cw - 80;
    let ry = cy + ROW_TOP + i * ROW_STEP;
    let pl = ix + iw - 58;
    let pt = ry + 22;
    (pl, pt, 40, 24) // x, y, w, h
}

// --- input plumbing ---
static MOUSE_X: AtomicI32 = AtomicI32::new(-1);
static MOUSE_Y: AtomicI32 = AtomicI32::new(-1);
static HOOK_DONE: AtomicBool = AtomicBool::new(false);
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);

fn pt_in(x: i32, y: i32, l: f32, t: f32, r: f32, b: f32) -> bool {
    (x as f32) >= l && (x as f32) <= r && (y as f32) >= t && (y as f32) <= b
}

fn pt_in_i(x: i32, y: i32, l: i32, t: i32, w: i32, h: i32) -> bool {
    x >= l && x <= l + w && y >= t && y <= t + h
}

unsafe extern "system" fn hook_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let orig: WNDPROC = std::mem::transmute(ORIG_WNDPROC.load(Ordering::Relaxed));
    match msg {
        WM_MOUSEMOVE => {
            MOUSE_X.store((lparam.0 & 0xffff) as i16 as i32, Ordering::Relaxed);
            MOUSE_Y.store(((lparam.0 >> 16) & 0xffff) as i16 as i32, Ordering::Relaxed);
        }
        WM_LBUTTONDOWN if SETTINGS_OPEN.load(Ordering::Relaxed) => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            // 1) click the Evi launcher -> open our page, consume
            if pt_in_i(x, y, LA_X.load(Ordering::Relaxed), LA_Y.load(Ordering::Relaxed),
                       LA_W.load(Ordering::Relaxed), LA_H.load(Ordering::Relaxed)) {
                EVI_PAGE.store(true, Ordering::Relaxed);
                log("[evi] settings page opened");
                return LRESULT(0);
            }
            if EVI_PAGE.load(Ordering::Relaxed) {
                // 2) click a page toggle -> flip it, consume
                for i in 0..N_ROWS {
                    let (pl, pt, pw, ph) = row_pill(i);
                    if pt_in_i(x, y, pl, pt, pw, ph) {
                        let r = get_row(i);
                        let nv = !r.load(Ordering::Relaxed);
                        r.store(nv, Ordering::Relaxed);
                        log(&format!("[evi] row {i} -> {nv}"));
                        return LRESULT(0);
                    }
                }
                // 3) click a real nav tab -> hand control back to Discord
                if pt_in_i(x, y, SB_X.load(Ordering::Relaxed), SB_Y.load(Ordering::Relaxed),
                           SB_W.load(Ordering::Relaxed), SB_H.load(Ordering::Relaxed)) {
                    EVI_PAGE.store(false, Ordering::Relaxed);
                    log("[evi] settings page closed (nav click)");
                    // fall through so Discord switches tabs
                } else if pt_in_i(x, y, CO_X.load(Ordering::Relaxed), CO_Y.load(Ordering::Relaxed),
                                  CO_W.load(Ordering::Relaxed), CO_H.load(Ordering::Relaxed)) {
                    // 3) click inside our page -> block it from Discord underneath
                    return LRESULT(0);
                }
            }
        }
        _ => {}
    }
    CallWindowProcW(orig, hwnd, msg, wparam, lparam)
}

static FOUND_HWND: AtomicIsize = AtomicIsize::new(0);

extern "system" fn find_cb(h: HWND, _l: LPARAM) -> BOOL {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == GetCurrentProcessId()
            && IsWindowVisible(h).as_bool()
            && GetWindowTextLengthW(h) > 0
        {
            FOUND_HWND.store(h.0 as isize, Ordering::Relaxed);
            return BOOL(0);
        }
        BOOL(1)
    }
}

// Subclass the Phoenix main window once so our overlay receives mouse input.
// The composition swapchain has no OutputWindow, so we locate the window by
// enumerating this process's own visible top-level windows.
unsafe fn ensure_input() {
    if HOOK_DONE.load(Ordering::Acquire) {
        return;
    }
    FOUND_HWND.store(0, Ordering::Relaxed);
    let _ = EnumWindows(Some(find_cb), LPARAM(0));
    let raw = FOUND_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return; // window not ready yet; retry next frame
    }
    if HOOK_DONE.swap(true, Ordering::AcqRel) {
        return;
    }
    let hwnd = HWND(raw as *mut c_void);
    HOOK_HWND.store(raw, Ordering::Relaxed);
    let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hook_wndproc as usize as isize);
    ORIG_WNDPROC.store(prev, Ordering::Relaxed);
    log(&format!("[evi] window proc hooked (hwnd {raw:#x})"));
}

unsafe fn build_d2d(device: &ID3D11Device) -> Result<D2d, String> {
    let factory: ID2D1Factory1 =
        D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(|e| e.to_string())?;
    let dxgi_device: IDXGIDevice = device.cast().map_err(|e| e.to_string())?;
    let d2d_device = factory.CreateDevice(&dxgi_device).map_err(|e| e.to_string())?;
    let ctx = d2d_device
        .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
        .map_err(|e| e.to_string())?;
    let dwrite: IDWriteFactory =
        DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| e.to_string())?;
    let title_fmt = dwrite
        .CreateTextFormat(
            windows::core::w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            22.0,
            windows::core::w!("en-us"),
        )
        .map_err(|e| e.to_string())?;
    let body_fmt = dwrite
        .CreateTextFormat(
            windows::core::w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            13.0,
            windows::core::w!("en-us"),
        )
        .map_err(|e| e.to_string())?;
    let card = ctx.CreateSolidColorBrush(&color(0.118, 0.122, 0.133, 0.96), None).map_err(|e| e.to_string())?;
    let accent = ctx.CreateSolidColorBrush(&color(0.345, 0.396, 0.949, 1.0), None).map_err(|e| e.to_string())?;
    let text = ctx.CreateSolidColorBrush(&color(0.93, 0.94, 0.96, 1.0), None).map_err(|e| e.to_string())?;
    let sub = ctx.CreateSolidColorBrush(&color(0.71, 0.73, 0.76, 1.0), None).map_err(|e| e.to_string())?;
    let panel = ctx.CreateSolidColorBrush(&color(0.192, 0.196, 0.216, 1.0), None).map_err(|e| e.to_string())?;
    let row = ctx.CreateSolidColorBrush(&color(0.169, 0.176, 0.192, 1.0), None).map_err(|e| e.to_string())?;
    let nav_sel = ctx.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 0.10), None).map_err(|e| e.to_string())?;
    let nav_hov = ctx.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 0.045), None).map_err(|e| e.to_string())?;
    let nav_fmt = dwrite
        .CreateTextFormat(
            windows::core::w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            15.0,
            windows::core::w!("en-us"),
        )
        .map_err(|e| e.to_string())?;
    Ok(D2d { device_raw: device.as_raw(), ctx, card, accent, text, sub, panel, row, nav_sel, nav_hov, title_fmt, body_fmt, nav_fmt })
}

unsafe fn d2d_for<'a>(device: &ID3D11Device) -> Option<&'a D2d> {
    let raw = device.as_raw();
    let list = &mut *std::ptr::addr_of_mut!(D2DS);
    if let Some(i) = list.iter().position(|d| d.device_raw == raw) {
        return Some(&list[i]);
    }
    match build_d2d(device) {
        Ok(d) => {
            log(&format!("[evi] D2D built for device {raw:?}"));
            list.push(d);
            list.last()
        }
        Err(e) => {
            log(&format!("[evi] D2D build failed: {e}"));
            None
        }
    }
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[allow(clippy::too_many_arguments)]
unsafe fn dtext(
    ctx: &ID2D1DeviceContext,
    s: &str,
    fmt: &IDWriteTextFormat,
    l: f32,
    t: f32,
    r: f32,
    b: f32,
    brush: &ID2D1SolidColorBrush,
) {
    let u = utf16(s);
    ctx.DrawText(
        &u,
        fmt,
        &D2D_RECT_F { left: l, top: t, right: r, bottom: b },
        brush,
        D2D1_DRAW_TEXT_OPTIONS_NONE,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

// Log a given swapchain's details exactly once.
unsafe fn log_once(swap: *mut c_void, w: u32, h: u32, note: &str) {
    let seen = &mut *std::ptr::addr_of_mut!(LOGGED);
    if !seen.contains(&swap) {
        seen.push(swap);
        log(&format!("[evi] swapchain {swap:?} {w}x{h} {note}"));
    }
}

// Draw the Evi panel onto the swapchain's current back buffer. Never panics.
unsafe fn draw(swap: *mut c_void) {
    let Some(sc) = IDXGISwapChain::from_raw_borrowed(&swap) else {
        return;
    };
    let Ok(device) = sc.GetDevice::<ID3D11Device>() else {
        return;
    };
    let Ok(surface) = sc.GetBuffer::<IDXGISurface>(0) else {
        return;
    };
    let Ok(sdesc) = surface.GetDesc() else { return };

    // Skip tiny popup/tooltip swapchains; only draw on real window surfaces.
    if sdesc.Width < 500 {
        log_once(swap, sdesc.Width, sdesc.Height, "skipped (small)");
        return;
    }

    // Subclass the real window once so the overlay receives mouse input.
    ensure_input();

    // Do NO rendering work unless the Settings screen is open. This keeps normal
    // Discord use at zero overlay cost (no per-frame D2D bitmap / BeginDraw).
    if !SETTINGS_OPEN.load(Ordering::Relaxed) {
        return;
    }

    let Some(state) = d2d_for(&device) else {
        log_once(swap, sdesc.Width, sdesc.Height, "no d2d");
        return;
    };

    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: sdesc.Format,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        ..Default::default()
    };
    let target = match state.ctx.CreateBitmapFromDxgiSurface(&surface, Some(&props)) {
        Ok(t) => t,
        Err(e) => {
            log_once(swap, sdesc.Width, sdesc.Height, &format!("bitmap fail: {e}"));
            return;
        }
    };
    log_once(swap, sdesc.Width, sdesc.Height, "drawing");
    state.ctx.SetTarget(&target);
    state.ctx.BeginDraw();

    // --- Evi in the Discord settings menu ---
    if SETTINGS_OPEN.load(Ordering::Relaxed) {
        // convert the UIA sidebar (screen coords) into client/back-buffer space
        let hwnd = HWND(HOOK_HWND.load(Ordering::Relaxed) as *mut c_void);
        let mut org = POINT { x: 0, y: 0 };
        let _ = ClientToScreen(hwnd, &mut org);
        let sx = SBS_X.load(Ordering::Relaxed) - org.x;
        let sy = SBS_Y.load(Ordering::Relaxed) - org.y;
        let sw = SB_W.load(Ordering::Relaxed);
        let sh = SB_H.load(Ordering::Relaxed);
        SB_X.store(sx, Ordering::Relaxed); // publish client-space sidebar for the window proc
        SB_Y.store(sy, Ordering::Relaxed);
        let cx = sx + sw;
        let cy = sy;
        let cw = (sdesc.Width as i32 - cx).max(0);
        let ch = sh;
        CO_X.store(cx, Ordering::Relaxed);
        CO_Y.store(cy, Ordering::Relaxed);
        CO_W.store(cw, Ordering::Relaxed);
        CO_H.store(ch, Ordering::Relaxed);

        // --- "Evi" row in the sidebar, pinned just under "Log Out" ---
        let lox = LOS_X.load(Ordering::Relaxed) - org.x;
        let loy = LOS_Y.load(Ordering::Relaxed) - org.y;
        let low = LO_W.load(Ordering::Relaxed);
        let loh = LO_H.load(Ordering::Relaxed);
        let (nav_x, nav_y, nav_w, nav_h) = if low > 0 {
            (lox, loy + loh + 6, low, 40)
        } else {
            (sx + 18, sy + sh - 52, (sw - 36).max(80), 40)
        };
        LA_X.store(nav_x, Ordering::Relaxed);
        LA_Y.store(nav_y, Ordering::Relaxed);
        LA_W.store(nav_w, Ordering::Relaxed);
        LA_H.store(nav_h, Ordering::Relaxed);

        let mx = MOUSE_X.load(Ordering::Relaxed);
        let my = MOUSE_Y.load(Ordering::Relaxed);
        let page = EVI_PAGE.load(Ordering::Relaxed);

        if page && cw > 0 {
            // take over Discord's content pane with the Evi plugins page
            let pane = D2D_RECT_F {
                left: cx as f32,
                top: cy as f32,
                right: (cx + cw) as f32,
                bottom: (cy + ch) as f32,
            };
            state.ctx.FillRectangle(&pane, &state.panel);

            let ix = (cx + 40) as f32;
            let iw = (cw - 80) as f32;
            dtext(&state.ctx, "Evi", &state.title_fmt, ix, (cy + 30) as f32, ix + iw, (cy + 64) as f32, &state.accent);
            dtext(&state.ctx, "Make Discord yours \u{2014} 58 plugins, running natively on Phoenix", &state.body_fmt, ix, (cy + 66) as f32, ix + iw, (cy + 90) as f32, &state.sub);
            dtext(&state.ctx, "PLUGINS", &state.body_fmt, ix, (cy + 124) as f32, ix + iw, (cy + 144) as f32, &state.sub);

            let names = ["Message Logger", "Fake Deafen", "Music Player", "Platform Indicators", "Pop Out Chat", "Inline Translate"];
            let descs = [
                "Deleted messages stay in chat; edits show their old text",
                "Appear deafened and muted while you still hear everyone",
                "A small music player on top of your profile",
                "Shows if someone is on desktop, mobile, web or embedded",
                "Open any chat in its own window, like a popped-out call",
                "Translate messages inline, right under the original",
            ];
            for i in 0..N_ROWS {
                let ii = i as usize;
                let ry = (cy + ROW_TOP + i * ROW_STEP) as f32;
                let rrect = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: ix, top: ry, right: ix + iw, bottom: ry + 66.0 },
                    radiusX: 8.0,
                    radiusY: 8.0,
                };
                state.ctx.FillRoundedRectangle(&rrect, &state.row);
                dtext(&state.ctx, names[ii], &state.body_fmt, ix + 18.0, ry + 12.0, ix + iw - 70.0, ry + 34.0, &state.text);
                dtext(&state.ctx, descs[ii], &state.body_fmt, ix + 18.0, ry + 34.0, ix + iw - 70.0, ry + 60.0, &state.sub);
                let on = get_row(i).load(Ordering::Relaxed);
                let (pli, pti, pwi, phi) = row_pill(i);
                let (pl, pt, pr, pb) = (pli as f32, pti as f32, (pli + pwi) as f32, (pti + phi) as f32);
                let p = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: pl, top: pt, right: pr, bottom: pb },
                    radiusX: 12.0,
                    radiusY: 12.0,
                };
                state.ctx.FillRoundedRectangle(&p, if on { &state.accent } else { &state.sub });
                let kcx = if on { pr - 12.0 } else { pl + 12.0 };
                let knob = D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: kcx, y: (pt + pb) / 2.0 },
                    radiusX: 9.0,
                    radiusY: 9.0,
                };
                state.ctx.FillEllipse(&knob, &state.text);
            }
        }

        // draw the Evi sidebar row last, styled like a native Discord nav item
        let hovered = pt_in_i(mx, my, nav_x, nav_y, nav_w, nav_h);
        if page || hovered {
            let nrect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: (nav_x + 8) as f32,
                    top: nav_y as f32,
                    right: (nav_x + nav_w - 8) as f32,
                    bottom: (nav_y + nav_h) as f32,
                },
                radiusX: 6.0,
                radiusY: 6.0,
            };
            state.ctx.FillRoundedRectangle(&nrect, if page { &state.nav_sel } else { &state.nav_hov });
        }
        // monochrome icon (outline circle) in the item's text colour, like siblings
        let fg = if page || hovered { &state.text } else { &state.sub };
        let icon = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: (nav_x + 28) as f32, y: (nav_y + nav_h / 2) as f32 },
            radiusX: 8.0,
            radiusY: 8.0,
        };
        state.ctx.DrawEllipse(&icon, fg, 1.6, None);
        let inner = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: (nav_x + 28) as f32, y: (nav_y + nav_h / 2) as f32 },
            radiusX: 2.5,
            radiusY: 2.5,
        };
        state.ctx.FillEllipse(&inner, fg);
        dtext(&state.ctx, "Evi", &state.nav_fmt, (nav_x + 48) as f32, (nav_y + 9) as f32, (nav_x + nav_w) as f32, (nav_y + nav_h) as f32, fg);
    }

    let hr = state.ctx.EndDraw(None, None);
    state.ctx.SetTarget(None);
    if let Err(e) = hr {
        log(&format!("[evi] EndDraw err {e}; rebuilding device cache"));
        let raw = device.as_raw();
        let list = &mut *std::ptr::addr_of_mut!(D2DS);
        list.retain(|d| d.device_raw != raw);
    }
}

unsafe extern "system" fn present_detour(swap: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    draw(swap);
    match &*std::ptr::addr_of!(PRESENT) {
        Some(h) => h.call(swap, sync, flags),
        None => HRESULT(0),
    }
}

unsafe extern "system" fn present1_detour(
    swap: *mut c_void,
    sync: u32,
    flags: u32,
    params: *const c_void,
) -> HRESULT {
    draw(swap);
    match &*std::ptr::addr_of!(PRESENT1) {
        Some(h) => h.call(swap, sync, flags, params),
        None => HRESULT(0),
    }
}

// Spin up a throwaway device+swapchain to read the Present/Present1 addresses
// from the dxgi vtable, then hook them (hooks apply to Phoenix's swapchain too).
unsafe fn install() -> Result<(), String> {
    let hinst = GetModuleHandleW(PCWSTR::null()).map_err(|e| e.to_string())?;
    let cls = windows::core::w!("EviDummyWnd");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(dummy_wndproc),
        hInstance: hinst.into(),
        lpszClassName: cls,
        ..Default::default()
    };
    RegisterClassW(&wc);
    let hwnd = CreateWindowExW(
        Default::default(),
        cls,
        windows::core::w!("evi"),
        WS_OVERLAPPEDWINDOW,
        0,
        0,
        64,
        64,
        HWND::default(),
        HMENU::default(),
        HINSTANCE(hinst.0),
        None,
    )
    .map_err(|e| format!("CreateWindowExW: {e}"))?;

    let desc = DXGI_SWAP_CHAIN_DESC {
        BufferDesc: DXGI_MODE_DESC {
            Width: 64,
            Height: 64,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ..Default::default()
        },
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 1,
        OutputWindow: hwnd,
        Windowed: true.into(),
        SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
        ..Default::default()
    };

    let mut swapchain: Option<IDXGISwapChain> = None;
    let mut device: Option<ID3D11Device> = None;
    D3D11CreateDeviceAndSwapChain(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        None,
        Default::default(),
        None,
        D3D11_SDK_VERSION,
        Some(&desc),
        Some(&mut swapchain),
        Some(&mut device),
        None,
        None,
    )
    .map_err(|e| format!("D3D11CreateDeviceAndSwapChain: {e}"))?;

    let swapchain = swapchain.ok_or("no swapchain")?;
    let raw = swapchain.as_raw();
    let vtbl = *(raw as *const *const *const c_void);
    let present_addr = *vtbl.add(8);

    let present: PresentFn = std::mem::transmute(present_addr);
    let hook = GenericDetour::new(present, present_detour).map_err(|e| format!("new Present: {e}"))?;
    hook.enable().map_err(|e| format!("enable Present: {e}"))?;
    PRESENT = Some(hook);
    log("[evi] Present hooked");

    if let Ok(sc1) = swapchain.cast::<IDXGISwapChain1>() {
        let vtbl1 = *(sc1.as_raw() as *const *const *const c_void);
        let present1_addr = *vtbl1.add(22);
        let present1: Present1Fn = std::mem::transmute(present1_addr);
        if let Ok(hook1) = GenericDetour::new(present1, present1_detour) {
            if hook1.enable().is_ok() {
                PRESENT1 = Some(hook1);
                log("[evi] Present1 hooked");
            }
        }
    }
    // silence unused-import warning for the BGRA constant kept for reference
    let _ = DXGI_FORMAT_B8G8R8A8_UNORM;
    Ok(())
}

extern "system" fn dummy_wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

unsafe extern "system" fn setup_thread(_: *mut c_void) -> u32 {
    log("[evi] overlay DLL attached, installing hooks");
    match install() {
        Ok(()) => log("[evi] hooks installed"),
        Err(e) => log(&format!("[evi] install failed: {e}")),
    }
    std::thread::spawn(uia_reader_loop);
    log("[evi] uia reader started");
    0
}

#[no_mangle]
extern "system" fn DllMain(_hinst: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        unsafe {
            let h = windows::Win32::System::Threading::CreateThread(
                None,
                0,
                Some(setup_thread),
                None,
                Default::default(),
                None,
            );
            if let Ok(h) = h {
                let _ = windows::Win32::Foundation::CloseHandle(h);
            }
        }
    }
    1
}
