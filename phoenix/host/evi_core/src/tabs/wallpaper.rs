//! Themes > Wallpaper, drawn natively (see ui.rs for the widgets and how a frame works).
//!
//! Evi's WallpaperTab (src/renderer/ui/WallpaperTab.tsx, src/shared/wallpaper.ts,
//! src/main/wallpaper.ts): choose an image or video (copied into %APPDATA%\Evi\wallpaper as Evi
//! copies it), its card with the preview, Edit image (Discord's: drag, zoom, rotate), and the
//! settings in settings.json `wallpaper`. Phoenix shows an image wallpaper under its panels
//! (backdrop.rs draws it, colours.rs makes the panels see-through); a video only on the desktop app.
//!
//! Images are decoded with WIC (scaled to 1024 px at most) and drawn with Direct2D.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};
use windows::core::{Interface, HSTRING, PWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_LAYER_PARAMETERS1, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::data;
use crate::paint::{Colour, Rect};
use crate::tabs::themes::Tone;
use crate::ui::{ts, Ui};

const ZOOM_MIN: f32 = 100.0;
const ZOOM_MAX: f32 = 400.0;
/// Room around the frame inside the editor, px
const EDGE: f32 = 24.0;
const EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "webp", "gif", "mp4", "webm"];

/// normalizeWallpaper's result
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Wp {
    pub(crate) enabled: bool,
    pub(crate) file: Option<String>,
    pub(crate) kind: Option<&'static str>,
    pub(crate) zoom: f32,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) rotation: f32,
    pub(crate) dim: f32,
    pub(crate) blur: f32,
    /// frame, sidebars, chat, input, popouts
    pub(crate) panels: [f32; 5],
    pub(crate) behind_settings: bool,
    pub(crate) behind_popouts: bool,
    pub(crate) neutral: bool,
    pub(crate) pause_on_battery: bool,
    pub(crate) login_show: bool,
    pub(crate) login_box: f32,
    pub(crate) login_blur: f32,
    pub(crate) login_hide_art: bool,
}

const PANEL_DEFAULTS: [f32; 5] = [35.0, 25.0, 12.0, 50.0, 85.0];
pub(crate) const PANEL_KEYS: [&str; 5] = ["frame", "sidebars", "chat", "input", "popouts"];

fn ext_of(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or_default()
}

/// What a file is by its extension, or None for anything Evi doesn't show
fn kind_of(name: &str) -> Option<&'static str> {
    match ext_of(name).as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" => Some("image"),
        "mp4" | "webm" => Some("video"),
        _ => None,
    }
}

impl Wp {
    pub(crate) fn from(v: Option<&Value>) -> Wp {
        let w = v.filter(|v| v.is_object());
        let num = |o: Option<&Value>, k: &str, min: f32, max: f32, d: f32| {
            o.and_then(|o| o.get(k)).and_then(|v| v.as_f64()).filter(|n| n.is_finite()).map_or(d, |n| (n.round() as f32).clamp(min, max))
        };
        let flag = |o: Option<&Value>, k: &str| o.and_then(|o| o.get(k)).and_then(|v| v.as_bool());
        let file = w.and_then(|w| w.get("file")).and_then(|f| f.as_str()).filter(|f| kind_of(f).is_some()).map(String::from);
        let kind = file.as_deref().and_then(kind_of);
        let p = w.and_then(|w| w.get("panels")).filter(|p| p.is_object());
        let mut panels = PANEL_DEFAULTS;
        for (i, k) in PANEL_KEYS.iter().enumerate() {
            panels[i] = num(p, k, 0.0, 100.0, PANEL_DEFAULTS[i]);
        }
        let l = w.and_then(|w| w.get("login")).filter(|l| l.is_object());
        let rotation = w.and_then(|w| w.get("rotation")).and_then(|v| v.as_f64()).filter(|r| [0.0, 90.0, 180.0, 270.0].contains(r)).unwrap_or(0.0) as f32;
        Wp {
            enabled: flag(w, "enabled") == Some(true),
            file,
            kind,
            zoom: num(w, "zoom", ZOOM_MIN, ZOOM_MAX, 100.0),
            x: num(w, "x", 0.0, 100.0, 50.0),
            y: num(w, "y", 0.0, 100.0, 50.0),
            rotation,
            dim: num(w, "dim", 0.0, 90.0, 40.0),
            blur: num(w, "blur", 0.0, 20.0, 0.0),
            panels,
            behind_settings: flag(w, "behindSettings") == Some(true),
            behind_popouts: flag(w, "behindPopouts") == Some(true),
            neutral: w.and_then(|w| w.get("tint")).and_then(|t| t.as_str()) == Some("neutral"),
            pause_on_battery: flag(w, "pauseOnBattery") != Some(false),
            login_show: flag(l, "show") == Some(true),
            login_box: num(l, "boxOpacity", 0.0, 100.0, 85.0),
            login_blur: num(l, "blur", 0.0, 20.0, 12.0),
            login_hide_art: flag(l, "hideArt") != Some(false),
        }
    }

    fn to_value(&self) -> Value {
        let mut panels = serde_json::Map::new();
        for (i, k) in PANEL_KEYS.iter().enumerate() {
            panels.insert(k.to_string(), json!(self.panels[i] as i64));
        }
        let mut o = json!({
            "enabled": self.enabled,
            "zoom": self.zoom as i64,
            "x": self.x as i64,
            "y": self.y as i64,
            "rotation": self.rotation as i64,
            "dim": self.dim as i64,
            "blur": self.blur as i64,
            "panels": panels,
            "behindSettings": self.behind_settings,
            "behindPopouts": self.behind_popouts,
            "tint": if self.neutral { "neutral" } else { "theme" },
            "pauseOnBattery": self.pause_on_battery,
            "login": { "show": self.login_show, "boxOpacity": self.login_box as i64, "blur": self.login_blur as i64, "hideArt": self.login_hide_art },
        });
        if let (Some(f), Some(k)) = (&self.file, self.kind) {
            o["file"] = json!(f);
            o["kind"] = json!(k);
        }
        o
    }

