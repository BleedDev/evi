//! The wallpaper behind Phoenix (Themes > Wallpaper), drawn under Phoenix's own frame.
//!
//! Phoenix's window is a DirectComposition root with Phoenix's visuals in it (comp.rs). Evi puts
//! one visual of its own at the bottom of the main target's root, its content a swap chain Evi
//! draws the picture into: placed, turned and zoomed as Edit image set it (wallpaper.rs's
//! image_rect), blurred and dimmed as the settings say. Phoenix's panels are then made see-through
//! by data: colours.rs gives their background tokens the panel opacities from the settings
//! (frame, sidebars, chat, input, popouts), so Phoenix draws them over the picture itself.
//!
//! Phoenix draws each window into a composition surface that has its alpha (comp.rs's frame_alpha), so
//! the picture shows through as soon as a wallpaper is turned on. The layer has no content while none is.
//! Phoenix puts a backdrop of its own at the bottom of that root, one solid colour over the whole window:
//! the picture goes right above it. glass.rs makes Phoenix's frames start see-through.
//! What's under the panels is never see-through itself: without a picture that can be shown it's the
//! theme's frame colour. Videos aren't decoded here: a video wallpaper shows on Discord's desktop app.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use windows::core::{IUnknown, Interface};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BORDER_MODE_HARD, D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISwapChain1, DXGI_PRESENT, DXGI_SWAP_CHAIN_FLAG};

use crate::log;
use crate::tabs::wallpaper::{image_rect, mul, Look, Wp};

/// One window's wallpaper layer
#[derive(Clone)]
pub struct Back {
    pub hwnd: isize,
    pub target: usize,
    pub root: usize,
    pub visual: IDCompositionVisual,
    /// Phoenix's own backdrop on that root, under the picture
    pub over: Option<IDCompositionVisual>,
    /// Phoenix's composition device that made the visual, and whether it's the v1 interface
    device: IUnknown,
    v1: bool,
    /// While a wallpaper is on
    chain: Option<IDXGISwapChain1>,
    size: (u32, u32),
    drawn: u64,
}

unsafe impl Send for Back {}

impl Back {
    pub fn new(hwnd: isize, target: usize, root: usize, visual: IDCompositionVisual, over: Option<IDCompositionVisual>, device: IUnknown, v1: bool) -> Back {
        Back { hwnd, target, root, visual, over, device, v1, chain: None, size: (0, 0), drawn: 0 }
    }

    /// The layer shows this swap chain, or nothing
    unsafe fn show(&self, chain: Option<&IDXGISwapChain1>) -> windows::core::Result<()> {
        match chain {
            Some(c) => self.visual.SetContent(c)?,
            None => self.visual.SetContent(None::<&IUnknown>)?,
        }
        crate::comp::commit_device(self.device.as_raw() as usize, self.v1);
        Ok(())
    }
}

pub static BACKS: Mutex<Vec<Back>> = Mutex::new(Vec::new());
static GEN: AtomicU64 = AtomicU64::new(1);
static WAKE: Mutex<bool> = Mutex::new(false);
static WAKE_CV: Condvar = Condvar::new();
static STARTED: AtomicBool = AtomicBool::new(false);
/// Phoenix's frame has its alpha: a wallpaper can show
pub static SEE_THROUGH: AtomicBool = AtomicBool::new(false);
/// It couldn't be drawn, several times in a row: Phoenix's panels are solid until it can
static BROKEN: AtomicBool = AtomicBool::new(false);
/// The window drawn last while a wallpaper shows (0: none does), and its size then
static SHOWN: AtomicIsize = AtomicIsize::new(0);
static SHOWN_SIZE: AtomicU64 = AtomicU64::new(0);

/// Phoenix made its frame, with its alpha or without
pub fn see(through: bool) {
    if SEE_THROUGH.swap(through, Ordering::SeqCst) != through {
        refresh();
        can_show();
    }
}

