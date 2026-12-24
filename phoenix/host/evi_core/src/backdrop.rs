//! The wallpaper behind Phoenix (Themes > Wallpaper), drawn under Phoenix's own frame.
//!
//! Phoenix's window is a DirectComposition root with Phoenix's visuals in it (comp.rs). Evi puts
//! one visual of its own at the bottom of the main target's root, its content a swap chain Evi
//! draws the picture into: placed, turned and zoomed as Edit image set it (wallpaper.rs's
//! image_rect), blurred and dimmed as the settings say. Phoenix's panels are then made see-through
//! by data: colours.rs gives their background tokens the panel opacities from the settings
//! (frame, sidebars, chat, input, popouts), so Phoenix draws them over the picture itself.
//!
//! Phoenix's swap chain has to keep its alpha for that: it's made with premultiplied alpha when a
//! wallpaper is on as Phoenix starts (comp.rs's create_sc_comp), which is what GPUI's renderer
//! writes. Videos aren't decoded here: a video wallpaper shows on Discord's desktop app.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use serde_json::Value;
use windows::core::Interface;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BORDER_MODE_HARD, D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISwapChain1, DXGI_PRESENT, DXGI_SWAP_CHAIN_FLAG};

use crate::log;
use crate::tabs::wallpaper::{image_rect, mul, Look, Wp};

/// One window's wallpaper layer
pub struct Back {
    pub hwnd: isize,
    pub target: usize,
    pub root: usize,
    pub visual: IDCompositionVisual,
    pub chain: IDXGISwapChain1,
    size: (u32, u32),
    drawn: u64,
}

unsafe impl Send for Back {}

impl Back {
    pub fn new(hwnd: isize, target: usize, root: usize, visual: IDCompositionVisual, chain: IDXGISwapChain1) -> Back {
        Back { hwnd, target, root, visual, chain, size: (0, 0), drawn: 0 }
    }
}

pub static BACKS: Mutex<Vec<Back>> = Mutex::new(Vec::new());
static GEN: AtomicU64 = AtomicU64::new(1);
static WAKE: Mutex<bool> = Mutex::new(false);
static WAKE_CV: Condvar = Condvar::new();
static STARTED: AtomicBool = AtomicBool::new(false);
/// Phoenix's frame keeps its alpha (its swap chain is premultiplied): a wallpaper can show
pub static SEE_THROUGH: AtomicBool = AtomicBool::new(false);

/// The wallpaper settings as Phoenix shows them
#[derive(Clone, PartialEq)]
pub struct Wall {
    pub path: PathBuf,
    pub look: Look,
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

/// Whether a wallpaper was on when Phoenix started. Only then is Phoenix's window made see-through,
/// with a layer under it: done for everyone (until 2026-12-22), Windows blended two full windows for
/// each frame, with no wallpaper to show. Turning the first one on takes a restart of Discord.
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
    *WAKE.lock().unwrap() = true;
    WAKE_CV.notify_one();
}

/// comp.rs made this window's layer (its main target): keep it, and start drawing
pub fn add(back: Back) {
    let mut g = BACKS.lock().unwrap();
    g.retain(|b| b.target != back.target);
    log(&format!("wallpaper: a layer under Phoenix's frame on window {:#x}", back.hwnd));
    g.push(back);
    drop(g);
    if !STARTED.swap(true, Ordering::SeqCst) {
        std::thread::spawn(|| {
            if let Err(e) = unsafe { run() } {
                log(&format!("wallpaper: stopped: {e}"));
            }
        });
    }
    refresh();
}

pub fn forget(target: usize) {
    BACKS.lock().unwrap().retain(|b| b.target != target);
}

struct Picture {
    path: PathBuf,
    longest: u32,
    bitmap: ID2D1Bitmap1,
    natural: (f32, f32),
}