    /// Like WALLPAPER_DEFAULTS, keeping what resetAll keeps
    fn reset(&self) -> Wp {
        let mut d = Wp::from(None);
        d.enabled = self.enabled;
        d.file = self.file.clone();
        d.kind = self.kind;
        d.login_show = self.login_show;
        d
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Look {
    pub(crate) zoom: f32,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) rotation: f32,
}

/// imageRect (src/shared/wallpaper.ts): where the picture lands in a width x height box, as the
/// box it covers once turned: (left, top, width, height)
pub(crate) fn image_rect(width: f32, height: f32, nw: f32, nh: f32, l: Look) -> (f32, f32, f32, f32) {
    let turned = (l.rotation as i32) % 180 != 0;
    let (nw, nh) = if turned { (nh, nw) } else { (nw, nh) };
    let cover = (width / nw.max(1.0)).max(height / nh.max(1.0));
    let zoom = l.zoom.clamp(ZOOM_MIN, ZOOM_MAX) / 100.0;
    let (w, h) = (nw * cover * zoom, nh * cover * zoom);
    ((l.x / 100.0) * (width - w), (l.y / 100.0) * (height - h), w, h)
}

/// A decoded picture: premultiplied BGRA pixels at most 1024 px on a side, and its real size
struct Decoded {
    file: String,
    result: Result<(u32, u32, f32, f32, Vec<u8>), String>,
}

struct Picture {
    file: String,
    bitmap: Option<ID2D1Bitmap1>,
    natural: (f32, f32),
    error: Option<String>,
}

enum Picked {
    Canceled,
    Done(String, &'static str),
    Failed(String),
}

#[derive(Default)]
pub struct State {
    /// The page's scroll target while a dialog is open (themes_freeze_scroll)
    pub(crate) frozen: Option<f32>,
    picture: Option<Picture>,
    decoding: Option<String>,
    decoded: Arc<Mutex<Option<Decoded>>>,
    picked: Arc<Mutex<Option<Picked>>>,
    busy: bool,
    error: Option<String>,
    more: bool,
    more_h: f32,
    /// The slider being dragged and its value so far
    drag: Option<(String, f32)>,
    /// Edit Image: open, closing, and the look being edited
    edit: Option<Look>,
    edit_open: bool,
    /// A drag on the editor's stage: where it started and the look then
    stage_drag: Option<(f32, f32, Look)>,
    last_frame: Option<Instant>,
}

/// decode: the wallpaper file with WIC, scaled down to fit 1024 px
fn wallpaper_decode(path: &std::path::Path) -> Result<(u32, u32, f32, f32, Vec<u8>), String> {
    wallpaper_decode_max(path, 1024.0)
}

/// The same, to fit `max` px (the wallpaper behind Phoenix: the window's size)
pub(crate) fn wallpaper_decode_max(path: &std::path::Path, max: f32) -> Result<(u32, u32, f32, f32, Vec<u8>), String> {
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
    if !path.exists() {
        return Err("missing".into());
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let e = |e: windows::core::Error| e.message();
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(e)?;
        let decoder = wic.CreateDecoderFromFilename(&HSTRING::from(path.as_os_str()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).map_err(e)?;
        let frame = decoder.GetFrame(0).map_err(e)?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).map_err(e)?;
        if w == 0 || h == 0 {
            return Err("empty".into());
        }
        let k = (max / w.max(h) as f32).min(1.0);
        let (sw, sh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
        let source: IWICBitmapSource = if k < 1.0 {
            let scaler = wic.CreateBitmapScaler().map_err(e)?;
            scaler.Initialize(&frame, sw, sh, WICBitmapInterpolationModeFant).map_err(e)?;
            scaler.cast().map_err(e)?
        } else {
            frame.cast().map_err(e)?
        };
        let conv = wic.CreateFormatConverter().map_err(e)?;
        conv.Initialize(&source, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).map_err(e)?;
        let mut px = vec![0u8; (sw * sh * 4) as usize];
        conv.CopyPixels(std::ptr::null(), sw * 4, &mut px).map_err(e)?;
        Ok((sw, sh, w as f32, h as f32, px))
    }
}

/// The Windows file dialog (IFileOpenDialog), on the thread that calls it. None when canceled.
fn wallpaper_pick_path(owner: isize) -> Result<Option<std::path::PathBuf>, String> {
    use windows::core::w;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let e = |e: windows::core::Error| e.message();
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(e)?;
        let _ = dialog.SetTitle(w!("Choose a wallpaper"));
        let spec = [COMDLG_FILTERSPEC { pszName: w!("Images and videos"), pszSpec: w!("*.png;*.jpg;*.jpeg;*.webp;*.gif;*.mp4;*.webm") }];
        let _ = dialog.SetFileTypes(&spec);
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);
        let _held = crate::uia::Dialog::open();
        if let Err(err) = dialog.Show(HWND(owner as *mut _)) {
            // ERROR_CANCELLED
            if err.code().0 as u32 == 0x8007_04C7 {
                return Ok(None);
            }
            return Err(err.message());
        }
        let item = dialog.GetResult().map_err(e)?;
        let name: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(e)?;
        let path = name.to_string().map_err(|e| e.to_string())?;
        CoTaskMemFree(Some(name.0 as *const _));
        Ok(Some(std::path::PathBuf::from(path)))
    }
}

/// copyIn (src/main/wallpaper.ts): checked, copied under a new name, the old one removed
fn wallpaper_copy_in(source: &std::path::Path) -> Result<(String, &'static str), String> {
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(kind) = kind_of(&name) else { return Err(format!("Choose a {} file", EXTENSIONS.join(", "))) };
    let max: u64 = if kind == "image" { 30 } else { 200 };
    let size = std::fs::metadata(source).map_err(|e| format!("Couldn't copy that file: {e}"))?.len();
    if size > max * 1024 * 1024 {
        return Err(format!("That {kind} is larger than {max} MB"));
    }
    let dir = data::dir().join("wallpaper");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't copy that file: {e}"))?;
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let file = format!("wallpaper-{ms}.{}", ext_of(&name));
    let target = dir.join(&file);
    let tmp = dir.join(format!("{file}.tmp"));
    std::fs::copy(source, &tmp).map_err(|e| format!("Couldn't copy that file: {e}"))?;
    std::fs::rename(&tmp, &target).map_err(|e| format!("Couldn't copy that file: {e}"))?;
    wallpaper_clear_except(Some(&file));
    crate::log(&format!("pages: wallpaper copied in as {file}"));
    Ok((file, kind))
}

/// clearExcept: everything in the wallpaper folder but `keep`
fn wallpaper_clear_except(keep: Option<&str>) {
    let dir = data::dir().join("wallpaper");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            if Some(e.file_name().to_string_lossy().as_ref()) == keep {
                continue;
            }
            let p = e.path();
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
    }
}