/// Whether Phoenix's panels may be see-through: something is drawn under them
pub fn under_panels() -> bool {
    can() && !BROKEN.load(Ordering::SeqCst)
}

/// Phoenix's frames can have something under them: they keep their alpha, and don't start white
fn can() -> bool {
    SEE_THROUGH.load(Ordering::SeqCst) && crate::glass::ready()
}

/// They can from now on: the panels follow
pub fn can_show() {
    if can() && wall().is_some() {
        crate::colours::refresh();
    }
}

/// Phoenix's frame has no alpha, and only gets it as Discord starts with a wallpaper on
pub fn needs_restart() -> bool {
    !SEE_THROUGH.load(Ordering::SeqCst) && !BACKS.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

fn packed(size: (u32, u32)) -> u64 {
    (size.0 as u64) << 32 | size.1 as u64
}

/// Phoenix draws a frame (its UI thread): when its window has another size, the wallpaper follows now
pub fn frame() {
    let hwnd = SHOWN.load(Ordering::Relaxed);
    if hwnd != 0 && packed(crate::comp::client_size(hwnd)) != SHOWN_SIZE.load(Ordering::Relaxed) {
        if let Ok(mut w) = WAKE.try_lock() {
            *w = true;
            WAKE_CV.notify_one();
        }
    }
}

/// The wallpaper settings as Phoenix shows them
#[derive(Clone, PartialEq)]
pub struct Wall {
    pub path: PathBuf,
    pub(crate) look: Look,
    pub dim: f32,
    pub blur: f32,
    pub neutral: bool,
    /// frame, sidebars, chat, input, popouts: how opaque each is, 0-1
    pub panels: [f32; 5],
    pub behind_popouts: bool,
}

/// settings.json's wallpaper, when one is on and Phoenix can show it (an image that's there)
pub fn wall_from(settings: &Value) -> Option<Wall> {
    let wp = Wp::from(settings.get("wallpaper"));
    if !wp.enabled || wp.kind != Some("image") {
        return None;
    }
    let file = wp.file.clone()?;
    let path = crate::data::dir().join("wallpaper").join(&file);
    if !path.exists() {
        return None;
    }
    let mut panels = [0.0; 5];
    for (i, p) in wp.panels.iter().enumerate() {
        panels[i] = p / 100.0;
    }
    Some(Wall {
        path,
        look: Look { zoom: wp.zoom, x: wp.x, y: wp.y, rotation: wp.rotation },
        dim: wp.dim / 100.0,
        blur: wp.blur,
        neutral: wp.neutral,
        panels,
        behind_popouts: wp.behind_popouts,
    })
}

/// Whether a wallpaper was on when Phoenix started. Then a frame Phoenix makes without alpha gets it
pub fn on_at_start() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| wall().is_some())
}

pub fn wall() -> Option<Wall> {
    let s: Value = std::fs::read_to_string(crate::data::dir().join("settings.json")).ok().and_then(|s| serde_json::from_str(&s).ok())?;
    wall_from(&s)
}

/// Which of Phoenix's tokens each panel's background is: (panel, tokens)
pub const PANELS: [(usize, &[&str]); 5] = [
    (0, &["app-frame-background", "background-base-lowest"]),
    (1, &["background-base-low", "background-base-lower", "channel-background-default", "panel-bg", "background-secondary-alt"]),
    (2, &["chat-background", "chat-background-default"]),
    (3, &["channeltextarea-background", "chat-input-background", "input-background-default"]),
    (4, &["background-surface-high", "background-surface-higher", "background-surface-highest", "bg-surface-raised", "modal-background", "card-background-default"]),
];

