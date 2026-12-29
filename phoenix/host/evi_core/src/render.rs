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
use crate::in_frame::Which;
use crate::{lock, log, try_lock};
use crate::paint::{Painter, Rect};
use crate::scan::Image;
use crate::ui::{corners::Taken, Input, Ui};
use crate::pages;

static WAKE: Mutex<bool> = Mutex::new(false);
static WAKE_CV: Condvar = Condvar::new();
static PENDING_DIALOG: Mutex<Option<String>> = Mutex::new(None);
static CLOSE_DIALOG: AtomicBool = AtomicBool::new(false);

pub fn wake() {
    *lock(&WAKE) = true;
    WAKE_CV.notify_one();
}

pub(crate) fn open_plugin_dialog(id: String) {
    CLOSE_DIALOG.store(false, Ordering::Release);
    *lock(&PENDING_DIALOG) = Some(id);
    wake();
}

pub(crate) fn close_chat_dialog() {
    CLOSE_DIALOG.store(true, Ordering::Release);
    wake();
}

pub static INPUT: Mutex<Input> = Mutex::new(Input::new());
/// The pane's rect in client px and the scale, as last drawn: the window procedure hit-tests with it
static PANE: Mutex<Option<(isize, windows::Win32::Foundation::RECT, f32)>> = Mutex::new(None);
/// WM_MOUSELEAVE
const MOUSE_LEFT: u32 = 0x02A3;
static ORIG_PROC: AtomicIsize = AtomicIsize::new(0);
static HAND: AtomicBool = AtomicBool::new(false);

/// Client pixels, in hit-test order.
/// A dialog is open: Evi takes the mouse over the whole window
static MODAL: AtomicBool = AtomicBool::new(false);
/// Evi's text field has the keyboard
pub static TYPING: AtomicBool = AtomicBool::new(false);
/// Tab has got to something in Evi's dialog or popout, which Enter and Space press
static RING: AtomicBool = AtomicBool::new(false);
/// In a key message's `lParam`: it was down already
const HELD_KEY: isize = 1 << 30;
/// The mouse over Evi's pop-ups (notices.rs), in window CSS px
static NOTICE_INPUT: Mutex<Input> = Mutex::new(Input::new());
/// Where the pop-ups take the mouse: their window, its scale, and what's there
static NOTICE_RECTS: Mutex<(isize, f32, Taken)> = Mutex::new((0, 1.0, Taken::new()));
/// The pointer is a hand over a pop-up's button
static NOTICE_HAND: AtomicBool = AtomicBool::new(false);

