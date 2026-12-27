//! The windows of the cover: the display affinity of Phoenix's own, and Evi's over single areas.

use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute, DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows::Win32::Graphics::Gdi::{ClientToScreen, CombineRgn, CreateRectRgn, DeleteObject, GetStockObject, ScreenToClient, SetWindowRgn, BLACK_BRUSH, HBRUSH, RGN_OR};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{Place, Rect};

/// Phoenix's windows, and those it puts a web page (an Activity) in
const PHOENIX_CLASSES: [&str; 2] = ["Zed::Window", "discord.desktop.page_window"];
/// Two columns of strips on a screen 1440 pixels high, the chat, and a tooltip each for eight bubbles
const CURTAINS: usize = 200;
/// Keeps the taskbar and games from taking a window as large as the screen for a full-screen one
const NOT_FULL_SCREEN: PCWSTR = w!("NonRudeHWND");
/// Curtains made at each look: a window takes milliseconds, and the thread has other things to do
const MADE_AT_ONCE: usize = 24;

#[derive(Clone, Copy, Default)]
struct Window {
    /// The affinity it has when Evi doesn't cover it: what Phoenix last asked for, or had
    own: u32,
    covered: bool,
}

/// By handle. Locked for each change, so Phoenix's own (Streamer Mode) and Evi's don't cross
static WINDOWS: Mutex<Option<HashMap<isize, Window>>> = Mutex::new(None);

fn affinity(h: HWND) -> u32 {
    let mut now = 0;
    let _ = unsafe { GetWindowDisplayAffinity(h, &mut now) };
    now
}

/// Whether it's so now. Asked again when Windows refused: only what it took is noted
fn cover(h: HWND, covered: bool) -> bool {
    let mut g = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
    let all = g.get_or_insert_with(HashMap::new);
    let was = all.get(&(h.0 as isize)).copied().unwrap_or_default();
    if was.covered == covered {
        return true;
    }
    let to = Window { own: if covered { affinity(h) } else { was.own }, covered };
    let took = apply(h, to);
    if took {
        all.insert(h.0 as isize, to);
    }
    let gone = !unsafe { IsWindow(h) }.as_bool();
    if gone {
        all.remove(&(h.0 as isize));
    }
    took || gone
}

/// Streamer Mode's "hide from screen capture" hides more than a cover does, so it stays
fn apply(h: HWND, w: Window) -> bool {
    let to = if w.covered && w.own != WDA_EXCLUDEFROMCAPTURE.0 { WDA_MONITOR } else { WINDOW_DISPLAY_AFFINITY(w.own) };
    let r = unsafe { SetWindowDisplayAffinity(h, to) };
    if let Err(e) = &r {
        static SAID: AtomicUsize = AtomicUsize::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 20 {
            crate::log(&format!("cover: a window of Discord's keeps its display affinity: {e}"));
        }
    }
    r.is_ok()
}

/// Phoenix's import of `SetWindowDisplayAffinity` (comp.rs): it sets 0 on its windows again and again
pub(crate) unsafe extern "system" fn phoenix_affinity(h: HWND, to: WINDOW_DISPLAY_AFFINITY) -> BOOL {
    let mut g = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
    let w = g.get_or_insert_with(HashMap::new).entry(h.0 as isize).or_default();
    w.own = to.0;
    if !w.covered {
        return SetWindowDisplayAffinity(h, to).is_ok().into();
    }
    w.covered = apply(h, *w);
    true.into()
}

/// Phoenix's import of `GetWindowDisplayAffinity`: a window it makes for a web page gets the main
/// window's, and Evi's would stay on it for good
pub(crate) unsafe extern "system" fn phoenix_reads_affinity(h: HWND, out: *mut u32) -> BOOL {
    let own = WINDOWS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|g| g.get(&(h.0 as isize))).filter(|w| w.covered).map(|w| w.own);
    match own {
        Some(own) if !out.is_null() => {
            *out = own;
            true.into()
        }
        _ => GetWindowDisplayAffinity(h, out).is_ok().into(),
    }
}

/// A window of Phoenix's app. Its in-game overlay is layered, lies over the whole game, and isn't one
fn is_phoenix(h: HWND) -> bool {
    let mut class = [0u16; 32];
    let n = unsafe { GetClassNameW(h, &mut class) }.max(0) as usize;
    PHOENIX_CLASSES.contains(&&*String::from_utf16_lossy(&class[..n])) && unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32 & WS_EX_LAYERED.0 == 0
}

pub(super) fn exists(h: isize) -> bool {
    unsafe { IsWindow(HWND(h as _)) }.as_bool()
}

pub(super) fn shown(h: isize) -> bool {
    unsafe { IsWindowVisible(HWND(h as _)) }.as_bool()
}

/// Hidden ones too: one in the tray has to be covered before it shows again
fn phoenix_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == GetCurrentProcessId() && is_phoenix(h) {
            (*(out.0 as *mut Vec<HWND>)).push(h);
        }
        true.into()
    }
    let mut out: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize)) };
    out
}

/// Every window of Phoenix's black in captures, or as Phoenix has them. Nothing here sends a message,
/// so it doesn't wait for Phoenix's thread
pub(super) fn cover_windows(on: bool) -> bool {
    if on {
        return cover_popped_out(0);
    }
    let covered: Vec<isize> = WINDOWS.lock().unwrap_or_else(|e| e.into_inner()).iter().flatten().filter(|(_, w)| w.covered).map(|(h, _)| *h).collect();
    covered.into_iter().fold(true, |all, h| cover(HWND(h as _), false) && all)
}

pub(super) fn cover_popped_out(main: isize) -> bool {
    phoenix_windows().into_iter().filter(|h| h.0 as isize != main).fold(true, |all, h| cover(h, true) && all)
}

pub(super) fn uncover(main: isize) {
    cover(HWND(main as _), false);
}

pub(super) fn iconic(h: isize) -> bool {
    unsafe { IsIconic(HWND(h as _)) }.as_bool()
}

/// Sees what Phoenix's window thread is told before Phoenix acts on it
pub(super) struct MoveHook {
    pub main: isize,
    hooks: [HHOOK; 2],
}