pub(crate) fn mul(a: &Matrix3x2, b: &Matrix3x2) -> Matrix3x2 {
    Matrix3x2 {
        M11: a.M11 * b.M11 + a.M12 * b.M21,
        M12: a.M11 * b.M12 + a.M12 * b.M22,
        M21: a.M21 * b.M11 + a.M22 * b.M21,
        M22: a.M21 * b.M12 + a.M22 * b.M22,
        M31: a.M31 * b.M11 + a.M32 * b.M21 + b.M31,
        M32: a.M31 * b.M12 + a.M32 * b.M22 + b.M32,
    }
}

/// One slider's settings: (id, label, description, value, min, max, step, unit, markers)
struct Range<'a> {
    id: &'a str,
    label: &'a str,
    description: &'a str,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    unit: &'a str,
    markers: Vec<f32>,
}

fn quarters(min: f32, max: f32) -> Vec<f32> {
    (0..5).map(|i| min + i as f32 * (max - min) / 4.0).collect()
}

impl Ui {
    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_wallpaper(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let now = Instant::now();
        self.tabs.wallpaper.last_frame = Some(now);
        self.wallpaper_take_results();
        let wp = Wp::from(self.data.settings.get("wallpaper"));
        self.wallpaper_load_picture(&wp);

        let dialog = self.tabs.wallpaper.edit.is_some();
        let page_mouse = self.mouse;
        if dialog {
            self.mouse = None;
        }
        self.themes_freeze_scroll("themes/wallpaper", dialog);

        let mut y = y;
        // Section: the title, what it is, and the button that picks a file
        let has = wp.file.is_some();
        let label = if has { "Choose another" } else { "Choose image or video" };
        let (h, choose) = self.themes_section_head(
            "Wallpaper",
            "An image or video behind Discord\u{2019}s panels, dimmed so text stays readable.",
            Some(("wp-choose", label, "image", !has)),
            x,
            y,
            w,
        );
        if choose && !self.tabs.wallpaper.busy {
            self.wallpaper_pick();
        }
        y += h + 20.0;
        // What Phoenix shows (backdrop.rs): an image under its panels; a video only on the desktop app
        let wp_now = Wp::from(self.data.settings.get("wallpaper"));
        let note = if wp_now.kind == Some("video") {
            Some("Phoenix shows images. A video wallpaper shows on Discord\u{2019}s desktop app; choose an image for Phoenix.")
        } else if wp_now.kind == Some("image") && wp_now.file.as_deref().is_some_and(|f| f.to_ascii_lowercase().ends_with(".gif")) {
            Some("GIFs show still on Phoenix.")
        } else {
            None
        };
        if let Some(note) = note {
            y += self.themes_note(note, x, y, w) + 20.0;
        }
        if let Some(e) = self.tabs.wallpaper.error.clone() {
            self.themes_status(Tone::Danger, &e, x, y, w);
        }
        y += 18.0 + 20.0;

        if has {
            y += self.wallpaper_card(&wp, x, y, w);
            y += 24.0;
            y = self.wallpaper_settings(&wp, x, y, w);
        } else {
            let (h, _) = self.empty_state(
                "image",
                "No wallpaper yet",
                "Choose a PNG, JPG, WebP or GIF up to 30 MB, or an MP4 or WebM video up to 200 MB. Evi keeps its own copy.",
                None,
                x,
                y,
                w,
            );
            y += h;
        }

        self.mouse = page_mouse;
        if dialog {
            self.wallpaper_edit_dialog(&wp);
        }
        y
    }

    fn wallpaper_change(&mut self, f: impl FnOnce(&mut Wp)) {
        let mut wp = Wp::from(self.data.settings.get("wallpaper"));
        f(&mut wp);
        if !self.data.settings.is_object() {
            self.data.settings = json!({});
        }
        self.data.settings["wallpaper"] = wp.to_value();
        self.data.save();
    }

