//! Evi's render thread and input: draws the open Evi page into Evi's composition layer
//! (comp.rs) whenever something changes, and takes the mouse and keyboard over the page from
//! Phoenix's window procedure.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, DXGI_PRESENT, DXGI_SWAP_CHAIN_FLAG};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::comp;
use crate::log;
use crate::paint::{Painter, Rect};
use crate::scan::Image;
use crate::ui::{Input, Ui};
use crate::uia;

static WAKE: Mutex<bool> = Mutex::new(false);
static WAKE_CV: Condvar = Condvar::new();

pub fn wake() {
    *WAKE.lock().unwrap() = true;
    WAKE_CV.notify_one();
}

pub static INPUT: Mutex<Input> = Mutex::new(Input::new());
/// The pane's rect in client px and the scale, as last drawn: the window procedure hit-tests with it
static PANE: Mutex<Option<(isize, windows::Win32::Foundation::RECT, f32)>> = Mutex::new(None);
/// WM_MOUSELEAVE
const MOUSE_LEFT: u32 = 0x02A3;
static ORIG_PROC: AtomicIsize = AtomicIsize::new(0);
static HAND: AtomicBool = AtomicBool::new(false);

/// Client pixels, in hit-test order.
struct HoverRows {
    rows: Vec<RECT>,
    over: Option<usize>,
}

impl HoverRows {
    fn moved(&mut self, mouse: Option<(i32, i32)>) -> bool {
        let hit = mouse.and_then(|(x, y)| {
            self.rows.iter().position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
        });
        std::mem::replace(&mut self.over, hit) != hit
    }

    fn painted(rows: Vec<RECT>, mouse: Option<(i32, i32)>) -> Self {
        // Scrolling can put a tooltip under a stationary pointer.
        let mut hover = Self { rows, over: None };
        hover.moved(mouse);
        hover
    }
}

static HOVER_ROWS: Mutex<HoverRows> = Mutex::new(HoverRows { rows: Vec::new(), over: None });

/// A dialog is open: Evi takes the mouse over the whole window
static MODAL: AtomicBool = AtomicBool::new(false);
/// Evi's text field has the keyboard
pub static TYPING: AtomicBool = AtomicBool::new(false);
/// The mouse over Evi's pop-ups (notices.rs), in window CSS px
static NOTICE_INPUT: Mutex<Input> = Mutex::new(Input::new());
/// Where the pop-ups take the mouse: their window, its scale, and their cards in client px
static NOTICE_RECTS: Mutex<(isize, f32, Vec<windows::Win32::Foundation::RECT>)> = Mutex::new((0, 1.0, Vec::new()));
/// The pointer is a hand over a pop-up's button
static NOTICE_HAND: AtomicBool = AtomicBool::new(false);

/// The mouse over one of Evi's pop-ups: theirs, and Phoenix underneath never hears it. Anywhere
/// else it goes on as before (the chat around them works as ever).
unsafe fn notice_msg(hwnd: HWND, msg: u32, lp: LPARAM) -> Option<LRESULT> {
    let over = |x: i32, y: i32| -> Option<f32> {
        let g = NOTICE_RECTS.try_lock().ok()?;
        (g.0 == hwnd.0 as isize && g.2.iter().any(|r| x >= r.left && y >= r.top && x < r.right && y < r.bottom)).then_some(g.1)
    };
    match msg {
        WM_NCHITTEST => {
            // A toolbar button in the title bar must not start a window drag.
            let (x, y) = lparam_point(lp);
            let mut p = POINT { x, y };
            if !ScreenToClient(hwnd, &mut p).as_bool() { return None; }
            over(p.x, p.y).map(|_| LRESULT(HTCLIENT as isize))
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_point(lp);
            let mut n = NOTICE_INPUT.lock().unwrap();
            if let Some(scale) = over(x, y) {
                let at = (x as f32 / scale, y as f32 / scale);
                n.mouse = Some(at);
                match msg {
                    WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                        n.down = true;
                        n.pressed = true;
                        n.press_at = at;
                    }
                    WM_LBUTTONUP => {
                        n.down = false;
                        n.released = true;
                    }
                    _ => {}
                }
                drop(n);
                if msg == WM_MOUSEMOVE {
                    let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
                        dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
                }
                // Evi's page under a pop-up isn't pointed at either
                if let Ok(mut i) = INPUT.try_lock() {
                    i.mouse = None;
                }
                wake();
                return Some(LRESULT(0));
            }
            if n.mouse.take().is_some() {
                n.down = false;
                drop(n);
                wake();
            }
            None
        }
        WM_RBUTTONDOWN | WM_RBUTTONUP => {
            let (x, y) = lparam_point(lp);
            over(x, y).map(|_| LRESULT(0))
        }
        MOUSE_LEFT => {
            if NOTICE_INPUT.lock().unwrap().mouse.take().is_some() {
                wake();
            }
            None
        }
        WM_SETCURSOR => {
            let mut p = POINT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
            let _ = ScreenToClient(hwnd, &mut p);
            over(p.x, p.y)?;
            if let Ok(c) = LoadCursorW(None, if NOTICE_HAND.load(Ordering::Relaxed) { IDC_HAND } else { IDC_ARROW }) {
                SetCursor(c);
            }
            Some(LRESULT(1))
        }
        _ => None,
    }
}