/// Panel backgrounds made as see-through as the settings say (colours.rs, after the themes)
pub fn see_through(names: &[String], colours: &mut [Vec<u32>], wall: &Wall) -> usize {
    let mut n = 0;
    for (panel, tokens) in PANELS {
        if panel == 4 && !wall.behind_popouts {
            continue;
        }
        let k = wall.panels[panel].clamp(0.0, 1.0);
        for name in tokens {
            let Some(i) = names.iter().position(|x| x == name) else { continue };
            for table in colours.iter_mut() {
                let c = table[i];
                let a = ((c & 0xff) as f32 * k).round() as u32;
                table[i] = (c & 0xffff_ff00) | a.min(255);
            }
            n += 1;
        }
    }
    n
}

/// Settings changed: draw again
pub fn refresh() {
    GEN.fetch_add(1, Ordering::SeqCst);
    // (nothing runs until the first wallpaper)
    if !STARTED.load(Ordering::SeqCst) {
        if BACKS.lock().unwrap_or_else(|e| e.into_inner()).is_empty() || wall().is_none() || STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        std::thread::spawn(run);
    }
    *WAKE.lock().unwrap_or_else(|e| e.into_inner()) = true;
    WAKE_CV.notify_one();
}

/// comp.rs made this window's layer (its main target): keep it, and draw it when a wallpaper is on
pub fn add(back: Back) {
    forget(back.target);
    BACKS.lock().unwrap_or_else(|e| e.into_inner()).push(back);
    refresh();
}

pub fn forget(target: usize) {
    let gone: Vec<Back> = {
        let mut g = BACKS.lock().unwrap_or_else(|e| e.into_inner());
        let (gone, kept) = g.drain(..).partition(|b| b.target == target);
        *g = kept;
        gone
    };
    for c in gone.iter().filter_map(|b| b.chain.as_ref()) {
        crate::comp::back_chain_gone(c);
    }
}

/// What the wallpaper is drawn with, on this thread only
struct Gpu {
    painter: crate::paint::Painter,
    ctx: ID2D1DeviceContext,
    picture: Option<Picture>,
}

struct Picture {
    path: PathBuf,
    longest: u32,
    /// None: it can't be read
    bitmap: Option<ID2D1Bitmap1>,
    natural: (f32, f32),
}

/// How long the layer stays, as a plain colour, after the wallpaper is turned off: Phoenix's panels have
/// to be solid first
const LINGER: Duration = Duration::from_secs(1);

fn run() {
    let mut gpu: Option<Gpu> = None;
    let mut off_since: Option<Instant> = None;
    let mut wait = Some(Duration::ZERO);
    let (mut failed, mut said) = (0u32, 0);
    loop {
        {
            let mut w = WAKE.lock().unwrap_or_else(|e| e.into_inner());
            while !*w {
                match wait {
                    None => w = WAKE_CV.wait(w).unwrap_or_else(|e| e.into_inner()),
                    Some(d) => {
                        w = WAKE_CV.wait_timeout(w, d).unwrap_or_else(|e| e.into_inner()).0;
                        break;
                    }
                }
            }
            *w = false;
        }
        let gen = GEN.load(Ordering::SeqCst);
        let wall = wall().filter(|_| can());
        if wall.is_some() {
            off_since = None;
        } else if off_since.get_or_insert_with(Instant::now).elapsed() >= LINGER || gpu.is_none() {
            take_off(&mut gpu);
            crate::glass::clear(false);
            wait = None;
            continue;
        }
        match unsafe { draw_all(&mut gpu, wall.as_ref(), gen) } {
            Ok(()) => {
                failed = 0;
                if BROKEN.swap(false, Ordering::SeqCst) {
                    crate::colours::refresh();
                }
                wait = Some(Duration::from_millis(500));
            }
            // The graphics card was reset, its driver updated: from the start, with a new device
            Err(e) => {
                if said < 10 {
                    said += 1;
                    log(&format!("wallpaper: couldn't be drawn, trying again: {e}"));
                }
                take_off(&mut gpu);
                wait = Some(Duration::from_secs(1 << failed.min(5)));
                failed += 1;
                if failed == 3 && !BROKEN.swap(true, Ordering::SeqCst) {
                    crate::colours::refresh();
                }
            }
        }
    }
}