static HOOKED_MAIN: AtomicIsize = AtomicIsize::new(0);

impl MoveHook {
    pub fn new(main: isize) -> Option<MoveHook> {
        let thread = unsafe { GetWindowThreadProcessId(HWND(main as _), None) };
        HOOKED_MAIN.store(main, Ordering::SeqCst);
        let hook = |which, f| unsafe { SetWindowsHookExW(which, Some(f), None, thread) }.map_err(|e| crate::log(&format!("cover: Discord's moves can't be seen: {e}"))).ok();
        let moves = hook(WH_CALLWNDPROC, told)?;
        let Some(sizes) = hook(WH_CBT, resizes) else {
            let _ = unsafe { UnhookWindowsHookEx(moves) };
            return None;
        };
        Some(MoveHook { main, hooks: [moves, sizes] })
    }
}

impl Drop for MoveHook {
    fn drop(&mut self) {
        for hook in self.hooks {
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        }
    }
}

/// Windows hides the cover's windows before it takes a minimised one off the screen, so all of it is
/// black, and composed, before that starts
unsafe extern "system" fn resizes(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let minimises = [SW_SHOWMINIMIZED, SW_MINIMIZE, SW_SHOWMINNOACTIVE, SW_FORCEMINIMIZE].iter().any(|s| s.0 == (lp.0 & 0xffff) as i32);
    if code == HCBT_MINMAX as i32 && minimises && wp.0 as isize == HOOKED_MAIN.load(Ordering::SeqCst) {
        super::moving(None);
        composed();
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe extern "system" fn told(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && lp.0 != 0 {
        let m = &*(lp.0 as *const CWPSTRUCT);
        let pos = (m.message == WM_WINDOWPOSCHANGING && m.lParam.0 != 0).then(|| *(m.lParam.0 as *const WINDOWPOS));
        // One that's dragged out of being maximised is told to show, and already does
        let comes = m.message == WM_SHOWWINDOW && m.wParam.0 != 0 || pos.is_some_and(|p| p.flags.contains(SWP_SHOWWINDOW));
        let goes = m.message == WM_SHOWWINDOW && m.wParam.0 == 0 || pos.is_some_and(|p| p.flags.contains(SWP_HIDEWINDOW));
        let shows = goes || comes && (!IsWindowVisible(m.hwnd).as_bool() || IsIconic(m.hwnd).as_bool());
        if shows || pos.is_some_and(|p| !p.flags.contains(SWP_NOMOVE | SWP_NOSIZE)) {
            let _ = std::panic::catch_unwind(|| {
                if m.hwnd.0 as isize == HOOKED_MAIN.load(Ordering::SeqCst) {
                    super::moving(pos.filter(|_| !shows).and_then(|p| going_to(m.hwnd, p)));
                } else if is_phoenix(m.hwnd) {
                    cover(m.hwnd, true);
                }
            });
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// Where the client area will be once `p` is applied; None when minimised or coming out of it
unsafe fn going_to(h: HWND, p: WINDOWPOS) -> Option<Place> {
    if IsIconic(h).as_bool() {
        return None;
    }
    let mut now = RECT::default();
    GetWindowRect(h, &mut now).ok()?;
    let (at, size) = client_area(h.0 as isize)?;
    let (x, y) = if p.flags.contains(SWP_NOMOVE) { (now.left, now.top) } else { (p.x, p.y) };
    let (w, high) = if p.flags.contains(SWP_NOSIZE) { (now.right - now.left, now.bottom - now.top) } else { (p.cx, p.cy) };
    let size = (size.0 + w - (now.right - now.left), size.1 + high - (now.bottom - now.top));
    (x > -30000 && size.0 > 0 && size.1 > 0).then_some(((x + at.0 - now.left, y + at.1 - now.top), size))
}

/// A curtain up, black in captures, or down. From any thread, holds from the next composition on
pub(super) fn raise(window: isize, up: bool) -> bool {
    let to = if up { WDA_MONITOR } else { WDA_NONE };
    unsafe { SetWindowDisplayAffinity(HWND(window as _), to) }.is_ok()
}

/// Where a window's client area is on the screen, and its size; None when it has none
pub(super) fn client_area(h: isize) -> Option<((i32, i32), (i32, i32))> {
    let (h, mut r, mut at) = (HWND(h as _), RECT::default(), POINT::default());
    unsafe {
        GetClientRect(h, &mut r).ok()?;
        ClientToScreen(h, &mut at).as_bool().then_some(())?;
    }
    (r.right > 0 && r.bottom > 0).then_some(((at.x, at.y), (r.right, r.bottom)))
}

pub(super) fn main_area() -> Option<Place> {
    client_area(HOOKED_MAIN.load(Ordering::SeqCst))
}

pub(super) fn mouse() -> Option<(i32, i32)> {
    let main = HWND(HOOKED_MAIN.load(Ordering::SeqCst) as _);
    let mut at = POINT::default();
    unsafe {
        GetCursorPos(&mut at).ok()?;
        ScreenToClient(main, &mut at).as_bool().then_some((at.x, at.y))
    }
}

/// The region window, 0 when there's none, and what its region is to be (screen pixels)
static REGION: AtomicIsize = AtomicIsize::new(0);
static TARGET: Mutex<(u64, Vec<Rect>)> = Mutex::new((0, Vec::new()));
const SHAPE: u32 = WM_APP + 1;
/// Asks the region window's thread for another window
const MAKE: u32 = WM_APP + 2;

/// Has the region window shaped before this returns. `nth` goes up with each region that's decided on:
/// a caller that was held up doesn't put an older one back over a newer
pub(super) fn region(rects: &[Rect], nth: u64) -> bool {
    let h = REGION.load(Ordering::SeqCst);
    if h == 0 {
        return false;
    }
    {
        let mut target = TARGET.lock().unwrap_or_else(|e| e.into_inner());
        if nth >= target.0 {
            *target = (nth, rects.to_vec());
        }
    }
    let mut took = 0;
    // SMTO_BLOCK: nothing sent to this thread runs inside Phoenix's frame meanwhile
    let sent = unsafe { SendMessageTimeoutW(HWND(h as _), SHAPE, WPARAM(0), LPARAM(0), SMTO_BLOCK | SMTO_ABORTIFHUNG, 100, Some(&mut took)) };
    sent.0 != 0 && took != 0
}

unsafe fn shape(h: HWND) -> bool {
    let rects = TARGET.lock().unwrap_or_else(|e| e.into_inner()).1.clone();
    let mut at = RECT::default();
    if GetWindowRect(h, &mut at).is_err() {
        return false;
    }
    let all = CreateRectRgn(0, 0, 0, 0);
    for r in rects {
        let one = CreateRectRgn(r[0] - at.left, r[1] - at.top, r[2] - at.left, r[3] - at.top);
        CombineRgn(all, all, one, RGN_OR);
        let _ = DeleteObject(one);
    }
    // The window owns the region from here
    SetWindowRgn(h, all, false) != 0
}

fn virtual_screen() -> Rect {
    let at = |i| unsafe { GetSystemMetrics(i) };
    let (x, y) = (at(SM_XVIRTUALSCREEN), at(SM_YVIRTUALSCREEN));
    [x, y, x + at(SM_CXVIRTUALSCREEN), y + at(SM_CYVIRTUALSCREEN)]
}

/// Waits for the next composition
pub(super) fn composition() {
    if unsafe { DwmFlush() }.is_err() {
        std::thread::sleep(Duration::from_millis(16));
    }
}

/// What was asked of Windows before is on the screen. A window as large as Phoenix's can take more
/// than two compositions to turn black
pub(super) fn composed() -> bool {
    let from = std::time::Instant::now();
    let mut compositions = 0;
    while compositions < super::HOLD || from.elapsed() < super::HOLD_FOR {
        if unsafe { DwmFlush() }.is_err() {
            return false;
        }
        compositions += 1;
    }
    true
}

/// Evi's windows over single areas. Owned by Phoenix's window, so Windows keeps them right above it,
/// under whatever is over it, and takes them away when it's minimised (not when it's hidden)
pub(super) struct Shades {
    pub owner: isize,
    screen: Rect,
    region: isize,
    curtains: Pool,
    thread: u32,
}

/// Windows and where each is on the screen, all zeros when hidden
struct Pool {
    windows: Vec<isize>,
    at: Vec<Rect>,
}

impl Pool {
    fn new(windows: Vec<isize>) -> Pool {
        Pool { at: vec![[0; 4]; windows.len()], windows }
    }

    /// One window at each of `to`, hidden ones first. A window that's where one is wanted stays, and
    /// the others go all at once: one by one they take a third of a second. Whether anything moved
    fn assign(&mut self, to: &[Rect]) -> Option<bool> {
        let mut free: Vec<usize> = (0..self.windows.len()).filter(|&i| !to.contains(&self.at[i])).collect();
        free.sort_by_key(|&i| self.at[i] != [0; 4]);
        let mut free = free.into_iter();
        let mut moves: Vec<(usize, Rect)> = Vec::new();
        for &t in to.iter().filter(|t| !self.at.contains(t)) {
            moves.push((free.next()?, t));
        }
        moves.extend(free.filter(|&i| self.at[i] != [0; 4]).map(|i| (i, [0; 4])));
        if moves.is_empty() {
            return Some(false);
        }
        let took = move_all(&moves.iter().map(|&(i, to)| (self.windows[i], to)).collect::<Vec<_>>());
        for (i, to) in moves {
            self.at[i] = if took { to } else { [0; 4] };
        }
        took.then_some(true)
    }
}

fn move_all(moves: &[(isize, Rect)]) -> bool {
    unsafe {
        let Ok(mut batch) = BeginDeferWindowPos(moves.len() as i32) else { return false };
        for &(h, to) in moves {
            let shown = if to == [0; 4] { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW };
            match DeferWindowPos(batch, HWND(h as _), None, to[0], to[1], to[2] - to[0], to[3] - to[1], SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | shown) {
                Ok(next) => batch = next,
                Err(_) => return false,
            }
        }
        EndDeferWindowPos(batch).is_ok()
    }
}

impl Shades {
    /// On a thread of their own that only passes messages on: Windows ties it to Phoenix's
    pub fn new(owner: isize) -> Option<Shades> {
        let screen = virtual_screen();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("evi shades".into())
            .spawn(move || unsafe {
                let _ = tx.send((shade(owner), GetCurrentThreadId()));
                let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).0 > 0 {
                    DispatchMessageW(&m);
                }
            })
            .ok()?;
        let (region, thread) = rx.recv().ok()?;
        let region = region?;
        let s = Shades { owner, screen, region, curtains: Pool::new(Vec::new()), thread };
        let h = HWND(region as _);
        let black = unsafe {
            let _ = SetPropW(h, NOT_FULL_SCREEN, HANDLE(1 as _));
            SetWindowRgn(h, CreateRectRgn(0, 0, 0, 0), false);
            SetWindowDisplayAffinity(h, WDA_MONITOR).is_ok() && SetWindowPos(h, None, screen[0], screen[1], screen[2] - screen[0], screen[3] - screen[1], SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW).is_ok()
        };
        REGION.store(region, Ordering::SeqCst);
        (black && s.of_owner(true)).then_some(s)
    }

    /// Windows hides them with a minimised owner, and shows them again after it
    pub fn up(&self) -> bool {
        shown(self.region)
    }

    /// The screens are as they were when the region window was made to cover them
    pub fn fits(&self) -> bool {
        self.screen == virtual_screen()
    }

    /// Alt+Tab and the taskbar show a live picture of Phoenix's window without Evi's over it, and
    /// so does the picture Windows animates as it minimises or maximises
    fn of_owner(&self, on: bool) -> bool {
        let on = BOOL::from(on);
        let set = |what| unsafe { DwmSetWindowAttribute(HWND(self.owner as _), what, (&on as *const BOOL).cast(), std::mem::size_of::<BOOL>() as u32) }.is_ok();
        set(DWMWA_FORCE_ICONIC_REPRESENTATION) & set(DWMWA_TRANSITIONS_FORCEDISABLED)
    }

    /// Curtains over `rects` (screen pixels), each window's own affinity left as it is. The window at
    /// each, once Windows has composed them
    pub fn hang(&mut self, rects: &[Rect]) -> Option<Vec<(Rect, isize)>> {
        let short = rects.len().min(CURTAINS).saturating_sub(self.curtains.windows.len());
        for _ in 0..short.min(MADE_AT_ONCE) {
            let h = unsafe { SendMessageW(HWND(self.region as _), MAKE, WPARAM(0), LPARAM(0)) }.0;
            if h == 0 {
                break;
            }
            self.curtains.windows.push(h);
            self.curtains.at.push([0; 4]);
        }
        let rects = &rects[..rects.len().min(self.curtains.windows.len())];
        if self.curtains.assign(rects)? && !composed() {
            return None;
        }
        rects.iter().map(|&r| Some((r, self.curtains.windows[self.curtains.at.iter().position(|a| *a == r)?]))).collect()
    }
}

impl Drop for Shades {
    fn drop(&mut self) {
        #[cfg(test)]
        tests::dropping(self.owner);
        let _ = REGION.compare_exchange(self.region, 0, Ordering::SeqCst, Ordering::SeqCst);
        self.of_owner(false);
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        SHAPE => LRESULT(shape(h) as isize),
        MAKE => LRESULT(GetWindow(h, GW_OWNER).ok().and_then(|owner| shade(owner.0 as isize)).unwrap_or(0)),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCDESTROY => {
            let _ = RemovePropW(h, NOT_FULL_SCREEN);
            DefWindowProcW(h, m, wp, lp)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

unsafe fn shade(owner: isize) -> Option<isize> {
    const CLASS: PCWSTR = w!("EviStreamCover");
    static MADE: AtomicUsize = AtomicUsize::new(0);
    let module = GetModuleHandleW(None).ok()?;
    if MADE.swap(1, Ordering::SeqCst) == 0 {
        let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: CLASS, hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), ..Default::default() };
        RegisterClassW(&class);
    }
    let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    let h = CreateWindowExW(style, CLASS, w!(""), WS_POPUP, 0, 0, 0, 0, HWND(owner as _), None, module, None).ok()?;
    // Fully transparent, Windows leaves it out of the picture, and the capture isn't black
    if let Err(e) = SetLayeredWindowAttributes(h, windows::Win32::Foundation::COLORREF(0), 1, LWA_ALPHA) {
        crate::log(&format!("cover: no window over single areas: {e}"));
        let _ = DestroyWindow(h);
        return None;
    }
    // A new window can land above other apps though its owner is behind them: right above the owner.
    // After a topmost window it would turn topmost, and the top of the others is as near then
    let before = GetWindow(HWND(owner as _), GW_HWNDPREV).ok().filter(|&w| w != h && GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0);
    let _ = SetWindowPos(h, before.unwrap_or(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
    Some(h.0 as isize)
}

#[cfg(test)]
mod tests {
    use super::super::Watch;
    use super::*;
    use evi_plugin::extensions::cover::{Area, Covered, Sharing};
    use evi_plugin::extensions::Resource;
    use std::sync::Arc;
    use std::time::Duration;
    use windows::Win32::Graphics::Gdi::*;

    /// Windows dropped while their owner wasn't black
    static BARE_DROPS: AtomicUsize = AtomicUsize::new(0);

    pub(super) fn dropping(owner: isize) {
        if affinity(HWND(owner as _)) != WDA_MONITOR.0 {
            BARE_DROPS.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// A few pixels in the corner of the main screen, for under a second
    const SIDE: i32 = 8;
    const WHITE: u32 = 0xff_ffff;

    struct Pixels {
        screen: HDC,
        copy: HDC,
    }

    impl Pixels {
        fn new() -> Pixels {
            unsafe {
                let screen = GetDC(None);
                let copy = CreateCompatibleDC(screen);
                SelectObject(copy, CreateCompatibleBitmap(screen, SIDE * 2, SIDE));
                Pixels { screen, copy }
            }
        }
        /// What a capture of the screen has at the corner, and right of it
        fn seen(&self) -> (u32, u32) {
            unsafe {
                BitBlt(self.copy, 0, 0, SIDE * 2, SIDE, self.screen, 0, 0, SRCCOPY | CAPTUREBLT).unwrap();
                (GetPixel(self.copy, 2, 4).0, GetPixel(self.copy, 6, 4).0)
            }
        }
    }

    type Ask = Box<dyn FnOnce(HWND) + Send>;
    /// Where no screen is
    const OFF: i32 = -30000;

    fn want<const N: usize>(of: [Resource; N]) -> super::super::Asked {
        super::super::Asked::of(of.iter())
    }

    fn alone() -> std::sync::MutexGuard<'static, ()> {
        let g = super::super::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::super::with(|s| *s = Default::default());
        g
    }

    /// Does this on the window's thread, and waits for it
    fn on(ask: &mpsc::Sender<Ask>, f: impl FnOnce(HWND) + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        ask.send(Box::new(move |h| {
            f(h);
            tx.send(()).unwrap();
        }))
        .unwrap();
        rx.recv().unwrap();
    }

    /// A white window on a thread that answers `ask` and nothing else in between
    fn phoenix(class: PCWSTR, x: i32, shown: bool) -> (isize, mpsc::Sender<Ask>) {
        let (ask, answers) = mpsc::channel::<Ask>();
        let (tx, rx) = mpsc::channel();
        let name = class.0 as usize;
        std::thread::spawn(move || unsafe {
            let name = PCWSTR(name as _);
            let module = GetModuleHandleW(None).unwrap();
            unsafe extern "system" fn plain(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
                DefWindowProcW(h, m, wp, lp)
            }
            let class = WNDCLASSW { lpfnWndProc: Some(plain), hInstance: module.into(), lpszClassName: name, hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0), ..Default::default() };
            RegisterClassW(&class);
            let h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, name, w!(""), WS_POPUP, x, 0, SIDE, SIDE, None, None, module, None).unwrap();
            if shown {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            tx.send(h.0 as isize).unwrap();
            let mut m = MSG::default();
            loop {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
                match answers.recv_timeout(Duration::from_millis(5)) {
                    Ok(f) => f(h),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(_) => break,
                }
            }
            let _ = DestroyWindow(h);
        });
        (rx.recv().unwrap(), ask)
    }

    #[test]
    fn only_what_windows_took_is_covered() {
        let _alone = alone();
        let (mine, ask) = phoenix(w!("Zed::Window"), OFF, false);
        assert!(cover_windows(true), "a hidden one too");
        assert_eq!(affinity(HWND(mine as _)), WDA_MONITOR.0);
        // Another process's: Windows refuses, each time it's asked
        let desktop = unsafe { GetDesktopWindow() };
        assert!(!cover(desktop, true) && !cover(desktop, true));
        assert!(cover(desktop, false), "so there's nothing to take back");
        on(&ask, |h| unsafe { DestroyWindow(h).unwrap() });
        assert!(cover_windows(false), "nothing is left of a window that's gone");
        assert!(WINDOWS.lock().unwrap().iter().flatten().all(|(h, _)| *h != mine));
    }

    #[test]
    fn an_activitys_window_never_takes_evis_black_for_its_own() {
        let _alone = alone();
        let (main, _ask) = phoenix(w!("Zed::Window"), OFF, false);
        assert!(cover_windows(true));
        // As Phoenix makes one: it reads the main window's affinity, and sets it unless it's 0
        let (page, _ask) = phoenix(w!("discord.desktop.page_window"), OFF, false);
        let mut copied = 9;
        unsafe { assert!(phoenix_reads_affinity(HWND(main as _), &mut copied).as_bool()) };
        assert_eq!((copied, affinity(HWND(main as _))), (WDA_NONE.0, WDA_MONITOR.0));
        assert!(cover_popped_out(main));
        assert_eq!(affinity(HWND(page as _)), WDA_MONITOR.0);
        assert!(cover_windows(false));
        assert_eq!((affinity(HWND(main as _)), affinity(HWND(page as _))), (WDA_NONE.0, WDA_NONE.0));

        // What Phoenix set itself is what it reads, covered or not
        unsafe { assert!(phoenix_affinity(HWND(main as _), WDA_EXCLUDEFROMCAPTURE).as_bool()) };
        for covered in [false, true] {
            cover_windows(covered);
            unsafe { assert!(phoenix_reads_affinity(HWND(main as _), &mut copied).as_bool()) };
            assert_eq!(copied, WDA_EXCLUDEFROMCAPTURE.0);
        }
        cover_windows(false);
    }

    #[test]
    fn the_areas_go_with_discords_window() {
        use super::super::with;
        let _alone = alone();
        let (main, ask) = phoenix(w!("Zed::Window"), OFF, true);
        let h = HWND(main as _);
        let areas_up = || {
            with(|s| {
                s.cover.share(Sharing::Screen);
                s.kept.insert("test".into(), (want([Resource::StreamCover { areas: vec![Area::Chat], channels: vec![] }]), std::time::Instant::now()));
                s.want(std::time::Instant::now());
            });
            cover_windows(false);
            let shades = Shades::new(main).unwrap();
            let black = shades.region;
            assert!(shown(black) && affinity(HWND(black as _)) == WDA_MONITOR.0 && affinity(h) == WDA_NONE.0);
            (Watch { shades: Some(shades), ..Default::default() }, black)
        };
        let gone = |black: isize| (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(5));
            !unsafe { IsWindow(HWND(black as _)) }.as_bool()
        });

        let (mut watch, black) = areas_up();
        on(&ask, |h| unsafe { _ = ShowWindow(h, SW_HIDE) });
        assert!(shown(black), "Windows leaves it there");
        assert!(watch.look(Some(main)));
        assert!(watch.shades.is_none() && gone(black));
        assert_eq!(with(|s| (s.cover.placed, s.covered)), (false, Covered::Window));
        assert_eq!(affinity(h), WDA_MONITOR.0, "covered before it shows again");

        // And if it wasn't: the hook sees it show
        cover(h, false);
        let (tx, seen) = mpsc::channel();
        on(&ask, move |h| unsafe {
            _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            tx.send(affinity(h)).unwrap();
        });
        assert_eq!(seen.recv().unwrap(), WDA_MONITOR.0);

        let (mut watch, black) = areas_up();
        on(&ask, |h| unsafe { DestroyWindow(h).unwrap() });
        assert!(watch.look(None));
        assert!(watch.shades.is_none() && gone(black));

        with(|s| s.cover.share(Sharing::No));
        assert!(!watch.look(None) && watch.hook.is_none());
        assert_eq!(with(|s| s.covered), Covered::Nothing);
    }

    fn row(top: i32) -> super::super::Mark {
        super::super::Mark { channel: 80, kind: super::super::Kind::Row, rect: [0, top, SIDE, top + 2], clip: [0, 0, SIDE, SIDE] }
    }

    fn listed_row(top: i32) {
        super::super::listed(super::super::Listed { marks: vec![row(top)], scale: 1.0, ..Default::default() });
    }

    /// Whether the region window has `(x, y)` of the screen
    fn in_region(watch: &Watch, x: i32, y: i32) -> bool {
        unsafe {
            let h = HWND(watch.shades.as_ref().unwrap().region as _);
            let mut at = RECT::default();
            GetWindowRect(h, &mut at).unwrap();
            let region = CreateRectRgn(0, 0, 0, 0);
            GetWindowRgn(h, region);
            let has = PtInRegion(region, x - at.left, y - at.top).as_bool();
            let _ = DeleteObject(region);
            has
        }
    }

    /// Black in a capture at `y` of the toy window, by the region or a curtain
    fn black(watch: &Watch, y: i32) -> bool {
        let curtain = super::super::with(|s| s.cover.curtains.iter().any(|c| c.rect[1] <= y && c.rect[3] > y && affinity(HWND(c.window as _)) == WDA_MONITOR.0));
        curtain || in_region(watch, OFF + 1, y)
    }

    #[test]
    fn a_region_thats_late_doesnt_replace_a_newer_one() {
        use super::super::next_region;
        let _alone = alone();
        let (main, _ask) = phoenix(w!("Zed::Window"), OFF, true);
        let watch = Watch { shades: Shades::new(main), ..Default::default() };
        let (old, new) = (next_region(), next_region());
        assert!(region(&[[OFF, 0, OFF + SIDE, 2], [OFF, 4, OFF + SIDE, 6]], new));
        assert!(region(&[[OFF, 0, OFF + SIDE, 2]], old));
        assert!(in_region(&watch, OFF + 1, 0) && in_region(&watch, OFF + 1, 5));
        assert!(region(&[], next_region()));
        assert!(!in_region(&watch, OFF + 1, 5));
    }

    #[test]
    fn a_window_that_moved_between_two_streams_is_covered_where_it_is() {
        use super::super::with;
        let _alone = alone();
        let (main, ask) = phoenix(w!("Zed::Window"), OFF, true);
        with(|s| {
            s.cover.share(Sharing::Screen);
            s.kept.insert("test".into(), (want([Resource::StreamCover { channels: vec![80.try_into().unwrap()], areas: vec![Area::Entry] }]), std::time::Instant::now()));
            s.want(std::time::Instant::now());
        });
        listed_row(0);
        let mut watch = Watch::default();
        rest(&mut watch, main);
        with(|s| s.cover.share(Sharing::No));
        assert!(!watch.look(Some(main)));
        on(&ask, |h| unsafe { SetWindowPos(h, None, OFF, 100, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).unwrap() });
        with(|s| s.cover.share(Sharing::Screen));
        for _ in 0..40 {
            assert!(watch.look(Some(main)));
            assert!(affinity(HWND(main as _)) == WDA_MONITOR.0 || black(&watch, 100), "never uncovered with the row's cover elsewhere");
            super::super::shade::composition();
        }
        assert!(affinity(HWND(main as _)) == WDA_NONE.0 && black(&watch, 100));
        with(|s| s.cover.share(Sharing::No));
        assert!(!watch.look(Some(main)));
    }

    fn rest(watch: &mut Watch, main: isize) {
        for _ in 0..40 {
            assert!(watch.look(Some(main)));
            super::super::presented();
            super::super::shade::composition();
        }
        assert!(!super::super::with(|s| s.cover.unsettled()));
    }

    #[test]
    fn a_frames_new_places_are_black_as_its_call_returns_and_the_old_ones_until_composed() {
        use super::super::with;
        let _alone = alone();
        let (main, _ask) = phoenix(w!("Zed::Window"), OFF, true);
        with(|s| {
            s.cover.share(Sharing::Screen);
            s.kept.insert("test".into(), (want([Resource::StreamCover { channels: vec![80.try_into().unwrap()], areas: vec![Area::Entry] }]), std::time::Instant::now()));
            s.want(std::time::Instant::now());
        });
        listed_row(0);
        let mut watch = Watch::default();
        rest(&mut watch, main);
        assert_eq!(with(|s| s.covered), Covered::Areas);
        let h = HWND(main as _);
        assert_eq!(affinity(h), WDA_NONE.0);
        assert!(black(&watch, 0) && !black(&watch, 5));

        listed_row(5);
        assert!(black(&watch, 5), "as the frame's call returns");
        assert!(black(&watch, 0), "the frame before may still be on the screen");
        super::super::presented();
        assert!(black(&watch, 0));
        rest(&mut watch, main);
        assert!(black(&watch, 5) && !black(&watch, 0), "composed: just the row");
        assert_eq!(affinity(h), WDA_NONE.0);

        with(|s| s.cover.share(Sharing::No));
        assert!(!watch.look(Some(main)) && watch.shades.is_none());
        assert!(with(|s| s.cover.curtains.is_empty()) && affinity(h) == WDA_NONE.0);
    }

    #[test]
    fn a_minimised_window_is_covered_before_it_goes_and_until_the_areas_are_back() {
        use super::super::with;
        let _alone = alone();
        let (main, ask) = phoenix(w!("Zed::Window"), OFF, true);
        let h = HWND(main as _);
        with(|s| {
            s.cover.share(Sharing::Screen);
            s.kept.insert("test".into(), (want([Resource::StreamCover { channels: vec![80.try_into().unwrap()], areas: vec![Area::Entry] }]), std::time::Instant::now()));
            s.want(std::time::Instant::now());
        });
        listed_row(0);
        let mut watch = Watch::default();
        rest(&mut watch, main);
        assert_eq!(affinity(h), WDA_NONE.0);
        let region = watch.shades.as_ref().unwrap().region;
        for _ in 0..2 {
            on(&ask, |h| unsafe { _ = ShowWindow(h, SW_MINIMIZE) });
            assert!(iconic(main) && !shown(region), "Windows hides the areas with it");
            for _ in 0..20 {
                assert!(watch.look(Some(main)));
                assert_eq!(affinity(h), WDA_MONITOR.0, "all the while");
                super::super::shade::composition();
            }
            let (tx, seen) = mpsc::channel();
            on(&ask, move |h| unsafe {
                _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                tx.send(affinity(h)).unwrap();
            });
            assert_eq!(seen.recv().unwrap(), WDA_MONITOR.0, "as it comes back");
            for _ in 0..60 {
                assert!(watch.look(Some(main)));
                assert!(affinity(h) == WDA_MONITOR.0 || shown(region), "never neither");
                super::super::presented();
                super::super::shade::composition();
            }
            assert_eq!((affinity(h), watch.shades.as_ref().unwrap().region), (WDA_NONE.0, region), "the same windows again");
        }
        with(|s| s.cover.share(Sharing::No));
        assert!(!watch.look(Some(main)));
    }

    #[test]
    fn a_cover_for_any_capture_needs_no_stream_and_outlasts_one() {
        use super::super::{settle_up, with};
        let _alone = alone();
        let (main, _ask) = phoenix(w!("Zed::Window"), OFF, true);
        let h = HWND(main as _);
        with(|s| {
            s.kept.insert("test".into(), (want([Resource::CaptureCover { channels: vec![80.try_into().unwrap()], areas: vec![Area::Entry] }]), std::time::Instant::now()));
            s.want(std::time::Instant::now());
        });
        listed_row(0);
        let mut watch = Watch::default();
        rest(&mut watch, main);
        assert_eq!(super::super::current(), evi_plugin::extensions::cover::CoverState { sharing: Sharing::No, covered: Covered::Areas });
        assert!(black(&watch, 0) && !black(&watch, 5) && affinity(h) == WDA_NONE.0);
        listed_row(5);
        assert!(black(&watch, 5) && black(&watch, 0), "as the frame's call returns");
        rest(&mut watch, main);

        for sharing in [Sharing::Screen, Sharing::No] {
            settle_up(|s| {
                s.cover.share(sharing);
                true
            });
            assert_eq!(affinity(h), WDA_MONITOR.0, "all of it, before the areas are laid out anew");
            listed_row(5);
            rest(&mut watch, main);
            assert!(black(&watch, 5) && !black(&watch, 0) && affinity(h) == WDA_NONE.0);
        }
        with(|s| {
            s.kept.clear();
            s.want(std::time::Instant::now());
        });
        assert!(!watch.look(Some(main)) && watch.shades.is_none());
    }

    /// Phoenix's frames end in EndDraw, and no other call of theirs is seen
    #[test]
    fn a_frame_of_phoenixs_own_uncovers_where_things_were() {
        use super::super::with;
        let _alone = alone();
        let (main, _ask) = phoenix(w!("Zed::Window"), OFF, true);
        with(|s| {
            s.cover.share(Sharing::Screen);
            s.kept.insert("test".into(), (want([Resource::StreamCover { channels: vec![80.try_into().unwrap()], areas: vec![Area::Entry] }]), std::time::Instant::now()));
            s.want(std::time::Instant::now());
        });
        listed_row(0);
        let mut watch = Watch::default();
        rest(&mut watch, main);
        crate::comp::tests::draw_a_frame(|| listed_row(5));
        assert!(black(&watch, 0) && black(&watch, 5), "both until it's composed");
        for _ in 0..40 {
            assert!(watch.look(Some(main)));
            super::super::shade::composition();
        }
        assert!(black(&watch, 5) && !black(&watch, 0), "just the row again");
        with(|s| s.cover.share(Sharing::No));
        assert!(!watch.look(Some(main)));
    }

    #[test]
    fn a_busy_window_lock_or_a_changed_screen_doesnt_show_anything() {
        use super::super::with;
        let _alone = alone();
        let (main, _ask) = phoenix(w!("Zed::Window"), OFF, true);
        with(|s| {
            s.cover.share(Sharing::Screen);
            s.kept.insert("test".into(), (want([Resource::StreamCover { channels: vec![80.try_into().unwrap()], areas: vec![Area::Entry] }]), std::time::Instant::now()));
            s.want(std::time::Instant::now());
        });
        listed_row(0);
        let mut watch = Watch::default();
        rest(&mut watch, main);
        let region = watch.shades.as_ref().unwrap().region;
        // pages.rs's main_hwnd while its lock is taken
        assert!(watch.look(None));
        assert_eq!(watch.shades.as_ref().map(|s| s.region), Some(region));
        assert_eq!(with(|s| s.covered), Covered::Areas);

        let bare = BARE_DROPS.load(Ordering::SeqCst);
        watch.shades.as_mut().unwrap().screen = [0; 4];
        assert!(watch.look(Some(main)));
        assert_eq!(BARE_DROPS.load(Ordering::SeqCst), bare, "Discord is black before the old windows go");
        rest(&mut watch, main);
        assert_eq!(with(|s| s.covered), Covered::Areas);
        assert!(black(&watch, 0));
        with(|s| s.cover.share(Sharing::No));
        assert!(!watch.look(Some(main)));
    }

    #[test]
    fn the_covers_windows_go_right_above_discords_and_arent_full_screen_ones() {
        let _alone = alone();
        // An app over Discord, neither of them a topmost window
        let plain = |class| {
            let (h, ask) = phoenix(class, OFF, true);
            on(&ask, |h| unsafe { SetWindowPos(h, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE).unwrap() });
            (h, ask)
        };
        let (main, _main) = plain(w!("Zed::Window"));
        let (other, ask) = plain(w!("EviTestOtherApp"));
        on(&ask, |h| unsafe { SetWindowPos(h, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE).unwrap() });
        let below = |a: isize, b: isize| {
            std::iter::successors(Some(HWND(a as _)), |&h| unsafe { GetWindow(h, GW_HWNDNEXT) }.ok()).any(|h| h.0 as isize == b)
        };
        assert!(below(other, main));
        let mut shades = Shades::new(main).unwrap();
        let curtain = shades.hang(&[[OFF, 0, OFF + SIDE, 2]]).unwrap()[0].1;
        for h in [shades.region, curtain] {
            assert!(below(other, h) && below(h, main), "over Discord, under the app over it");
        }
        assert!(!unsafe { GetPropW(HWND(shades.region as _), NOT_FULL_SCREEN) }.is_invalid());
    }

    /// All curtains moved, and what asking for a region costs Phoenix's thread meanwhile
    #[test]
    #[ignore = "a measurement: run by hand, in release"]
    fn what_moving_every_curtain_costs() {
        let _alone = alone();
        let (main, _ask) = phoenix(w!("Zed::Window"), OFF, true);
        unsafe { SetWindowPos(HWND(main as _), None, OFF, 0, 1200, 1032, SWP_NOZORDER | SWP_NOACTIVATE).unwrap() };
        let mut shades = Shades::new(main).unwrap();
        let at = |by: i32| (0..130).map(|i| [OFF + by, i * 16 % 1032, OFF + by + 300 + i / 65, i * 16 % 1032 + 16]).collect::<Vec<_>>();
        while shades.curtains.windows.len() < 130 {
            shades.hang(&at(0));
        }
        let slowest = Arc::new(Mutex::new(Duration::ZERO));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let asking = {
            let (slowest, stop) = (slowest.clone(), stop.clone());
            std::thread::spawn(move || {
                for i in 0.. {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let from = std::time::Instant::now();
                    let took = region(&[[OFF, i % 50, OFF + 100, 100]], super::super::next_region());
                    let mut s = slowest.lock().unwrap();
                    *s = (*s).max(from.elapsed());
                    drop(s);
                    if !took {
                        println!("the region was refused after {:?}", from.elapsed());
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            })
        };
        for by in 1..6 {
            let from = std::time::Instant::now();
            shades.hang(&at(by * 7)).unwrap();
            println!("130 curtains moved in {:?}", from.elapsed());
        }
        stop.store(true, Ordering::SeqCst);
        asking.join().unwrap();
        println!("slowest region: {:?}", slowest.lock().unwrap());
    }

    /// Eighteen marked rows scrolling: what a frame costs Phoenix's thread, the windows being real
    #[test]
    #[ignore = "a measurement: run by hand, in release"]
    fn what_a_frame_costs_while_eighteen_rows_scroll() {
        use super::super::{listed, presented, with, Kind, Listed, Mark};
        let _alone = alone();
        let (main, _ask) = phoenix(w!("Zed::Window"), OFF, true);
        unsafe { SetWindowPos(HWND(main as _), None, OFF, 0, 1200, 800, SWP_NOZORDER | SWP_NOACTIVATE).unwrap() };
        let chats: Vec<std::num::NonZeroU64> = (1..=18).map(|c| c.try_into().unwrap()).collect();
        let frame = |offset: i32| {
            let marks = (0..18).map(|i| {
                let top = 40 + (i * 42 + offset).rem_euclid(756);
                Mark { channel: i as u64 + 1, kind: Kind::Row, rect: [72, top, 312, top + 40], clip: [72, 40, 312, 796] }
            });
            listed(Listed { marks: marks.collect(), scale: 1.0, ..Default::default() });
        };
        let time = |name: &str, frames: i32, step: i32| {
            let mut took: Vec<Duration> = (1..=frames)
                .map(|f| {
                    let from = std::time::Instant::now();
                    frame(f * step);
                    let took = from.elapsed();
                    presented();
                    std::thread::sleep(Duration::from_millis(8));
                    took
                })
                .collect();
            took.sort();
            println!("{name}: median {:?}, p99 {:?}, max {:?}", took[took.len() / 2], took[took.len() * 99 / 100], took[took.len() - 1]);
        };
        time("no stream", 400, 6);
        with(|s| {
            s.cover.share(Sharing::Screen);
            s.kept.insert("test".into(), (want([Resource::StreamCover { channels: chats, areas: vec![Area::Entry] }]), std::time::Instant::now()));
            s.want(std::time::Instant::now());
        });
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watching = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut watch = Watch::default();
                while !stop.load(Ordering::SeqCst) {
                    watch.look(Some(main));
                    super::super::shade::composition();
                }
            })
        };
        frame(0);
        std::thread::sleep(Duration::from_secs(2));
        time("still", 400, 0);
        time("scrolling 6 px a frame", 400, 6);
        time("scrolling 31 px a frame", 400, 31);
        time("jumping: every row elsewhere", 200, 189);
        stop.store(true, Ordering::SeqCst);
        watching.join().unwrap();
        with(|s| s.cover.share(Sharing::No));
    }

    #[test]
    #[ignore = "shows an 8 px window in the corner of the screen: run by hand"]
    fn a_capture_is_black_and_the_screen_is_not() {
        let _alone = alone();
        let (main, ask) = phoenix(w!("Zed::Window"), 0, true);
        let settle = || std::thread::sleep(Duration::from_millis(120));
        let pixels = Pixels::new();
        settle();
        assert_eq!(pixels.seen().0, WHITE);

        // All of it, at once, and also while its own thread answers nothing
        let (busy, done) = (Arc::new(std::sync::Barrier::new(2)), Arc::new(std::sync::Barrier::new(2)));
        let (b, d) = (busy.clone(), done.clone());
        ask.send(Box::new(move |_| {
            b.wait();
            d.wait();
        })).unwrap();
        busy.wait();
        let from = std::time::Instant::now();
        cover_windows(true);
        assert!(from.elapsed() < Duration::from_millis(50), "{:?}", from.elapsed());
        done.wait();
        unsafe { DwmFlush().unwrap() };
        assert_eq!(pixels.seen(), (0, 0));

        // Phoenix's own setting waits, and is there afterwards
        unsafe { assert!(phoenix_affinity(HWND(main as _), WDA_NONE).as_bool()) };
        assert_eq!(affinity(HWND(main as _)), WDA_MONITOR.0);
        unsafe { assert!(phoenix_affinity(HWND(main as _), WDA_EXCLUDEFROMCAPTURE).as_bool()) };
        assert_eq!(affinity(HWND(main as _)), WDA_EXCLUDEFROMCAPTURE.0);
        unsafe { assert!(phoenix_affinity(HWND(main as _), WDA_NONE).as_bool()) };

        // One area: the left half
        let mut shades = Shades::new(main).unwrap();
        assert!(region(&[[0, 0, SIDE / 2, SIDE]], super::super::next_region()));
        uncover(main);
        settle();
        assert_eq!(pixels.seen(), (0, WHITE));
        let shade = HWND(shades.region as _);
        unsafe {
            assert_ne!(GetForegroundWindow(), shade);
            assert_eq!(WindowFromPoint(windows::Win32::Foundation::POINT { x: 2, y: 4 }).0 as isize, main, "clicks go through");
            let mut alpha = 0;
            GetLayeredWindowAttributes(shade, None, Some(&mut alpha), None).unwrap();
            assert_eq!(alpha, 1, "all but invisible");
        }

        // A curtain over the right half: down it barely tints, up it's black, at once
        let near_white = |c: u32| [0, 8, 16].iter().all(|b| (c >> b) & 0xff >= 0xfd);
        let windows = shades.hang(&[[SIDE / 2, 0, SIDE, SIDE]]).unwrap();
        assert!(region(&[], super::super::next_region()));
        cover_windows(false);
        settle();
        assert!(raise(windows[0].1, false));
        settle();
        assert!(near_white(pixels.seen().1), "{:x}", pixels.seen().1);
        assert!(raise(windows[0].1, true));
        unsafe { DwmFlush().unwrap() };
        assert_eq!(pixels.seen().1, 0);
        assert!(raise(windows[0].1, false));
        settle();
        assert!(near_white(pixels.seen().1));

        drop(shades);
        cover_windows(false);
        settle();
        assert_eq!(pixels.seen(), (WHITE, WHITE));
        assert_eq!(affinity(HWND(main as _)), WDA_NONE.0);
    }
}