/// The mouse over one of Evi's pop-ups: theirs, and Phoenix underneath never hears it. Anywhere
/// else it goes on as before (the chat around them works as ever).
unsafe fn notice_msg(hwnd: HWND, msg: u32, lp: LPARAM) -> Option<LRESULT> {
    let over = |x: i32, y: i32| -> Option<f32> {
        let g = try_lock(&NOTICE_RECTS)?;
        (g.0 == hwnd.0 as isize && g.2.has(x as f32 / g.1, y as f32 / g.1)).then_some(g.1)
    };
    match msg {
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_point(lp);
            let mut n = lock(&NOTICE_INPUT);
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
                if let Some(mut i) = try_lock(&INPUT) {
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
            if lock(&NOTICE_INPUT).mouse.take().is_some() {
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

/// The mouse on Evi's menu for someone
unsafe fn person_menu_msg(msg: u32, lp: LPARAM) -> Option<LRESULT> {
    use crate::native_rows::{person_menu, tips};
    let taken = match msg {
        WM_MOUSEMOVE => {
            let on = person_menu::moved(lparam_point(lp));
            if on {
                tips::mouse(None);
            }
            on
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN => person_menu::press(),
        WM_LBUTTONUP => person_menu::release(),
        WM_RBUTTONUP => person_menu::on_menu(),
        WM_MOUSEWHEEL | WM_KILLFOCUS => {
            person_menu::close();
            false
        }
        WM_SETCURSOR if person_menu::on_menu() => {
            SetCursor(LoadCursorW(None, if person_menu::on_item() { IDC_HAND } else { IDC_ARROW }).ok()?);
            return Some(LRESULT(1));
        }
        _ => false,
    };
    taken.then_some(LRESULT(0))
}

/// Clicks on plugins' icons in Phoenix's rows, which the rows would take for their own, and the
/// mouse on an icon's popup
unsafe fn row_icon_msg(msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    use crate::native_rows::tips;
    const HELD: usize = 0x0001 | 0x0002 | 0x0010;
    let taken = match msg {
        WM_MOUSEMOVE => {
            tips::moved(lparam_point(lp), wp.0 & HELD != 0);
            tips::on_popup()
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if tips::on_popup() => {
            tips::popup_press();
            true
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => tips::press(lparam_point(lp)),
        WM_LBUTTONUP => tips::release(lparam_point(lp)) || tips::popup_release(),
        WM_RBUTTONUP if tips::on_popup() => {
            tips::popup_right_click();
            true
        }
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MBUTTONDBLCLK => tips::on_popup(),
        WM_SETCURSOR if tips::on_popup() || tips::over_clickable() => {
            SetCursor(LoadCursorW(None, if tips::on_target() || !tips::on_popup() { IDC_HAND } else { IDC_ARROW }).ok()?);
            return Some(LRESULT(1));
        }
        _ => false,
    };
    if !taken && matches!(msg, MOUSE_LEFT | WM_MOUSEWHEEL | WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
        tips::mouse(None);
    }
    taken.then_some(LRESULT(0))
}

fn take_input(source: &Mutex<Input>) -> Input {
    let mut g = lock(source);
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
    // Evi's own, sent to itself: Phoenix draws Evi's page again
    if crate::in_frame::answer(hwnd, msg) {
        return LRESULT(0);
    }
    // The main window's thread draws; frame.rs can't say so when its hook is off
    crate::cost::ui_thread_is_this();
    if let Some(r) = crate::cost::ui(crate::cost::Group::Window, || ours(hwnd, msg, wp, lp)) {
        return r;
    }
    crate::feel::message(msg, || CallWindowProcW(orig, hwnd, msg, wp, lp))
}

/// Evi's part of a window message: what it answers when Phoenix isn't to hear it
unsafe fn ours(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if matches!(msg, WM_KILLFOCUS | WM_SETFOCUS) { wake(); }
    // Evi's pop-ups are above everything, Evi's page included
    if let Some(r) = notice_msg(hwnd, msg, lp) {
        return Some(r);
    }
    let pane = try_lock(&PANE).and_then(|g| *g);
    if pages::main_hwnd() == Some(hwnd.0 as isize) {
        if let Some(r) = person_menu_msg(msg, lp) {
            return Some(r);
        }
        if pane.is_none() && !MODAL.load(Ordering::Relaxed) {
            if let Some(r) = row_icon_msg(msg, wp, lp) {
                return Some(r);
            }
        } else if msg == WM_MOUSEMOVE {
            crate::native_rows::tips::mouse(None);
        }
        if matches!(msg, WM_MOUSEMOVE | MOUSE_LEFT) {
            let over_phoenix = msg == WM_MOUSEMOVE && pane.is_none() && !MODAL.load(Ordering::Relaxed);
            crate::native_ui::motion::mouse(over_phoenix.then(|| lparam_point(lp)));
        }
    }
    if pane.is_none() && !MODAL.load(Ordering::Relaxed) && !TYPING.load(Ordering::Relaxed) {
        crate::plugins::services::gestures::observe(hwnd, msg, wp.0, lp.0);
    }
    if let Some((h, r, scale)) = pane {
        if h == hwnd.0 as isize {
            let modal = MODAL.load(Ordering::Relaxed);
            let inside = |x: i32, y: i32| modal || (x >= r.left && y >= r.top && x < r.right && y < r.bottom);
            let to_dip = |x: i32, y: i32| ((x - r.left) as f32 / scale, (y - r.top) as f32 / scale);
            match msg {
                WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONUP => {
                    let (x, y) = lparam_point(lp);
                    let mut input = lock(&INPUT);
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
                            WM_RBUTTONUP => input.right = true,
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
                        return Some(LRESULT(0));
                    } else if input.mouse.take().is_some() {
                        input.down = false;
                        drop(input);
                        wake();
                    }
                }
                MOUSE_LEFT => {
                    lock(&INPUT).mouse = None;
                    wake();
                }
                WM_MOUSEWHEEL => {
                    let mut p = POINT { x: lparam_point(lp).0, y: lparam_point(lp).1 };
                    let _ = ScreenToClient(hwnd, &mut p);
                    if inside(p.x, p.y) {
                        let delta = ((wp.0 >> 16) & 0xffff) as i16 as f32;
                        lock(&INPUT).wheel += delta;
                        wake();
                        return Some(LRESULT(0));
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
                        return Some(LRESULT(1));
                    }
                }
                WM_CHAR if TYPING.load(Ordering::Relaxed) => {
                    if let Some(c) = char::from_u32(wp.0 as u32) {
                        let mut input = lock(&INPUT);
                        input.chars.push(c);
                        input.held = lp.0 & HELD_KEY != 0;
                        drop(input);
                        wake();
                    }
                    return Some(LRESULT(0));
                }
                WM_KEYDOWN if TYPING.load(Ordering::Relaxed) => {
                    lock(&INPUT).keys.push(wp.0 as u32);
                    wake();
                    // Let WM_CHAR follow for printable keys. Phoenix's loop (gpui_platform_windows::
                    // platform, since 2.0.101989) translates every key before dispatching it, so its
                    // WM_CHAR is queued already: translating again typed each letter twice
                    let mut queued = MSG::default();
                    if !PeekMessageW(&mut queued, hwnd, WM_CHAR, WM_CHAR, PM_NOREMOVE).as_bool() {
                        let _ = TranslateMessage(&MSG { hwnd, message: msg, wParam: wp, lParam: lp, ..Default::default() });
                    }
                    return Some(LRESULT(0));
                }
                _ => {}
            }
        }
    }
    None
}

/// Phoenix's loop tries every key on its own shortcuts before the window hears of it: Escape in one
/// of Evi's dialogs would close Discord's settings behind it
unsafe extern "system" fn before_phoenix(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wp.0 as u32 == PM_REMOVE.0 {
        take_key(&mut *(lp.0 as *mut MSG));
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe fn take_key(msg: &mut MSG) {
    if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x1b && crate::native_rows::person_menu::close() {
        msg.message = WM_NULL;
        return;
    }
    let typing = TYPING.load(Ordering::Relaxed);
    // A popout leaves the keys to Discord but for these
    let popouts = match (msg.wParam.0, RING.load(Ordering::Relaxed)) {
        (0x1b, _) => Some('\u{1b}'),
        (0x09, _) => Some('\t'),
        (0x0d, true) => Some('\r'),
        (0x20, true) => Some(' '),
        _ => None,
    };
    if msg.message != WM_KEYDOWN || !(typing || MODAL.load(Ordering::Relaxed) && popouts.is_some()) {
        return;
    }
    if !lock(&PANE).is_some_and(|(hwnd, ..)| hwnd == msg.hwnd.0 as isize) {
        return;
    }
    let mut input = lock(&INPUT);
    input.keys.push(msg.wParam.0 as u32);
    if !typing {
        input.chars.extend(popouts);
        input.held = msg.lParam.0 & HELD_KEY != 0;
    }
    drop(input);
    if typing {
        let _ = TranslateMessage(msg);
    }
    msg.message = WM_NULL;
    wake();
}

unsafe fn subclass(hwnd: isize) {
    if ORIG_PROC.load(Ordering::SeqCst) != 0 {
        return;
    }
    if let Err(e) = SetWindowsHookExW(WH_GETMESSAGE, Some(before_phoenix), None, GetWindowThreadProcessId(HWND(hwnd as _), None)) {
        log(&format!("pages: Phoenix's shortcuts hear keys before Evi's dialogs: {e}"));
    }
    let prev = SetWindowLongPtrW(HWND(hwnd as _), GWLP_WNDPROC, wnd_proc as *const () as usize as isize);
    ORIG_PROC.store(prev, Ordering::SeqCst);
    log("pages: listening to the mouse over Evi's pages");
}

pub fn start(base: usize) {
    std::thread::spawn(move || unsafe {
        match std::panic::catch_unwind(|| run(base)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => log(&format!("pages: render thread stopped: {e}")),
            Err(_) => log("pages: render thread stopped: it panicked"),
        }
        let_go();
    });
}

/// Nothing draws Evi's pages any more: the mouse and keys are Phoenix's again, and what was drawn
/// last goes with Phoenix's next frame
fn let_go() {
    *lock(&PANE) = None;
    *lock(&NOTICE_RECTS) = (0, 1.0, Taken::new());
    for flag in [&MODAL, &TYPING, &RING] {
        flag.store(false, Ordering::Relaxed);
    }
    crate::native_rows::person_menu::close();
    crate::native_rows::tips::stop();
    crate::in_frame::stop("Evi's drawing stopped");
    for layer in lock(&comp::LAYERS).iter() {
        layer.show(false);
    }
    // Phoenix may not draw: what's covered stays covered until it's off the screen. More than one look,
    // as Phoenix's thread may queue a layer off anew, and its wait starts over
    const STEP: Duration = Duration::from_millis(20);
    const MOST: Duration = Duration::from_millis(500);
    let since = Instant::now();
    while comp::waiting() && since.elapsed() < MOST {
        std::thread::sleep(STEP);
        comp::commit_overdue();
    }
    // (what was just committed is on the screen with the next composition)
    std::thread::sleep(STEP);
    crate::cover::drawing(crate::cover::Drawn::Nothing);
}

unsafe fn run(base: usize) -> windows::core::Result<()> {
    let img = Image::at(base).map_err(|_| windows::core::Error::from_win32())?;
    // Waits for Evi's first layer (and with it the D3D device)
    let (d3d, _) = loop {
        if let Some(d) = lock(&comp::D3D).clone() {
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
    // Said once per close that Phoenix's frame closed settings
    let mut gone_said = false;
    // Following Phoenix's settings animation this frame: presented at once
    let mut followed;
    // The page that's part of Phoenix's frame (in_frame.rs), and what it's drawn into
    let mut canvas: Option<PageCanvas> = None;
    // ... since when it's open with Phoenix never having painted it, and the count of paints then
    let mut unseen: Option<(Instant, usize)> = None;
    let mut framed_page: Option<&'static str> = None;
    // ... and since when none is
    let mut idle: Option<Instant> = None;
    // The dialog over it, the same way
    let mut over: Option<PageCanvas> = None;
    let mut over_idle: Option<Instant> = None;
    let mut over_unseen: Option<Instant> = None;
    // What's open over a plugin's icon in one of Phoenix's rows
    let mut row_tip: Option<(crate::native_rows::tips::Spot, crate::plugins::people::Popup)> = None;
    let mut tip_missing = false;
    loop {
        followed = false;
        {
            let mut w = lock(&WAKE);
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
            if let Some(d) = ui.image_wait() {
                wait = wait.min(d);
            }
            // (whether Phoenix painted the page, and when nobody needs its texture any more)
            if let Some(t) = unseen.map(|u| u.0 + SEEN_WITHIN).or(idle.map(|t| t + KEEP_CANVAS)) {
                wait = wait.min(t.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
            }
            for t in [over_idle.map(|t| t + KEEP_CANVAS), over_unseen.map(|t| t + OVER_WITHIN)].into_iter().flatten() {
                wait = wait.min(t.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
            }
            // The plugin was busy when the mouse came, and nothing else asks it again
            if tip_missing {
                wait = wait.min(Duration::from_millis(100));
            }
            // A pop-up's clock running out (notices.rs)
            for d in [ui.notices_wait(), ui.cards_wait()].into_iter().flatten() {
                wait = wait.min(d);
            }
            if let Some(d) = crate::native_rows::tips::wait() {
                wait = wait.min(d);
            }
            if !*w {
                w = WAKE_CV.wait_timeout(w, wait).unwrap_or_else(|e| e.into_inner()).0;
            }
            *w = false;
        }
        comp::commit_overdue();
        if crate::paint::stale() {
            let theme = crate::paint::appearance().0;
            let tokens = crate::paint::tokens(&img, &theme);
            crate::plugins::people::set_theme(&tokens);
            ui.set_tokens(&tokens);
            log(&format!("pages: Phoenix's colours read again, theme {theme}"));
        }
        if let Some(main) = *lock(&pages::MAIN) {
            subclass(main);
        }
        crate::native_ui::motion::windows(crate::ui::plugin_windows::plugins_with_windows());
        let mut open = pages::open();
        // Phoenix's own frames say where its settings are (frame.rs): followed exactly. Gone from the
        // frame is closed; scaling and fading, the page does the same in the same frame.
        let look = open.map(|o| o.hwnd).or(shown_on).map_or(crate::frame::Settings::Unknown, |h| crate::frame::settings(comp::client_size(h)));
        let follow = !matches!(look, crate::frame::Settings::Unknown);
        if follow {
            closing = None;
        }
        if matches!(look, crate::frame::Settings::Gone) {
            if open.is_some() && !gone_said {
                gone_said = true;
                log("pages: settings closed in Phoenix's frame: page gone");
            }
            open = None;
        } else {
            gone_said = false;
        }
        // A page that's part of Phoenix's frame: Phoenix moves, fades and closes it
        let framed = open.filter(|o| crate::in_frame::shows(o.page));
        if framed.map(|o| o.page) != framed_page {
            framed_page = framed.map(|o| o.page);
            unseen = framed.map(|_| (Instant::now(), crate::in_frame::paints()));
        }
        if let Some((since, paints)) = unseen {
            if crate::in_frame::paints() != paints {
                unseen = None;
            } else if since.elapsed() >= SEEN_WITHIN {
                unseen = None;
                crate::in_frame::off("Phoenix laid out settings without painting Evi's element");
                wake();
                continue;
            }
        }
        if framed.is_some() {
            closing = None;
            idle = None;
        } else if canvas.is_some() {
            let since = *idle.get_or_insert_with(Instant::now);
            if since.elapsed() >= KEEP_CANVAS {
                (canvas, idle) = (None, None);
                crate::in_frame::let_go(Which::Page);
            }
        }
        if over_idle.is_some_and(|t| t.elapsed() >= KEEP_CANVAS) {
            (over, over_idle) = (None, None);
            crate::in_frame::let_go(Which::Over);
        }
        if let Some(t) = over_unseen {
            if crate::in_frame::over_paints() > 0 {
                over_unseen = None;
            } else if t.elapsed() >= OVER_WITHIN {
                over_unseen = None;
                crate::in_frame::over_off("Phoenix's frames didn't take one");
            }
        }
        ui.over_apart = framed.is_some() && crate::in_frame::over_on();
        // Pop-ups over Discord: on its main window, settings open or not
        crate::plugins::services::appearance::flush(&mut ui.p);
        crate::plugins::services::flush(&mut ui.data);
        ui.notices_sync();
        let notices_on = if ui.notices_visible() || ui.notices_wait().is_some() || ui.cards_visible() { *lock(&pages::MAIN) } else { None };
        crate::native_rows::tips::tell_clicks();
        let tip = if open.is_none() && closing.is_none() && !chat_dialog {
            crate::native_rows::tips::showing()
        } else {
            // Its wait would keep this loop awake
            crate::native_rows::tips::mouse(None);
            None
        };
        row_tip = tip.and_then(|spot| match crate::native_rows::popup(spot.tag) {
            Some(popup) => Some((spot, popup)),
            // The plugin was busy for a moment: what it said last stays
            None => row_tip.take().filter(|(s, _)| s.tag == spot.tag).map(|(_, popup)| (spot, popup)),
        });
        tip_missing = tip.is_some() && row_tip.is_none();
        if open.is_some() || closing.is_some() || chat_dialog && !crate::ui::plugin_windows::any() {
            crate::native_rows::person_menu::close();
        }
        let person_menu = crate::native_rows::person_menu::current();
        let tip_on = if row_tip.is_some() || person_menu.is_some() { *lock(&pages::MAIN) } else { None };
        let mut layers = lock(&comp::LAYERS);
        let plugin_dialog_open = crate::ui::dialogs::is_open();
        if open.is_some() {
            let _ = lock(&PENDING_DIALOG).take();
            CLOSE_DIALOG.store(false, Ordering::Release);
            if chat_dialog {
                if !plugin_dialog_open {
                    ui.dialog = None;
                }
                chat_dialog = false;
                crate::plugins::services::review::cancel_confirms();
            }
            if plugin_dialog_open && ui.dialog != Some(crate::ui::Dialog::Plugin) {
                ui.open_dialog(crate::ui::Dialog::Plugin);
            } else if !plugin_dialog_open && ui.dialog == Some(crate::ui::Dialog::Plugin) {
                ui.windows_gone();
            }
        } else if closing.is_none() {
            if CLOSE_DIALOG.swap(false, Ordering::AcqRel) && chat_dialog && !crate::ui::plugin_windows::any() {
                ui.close_dialog();
            }
            if let Some(id) = lock(&PENDING_DIALOG).take().filter(|id| !crate::ui::plugin_windows::ask_over(id)) {
                if plugin_dialog_open {
                    crate::ui::dialogs::close_from_ui();
                }
                ui.open_dialog(crate::ui::Dialog::Settings(id));
                chat_dialog = true;
                *lock(&INPUT) = Input::new();
            } else if plugin_dialog_open && (!chat_dialog || ui.dialog != Some(crate::ui::Dialog::Plugin)) {
                if ui.dialog != Some(crate::ui::Dialog::Plugin) {
                    ui.open_dialog(crate::ui::Dialog::Plugin);
                }
                chat_dialog = true;
                *lock(&INPUT) = Input::new();
            } else if !plugin_dialog_open && ui.dialog == Some(crate::ui::Dialog::Plugin) {
                ui.focus = None;
                ui.menu = None;
                chat_dialog = ui.windows_gone();
            }
        }
        let dialog_on = chat_dialog.then(|| *lock(&pages::MAIN)).flatten();
        let target = open.map(|o| o.hwnd).or(closing.as_ref().map(|c| c.hwnd)).or(dialog_on).or(shown_on).or(notices_on).or(tip_on);
        // A window can have two targets: draw on the topmost one (above Phoenix's content), else the newest
        let pick = target.and_then(|h| layers.iter().enumerate().filter(|(_, l)| l.hwnd == h).max_by_key(|(i, l)| (l.topmost, *i)).map(|(i, _)| i));
        let Some(layer) = pick.map(|i| &mut layers[i]) else {
            ui.rest();
            crate::cover::drawing(crate::cover::Drawn::Nothing);
            *lock(&PANE) = None;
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
        ui.clock += (now - last_frame).as_secs_f64();
        last_frame = now;
        ui.painter().begin(&layer.swapchain, dpi * zoom)?;
        let window = Rect::new(0.0, 0.0, size.0 as f32 / scale, size.1 as f32 / scale);
        let notice_in = take_input(&NOTICE_INPUT);
        let front = GetForegroundWindow().0 as isize == layer.hwnd;
        ui.corners.begin(&notice_in, front);
        // Settings closed while a page was shown at rest, with its frames not known:
        // finish the close from halfway rather than vanish
        if !follow && open.is_none() && closing.is_none() && last_s >= 0.999 {
            if let (Some(h), Some((page, lay))) = (shown_on, *lock(&SHOWN)) {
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
            crate::frame::Settings::Drawn { s, opacity, centre, rest } if framed.is_none() && !look.at_rest() => {
                let shown = *lock(&SHOWN);
                let page = open.map(|o| o.page).or(shown.map(|x| x.0));
                let lay = shown.map(|x| x.1).or(steady.filter(|(_, ws)| *ws == size).map(|(r, _)| r));
                page.zip(lay).map(|(p, l)| (p, l, s, opacity, centre, rest))
            }
            _ => None,
        };
        // The number of the page drawn for Phoenix's frame
        let mut handed = None;
        let mut handed_over = false;
        match open {
            Some(o) if framed.is_some() => {
                let size = ((o.pane.right - o.pane.left).max(1) as u32, (o.pane.bottom - o.pane.top).max(1) as u32);
                if canvas.as_ref().is_none_or(|c| c.canvas.size != size || c.dpi != dpi * zoom) {
                    canvas = PageCanvas::new(&d3d, &ui.p, size, dpi * zoom, Which::Page).map_err(|e| crate::in_frame::off(&format!("no texture for the page: {e}"))).ok();
                }
                let Some(to) = canvas.as_mut() else {
                    ui.painter().end()?;
                    wake();
                    continue;
                };
                // (while settings scales, the mouse isn't where the page is laid out)
                let still = follow && look.at_rest() || !follow;
                *lock(&PANE) = still.then_some((o.hwnd, o.pane, scale));
                let pane = Rect::new(o.pane.left as f32 / scale, o.pane.top as f32 / scale, size.0 as f32 / scale, size.1 as f32 / scale);
                let input = if still { take_input(&INPUT) } else { Input::new() };
                ui.canvas = Some(to.bitmap.clone());
                if ui.over_apart && ui.modal() {
                    let size = layer.size;
                    if over.as_ref().is_none_or(|c| c.canvas.size != size || c.dpi != dpi * zoom) {
                        over = PageCanvas::new(&d3d, &ui.p, size, dpi * zoom, Which::Over).map_err(|e| crate::in_frame::over_off(&format!("no texture for one: {e}"))).ok();
                        ui.over_apart = over.is_some();
                    }
                    ui.over = over.as_ref().map(|c| c.bitmap.clone());
                }
                ui.frame(o.page, pane, window, &input, dt);
                (ui.canvas, handed_over) = (None, ui.over.take().is_some() && ui.modal());
                RING.store(ui.has_ring(), Ordering::Relaxed);
                HAND.store(ui.hand(), Ordering::Relaxed);
                TYPING.store(ui.typing(), Ordering::Relaxed);
                MODAL.store(ui.modal(), Ordering::Relaxed);
                handed = Some(o.page);
                // Only what's over the page is Evi's own layer's: a dialog
                shown_on = (ui.modal() && !ui.over_apart).then_some(o.hwnd);
                (last_s, lines_page, lines_until) = (1.0, None, None);
                *lock(&SHOWN) = None;
            }
            _ if moving_with.is_some() => {
                let (page, lay, s, opacity, c, r) = moving_with.unwrap();
                use windows::Foundation::Numerics::Matrix3x2;
                *lock(&PANE) = None;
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
                *lock(&PANE) = Some((o.hwnd, o.pane, scale));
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
                    *lock(&PANE) = None;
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
                RING.store(ui.has_ring(), Ordering::Relaxed);
                HAND.store(ui.hand(), Ordering::Relaxed);
                TYPING.store(ui.typing(), Ordering::Relaxed);
                MODAL.store(ui.modal(), Ordering::Relaxed);
                shown_on = Some(o.hwnd);
                lock(&SHOWN).replace((o.page, lay));
                }
            }
            _ if closing.is_some() => {
                // Mid-close (settings may still be in the frame, or not)
                *lock(&PANE) = None;
                TYPING.store(false, Ordering::Relaxed);
                MODAL.store(false, Ordering::Relaxed);
                shown_on = closing.as_ref().map(|c| c.hwnd);
                draw_closing(&mut ui, &mut closing, window, now, dt);
                // Played out and Phoenix's settings are gone: done (until then it stays, drawing
                // nothing, so a late shrinking sample doesn't start it again)
                if open.is_none() && closing.as_ref().is_some_and(|c| (now - c.start).as_secs_f32() >= CLOSE) {
                    closing = None;
                    *lock(&SHOWN) = None;
                }
            }
            _ => {
                *lock(&SHOWN) = None;
                // Settings closed or another page: one transparent frame, then nothing
                if !chat_dialog {
                    *lock(&PANE) = None;
                    TYPING.store(false, Ordering::Relaxed);
                    MODAL.store(false, Ordering::Relaxed);
                }
                shown_on = None;
                ui.dt = dt;
                ui.animating = false;
            }
        }
        // The pop-ups, over whatever was drawn
        if chat_dialog {
            ui.chat_dialog(window, &take_input(&INPUT), dt);
            chat_dialog = ui.modal();
            if !chat_dialog {
                ui.focus = None;
                ui.menu = None;
                crate::plugins::services::review::cancel_confirms();
            }
        }
        if chat_dialog {
            *lock(&PANE) = Some((layer.hwnd, RECT::default(), scale));
            MODAL.store(true, Ordering::Relaxed);
            TYPING.store(ui.typing(), Ordering::Relaxed);
            RING.store(ui.has_ring(), Ordering::Relaxed);
            HAND.store(ui.hand(), Ordering::Relaxed);
        } else if open.is_none() && MODAL.swap(false, Ordering::Relaxed) {
            *lock(&PANE) = None;
            TYPING.store(false, Ordering::Relaxed);
        }
        if chat_dialog { shown_on = Some(layer.hwnd); }
        ui.corners.taken.notices = ui.notices(window, &notice_in, front);
        let hand = ui.notices_busy() && ui.hand();
        ui.corner_cards(window);
        let noticed = ui.notices_visible() || ui.cards_visible();
        NOTICE_HAND.store(notice_in.mouse.is_some() && (hand || ui.corners.hand), Ordering::Relaxed);
        *lock(&NOTICE_RECTS) = (layer.hwnd, scale, ui.corners.taken.clone());
        // Evi's own cards and menus, which get covers of their own
        let mut popups: Vec<crate::cover::Rect> = Vec::new();
        if let Some((spot, popup)) = row_tip.as_ref().filter(|_| !chat_dialog) {
            let [l, t, r, b] = spot.bounds.map(|v| v / scale);
            let floated = ui.row_tip(window, Rect::new(l, t, r - l, b - t), popup, &crate::native_rows::tips::popup_input(spot.tag, scale));
            let px = |r: Rect| [r.x, r.y, r.right(), r.bottom()].map(|v| v * scale);
            let areas: Vec<_> = floated.areas.into_iter().map(px).collect();
            if popup.tree.is_some() {
                popups.extend(areas.iter().map(|a| a.map(|v| v.round() as i32)));
            }
            crate::native_rows::tips::popup_shown(spot.tag, areas, floated.hand);
            if let (Some(tree), Some(icon)) = (&popup.tree, crate::native_rows::tips::icon(spot.tag)) {
                floated.said.iter().for_each(|said| crate::plugins::people::popup_said(tree.from, icon.user, said));
            }
            // Its window gets one more frame when the popup ends, an empty one
            shown_on = Some(layer.hwnd);
        }
        if let Some((menu, hovered)) = &person_menu {
            let (area, rows) = ui.person_menu(window, (menu.at.0 as f32 / scale, menu.at.1 as f32 / scale), menu, *hovered);
            let px = |r: Rect| [r.x, r.y, r.right(), r.bottom()].map(|v| v * scale);
            popups.push(px(area).map(|v| v.round() as i32));
            crate::native_rows::person_menu::shown(px(area), rows.into_iter().map(px).collect());
            shown_on = Some(layer.hwnd);
        }
        ui.painter().end()?;
        let opened = open.is_some() || closing.is_some() || followed || chat_dialog;
        crate::cover::drawing(match ui.corners.taken.columns(scale) {
            _ if opened => crate::cover::Drawn::Window,
            // One that fades out isn't among them; cover.rs holds where it was for a while
            cards if noticed => crate::cover::Drawn::Cards([cards, popups].concat()),
            _ if !popups.is_empty() => crate::cover::Drawn::Cards(popups),
            _ => crate::cover::Drawn::Nothing,
        });
        // (the dialog first: the frame the page asks for then has both)
        match over.as_mut().filter(|_| handed_over) {
            Some(c) => {
                over_idle = None;
                c.canvas.publish_over();
                if crate::in_frame::over_paints() == 0 {
                    over_unseen.get_or_insert_with(Instant::now);
                }
            }
            None => {
                if over.is_some() && over_idle.is_none() {
                    over_idle = Some(Instant::now());
                }
                over_unseen = None;
                crate::in_frame::over_gone();
            }
        }
        // (nothing waits for the other: a page Phoenix is about to draw anyway goes with that frame)
        let handed = handed.zip(canvas.as_mut()).map(|(page, c)| c.canvas.publish(page));
        // Present right away (not on the next vblank), to make the same composition as Phoenix's frame.
        // Nothing to show: the layer goes with Phoenix's next frame instead (comp.rs), keeping what
        // it shows until then
        let hr = if layer.show(shown_on.is_some() || noticed) {
            layer.swapchain.Present(if followed { 0 } else { 1 }, DXGI_PRESENT(0))
        } else {
            windows::core::HRESULT(0)
        };
        if open.map(|o| o.page) != logged {
            logged = open.map(|o| o.page);
            log(&format!("pages: drew {:?} on {:#x} (topmost {}) at {}x{}, present {:?}", logged, layer.hwnd, layer.topmost, layer.size.0, layer.size.1, hr));
        }
        hr.ok()?;
        // As many pages as Phoenix draws frames, no more. (Its thread may want the layers for one)
        drop(layers);
        if let Some(n) = handed {
            crate::in_frame::wait_shown(n, framed_page.unwrap_or(""), Duration::from_millis(40));
        }
    }
}

/// Phoenix lays out and paints a page's element right after it says the page is open; after this
/// long without, Evi's page goes over the frame instead
const SEEN_WITHIN: Duration = Duration::from_secs(2);
/// ... and the same for the first dialog of a run, which has the mouse and keys meanwhile
const OVER_WITHIN: Duration = Duration::from_millis(400);
/// How long a closed page's texture stays, for settings opened again
const KEEP_CANVAS: Duration = Duration::from_secs(10);

/// What a page in Phoenix's frame is drawn into
struct PageCanvas {
    canvas: crate::in_frame::Canvas,
    bitmap: windows::Win32::Graphics::Direct2D::ID2D1Bitmap1,
    dpi: f32,
}

impl PageCanvas {
    unsafe fn new(d3d: &windows::Win32::Graphics::Direct3D11::ID3D11Device, p: &Painter, size: (u32, u32), dpi: f32, which: Which) -> windows::core::Result<PageCanvas> {
        let canvas = crate::in_frame::Canvas::new(d3d, size, which)?;
        let bitmap = p.bitmap_of(&canvas.texture, dpi)?;
        Ok(PageCanvas { canvas, bitmap, dpi })
    }
}

/// How long after an Evi page opens Evi draws Phoenix's separator lines itself. Phoenix redraws its
/// own ~0.2 s after a page switch; an Evi page shows on the press, so without these they'd pop in.
const LINES_FOR: Duration = Duration::from_millis(600);

/// The sidebar's edge and the line under the page title, 1 px each, just outside the pane: Phoenix's
/// border-muted over the sidebar and over the pane, made opaque so they look the same over Phoenix's
/// own once those are back
unsafe fn draw_lines(ui: &mut Ui, o: &crate::pages::Open, scale: f32) {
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

/// The Evi page last drawn at rest and its layout (to close from)
static SHOWN: Mutex<Option<(&'static str, Rect)>> = Mutex::new(None);

/// A close that turns out not to be one: the pane is back at rest, or growing again (reopened)
fn closing_cancelled(o: &pages::Open, scale: f32, last_s: &mut f32) -> bool {
    let Some(rest) = lock(&SHOWN).map(|(_, l)| l) else { return true };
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;
    use windows::Win32::System::Threading::GetCurrentThreadId;

    #[test]
    fn keys_for_evis_dialog_dont_reach_phoenix() {
        unsafe {
            let window = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WS_POPUP, 0, 0, 8, 8, None, None, None, None).unwrap();
            let hook = SetWindowsHookExW(WH_GETMESSAGE, Some(before_phoenix), None, GetCurrentThreadId()).unwrap();
            let next = || {
                let mut m = MSG::default();
                PeekMessageW(&mut m, window, 0, 0, PM_REMOVE).as_bool().then_some((m.message, m.wParam.0))
            };
            let press = || PostMessageW(window, WM_KEYDOWN, WPARAM(0x1b), LPARAM(1)).unwrap();
            let passes = |why: &str| {
                press();
                assert_eq!((next(), next()), (Some((WM_KEYDOWN, 0x1b)), None), "{why}");
            };
            while next().is_some() {}
            *lock(&PANE) = Some((window.0 as isize, RECT::default(), 1.0));
            passes("no dialog or field of Evi's is open");
            TYPING.store(true, Ordering::Relaxed);
            press();
            assert_eq!(next().map(|m| m.0), Some(WM_NULL));
            assert_eq!((next(), next()), (Some((WM_CHAR, 0x1b)), None), "what the dialog closes on, once");
            assert_eq!(std::mem::take(&mut lock(&INPUT).keys), [0x1b]);
            TYPING.store(false, Ordering::Relaxed);
            MODAL.store(true, Ordering::Relaxed);
            let popout_takes = |key: usize, held: isize| {
                PostMessageW(window, WM_KEYDOWN, WPARAM(key), LPARAM(1 | held)).unwrap();
                let taken = next().map(|m| m.0) == Some(WM_NULL);
                while next().is_some() {}
                let mut input = lock(&INPUT);
                (taken, std::mem::take(&mut input.keys), std::mem::take(&mut input.chars), std::mem::take(&mut input.held))
            };
            assert_eq!(popout_takes(0x1b, 0), (true, vec![0x1b], vec!['\u{1b}'], false));
            assert_eq!(popout_takes(0x09, HELD_KEY), (true, vec![0x09], vec!['\t'], true));
            assert_eq!(popout_takes(0x0d, 0), (false, vec![], vec![], false), "Enter sends what's in the message box");
            RING.store(true, Ordering::Relaxed);
            assert_eq!(popout_takes(0x0d, 0), (true, vec![0x0d], vec!['\r'], false), "or presses what Tab has got to");
            assert_eq!(popout_takes(0x41, 0), (false, vec![], vec![], false));
            RING.store(false, Ordering::Relaxed);
            MODAL.store(false, Ordering::Relaxed);
            TYPING.store(true, Ordering::Relaxed);
            *lock(&PANE) = None;
            passes("not over this window");
            TYPING.store(false, Ordering::Relaxed);
            UnhookWindowsHookEx(hook).unwrap();
            DestroyWindow(window).unwrap();
        }
    }
}