/// The layers show nothing, and what drew them is given back
fn take_off(gpu: &mut Option<Gpu>) {
    SHOWN.store(0, Ordering::Relaxed);
    let was: Vec<Back> = {
        let mut g = BACKS.lock().unwrap_or_else(|e| e.into_inner());
        let was = g.iter().filter(|b| b.chain.is_some()).cloned().collect();
        for b in g.iter_mut() {
            (b.chain, b.size) = (None, (0, 0));
        }
        was
    };
    for b in &was {
        let _ = unsafe { b.show(None) };
        crate::comp::back_chain_gone(b.chain.as_ref().unwrap());
    }
    *gpu = None;
    *crate::comp::BACK_D3D.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Each window's layer that changed: its size, or what the settings say
unsafe fn draw_all(gpu: &mut Option<Gpu>, wall: Option<&Wall>, gen: u64) -> windows::core::Result<()> {
    // (Phoenix's thread takes this lock too: not while the picture is read or drawn)
    let backs = BACKS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for mut b in backs {
        let size = crate::comp::client_size(b.hwnd);
        // (a minimized window has none)
        if size == (1, 1) || (b.chain.is_some() && b.drawn == gen && size == b.size) {
            continue;
        }
        let fresh = b.chain.is_none();
        let chain = match b.chain.take() {
            Some(c) => {
                if size != b.size {
                    c.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
                }
                c
            }
            None => crate::comp::back_chain(size)?,
        };
        let drawn = draw_one(gpu, &chain, wall, size).and_then(|()| if fresh { b.show(Some(&chain)) } else { Ok(()) });
        let kept = drawn.is_ok() && {
            let mut g = BACKS.lock().unwrap_or_else(|e| e.into_inner());
            match g.iter_mut().find(|x| x.target == b.target && x.visual == b.visual) {
                Some(x) => {
                    (x.chain, x.size, x.drawn) = (Some(chain.clone()), size, gen);
                    true
                }
                None => false,
            }
        };
        if !kept && fresh {
            crate::comp::back_chain_gone(&chain);
        }
        drawn?;
        SHOWN_SIZE.store(packed(size), Ordering::Relaxed);
        SHOWN.store(b.hwnd, Ordering::Relaxed);
        if fresh {
            log(&format!("wallpaper: drawn under Phoenix's window {:#x} at {}x{}", b.hwnd, size.0, size.1));
        }
    }
    Ok(())
}

unsafe fn draw_one(gpu: &mut Option<Gpu>, chain: &IDXGISwapChain1, wall: Option<&Wall>, size: (u32, u32)) -> windows::core::Result<()> {
    #[cfg(test)]
    if tests::FAIL.swap(false, Ordering::SeqCst) {
        return Err(windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED.into());
    }
    if gpu.is_none() {
        let (d3d, _) = crate::comp::back_device()?;
        let dxgi: IDXGIDevice = d3d.cast()?;
        let img = crate::scan::Image::current().map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e))?;
        let painter = crate::paint::Painter::new(&img, &dxgi)?;
        *gpu = Some(Gpu { ctx: painter.ctx.clone(), painter, picture: None });
    }
    let Some(Gpu { painter, ctx, picture }) = gpu.as_mut() else { return Ok(()) };
    if let Some(w) = wall {
        let longest = size.0.max(size.1).min(4096);
        if picture.as_ref().is_none_or(|p| p.path != w.path || p.longest < longest) {
            *picture = Some(read(ctx, w, longest)?);
        }
    }
    painter.begin(chain, 96.0)?;
    // First Phoenix's frame colour: a picture that's see-through, smaller or not there doesn't show the desktop
    let [r, g, b] = crate::colours::frame_colour();
    ctx.Clear(Some(&D2D1_COLOR_F { r, g, b, a: 1.0 }));
    if let (Some(w), Some(p)) = (wall, picture.as_ref()) {
        if let Some(bitmap) = &p.bitmap {
            draw(ctx, bitmap, p.natural, w, size);
        }
    }
    painter.end()?;
    chain.Present(1, DXGI_PRESENT(0)).ok()
}