fn take_input(source: &Mutex<Input>) -> Input {
    let mut g = source.lock().unwrap();
    let input = std::mem::take(&mut *g);
    g.mouse = input.mouse;
    g.down = input.down;
    g.press_at = input.press_at;
    input
}

fn lparam_point(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32)
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let orig: WNDPROC = std::mem::transmute(ORIG_PROC.load(Ordering::SeqCst));
    use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_TAB, VK_RETURN, VK_ESCAPE, VK_PRIOR, VK_NEXT, VK_HOME, VK_END, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT};
    if msg == uia::slash::EDIT { return uia::slash::edit(hwnd); }
    if matches!(msg, WM_SIZE | WM_DPICHANGED) {
        uia::people::invalidate();
    } else if msg == WM_MOUSEWHEEL && wp.0 & 0x000c == 0 {
        let (x, y) = lparam_point(lp);
        let mut point = POINT { x, y };
        if ScreenToClient(hwnd, &mut point).as_bool() {
            uia::people::wheel(point);
        }
    } else if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_VSCROLL | WM_MOUSEHWHEEL)
        || msg == WM_MOUSEMOVE && wp.0 & 1 != 0
        || msg == WM_KEYDOWN && matches!(VIRTUAL_KEY(wp.0 as u16), VK_TAB | VK_RETURN | VK_ESCAPE | VK_PRIOR | VK_NEXT | VK_HOME | VK_END | VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT) {
        uia::people::follow_layout();
    }
    if matches!(msg, WM_KILLFOCUS | WM_SETFOCUS) { wake(); }
    // Evi's pop-ups are above everything, Evi's page included
    if let Some(r) = notice_msg(hwnd, msg, lp) {
        return r;
    }
    let pane = PANE.try_lock().ok().and_then(|g| *g);
    if pane.is_none() && !MODAL.load(Ordering::Relaxed) && !TYPING.load(Ordering::Relaxed) {
        uia::slash::observe(hwnd, msg, wp.0);
        crate::plugins::services::gestures::observe(hwnd, msg, wp.0, lp.0);
    }
    // A press on one of Evi's sidebar rows: its page shows now, not when the tree catches up
    if msg == WM_LBUTTONDOWN && !MODAL.load(Ordering::Relaxed) {
        let (x, y) = lparam_point(lp);
        crate::uia::press(hwnd.0 as isize, x, y);
    }
    // A wheel turn over settings' sidebar moves Evi's rows: they're read again
    if msg == WM_MOUSEWHEEL {
        let (x, y) = lparam_point(lp);
        crate::uia::sidebar_wheel(hwnd.0 as isize, x, y);
    }
    // A wheel turn over the chat while plugins mark messages in it: their marks move with it
    if pane.is_none() && msg == WM_MOUSEWHEEL && wp.0 & 0x000c == 0 {
        if let Some(clip) = uia::MARKS.try_lock().ok().and_then(|g| g.as_ref().filter(|m| m.0 == hwnd.0 as isize).map(|m| m.2)) {
            let mut p = POINT { x: lparam_point(lp).0, y: lparam_point(lp).1 };
            let _ = ScreenToClient(hwnd, &mut p);
            if p.x >= clip.left && p.x < clip.right && p.y >= clip.top && p.y < clip.bottom {
                crate::scroll::wheel(((wp.0 >> 16) & 0xffff) as i16);
            }
        }
    }
    if pane.is_none() && (msg == WM_MOUSEMOVE || msg == MOUSE_LEFT) {
        // Over the chat: redraw when the mouse moves onto or off a message a plugin marks (hover cards)
        if let Ok(mut hover) = HOVER_ROWS.try_lock() {
            if !hover.rows.is_empty() {
                let mouse = (msg == WM_MOUSEMOVE).then(|| lparam_point(lp));
                if mouse.is_some() {
                    let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
                        dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
                }
                if hover.moved(mouse) {
                    uia::people::follow_layout();
                    wake();
                }
            }
        }
    }
    if let Some((h, r, scale)) = pane {
        if h == hwnd.0 as isize {
            let modal = MODAL.load(Ordering::Relaxed);
            let inside = |x: i32, y: i32| modal || (x >= r.left && y >= r.top && x < r.right && y < r.bottom);
            let to_dip = |x: i32, y: i32| ((x - r.left) as f32 / scale, (y - r.top) as f32 / scale);
            match msg {
                WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONUP => {
                    let (x, y) = lparam_point(lp);
                    let mut input = INPUT.lock().unwrap();
                    if inside(x, y) {
                        let (dx, dy) = to_dip(x, y);
                        input.mouse = Some((dx, dy));
                        match msg {
                            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                                input.down = true;
                                input.pressed = true;
                                input.press_at = (dx, dy);
                            }
                            WM_LBUTTONUP => {
                                input.down = false;
                                input.released = true;
                            }
                            _ => {}
                        }
                        drop(input);
                        if msg == WM_MOUSEMOVE {
                            // So the page hears when the mouse leaves the window
                            let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
                                dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
                        }
                        wake();
                        // Phoenix's page underneath never hears it
                        return LRESULT(0);
                    } else if input.mouse.take().is_some() {
                        input.down = false;
                        drop(input);
                        wake();
                    }
                }
                MOUSE_LEFT => {
                    INPUT.lock().unwrap().mouse = None;
                    wake();
                }
                WM_MOUSEWHEEL => {
                    let mut p = POINT { x: lparam_point(lp).0, y: lparam_point(lp).1 };
                    let _ = ScreenToClient(hwnd, &mut p);
                    if inside(p.x, p.y) {
                        let delta = ((wp.0 >> 16) & 0xffff) as i16 as f32;
                        INPUT.lock().unwrap().wheel += delta;
                        wake();
                        return LRESULT(0);
                    }
                }
                WM_SETCURSOR => {
                    let mut p = POINT::default();
                    let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
                    let _ = ScreenToClient(hwnd, &mut p);
                    if inside(p.x, p.y) {
                        let cursor = if HAND.load(Ordering::Relaxed) { IDC_HAND } else { IDC_ARROW };
                        if let Ok(c) = LoadCursorW(None, cursor) {
                            SetCursor(c);
                        }
                        return LRESULT(1);
                    }
                }
                WM_CHAR if TYPING.load(Ordering::Relaxed) => {
                    if let Some(c) = char::from_u32(wp.0 as u32) {
                        INPUT.lock().unwrap().chars.push(c);
                        wake();
                    }
                    return LRESULT(0);
                }
                WM_KEYDOWN if TYPING.load(Ordering::Relaxed) => {
                    INPUT.lock().unwrap().keys.push(wp.0 as u32);
                    wake();
                    // Let WM_CHAR follow for printable keys. Phoenix's loop (gpui_platform_windows::
                    // platform, since 2.0.101989) translates every key before dispatching it, so its
                    // WM_CHAR is queued already: translating again typed each letter twice
                    let mut queued = MSG::default();
                    if !PeekMessageW(&mut queued, hwnd, WM_CHAR, WM_CHAR, PM_NOREMOVE).as_bool() {
                        let _ = TranslateMessage(&MSG { hwnd, message: msg, wParam: wp, lParam: lp, ..Default::default() });
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
    }
    CallWindowProcW(orig, hwnd, msg, wp, lp)
}

unsafe fn subclass(hwnd: isize) {
    if ORIG_PROC.load(Ordering::SeqCst) != 0 {
        return;
    }
    let prev = SetWindowLongPtrW(HWND(hwnd as _), GWLP_WNDPROC, wnd_proc as usize as isize);
    ORIG_PROC.store(prev, Ordering::SeqCst);
    log("pages: listening to the mouse over Evi's pages");
}

pub fn start(base: usize) {
    std::thread::spawn(move || unsafe {
        if let Err(e) = run(base) {
            log(&format!("pages: render thread stopped: {e}"));
        }
    });
}

unsafe fn run(base: usize) -> windows::core::Result<()> {
    let img = Image::at(base).map_err(|_| windows::core::Error::from_win32())?;
    // Waits for Evi's first layer (and with it the D3D device)
    let (d3d, _) = loop {
        if let Some(d) = comp::D3D.lock().unwrap().clone() {
            break d;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let dxgi: IDXGIDevice = d3d.cast()?;
    // One frame queued at most, so the page keeps up with the mouse (the default lets 3 pile up)
    if let Ok(d1) = d3d.cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice1>() {
        let _ = d1.SetMaximumFrameLatency(1);
    }
    let painter = Painter::new(&img, &dxgi)?;
    let (theme, zoom) = crate::paint::appearance();
    let tokens = crate::paint::tokens(&img, &theme);
    crate::plugins::people::set_theme(&tokens);
    log(&format!("pages: drawing natively, theme {theme}, zoom {zoom}"));
    let mut ui = Ui::new(painter, tokens);
    crate::plugins::services::appearance::changed();
    // Advanced's first frame read Phoenix's colour themes (80 ms): done now, before any page shows
    let t = Instant::now();
    ui.warm_advanced();
    crate::log(&format!("pages: Advanced's colours read in {} ms", t.elapsed().as_millis()));
    let mut shown_on: Option<isize> = None;
    let mut chat_dialog = false;
    let mut icon_deadline: Option<Instant> = None;
    let mut logged: Option<&'static str> = None;
    // The settings pane at rest (and the window size it was seen at)
    let mut steady: Option<(Rect, (u32, u32))> = None;
    let mut last_frame = Instant::now();
    // Settings closing with an Evi page open, played on Evi's own clock (see CLOSE)
    let mut closing: Option<Closing> = None;
    // The last pane scale seen (1 at rest), to tell a close (shrinking) from an open (growing)
    let mut last_s = 1.0f32;
    // Phoenix's two separator lines, drawn by Evi for a page's first moments (see LINES_FOR)
    let mut lines_page: Option<&'static str> = None;
    let mut lines_until: Option<Instant> = None;
    // Said once per close that Phoenix's frame closed settings before UI Automation did
    let mut gone_said = false;
    // Following Phoenix's settings animation this frame: presented at once
    let mut followed;
    loop {
        followed = false;
        {
            let mut w = WAKE.lock().unwrap();
            let mut wait = if closing.as_ref().is_some_and(|c| c.start.elapsed().as_secs_f32() < CLOSE) { Duration::ZERO } else { ui.next_frame().unwrap_or(Duration::from_secs(3600)) };
            // One more frame when Evi's copies of the lines go, so they don't linger
            if let Some(t) = lines_until {
                wait = wait.min(t.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
            }
            // A layer waiting to go with Phoenix's frame: back soon to take it off itself if
            // Phoenix doesn't draw one (comp.rs)
            if comp::waiting() {
                wait = wait.min(Duration::from_millis(90));
            }
            // Expire what we actually painted, even if UI Automation stalls mid-scroll.
            if let Some(deadline) = icon_deadline.take() {
                wait = wait.min(deadline.saturating_duration_since(Instant::now()));
            }
            if let Some(d) = ui.image_wait() {
                wait = wait.min(d);
            }
            // A pop-up's clock running out (notices.rs)
            if let Some(d) = ui.notices_wait() {
                wait = wait.min(d);
            }
            if !*w {
                w = WAKE_CV.wait_timeout(w, wait).unwrap().0;
            }
            *w = false;
        }
        comp::commit_overdue();
        if let Some(main) = *uia::MAIN.lock().unwrap() {
            subclass(main);
        }
        let mut open = uia::open();
        // Phoenix's own frames say where its settings are (frame.rs): followed exactly, since UI
        // Automation answers late while it animates. Gone from the frame is closed, whatever UI
        // Automation still says; scaling and fading, the page does the same in the same frame.
        let look = open.map(|o| o.hwnd).or(shown_on).map_or(crate::frame::Settings::Unknown, |h| crate::frame::settings(comp::client_size(h)));
        let follow = !matches!(look, crate::frame::Settings::Unknown);
        if follow {
            closing = None;
        }
        if matches!(look, crate::frame::Settings::Gone) {
            if open.is_some() && !gone_said {
                gone_said = true;
                log("pages: settings closed in Phoenix's frame (UI Automation still sees it): page gone");
            }
            open = None;
        } else {
            gone_said = false;
        }
        // Message Logger's marks in the chat, while no Evi page is open
        let people = if open.is_none() { uia::people::frame() } else { None };
        let (marks, marks_frame) = if open.is_none() { uia::marks_at() } else { (None, 0) };
        // Pop-ups over Discord: on its main window, settings open or not
        crate::plugins::services::appearance::flush(&mut ui.p);
        crate::plugins::services::flush(&mut ui.data);
        ui.notices_sync();
        let notices_on = if ui.notices_visible() || ui.notices_wait().is_some() { *uia::MAIN.lock().unwrap() } else { None };
        let mut layers = comp::LAYERS.lock().unwrap();
        let header = uia::header::current().filter(|_| open.is_none() && closing.is_none());
        if chat_dialog && open.is_some() {
            ui.dialog = None;
            chat_dialog = false;
        }
        let target = open.map(|o| o.hwnd).or(closing.as_ref().map(|c| c.hwnd)).or(marks.as_ref().map(|m| m.0)).or(people.as_ref().map(|f| f.hwnd)).or(header.as_ref().map(|f| f.hwnd)).or_else(uia::slash::window).or(shown_on).or(notices_on);
        // A window can have two targets: draw on the topmost one (above Phoenix's content), else the newest
        let pick = target.and_then(|h| layers.iter().enumerate().filter(|(_, l)| l.hwnd == h).max_by_key(|(i, l)| (l.topmost, *i)).map(|(i, _)| i));
        let Some(layer) = pick.map(|i| &mut layers[i]) else {
            *PANE.lock().unwrap() = None;
            continue;
        };
        let size = comp::client_size(layer.hwnd);
        if size != layer.size {
            let _ = layer.swapchain.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0));
            layer.size = size;
        }
        let dpi = GetDpiForWindow(HWND(layer.hwnd as _)).max(96) as f32;
        let scale = dpi / 96.0 * zoom;
        let now = Instant::now();
        // An animation starting after a quiet spell moves one frame's worth, not the whole quiet time
        // (that made toggles and hovers jump straight to their end)
        let dt = if ui.animating { (now - last_frame).as_secs_f32().min(0.05) } else { 1.0 / 60.0 };
        last_frame = now;
        ui.painter().begin(&layer.swapchain, dpi * zoom)?;
        let window = Rect::new(0.0, 0.0, size.0 as f32 / scale, size.1 as f32 / scale);
        // Settings closed while a page was shown at rest, without UI Automation seeing it shrink:
        // finish the close from halfway rather than vanish
        if !follow && open.is_none() && closing.is_none() && last_s >= 0.999 {
            if let (Some(h), Some((page, lay))) = (shown_on, *SHOWN.lock().unwrap()) {
                closing = Some(Closing { page, hwnd: h, lay, start: now - Duration::from_secs_f32(CLOSE * 0.5) });
            }
        }
        if open.is_none() {
            last_s = 1.0;
            lines_page = None;
        }
        if lines_until.is_some_and(|t| now >= t + Duration::from_millis(1)) {
            lines_until = None;
        }
        // Settings scaling or fading in Phoenix's latest frame, and an Evi page to show with it
        let moving_with = match look {
            crate::frame::Settings::Drawn { s, opacity, centre, rest } if !look.at_rest() => {
                let shown = *SHOWN.lock().unwrap();
                let page = open.map(|o| o.page).or(shown.map(|x| x.0));
                let lay = shown.map(|x| x.1).or(steady.filter(|(_, ws)| *ws == size).map(|(r, _)| r));
                page.zip(lay).map(|(p, l)| (p, l, s, opacity, centre, rest))
            }
            _ => None,
        };
        match open {
            _ if moving_with.is_some() => {
                let (page, lay, s, opacity, c, r) = moving_with.unwrap();
                use windows::Foundation::Numerics::Matrix3x2;
                *PANE.lock().unwrap() = None;
                TYPING.store(false, Ordering::Relaxed);
                MODAL.store(false, Ordering::Relaxed);
                shown_on = open.map(|o| o.hwnd).or(shown_on);
                // Where Phoenix has it: scaled by s about its centre at rest, moved to where its centre is now
                let (cx, cy, rx, ry) = (c[0] / scale, c[1] / scale, r[0] / scale, r[1] / scale);
                ui.p.base.set(Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * rx, M32: cy - s * ry });
                ui.p.set_transform(&Matrix3x2::identity());
                ui.p.ctx.PushLayer(
                    &windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
                        contentBounds: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: lay.x, top: lay.y, right: lay.right(), bottom: lay.y + lay.h },
                        opacity,
                        maskTransform: Matrix3x2::identity(),
                        ..Default::default()
                    },
                    None,
                );
                ui.frame(page, lay, window, &Input::new(), dt);
                ui.p.ctx.PopLayer();
                ui.p.base.set(Matrix3x2::identity());
                ui.p.set_transform(&Matrix3x2::identity());
                followed = true;
            }
            Some(o) if closing.is_none() || o.page != closing.as_ref().unwrap().page || closing_cancelled(&o, scale, &mut last_s) => {
                closing = None;
                *PANE.lock().unwrap() = Some((o.hwnd, o.pane, scale));
                let pane = Rect::new(
                    o.pane.left as f32 / scale,
                    o.pane.top as f32 / scale,
                    (o.pane.right - o.pane.left) as f32 / scale,
                    (o.pane.bottom - o.pane.top) as f32 / scale,
                );
                let input = take_input(&INPUT);
                // Phoenix scales and fades its settings in and out. The pane's settled size is the
                // largest seen in this window size; a smaller pane is mid-animation, so the page is
                // laid out at the settled size and scaled and faded with it.
                // Within 3 DIP of it is at rest too (the open animation overshoots by a px or two, and
                // the pane Evi opens a pressed page at can be a read older than Phoenix's)
                if steady.map_or(true, |(w, ws): (Rect, (u32, u32))| ws != size || pane.w > w.w + 0.5 || pane.w >= w.w - 3.0) {
                    steady = Some((pane, size));
                }
                let settled = steady.unwrap().0;
                // UI Automation sees settings at rest: where to look for it in Phoenix's frames
                if pane.w >= settled.w - 3.0 && look.at_rest() || pane.w >= settled.w - 0.5 && !follow {
                    crate::frame::settings_at_rest(size, o.frame, o.pane);
                }
                let s = if follow { 1.0 } else { (pane.w / settled.w).min(1.0) };
                let (cx, cy) = (pane.x + pane.w / 2.0, pane.y + pane.h / 2.0);
                let lay = Rect::new(cx - settled.w / 2.0, cy - settled.h / 2.0, settled.w, settled.h);
                let moving = s < 0.999;
                // A close has begun (the pane shrinks): from here Evi plays it on its own clock,
                // joined where Phoenix is, since the samples come too rarely to follow smoothly
                if !follow && moving && s < last_s - 0.002 {
                    let p = ((1.0 - s) / 0.1).clamp(0.0, 1.0);
                    let x = 1.0 - (1.0 - p).cbrt();
                    closing = Some(Closing { page: o.page, hwnd: o.hwnd, lay, start: now - Duration::from_secs_f32(CLOSE * x) });
                }
                last_s = s;
                if closing.is_some() {
                    *PANE.lock().unwrap() = None;
                    shown_on = Some(o.hwnd);
                    draw_closing(&mut ui, &mut closing, window, now, dt);
                } else {
                if moving {
                    use windows::Foundation::Numerics::Matrix3x2;
                    ui.p.base.set(Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * cx, M32: cy - s * cy });
                    ui.p.set_transform(&Matrix3x2::identity());
                    ui.p.ctx.PushLayer(
                        &windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
                            contentBounds: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: lay.x, top: lay.y, right: lay.right(), bottom: lay.y + lay.h },
                            opacity: ((s - 0.9) / 0.1).clamp(0.0, 1.0),
                            maskTransform: Matrix3x2::identity(),
                            ..Default::default()
                        },
                        None,
                    );
                }
                if !moving {
                    if lines_page != Some(o.page) {
                        lines_page = Some(o.page);
                        lines_until = Some(now + LINES_FOR);
                    }
                    if lines_until.is_some_and(|t| now < t) {
                        draw_lines(&mut ui, &o, scale);
                    }
                }
                ui.frame(o.page, if moving || follow { lay } else { pane }, window, &input, dt);
                if moving {
                    ui.p.ctx.PopLayer();
                    ui.p.base.set(windows::Foundation::Numerics::Matrix3x2::identity());
                    ui.p.set_transform(&windows::Foundation::Numerics::Matrix3x2::identity());
                }
                HAND.store(ui.hand(), Ordering::Relaxed);
                TYPING.store(ui.typing(), Ordering::Relaxed);
                MODAL.store(ui.modal(), Ordering::Relaxed);
                shown_on = Some(o.hwnd);
                SHOWN.lock().unwrap().replace((o.page, lay));
                }
            }
            _ if closing.is_some() => {
                // Mid-close (UI Automation may still report the shrinking pane, or nothing)
                *PANE.lock().unwrap() = None;
                TYPING.store(false, Ordering::Relaxed);
                MODAL.store(false, Ordering::Relaxed);
                shown_on = closing.as_ref().map(|c| c.hwnd);
                draw_closing(&mut ui, &mut closing, window, now, dt);
                // Played out and Phoenix's settings are gone: done (until then it stays, drawing
                // nothing, so a late shrinking sample doesn't start it again)
                if open.is_none() && closing.as_ref().is_some_and(|c| (now - c.start).as_secs_f32() >= CLOSE) {
                    closing = None;
                    *SHOWN.lock().unwrap() = None;
                }
            }
            _ => {
                *SHOWN.lock().unwrap() = None;
                // Settings closed or another page: the chat's marks if there are any, else one
                // transparent frame, then nothing. Marks never take the mouse.
                if !chat_dialog {
                    *PANE.lock().unwrap() = None;
                    TYPING.store(false, Ordering::Relaxed);
                    MODAL.store(false, Ordering::Relaxed);
                }
                shown_on = None;
                let mut hover_rows = Vec::new();
                let mut p = POINT::default();
                let cursor = ((people.is_some() || marks.is_some()) && GetForegroundWindow().0 as isize == layer.hwnd
                    && GetCursorPos(&mut p).is_ok() && ScreenToClient(HWND(layer.hwnd as _), &mut p).as_bool()).then_some((p.x, p.y));
                ui.dt = dt;
                ui.animating = false;
                if let Some(f) = people.as_ref().filter(|f| f.hwnd == layer.hwnd) {
                    icon_deadline = Some(f.deadline());
                    let _ = ui.discord_icons(&f.icons, scale);
                    hover_rows.extend(f.icons.iter().map(|i| i.rect));
                    shown_on = Some(f.hwnd);
                }
                if let Some((h, rows, clip)) = &marks {
                    // Where the chat has scrolled to on screen since UI Automation's answer
                    let dy = crate::scroll::shift(scale);
                    let css = |r: &windows::Win32::Foundation::RECT| Rect::new(r.left as f32 / scale, (r.top + dy) as f32 / scale, (r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
                    let list: Vec<crate::plugins::ChatMessage> = rows
                        .iter()
                        .map(|m| {
                            hover_rows.push(windows::Win32::Foundation::RECT { top: m.row.top + dy, bottom: m.row.bottom + dy, ..m.row });
                            crate::plugins::ChatMessage { id: m.id.clone(), row: css(&m.row), content: m.content.as_ref().map(|(r, t)| (css(r), t.clone())) }
                        })
                        .collect();
                    // The mouse, for plugins' hover cards (they never take it: Phoenix keeps it)
                    let mouse = cursor.map(|(x, y)| (x as f32 / scale, y as f32 / scale));
                    let clip = Rect::new(clip.left as f32 / scale, clip.top as f32 / scale, (clip.right - clip.left) as f32 / scale, (clip.bottom - clip.top) as f32 / scale);
                    crate::plugins::draw_chat(&mut ui, &list, clip, mouse);
                    shown_on = Some(*h);
                }
                let hover = HoverRows::painted(hover_rows, cursor);
                // Icon bounds come first, ahead of the chat rows that contain them.
                if let Some(f) = people.as_ref().filter(|f| f.hwnd == layer.hwnd) {
                    if let Some(icon) = hover.over.and_then(|i| f.icons.get(i)).filter(|i| !i.mark.tip.is_empty()) {
                        let r = icon.rect;
                        let dst = Rect::new(r.left as f32 / scale, r.top as f32 / scale, (r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
                        ui.mark_tooltip(window, dst, &icon.mark.tip);
                    }
                }
                *HOVER_ROWS.lock().unwrap() = hover;
            }
        }
        // The pop-ups, over whatever was drawn
        let notice_in = take_input(&NOTICE_INPUT);
        let front = GetForegroundWindow().0 as isize == layer.hwnd;
        let mut rects = Vec::new();
        let mut header_hand = false;
        if chat_dialog {
            ui.chat_dialog(window, &take_input(&INPUT), dt);
            chat_dialog = ui.modal();
            if !chat_dialog { ui.focus = None; ui.menu = None; }
        } else if let Some(bar) = header.as_ref().filter(|bar| bar.hwnd == layer.hwnd && moving_with.is_none()) {
            let input = if front { notice_in.clone() } else { Input::new() };
            if ui.modal() { ui.dialog = None; }
            (rects, header_hand) = ui.header_icons(bar, scale, window, &input);
            if ui.modal() {
                chat_dialog = true;
                rects.clear();
                *INPUT.lock().unwrap() = Input::new();
                wake();
            }
        }
        if chat_dialog {
            *PANE.lock().unwrap() = Some((layer.hwnd, RECT::default(), scale));
            MODAL.store(true, Ordering::Relaxed);
            TYPING.store(true, Ordering::Relaxed);
            HAND.store(ui.hand(), Ordering::Relaxed);
        } else if open.is_none() && MODAL.swap(false, Ordering::Relaxed) {
            *PANE.lock().unwrap() = None;
            TYPING.store(false, Ordering::Relaxed);
        }
        if front && !chat_dialog && open.is_none() && closing.is_none() {
            header_hand |= uia::slash::draw(&ui, layer.hwnd, scale, &notice_in, &mut rects);
        }
        if chat_dialog || !rects.is_empty() { shown_on = Some(layer.hwnd); }
        rects.extend(ui.notices(window, &notice_in, front));
        let noticed = ui.notices_visible();
        NOTICE_HAND.store(header_hand || (notice_in.mouse.is_some() && ui.notices_busy() && ui.hand()), Ordering::Relaxed);
        let px = |v: f32| (v * scale).round() as i32;
        *NOTICE_RECTS.lock().unwrap() = (layer.hwnd, scale, rects.iter().map(|r| windows::Win32::Foundation::RECT { left: px(r.x), top: px(r.y), right: px(r.right()), bottom: px(r.bottom()) }).collect());
        ui.painter().end()?;
        // Present right away (not on the next vblank), to make the same composition as Phoenix's frame.
        // Nothing to show: the layer goes with Phoenix's next frame instead (comp.rs), keeping what
        // it shows until then
        let hr = if layer.show(shown_on.is_some() || noticed) {
            layer.swapchain.Present(if marks.is_some() || people.is_some() || followed { 0 } else { 1 }, DXGI_PRESENT(0))
        } else {
            windows::core::HRESULT(0)
        };
        if marks.is_some() {
            crate::scroll::done(marks_frame);
            crate::scroll::diag_drawn();
        }
        if open.map(|o| o.page) != logged {
            logged = open.map(|o| o.page);
            log(&format!("pages: drew {:?} on {:#x} (topmost {}) at {}x{}, present {:?}", logged, layer.hwnd, layer.topmost, layer.size.0, layer.size.1, hr));
        }
        hr.ok()?;
    }
}

/// How long after an Evi page opens Evi draws Phoenix's separator lines itself. Phoenix redraws its
/// own ~0.2 s after a page switch; an Evi page shows on the press, so without these they'd pop in.
const LINES_FOR: Duration = Duration::from_millis(600);

/// The sidebar's edge and the line under the page title, 1 px each, just outside the pane: Phoenix's
/// border-muted over the sidebar and over the pane, made opaque so they look the same over Phoenix's
/// own once those are back
unsafe fn draw_lines(ui: &mut Ui, o: &crate::uia::Open, scale: f32) {
    let c = &ui.c;
    let solid = |line: crate::paint::Colour, under: crate::paint::Colour| crate::paint::Colour([line.0[0], line.0[1], line.0[2], 1.0]).mix(crate::paint::Colour([under.0[0], under.0[1], under.0[2], 1.0]), line.0[3]);
    let edge = solid(c.border_group, c.sidebar);
    let under_title = solid(c.border_group, c.pane);
    let px = 1.0 / scale;
    let (p, f) = (o.pane, o.frame);
    // The window's border, as on its right side, is left alone at the top
    let top = f.top + (f.right - p.right).max(0);
    if f.bottom > top {
        ui.p.fill(Rect::new((p.left - 1) as f32 / scale, top as f32 / scale, px, (f.bottom - top) as f32 / scale), 0.0, edge);
    }
    ui.p.fill(Rect::new(p.left as f32 / scale, (p.top - 1) as f32 / scale, (p.right - p.left) as f32 / scale, px), 0.0, under_title);
}

/// How long Phoenix takes to close its settings: scale 1 -> 0.9 and fade out, easing out (cubic).
/// Measured from its pane on close: 12% of the way after ~8 ms, 85% after ~90 ms, done by ~200 ms.
const CLOSE: f32 = 0.2;

struct Closing {
    page: &'static str,
    hwnd: isize,
    /// The page's layout at rest, in window CSS px
    lay: Rect,
    /// When the close began (on Evi's clock, back-dated to where Phoenix was when it was seen)
    start: Instant,
}

/// The Evi page last drawn at rest and its layout (for a close UI Automation didn't see shrink)
static SHOWN: Mutex<Option<(&'static str, Rect)>> = Mutex::new(None);

/// A close that turns out not to be one: the pane is back at rest, or growing again (reopened)
fn closing_cancelled(o: &uia::Open, scale: f32, last_s: &mut f32) -> bool {
    let Some(rest) = SHOWN.lock().unwrap().map(|(_, l)| l) else { return true };
    let w = (o.pane.right - o.pane.left) as f32 / scale;
    let s = (w / rest.w).min(1.0);
    let back = s >= 0.999 || s > *last_s + 0.002;
    if back {
        *last_s = s;
    }
    back
}

/// One frame of the close: the page scaled about its centre and faded, untouchable
unsafe fn draw_closing(ui: &mut Ui, closing: &mut Option<Closing>, window: Rect, now: Instant, dt: f32) {
    use windows::Foundation::Numerics::Matrix3x2;
    let Some(c) = closing.as_ref() else { return };
    let x = (now - c.start).as_secs_f32() / CLOSE;
    if x >= 1.0 {
        return;
    }
    let p = 1.0 - (1.0 - x).powi(3);
    let s = 1.0 - 0.1 * p;
    let lay = c.lay;
    let (cx, cy) = (lay.x + lay.w / 2.0, lay.y + lay.h / 2.0);
    ui.p.base.set(Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * cx, M32: cy - s * cy });
    ui.p.set_transform(&Matrix3x2::identity());
    ui.p.ctx.PushLayer(
        &windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
            contentBounds: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: lay.x, top: lay.y, right: lay.right(), bottom: lay.y + lay.h },
            opacity: 1.0 - p,
            maskTransform: Matrix3x2::identity(),
            ..Default::default()
        },
        None,
    );
    ui.frame(c.page, lay, window, &Input::new(), dt);
    ui.p.ctx.PopLayer();
    ui.p.base.set(Matrix3x2::identity());
    ui.p.set_transform(&Matrix3x2::identity());
}

#[test]
fn hover_follows_repainted_rows_without_a_mouse_move() {
    let icon = RECT { left: 20, top: 10, right: 40, bottom: 30 };
    let chat = RECT { left: 0, top: 0, right: 600, bottom: 50 };
    let mut hover = HoverRows::painted(vec![icon, chat], Some((20, 10)));
    assert_eq!(hover.over, Some(0));
    assert!(!hover.moved(Some((39, 29))));
    assert!(hover.moved(Some((40, 29))));
    assert_eq!(hover.over, Some(1));
    assert!(hover.moved(None));
    let mut hover = HoverRows::painted(vec![icon], Some((20, 30)));
    assert!(hover.moved(Some((20, 29))));
    assert!(hover.moved(None));
}