unsafe fn run() -> windows::core::Result<()> {
    let (d3d, _) = loop {
        if let Some(d) = crate::comp::D3D.lock().unwrap().clone() {
            break d;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let dxgi: IDXGIDevice = d3d.cast()?;
    let img = crate::scan::Image::current().map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e))?;
    let painter = crate::paint::Painter::new(&img, &dxgi)?;
    let ctx = painter.ctx.clone();
    let mut picture: Option<Picture> = None;
    let mut said = false;
    loop {
        {
            let mut w = WAKE.lock().unwrap();
            if !*w {
                w = WAKE_CV.wait_timeout(w, Duration::from_millis(500)).unwrap().0;
            }
            *w = false;
        }
        let gen = GEN.load(Ordering::SeqCst);
        let mut backs = BACKS.lock().unwrap();
        if backs.iter().all(|b| b.drawn == gen && crate::comp::client_size(b.hwnd) == b.size) {
            continue;
        }
        let wall = wall().filter(|_| SEE_THROUGH.load(Ordering::SeqCst));
        for b in backs.iter_mut() {
            let size = crate::comp::client_size(b.hwnd);
            if size != b.size {
                let _ = b.chain.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0));
                b.size = size;
            } else if b.drawn == gen {
                continue;
            }
            b.drawn = gen;
            painter.begin(&b.chain, 96.0)?;
            if wall.is_none() {
                // No wallpaper: opaque, Phoenix's frame colour, so its frame looks as it always did
                let [r, g, b] = crate::colours::frame_colour();
                ctx.Clear(Some(&windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F { r, g, b, a: 1.0 }));
            }
            if let Some(w) = &wall {
                let longest = size.0.max(size.1).min(4096);
                if picture.as_ref().is_none_or(|p| p.path != w.path || p.longest < longest) {
                    picture = match crate::tabs::wallpaper::wallpaper_decode_max(&w.path, longest as f32) {
                        Ok((pw, ph, nw, nh, px)) => {
                            let props = D2D1_BITMAP_PROPERTIES1 {
                                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                                dpiX: 96.0,
                                dpiY: 96.0,
                                ..Default::default()
                            };
                            ctx.CreateBitmap(D2D_SIZE_U { width: pw, height: ph }, Some(px.as_ptr() as *const _), pw * 4, &props)
                                .ok()
                                .map(|bitmap| Picture { path: w.path.clone(), longest, bitmap, natural: (nw, nh) })
                        }
                        Err(e) => {
                            log(&format!("wallpaper: couldn't read the picture: {e}"));
                            None
                        }
                    };
                }
                if let Some(p) = &picture {
                    draw(&ctx, p, w, size);
                }
                if !said {
                    said = true;
                    log(&format!("wallpaper: drawn under Phoenix at {}x{}", size.0, size.1));
                }
            }
            painter.end()?;
            let _ = b.chain.Present(1, DXGI_PRESENT(0));
        }
    }
}

unsafe fn draw(ctx: &ID2D1DeviceContext, p: &Picture, w: &Wall, size: (u32, u32)) {
    let (fw, fh) = (size.0 as f32, size.1 as f32);
    let (l, t, iw, ih) = image_rect(fw, fh, p.natural.0, p.natural.1, w.look);
    let (cx, cy) = (l + iw / 2.0, t + ih / 2.0);
    let turned = (w.look.rotation as i32) % 180 != 0;
    let (dw, dh) = if turned { (ih, iw) } else { (iw, ih) };
    let bs = p.bitmap.GetPixelSize();
    let (bw, bh) = (bs.width as f32, bs.height as f32);
    // The bitmap's pixels to where they land: scaled to the box, centred, turned
    let place = Matrix3x2 { M11: dw / bw, M12: 0.0, M21: 0.0, M22: dh / bh, M31: cx - dw / 2.0, M32: cy - dh / 2.0 };
    let turn = Matrix3x2::rotation(w.look.rotation, cx, cy);
    ctx.SetTransform(&mul(&place, &turn));
    if w.blur > 0.0 {
        if let Ok(effect) = ctx.CreateEffect(&CLSID_D2D1GaussianBlur) {
            effect.SetInput(0, &p.bitmap, true);
            // The radius is in screen px; the bitmap is scaled by dw/bw on its way there
            let dev = w.blur * bw / dw.max(1.0);
            let _ = effect.SetValue(D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &dev.to_le_bytes());
            let _ = effect.SetValue(D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32, D2D1_PROPERTY_TYPE_ENUM, &(D2D1_BORDER_MODE_HARD.0 as u32).to_le_bytes());
            if let Ok(out) = effect.cast::<ID2D1Image>() {
                ctx.DrawImage(&out, None, None, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_COMPOSITE_MODE_SOURCE_OVER);
            }
        }
    } else {
        ctx.DrawBitmap(&p.bitmap, None, 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None);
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