unsafe fn read(ctx: &ID2D1DeviceContext, w: &Wall, longest: u32) -> windows::core::Result<Picture> {
    let (bitmap, natural) = match crate::tabs::wallpaper::wallpaper_decode_max(&w.path, longest as f32) {
        Ok((pw, ph, nw, nh, px)) => {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            (Some(ctx.CreateBitmap(D2D_SIZE_U { width: pw, height: ph }, Some(px.as_ptr() as *const _), pw * 4, &props)?), (nw, nh))
        }
        Err(e) => {
            log(&format!("wallpaper: couldn't read the picture: {e}"));
            (None, (0.0, 0.0))
        }
    };
    Ok(Picture { path: w.path.clone(), longest, bitmap, natural })
}

unsafe fn draw(ctx: &ID2D1DeviceContext, bitmap: &ID2D1Bitmap1, natural: (f32, f32), w: &Wall, size: (u32, u32)) {
    let (fw, fh) = (size.0 as f32, size.1 as f32);
    let (l, t, iw, ih) = image_rect(fw, fh, natural.0, natural.1, w.look);
    let (cx, cy) = (l + iw / 2.0, t + ih / 2.0);
    let turned = (w.look.rotation as i32) % 180 != 0;
    let (dw, dh) = if turned { (ih, iw) } else { (iw, ih) };
    let bs = bitmap.GetPixelSize();
    let (bw, bh) = (bs.width as f32, bs.height as f32);
    // The bitmap's pixels to where they land: scaled to the box, centred, turned
    let place = Matrix3x2 { M11: dw / bw, M12: 0.0, M21: 0.0, M22: dh / bh, M31: cx - dw / 2.0, M32: cy - dh / 2.0 };
    let turn = Matrix3x2::rotation(w.look.rotation, cx, cy);
    ctx.SetTransform(&mul(&place, &turn));
    if w.blur > 0.0 {
        if let Ok(effect) = ctx.CreateEffect(&CLSID_D2D1GaussianBlur) {
            effect.SetInput(0, bitmap, true);
            // The radius is in screen px; the bitmap is scaled by dw/bw on its way there
            let dev = w.blur * bw / dw.max(1.0);
            let _ = effect.SetValue(D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &dev.to_le_bytes());
            let _ = effect.SetValue(D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32, D2D1_PROPERTY_TYPE_ENUM, &(D2D1_BORDER_MODE_HARD.0 as u32).to_le_bytes());
            if let Ok(out) = effect.cast::<ID2D1Image>() {
                ctx.DrawImage(&out, None, None, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_COMPOSITE_MODE_SOURCE_OVER);
            }
        }
    } else {
        ctx.DrawBitmap(bitmap, None, 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None);
    }
    ctx.SetTransform(&Matrix3x2::identity());
    // The dim: black, or the theme's frame colour
    if w.dim > 0.0 {
        let c = if w.neutral { [0.0, 0.0, 0.0] } else { crate::colours::frame_colour() };
        if let Ok(brush) = ctx.CreateSolidColorBrush(&D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: w.dim }, None) {
            ctx.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: fw, bottom: fh }, &brush);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::{w, IUnknown};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_BOX};
    use windows::Win32::Graphics::DirectComposition::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_ALPHA_MODE_PREMULTIPLIED;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    #[link(name = "user32")]
    extern "system" {
        fn PrintWindow(hwnd: HWND, dc: HDC, flags: u32) -> windows::Win32::Foundation::BOOL;
    }

    unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    /// The next drawing finds the graphics card gone
    pub static FAIL: AtomicBool = AtomicBool::new(false);

    /// A window composed as Phoenix composes its own (2.0.101652 to 2.0.102203): a desktop device, and
    /// the frame's surface from a surface factory, with its alpha. Left half: glass, a quarter black.
    /// Right half: solid green. Nobody sees it: it's off the screen
    struct StandIn {
        hwnd: HWND,
        _device: IDCompositionDesktopDevice,
        _target: IDCompositionTarget,
        _surface: IDCompositionVirtualSurface,
    }
    unsafe fn stand_in() -> StandIn {
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), lpszClassName: w!("Zed::Window"), ..Default::default() };
        RegisterClassW(&class);
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(ex, w!("Zed::Window"), w!("stand-in"), WS_POPUP, -9000, -9000, 640, 400, None, None, None, None).unwrap();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let (d3d, _) = crate::comp::new_device().unwrap();
        let dxgi: IDXGIDevice = d3d.cast().unwrap();
        let device = crate::comp::device_as_phoenix(&dxgi);
        let factory = device.CreateSurfaceFactory(&d3d).unwrap();
        let surface = factory.CreateVirtualSurface(640, 400, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED).unwrap();
        for (left, bgra) in [(0, [0u8, 0, 0, 64]), (320, [0, 255, 0, 255])] {
            let px = bgra.repeat(320 * 400);
            let mut at = POINT::default();
            let r = RECT { left, top: 0, right: left + 320, bottom: 400 };
            let tex: ID3D11Texture2D = surface.BeginDraw(Some(&r), &mut at).unwrap();
            let to = D3D11_BOX { left: at.x as u32, top: at.y as u32, front: 0, right: at.x as u32 + 320, bottom: at.y as u32 + 400, back: 1 };
            d3d.GetImmediateContext().unwrap().UpdateSubresource(&tex, 0, Some(&to), px.as_ptr() as *const _, 320 * 4, 0);
            surface.EndDraw().unwrap();
        }
        let frame = device.CreateVisual().unwrap();
        frame.SetContent(&surface.cast::<IUnknown>().unwrap()).unwrap();
        let root = device.CreateVisual().unwrap();
        root.AddVisual(&frame, false, None).unwrap();
        let target = device.CreateTargetForHwnd(hwnd, false).unwrap();
        target.SetRoot(&root).unwrap();
        device.Commit().unwrap();
        StandIn { hwnd, _device: device, _target: target, _surface: surface }
    }

    /// What Windows composes for the window, at these places: [r, g, b] each
    unsafe fn composed<const N: usize>(hwnd: HWND, at: [(i32, i32); N]) -> [[u8; 3]; N] {
        let (w, h) = crate::comp::client_size(hwnd.0 as isize);
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w as i32, h as i32);
        let old = SelectObject(dc, bmp);
        const RENDER_FULL_CONTENT: u32 = 2;
        assert!(PrintWindow(hwnd, dc, RENDER_FULL_CONTENT).as_bool());
        let out = at.map(|(x, y)| {
            let c = GetPixel(dc, x, y).0;
            [c as u8, (c >> 8) as u8, (c >> 16) as u8]
        });
        SelectObject(dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        out
    }

    fn pump() {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    #[track_caller]
    fn soon(what: &str, mut ok: impl FnMut() -> bool) {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(10), "not within 10 s: {what}");
            pump();
        }
    }

    fn near(a: [u8; 3], b: [u8; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 3)
    }

    fn set(enabled: bool, file: &str) {
        let s = serde_json::json!({ "wallpaper": { "enabled": enabled, "file": file, "kind": "image", "dim": 0 } });
        std::fs::write(crate::data::dir().join("settings.json"), s.to_string()).unwrap();
        refresh();
    }

    const RED: [u8; 3] = [255, 0, 0];
    /// Red under a quarter of black
    const GLASS: [u8; 3] = [191, 0, 0];
    const GREEN: [u8; 3] = [0, 255, 0];

    #[test]
    #[ignore = "run by a_wallpaper_shows_in_a_window_like_phoenixs"]
    fn wallpaper_child() {
        unsafe {
            crate::glass::ready_for_test();
            set(false, "red.png");
            let s = stand_in();
            assert!(SEE_THROUGH.load(Ordering::SeqCst), "Evi doesn't know that Phoenix's frame has its alpha");
            assert!(!needs_restart() && !STARTED.load(Ordering::SeqCst), "nothing runs without a wallpaper");
            let showing = || BACKS.lock().unwrap_or_else(|e| e.into_inner())[0].chain.is_some();
            assert!(!showing());

            // Turned on while Discord runs: under Phoenix's frame
            set(true, "red.png");
            soon("the picture under the glass", || near(composed(s.hwnd, [(100, 200)])[0], GLASS));
            assert!(near(composed(s.hwnd, [(500, 200)])[0], GREEN), "Phoenix's own drawing stays on top");

            // The window grows: the picture with it (Phoenix's next frame says so)
            SetWindowPos(s.hwnd, None, -9000, -9000, 800, 500, SWP_NOZORDER | SWP_NOACTIVATE).unwrap();
            frame();
            soon("the picture in the bigger window", || near(composed(s.hwnd, [(780, 480)])[0], RED));

            // The graphics card goes away: drawn again with a new device
            FAIL.store(true, Ordering::SeqCst);
            refresh();
            soon("the failure", || !FAIL.load(Ordering::SeqCst));
            soon("the picture again", || showing() && near(composed(s.hwnd, [(780, 480)])[0], RED));

            // A picture that can't be read: a plain colour, never the desktop
            set(true, "broken.png");
            soon("a plain colour", || near(composed(s.hwnd, [(780, 480)])[0], [0, 0, 0]));
            assert!(showing());

            // And off again: nothing left for Windows to compose
            set(true, "red.png");
            soon("the picture once more", || near(composed(s.hwnd, [(780, 480)])[0], RED));
            set(false, "red.png");
            soon("no layer", || !showing());
            soon("the device given back", || crate::comp::BACK_D3D.lock().unwrap_or_else(|e| e.into_inner()).is_none());
            soon("no picture", || near(composed(s.hwnd, [(780, 480)])[0], [0, 0, 0]));
        }
    }

    /// Phoenix's own two trees (2.0.102170, 0x9e8f470): a topmost one with its frame, a quarter black, and one
    /// under it with a backdrop, a solid pixel stretched over the whole window, and a place for video
    unsafe fn with_backdrop() -> (HWND, Vec<IUnknown>) {
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), lpszClassName: w!("Zed::Window"), ..Default::default() };
        RegisterClassW(&class);
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let hwnd = CreateWindowExW(ex, w!("Zed::Window"), w!("stand-in"), WS_POPUP, -9000, -9000, 640, 400, None, None, None, None).unwrap();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let (d3d, _) = crate::comp::new_device().unwrap();
        let device = crate::comp::device_as_phoenix(&d3d.cast().unwrap());
        let factory = device.CreateSurfaceFactory(&d3d).unwrap();
        let fill = |s: &IDCompositionSurface, w: u32, h: u32, bgra: [u8; 4]| {
            let mut at = POINT::default();
            let tex: ID3D11Texture2D = s.BeginDraw(Some(&RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }), &mut at).unwrap();
            let to = D3D11_BOX { left: at.x as u32, top: at.y as u32, front: 0, right: at.x as u32 + w, bottom: at.y as u32 + h, back: 1 };
            d3d.GetImmediateContext().unwrap().UpdateSubresource(&tex, 0, Some(&to), bgra.repeat((w * h) as usize).as_ptr() as *const _, w * 4, 0);
            s.EndDraw().unwrap();
        };
        let visual = || device.CreateVisual().unwrap();

        let over = device.CreateTargetForHwnd(hwnd, true).unwrap();
        let (root, a, b) = (visual(), visual(), visual());
        over.SetRoot(&root).unwrap();
        root.AddVisual(&a, false, None).unwrap();
        root.AddVisual(&b, false, &a).unwrap();
        let frame = factory.CreateVirtualSurface(640, 400, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED).unwrap();
        fill(&frame, 640, 400, [0, 0, 0, 64]);
        a.SetContent(&frame.cast::<IUnknown>().unwrap()).unwrap();

        let under = device.CreateTargetForHwnd(hwnd, false).unwrap();
        let (root2, place, backdrop) = (visual(), visual(), visual());
        let pixel = factory.CreateSurface(1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED).unwrap();
        fill(&pixel, 1, 1, [0, 0, 255, 255]);
        backdrop.SetTransform2(&Matrix3x2 { M11: 65536.0, M12: 0.0, M21: 0.0, M22: 65536.0, M31: 0.0, M32: 0.0 }).unwrap();
        backdrop.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR).unwrap();
        backdrop.SetBorderMode(DCOMPOSITION_BORDER_MODE_HARD).unwrap();
        backdrop.SetContent(&pixel.cast::<IUnknown>().unwrap()).unwrap();
        root2.AddVisual(&backdrop, false, None).unwrap();
        root2.AddVisual(&place, false, None).unwrap();
        under.SetRoot(&root2).unwrap();
        // (video comes and goes later: the picture stays where it is)
        let video = visual();
        root2.AddVisual(&video, true, &place).unwrap();
        device.Commit().unwrap();
        (hwnd, vec![device.cast().unwrap(), over.cast().unwrap(), under.cast().unwrap()])
    }

    #[test]
    #[ignore = "run by a_wallpaper_shows_over_phoenixs_backdrop"]
    fn backdrop_child() {
        unsafe {
            crate::glass::ready_for_test();
            set(false, "green.png");
            let (hwnd, _keep) = with_backdrop();
            let is = |c| near(composed(hwnd, [(320, 200)])[0], c);
            // Phoenix's own colour, under its quarter black
            soon("Phoenix's backdrop", || is(GLASS));
            set(true, "green.png");
            soon("the picture, not Phoenix's backdrop", || is([0, 191, 0]));
            set(false, "green.png");
            soon("Phoenix's backdrop again", || is(GLASS));
        }
    }

    /// A 2x2 picture of one colour
    fn bmp([r, g, b]: [u8; 3]) -> Vec<u8> {
        let mut f = b"BM".to_vec();
        f.extend([70u32, 0, 54, 40, 2, 2].iter().flat_map(|v| v.to_le_bytes()));
        f.extend([1, 0, 24, 0]);
        f.extend([0u32, 16, 0, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
        for _ in 0..2 {
            f.extend([b, g, r, b, g, r, 0, 0]);
        }
        f
    }

    #[test]
    fn a_wallpaper_shows_in_a_window_like_phoenixs() {
        alone("wallpaper_child");
    }

    #[test]
    fn a_wallpaper_shows_over_phoenixs_backdrop() {
        alone("backdrop_child");
    }

    /// In a process of its own: it hooks composition for the whole process, and has settings of its own
    fn alone(test: &str) {
        let dir = std::env::temp_dir().join(format!("evi-wallpaper-test-{}-{test}", std::process::id()));
        let pictures = dir.join("Evi/wallpaper");
        std::fs::create_dir_all(&pictures).unwrap();
        std::fs::write(pictures.join("red.png"), bmp(RED)).unwrap();
        std::fs::write(pictures.join("green.png"), bmp(GREEN)).unwrap();
        std::fs::write(pictures.join("broken.png"), b"not a picture").unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([&format!("backdrop::tests::{test}"), "--exact", "--ignored", "--nocapture"])
            .env("APPDATA", &dir)
            .env("EVI_PHOENIX_LOG", dir.join("log.txt"))
            .output()
            .unwrap();
        let log = std::fs::read_to_string(dir.join("log.txt")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.status.success(), "{}\n{}\n{log}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
}