    fn wallpaper_pick(&mut self) {
        self.tabs.wallpaper.error = None;
        if self.data.read_only {
            // Previews never open the dialog or copy files
            return;
        }
        self.tabs.wallpaper.busy = true;
        let slot = self.tabs.wallpaper.picked.clone();
        let owner = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize };
        std::thread::spawn(move || {
            let r = match wallpaper_pick_path(owner) {
                Ok(None) => Picked::Canceled,
                Ok(Some(path)) => match wallpaper_copy_in(&path) {
                    Ok((file, kind)) => Picked::Done(file, kind),
                    Err(e) => Picked::Failed(e),
                },
                Err(e) => Picked::Failed(format!("Couldn't copy that file: {e}")),
            };
            *slot.lock().unwrap() = Some(r);
            crate::render::wake();
        });
    }

    fn wallpaper_take_results(&mut self) {
        let picked = self.tabs.wallpaper.picked.lock().unwrap().take();
        if let Some(p) = picked {
            self.tabs.wallpaper.busy = false;
            match p {
                Picked::Canceled => {}
                Picked::Failed(e) => self.tabs.wallpaper.error = Some(e),
                Picked::Done(file, kind) => self.wallpaper_change(|w| {
                    w.enabled = true;
                    w.file = Some(file);
                    w.kind = Some(kind);
                }),
            }
        }
        let decoded = self.tabs.wallpaper.decoded.lock().unwrap().take();
        if let Some(d) = decoded {
            self.wallpaper_store_picture(d);
        }
    }

    /// Starts decoding the wallpaper when it isn't the one shown (in a preview, right away)
    fn wallpaper_load_picture(&mut self, wp: &Wp) {
        let Some(file) = wp.file.clone() else {
            self.tabs.wallpaper.picture = None;
            return;
        };
        let st = &self.tabs.wallpaper;
        if st.picture.as_ref().is_some_and(|p| p.file == file) || st.decoding.as_deref() == Some(&file) {
            return;
        }
        let path = data::dir().join("wallpaper").join(&file);
        if wp.kind != Some("image") {
            let error = (!path.exists()).then(|| "The wallpaper file is gone. Choose it again.".to_string());
            self.tabs.wallpaper.picture = Some(Picture { file, bitmap: None, natural: (16.0, 9.0), error });
            return;
        }
        if self.data.read_only {
            let result = wallpaper_decode(&path);
            self.wallpaper_store_picture(Decoded { file, result });
            return;
        }
        self.tabs.wallpaper.decoding = Some(file.clone());
        let slot = self.tabs.wallpaper.decoded.clone();
        std::thread::spawn(move || {
            let result = wallpaper_decode(&path);
            *slot.lock().unwrap() = Some(Decoded { file, result });
            crate::render::wake();
        });
    }

    fn wallpaper_store_picture(&mut self, d: Decoded) {
        self.tabs.wallpaper.decoding = None;
        let pic = match d.result {
            Ok((w, h, nw, nh, px)) => {
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    ..Default::default()
                };
                match unsafe { self.p.ctx.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as *const _), w * 4, &props) } {
                    Ok(b) => Picture { file: d.file, bitmap: Some(b), natural: (nw, nh), error: None },
                    Err(_) => Picture { file: d.file, bitmap: None, natural: (16.0, 9.0), error: Some("This image couldn\u{2019}t be shown. Try another file.".into()) },
                }
            }
            Err(e) => {
                let msg = if e == "missing" { "The wallpaper file is gone. Choose it again." } else { "This image couldn\u{2019}t be shown. Try another file." };
                Picture { file: d.file, bitmap: None, natural: (16.0, 9.0), error: Some(msg.into()) }
            }
        };
        self.tabs.wallpaper.picture = Some(pic);
    }

    /// The window's shape, so frames are Discord's: the pane reaches the window's right and bottom
    fn wallpaper_aspect(&self) -> f32 {
        (self.view.right() / self.view.bottom().max(1.0)).clamp(1.2, 2.4)
    }

    fn wallpaper_light(&self) -> bool {
        let c = self.c.pane.0;
        0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2] > 0.5
    }

    /// Clips to a rounded rectangle until `wallpaper_unclip`
    fn wallpaper_clip(&self, r: Rect, radius: f32) {
        unsafe {
            let Ok(geo) = self.p.d2d.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() },
                radiusX: radius,
                radiusY: radius,
            }) else {
                self.p.clip(r);
                return;
            };
            let mut params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() },
                geometricMask: std::mem::ManuallyDrop::new(geo.cast().ok()),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                ..Default::default()
            };
            self.p.ctx.PushLayer(&params, None);
            std::mem::ManuallyDrop::drop(&mut params.geometricMask);
        }
    }

    fn wallpaper_unclip(&self) {
        unsafe { self.p.ctx.PopLayer() }
    }

    /// The picture placed in `frame` as `look` places it (imageRect), turned about its middle
    fn wallpaper_draw_placed(&self, frame: Rect, look: Look) {
        let Some(pic) = self.tabs.wallpaper.picture.as_ref() else { return };
        let Some(bmp) = pic.bitmap.as_ref() else { return };
        let (l, t, w, h) = image_rect(frame.w, frame.h, pic.natural.0, pic.natural.1, look);
        let (cx, cy) = (frame.x + l + w / 2.0, frame.y + t + h / 2.0);
        let turned = (look.rotation as i32) % 180 != 0;
        let (dw, dh) = if turned { (h, w) } else { (w, h) };
        unsafe {
            let mut before = Matrix3x2::identity();
            self.p.ctx.GetTransform(&mut before);
            let turn = Matrix3x2::rotation(look.rotation, cx, cy);
            self.p.ctx.SetTransform(&mul(&turn, &before));
            let dest = D2D_RECT_F { left: cx - dw / 2.0, top: cy - dh / 2.0, right: cx + dw / 2.0, bottom: cy + dh / 2.0 };
            self.p.ctx.DrawBitmap(bmp, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None);
            self.p.ctx.SetTransform(&before);
        }
    }

    /// The wallpaper as the window shows it, small: the crop and the dim over it
    fn wallpaper_thumb(&mut self, wp: &Wp, r: Rect) -> bool {
        let light = self.wallpaper_light();
        let base = if light { Colour::hex("#ffffff") } else { Colour::hex("#000000") };
        self.wallpaper_clip(r, 8.0);
        self.p.fill(r, 0.0, base);
        let look = Look { zoom: wp.zoom, x: wp.x, y: wp.y, rotation: wp.rotation };
        let has_bitmap = self.tabs.wallpaper.picture.as_ref().is_some_and(|p| p.bitmap.is_some());
        if has_bitmap {
            self.wallpaper_draw_placed(r, look);
            self.p.fill(r, 0.0, base.alpha(wp.dim / 100.0));
        } else {
            let icon = if self.tabs.wallpaper.decoding.is_some() { "clock" } else { "image" };
            self.icon(icon, r.x + r.w / 2.0 - 12.0, r.y + r.h / 2.0 - 12.0, 24.0, self.c.muted);
        }
        self.wallpaper_unclip();
        self.p.stroke(r, 8.0, 1.0, if light { Colour([0.0, 0.0, 0.0, 0.08]) } else { Colour([1.0, 1.0, 1.0, 0.08]) });
        // A click shortcut to Edit image
        has_bitmap && self.hit(r).clicked
    }

    fn wallpaper_card(&mut self, wp: &Wp, x: f32, y: f32, w: f32) -> f32 {
        let tw = 192.0;
        let th = (tw / self.wallpaper_aspect()).round();
        let h = 16.0 + th + 16.0;
        let card = Rect::new(x, y, w, h);
        self.p.fill(card, 12.0, self.c.group);
        self.p.stroke(card, 12.0, 1.0, self.c.border_group);
        let thumb = Rect::new(x + 16.0, y + 16.0, tw, th);
        let mut edit = self.wallpaper_thumb(wp, thumb);

        let tx = thumb.right() + 16.0;
        let cw = card.right() - 16.0 - tx;
        let video = wp.kind == Some("video");
        let pic_error = self.tabs.wallpaper.picture.as_ref().and_then(|p| p.error.clone());
        let status = pic_error.is_some() || video;
        let col_h = 20.0 + 2.0 + if status { 16.0 } else { 0.0 } + 2.0 + 34.0;
        let mut cy = y + (h - col_h) / 2.0;
        self.p.text(if video { "Your video" } else { "Your image" }, tx, cy, cw, &ts(16.0, 600, self.c.strong, 20.0), false);
        cy += 22.0;
        if let Some(e) = pic_error {
            self.themes_status(Tone::Danger, &e, tx, cy, cw);
            cy += 16.0;
        } else if video {
            self.themes_status(Tone::Info, "Its preview shows in Discord\u{2019}s desktop app", tx, cy, cw);
            cy += 16.0;
        }
        cy += 2.0;
        let can_edit = self.tabs.wallpaper.picture.as_ref().is_some_and(|p| p.bitmap.is_some());
        let ew = self.button_w("Edit image", Some("pencil"));
        if self.button("wp-edit", "Edit image", Some("pencil"), tx, cy, false, !can_edit) {
            edit = true;
        }
        if self.wallpaper_danger_button("wp-remove", "Remove wallpaper", "trash", tx + ew + 8.0, cy, self.tabs.wallpaper.busy) && !self.data.read_only {
            wallpaper_clear_except(None);
            self.tabs.wallpaper.picture = None;
            self.wallpaper_change(|w| {
                w.enabled = false;
                w.file = None;
                w.kind = None;
            });
        }
        if edit && can_edit {
            self.tabs.wallpaper.edit = Some(Look { zoom: wp.zoom, x: wp.x, y: wp.y, rotation: wp.rotation });
            self.tabs.wallpaper.edit_open = true;
            self.tabs.wallpaper.stage_drag = None;
            self.focus = None;
        }
        h
    }

    /// Evi's danger Button with an icon
    fn wallpaper_danger_button(&mut self, id: &str, label: &str, icon: &str, x: f32, y: f32, disabled: bool) -> bool {
        let w = self.button_w(label, Some(icon));
        let r = Rect::new(x, y, w, 34.0);
        let resp = if disabled { Default::default() } else { self.hit(r) };
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let alpha = if disabled { 0.5 } else { 1.0 };
        let bg = self.c.danger.mix(Colour([0.0, 0.0, 0.0, 1.0]), 1.0 - 0.12 * hover);
        self.p.fill(r, 8.0, bg.alpha(alpha));
        let white = Colour::hex("#ffffff").alpha(alpha);
        self.icon(icon, x + 13.0, y + 9.0, 16.0, white);
        self.p.text(label, x + 13.0 + 22.0, y + 8.0, w, &ts(14.0, 500, white, 18.0), false);
        resp.clicked
    }

    /// The second Section: the switches and sliders, and More options
    fn wallpaper_settings(&mut self, wp: &Wp, x: f32, mut y: f32, w: f32) -> f32 {
        let (h, c) = self.themes_switch_row(
            "wp-show",
            "Show wallpaper",
            "Discord\u{2019}s main window turns see-through so it shows behind it. Settings and popouts stay solid unless you turn them on below.",
            wp.enabled,
            x,
            y,
            w,
        );
        if c {
            self.wallpaper_change(|v| v.enabled = !wp.enabled);
        }
        y += h + 20.0;
        let dim = Range {
            id: "wp-dim",
            label: "Dim",
            description: "How much darker the wallpaper gets, in %. Higher keeps text easier to read.",
            value: wp.dim,
            min: 0.0,
            max: 90.0,
            step: 5.0,
            unit: "%",
            markers: vec![0.0, 15.0, 30.0, 45.0, 60.0, 75.0, 90.0],
        };
        let (h, v) = self.wallpaper_range(&dim, x, y, w);
        if let Some(v) = v {
            self.wallpaper_change(|w| w.dim = v);
        }
        y += h + 20.0;
        let panels = Range {
            id: "wp-panels",
            label: "Panel opacity",
            description: "How solid Discord\u{2019}s panels stay over the wallpaper. Lower shows more of it.",
            value: wp.panels[1],
            min: 0.0,
            max: 100.0,
            step: 5.0,
            unit: "%",
            markers: quarters(0.0, 100.0),
        };
        let (h, v) = self.wallpaper_range(&panels, x, y, w);
        if let Some(v) = v {
            // panelsFor: one slider for every panel
            self.wallpaper_change(|w| {
                w.panels[0] = (v + 10.0).min(100.0);
                w.panels[1] = v;
                w.panels[2] = (v / 2.0).round();
                w.panels[3] = (v + 25.0).min(100.0);
            });
        }
        y += h + 20.0;
        let (h, c) = self.themes_switch_row(
            "wp-login",
            "Show your wallpaper on the login screen",
            "You see it when you\u{2019}re logged out or switching accounts.",
            wp.login_show,
            x,
            y,
            w,
        );
        if c {
            self.wallpaper_change(|v| v.login_show = !wp.login_show);
        }
        y += h + 20.0;
        if wp.kind == Some("video") {
            let (h, c) = self.themes_switch_row(
                "wp-battery",
                "Pause video on battery",
                "Saves power: the video holds still until you plug in.",
                wp.pause_on_battery,
                x,
                y,
                w,
            );
            if c {
                self.wallpaper_change(|v| v.pause_on_battery = !wp.pause_on_battery);
            }
            y += h + 20.0;
        }

        // More options: the disclosure, and what it folds
        let label_s = ts(14.0, 600, self.c.subtle, 18.0);
        let lw = self.p.measure("More options", &label_s).ceil();
        let dr = Rect::new(x, y, 16.0 + 6.0 + lw, 26.0);
        let resp = self.hit(dr);
        let hover = self.ease("wp-more:h", resp.hover as u8 as f32, 0.15);
        let more = self.tabs.wallpaper.more;
        let turn = self.ease("wp-more:turn", more as u8 as f32, 0.2);
        let colour = self.c.strong.mix(self.c.subtle, hover);
        self.icon_turned("chevronRight", x, y + 5.0, 16.0, colour, turn * 0.5);
        self.p.text("More options", x + 22.0, y + 4.0, lw + 4.0, &ts(14.0, 600, colour, 18.0), false);
        if resp.clicked {
            self.tabs.wallpaper.more = !more;
        }
        y += 26.0 + 20.0;

        let t = self.ease("wp-more", self.tabs.wallpaper.more as u8 as f32, 0.2);
        if t > 0.001 {
            let shown = self.tabs.wallpaper.more_h * t;
            self.p.clip(Rect::new(x - 4.0, y, w + 8.0, shown.max(0.0)));
            // Half open, nothing in it takes the mouse
            let mouse = self.mouse;
            if t < 0.999 {
                self.mouse = None;
            }
            let bottom = self.wallpaper_more(wp, x, y, w);
            self.mouse = mouse;
            self.p.unclip();
            self.tabs.wallpaper.more_h = bottom - y;
            y += shown;
        }
        y
    }

    /// What More options folds (a dl-stack: 8 apart)
    fn wallpaper_more(&mut self, wp: &Wp, x: f32, mut y: f32, w: f32) -> f32 {
        let blur = Range { id: "wp-blur", label: "Blur", description: "Softens the wallpaper, in pixels.", value: wp.blur, min: 0.0, max: 20.0, step: 1.0, unit: "px", markers: quarters(0.0, 20.0) };
        let (h, v) = self.wallpaper_range(&blur, x, y, w);
        if let Some(v) = v {
            self.wallpaper_change(|w| w.blur = v);
        }
        y += h + 8.0;
        let names = ["Server list and title bar", "Channels and members", "Chat", "Message box"];
        for (i, name) in names.iter().enumerate() {
            let id = format!("wp-panel-{}", PANEL_KEYS[i]);
            let r = Range { id: &id, label: name, description: "", value: wp.panels[i], min: 0.0, max: 100.0, step: 5.0, unit: "%", markers: quarters(0.0, 100.0) };
            let (h, v) = self.wallpaper_range(&r, x, y, w);
            if let Some(v) = v {
                self.wallpaper_change(|w| w.panels[i] = v);
            }
            y += h + 8.0;
        }
        // Panel color
        self.p.text("Panel color", x, y, w, &ts(16.0, 500, self.c.strong, 20.0), false);
        y += 20.0 + 8.0;
        y += self.p.text("What the see-through panels are tinted with.", x, y, w, &ts(14.0, 400, self.c.subtle, 18.0), true).1 + 8.0;
        let options = vec!["Your theme\u{2019}s colors".to_string(), "Black (white in light mode)".to_string()];
        if let Some(i) = self.dropdown("wp-tint", options, wp.neutral as usize, Rect::new(x, y, w, 40.0)) {
            self.wallpaper_change(|w| w.neutral = i == 1);
        }
        y += 40.0 + 8.0;
        let (h, c) = self.themes_switch_row("wp-settings", "Show behind Discord\u{2019}s settings", "User Settings and Server Settings turn see-through too.", wp.behind_settings, x, y, w);
        if c {
            self.wallpaper_change(|v| v.behind_settings = !wp.behind_settings);
        }
        y += h + 8.0;
        let (h, c) = self.themes_switch_row("wp-popouts", "Show behind popouts and menus", "Profiles, menus, dialogs and the soundboard turn see-through too.", wp.behind_popouts, x, y, w);
        if c {
            self.wallpaper_change(|v| v.behind_popouts = !wp.behind_popouts);
        }
        y += h + 8.0;
        if wp.behind_popouts {
            let r = Range { id: "wp-panel-popouts", label: "Popouts and menus", description: "", value: wp.panels[4], min: 0.0, max: 100.0, step: 5.0, unit: "%", markers: quarters(0.0, 100.0) };
            let (h, v) = self.wallpaper_range(&r, x, y, w);
            if let Some(v) = v {
                self.wallpaper_change(|w| w.panels[4] = v);
            }
            y += h + 8.0;
        }
        if wp.login_show {
            let r = Range { id: "wp-login-box", label: "Login box opacity", description: "", value: wp.login_box, min: 0.0, max: 100.0, step: 5.0, unit: "%", markers: quarters(0.0, 100.0) };
            let (h, v) = self.wallpaper_range(&r, x, y, w);
            if let Some(v) = v {
                self.wallpaper_change(|w| w.login_box = v);
            }
            y += h + 8.0;
            let r = Range { id: "wp-login-blur", label: "Login box blur", description: "", value: wp.login_blur, min: 0.0, max: 20.0, step: 1.0, unit: "px", markers: quarters(0.0, 20.0) };
            let (h, v) = self.wallpaper_range(&r, x, y, w);
            if let Some(v) = v {
                self.wallpaper_change(|w| w.login_blur = v);
            }
            y += h + 8.0;
            let (h, c) = self.themes_switch_row("wp-login-art", "Hide Discord\u{2019}s artwork", "Removes the illustrations Discord draws behind the login box.", wp.login_hide_art, x, y, w);
            if c {
                self.wallpaper_change(|v| v.login_hide_art = !wp.login_hide_art);
            }
            y += h + 8.0;
        }
        if self.button("wp-reset", "Reset to defaults", Some("refresh"), x, y, false, false) {
            let d = wp.reset();
            self.wallpaper_change(|w| *w = d);
        }
        y + 34.0
    }

    /// A labelled slider like Discord's: the label and description, then the track with its marks.
    /// Returns (height, the value to save once a drag or click ends).
    fn wallpaper_range(&mut self, r: &Range, x: f32, y: f32, w: f32) -> (f32, Option<f32>) {
        let mut h = self.p.text(r.label, x, y, w, &ts(16.0, 500, self.c.strong, 20.0), true).1;
        if !r.description.is_empty() {
            h += 8.0;
            h += self.p.text(r.description, x, y + h, w, &ts(14.0, 400, self.c.subtle, 18.0), true).1;
        }
        h += 8.0;
        let (sh, v) = self.wallpaper_slider(r, x, y + h, w);
        (h + sh, v)
    }

    fn wallpaper_slider(&mut self, r: &Range, x: f32, y: f32, w: f32) -> (f32, Option<f32>) {
        let pad = 10.0;
        let (bx, bw) = (x + pad, w - 2.0 * pad);
        let area = Rect::new(x, y, w, 44.0);
        let snap = |v: f32| ((v / r.step).round() * r.step).clamp(r.min, r.max);
        let at = |mx: f32| snap(r.min + ((mx - bx) / bw).clamp(0.0, 1.0) * (r.max - r.min));
        let resp = self.hit(area);
        let mut commit = None;
        let dragging = self.tabs.wallpaper.drag.as_ref().is_some_and(|d| d.0 == r.id);
        if self.pressed && area.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some() {
            self.tabs.wallpaper.drag = Some((r.id.to_string(), at(self.press_at.0)));
        } else if dragging && self.down {
            if let Some((mx, _)) = self.mouse {
                self.tabs.wallpaper.drag = Some((r.id.to_string(), at(mx)));
            }
        }
        let live = self.tabs.wallpaper.drag.as_ref().filter(|d| d.0 == r.id).map(|d| d.1);
        if live.is_some() && (self.released || !self.down) {
            let v = live.unwrap_or(r.value);
            self.tabs.wallpaper.drag = None;
            self.clicked_any = true;
            if v != r.value {
                commit = Some(v);
            }
        }
        let value = live.unwrap_or(r.value);
        let frac = ((value - r.min) / (r.max - r.min)).clamp(0.0, 1.0);
        let shown = self.ease(&format!("{}:v", r.id), frac, 0.08);

        // Marks: the value above, a tick down through the bar
        let label = |v: f32| format!("{}{}", ((v / r.step).round() * r.step) as i64, r.unit);
        for &m in &r.markers {
            let mx = bx + (m - r.min) / (r.max - r.min) * bw;
            let s = ts(12.0, 500, if (m - value).abs() < 0.01 { self.c.strong } else { self.c.muted }, 16.0);
            let text = label(m);
            let tw = self.p.measure(&text, &s);
            let lx = (mx - tw / 2.0).clamp(x, x + w - tw);
            self.p.text(&text, lx, y, tw + 2.0, &s, false);
            self.p.fill(Rect::new(mx - 0.5, y + 18.0, 1.0, 22.0), 0.0, self.c.control);
        }
        let bar = Rect::new(bx, y + 24.0, bw, 8.0);
        self.p.fill(bar, 4.0, self.c.emphasis);
        self.p.fill(Rect::new(bx, bar.y, (bw * shown).max(8.0), 8.0), 4.0, self.c.brand);
        // The grabber, and its value while it's held or hovered
        let gx = bx + bw * shown;
        let grab = Rect::new(gx - 5.0, y + 16.0, 10.0, 24.0);
        self.p.fill(Rect::new(grab.x, grab.y + 1.0, grab.w, grab.h), 3.0, Colour([0.0, 0.0, 0.0, 0.18]));
        self.p.fill(grab, 3.0, Colour::hex("#ffffff"));
        self.p.stroke(grab, 3.0, 1.0, Colour([0.0, 0.0, 0.0, 0.12]));
        // Its value shows while the grabber is hovered or held
        let near = resp.hover && self.mouse.is_some_and(|(mx, _)| (mx - gx).abs() <= 10.0);
        let tip = self.ease(&format!("{}:tip", r.id), (near || live.is_some()) as u8 as f32, 0.15);
        if tip > 0.01 {
            let text = label(value);
            let s = ts(14.0, 600, self.c.strong.alpha(tip), 18.0);
            let tw = self.p.measure(&text, &s).ceil();
            let tr = Rect::new(gx - (tw + 16.0) / 2.0, y - 34.0 + 4.0 * (1.0 - tip), tw + 16.0, 30.0);
            self.p.fill(tr, 8.0, self.c.popout.alpha(tip));
            self.p.stroke(tr, 8.0, 1.0, self.c.popout_border.alpha(tip));
            self.p.text(&text, tr.x + 8.0, tr.y + 6.0, tw + 2.0, &s, false);
        }
        (44.0, commit)
    }

    /// Edit Image, like Discord's: drag to move, scroll or the slider to zoom, rotate, then Apply
    fn wallpaper_edit_dialog(&mut self, wp: &Wp) {
        let Some(mut look) = self.tabs.wallpaper.edit else { return };
        let open = self.tabs.wallpaper.edit_open;
        let body_h = 320.0 + 12.0 + 16.0 + 12.0 + 32.0 + 12.0 + 8.0 + 34.0;
        let Some((card, bx, by)) = self.themes_dialog_begin("wp-edit", open, 560.0, body_h, "Edit Image") else {
            self.tabs.wallpaper.edit = None;
            self.tabs.wallpaper.stage_drag = None;
            return;
        };
        let bw = card.w - 48.0;
        let stage = Rect::new(bx, by, bw, 320.0);
        let aspect = self.wallpaper_aspect();
        let fw = (stage.w - EDGE * 2.0).min((stage.h - EDGE * 2.0) * aspect).max(1.0);
        let frame = Rect::new((stage.x + (stage.w - fw) / 2.0).round(), (stage.y + (stage.h - fw / aspect) / 2.0).round(), fw.round(), (fw / aspect).round());
        let natural = self.tabs.wallpaper.picture.as_ref().map_or((16.0, 9.0), |p| p.natural);

        // Drag moves it the way it looks like it moves: % of the room it has, per px
        let per = |l: Look| {
            let (_, _, w, h) = image_rect(frame.w, frame.h, natural.0, natural.1, l);
            let room = |b: f32, c: f32| if (b - c).abs() < 1.0 { 0.0 } else { 100.0 / (b - c) };
            (room(frame.w, w), room(frame.h, h))
        };
        let sresp = self.hit(stage);
        if self.pressed && stage.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some() {
            self.tabs.wallpaper.stage_drag = Some((self.press_at.0, self.press_at.1, look));
        }
        if let Some((px, py, start)) = self.tabs.wallpaper.stage_drag {
            if self.down || self.released {
                if let Some((mx, my)) = self.mouse {
                    let (kx, ky) = per(start);
                    look.x = (start.x + (mx - px) * kx).round().clamp(0.0, 100.0);
                    look.y = (start.y + (my - py) * ky).round().clamp(0.0, 100.0);
                }
            }
            if !self.down {
                self.tabs.wallpaper.stage_drag = None;
                self.clicked_any = true;
            }
        }
        if sresp.hover && self.input.wheel != 0.0 {
            let notches = (self.input.wheel / 120.0).round().clamp(-5.0, 5.0);
            let notches = if notches == 0.0 { self.input.wheel.signum() } else { notches };
            look.zoom = (look.zoom + notches * 10.0).round().clamp(ZOOM_MIN, ZOOM_MAX);
        }

        // The stage: the picture, everything outside the window dimmed, the window outlined
        self.wallpaper_clip(stage, 8.0);
        self.p.fill(stage, 0.0, self.c.emphasis);
        self.wallpaper_draw_placed(frame, look);
        let shade = Colour([0.0, 0.0, 0.0, 0.6]);
        self.p.fill(Rect::new(stage.x, stage.y, stage.w, frame.y - stage.y), 0.0, shade);
        self.p.fill(Rect::new(stage.x, frame.bottom(), stage.w, stage.bottom() - frame.bottom()), 0.0, shade);
        self.p.fill(Rect::new(stage.x, frame.y, frame.x - stage.x, frame.h), 0.0, shade);
        self.p.fill(Rect::new(frame.right(), frame.y, stage.right() - frame.right(), frame.h), 0.0, shade);
        self.wallpaper_unclip();
        self.p.stroke(Rect::new(frame.x - 2.0, frame.y - 2.0, frame.w + 4.0, frame.h + 4.0), 0.0, 2.0, Colour::hex("#ffffff"));
        let mut y = by + 320.0 + 12.0;
        self.p.text(
            "Drag to move it, scroll or use the slider to zoom. The bright part is what shows behind Discord.",
            bx,
            y,
            bw,
            &ts(12.0, 400, self.c.muted, 16.0),
            false,
        );
        y += 16.0 + 12.0;

        // Zoom and rotate, centred
        let row_w = 14.0 + 12.0 + 180.0 + 12.0 + 22.0 + 16.0 + 32.0;
        let mut cx = bx + (bw - row_w) / 2.0;
        self.icon("image", cx, y + 9.0, 14.0, self.c.interactive);
        cx += 14.0 + 12.0;
        let track = Rect::new(cx, y + 13.0, 180.0, 6.0);
        let zarea = Rect::new(cx - 8.0, y, 196.0, 32.0);
        let zresp = self.hit(zarea);
        let zoom_drag = self.tabs.wallpaper.drag.as_ref().is_some_and(|d| d.0 == "wp-zoom");
        let zoom_at = |mx: f32| (ZOOM_MIN + ((mx - track.x) / track.w).clamp(0.0, 1.0) * (ZOOM_MAX - ZOOM_MIN)).round();
        if self.pressed && zarea.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some() {
            self.tabs.wallpaper.drag = Some(("wp-zoom".into(), 0.0));
            look.zoom = zoom_at(self.press_at.0);
        } else if zoom_drag && self.down {
            if let Some((mx, _)) = self.mouse {
                look.zoom = zoom_at(mx);
            }
        }
        if zoom_drag && !self.down {
            self.tabs.wallpaper.drag = None;
            self.clicked_any = true;
        }
        let _ = zresp;
        let f = (look.zoom - ZOOM_MIN) / (ZOOM_MAX - ZOOM_MIN);
        self.p.fill(track, 3.0, self.c.emphasis);
        self.p.fill(Rect::new(track.x, track.y, (track.w * f).max(6.0), track.h), 3.0, self.c.brand);
        let kx = track.x + track.w * f;
        self.p.circle(kx, track.y + 3.0 + 1.0, 8.0, Colour([0.0, 0.0, 0.0, 0.3]));
        self.p.circle(kx, track.y + 3.0, 8.0, Colour::hex("#ffffff"));
        cx += 180.0 + 12.0;
        self.icon("image", cx, y + 5.0, 22.0, self.c.interactive);
        cx += 22.0 + 16.0;
        if self.icon_button("wp-rotate", "rotate", cx, y) {
            look.rotation = (look.rotation + 90.0) % 360.0;
        }
        y += 32.0 + 12.0 + 8.0;

        // Footer: Reset, then Cancel and Apply at the right
        let link = Colour::hex("#00a8fc");
        let rs = ts(14.0, 500, link, 18.0);
        let rw = self.p.measure("Reset", &rs).ceil();
        let rr = Rect::new(bx, y + 8.0, rw, 18.0);
        let rresp = self.hit(rr);
        self.p.text("Reset", bx, y + 8.0, rw + 2.0, &rs, false);
        if rresp.hover {
            self.p.fill(Rect::new(bx, y + 8.0 + 16.0, rw, 1.0), 0.0, link);
        }
        if rresp.clicked {
            look = Look { zoom: 100.0, x: 50.0, y: 50.0, rotation: 0.0 };
        }
        let aw = self.button_w("Apply", None);
        let cw = self.button_w("Cancel", None);
        let mut close = false;
        if self.button("wp-edit-apply", "Apply", None, bx + bw - aw, y, true, false) {
            if look != (Look { zoom: wp.zoom, x: wp.x, y: wp.y, rotation: wp.rotation }) {
                self.wallpaper_change(|w| {
                    w.zoom = look.zoom;
                    w.x = look.x;
                    w.y = look.y;
                    w.rotation = look.rotation;
                });
            }
            close = true;
        }
        if self.button("wp-edit-cancel", "Cancel", None, bx + bw - aw - 8.0 - cw, y, false, false) {
            close = true;
        }
        if self.tabs.wallpaper.edit.is_some() {
            self.tabs.wallpaper.edit = Some(look);
        }
        let dragging = self.tabs.wallpaper.stage_drag.is_some() || self.tabs.wallpaper.drag.is_some();
        if (self.themes_dialog_end(card) && !dragging) || close {
            self.tabs.wallpaper.edit_open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_like_evi() {
        let w = Wp::from(Some(&json!({ "file": "a.PNG", "zoom": 999, "dim": 33.4, "rotation": 45, "panels": { "chat": -5 } })));
        assert_eq!((w.kind, w.zoom, w.dim, w.rotation, w.panels[2], w.panels[0]), (Some("image"), 400.0, 33.0, 0.0, 0.0, 35.0));
        let w = Wp::from(Some(&json!({ "file": "a.exe" })));
        assert!(w.file.is_none());
        let back = Wp::from(Some(&w.to_value()));
        assert_eq!(back, w);
    }

    #[test]
    fn image_rect_covers() {
        let (l, t, w, h) = image_rect(160.0, 100.0, 1000.0, 1000.0, Look { zoom: 100.0, x: 50.0, y: 50.0, rotation: 0.0 });
        assert_eq!((l, w, h), (0.0, 160.0, 160.0));
        assert_eq!(t, -30.0);
    }
}
