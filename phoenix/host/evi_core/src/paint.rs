//! Drawing for Evi's pages: Direct2D shapes and DirectWrite text in gg sans (read straight from
//! Phoenix's image, where Discord embeds it), in Phoenix's own colours. Coordinates are CSS pixels:
//! the target bitmap's DPI carries Phoenix's display scale and zoom.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows::core::{w, Interface, HSTRING};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

#[path = "../../pages/src/fonts.rs"]
#[allow(dead_code)]
mod fonts;
#[path = "../../launcher/src/mana.rs"]
#[allow(dead_code)]
mod mana;

use crate::scan::Image;

mod glyphs;
pub mod rich;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

/// Straight (non-premultiplied) RGBA, 0..1
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colour(pub [f32; 4]);

impl Colour {
    pub const TRANSPARENT: Colour = Colour([0.0; 4]);
    pub fn hex(s: &str) -> Colour {
        let s = s.trim_start_matches('#');
        let v = |i: usize| u8::from_str_radix(s.get(i..i + 2).unwrap_or("ff"), 16).unwrap_or(255) as f32 / 255.0;
        Colour([v(0), v(2), v(4), if s.len() >= 8 { v(6) } else { 1.0 }])
    }
    pub fn alpha(self, a: f32) -> Colour {
        Colour([self.0[0], self.0[1], self.0[2], self.0[3] * a])
    }
    /// `self` blended over `other` at `t` (0 = other, 1 = self)
    pub fn mix(self, other: Colour, t: f32) -> Colour {
        let m = |i: usize| other.0[i] + (self.0[i] - other.0[i]) * t;
        Colour([m(0), m(1), m(2), m(3)])
    }
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0[0], g: self.0[1], b: self.0[2], a: self.0[3] }
    }
}

/// Phoenix's colour tokens (Discord's CSS variable names) for the theme in use.
#[derive(Clone, Default)]
pub struct Tokens(HashMap<String, Colour>);

impl Tokens {
    pub fn get(&self, name: &str) -> Colour {
        self.0.get(name).copied().unwrap_or(Colour([1.0, 0.0, 1.0, 1.0]))
    }
    pub fn maybe(&self, name: &str) -> Option<Colour> {
        self.0.get(name).copied()
    }

    pub fn or(&self, name: &str, fallback: &str) -> Colour {
        self.0.get(name).copied().unwrap_or_else(|| self.get(fallback))
    }
}

/// The theme Phoenix draws its settings in (frame.rs saw it): its place in `mana::THEME_IDS`, plus 1
static DRAWN: AtomicUsize = AtomicUsize::new(0);
/// The colours of Evi's pages are to be read again
static STALE: AtomicBool = AtomicBool::new(false);

/// Phoenix draws its settings in this theme (its place in `mana::THEME_IDS`)
pub fn theme_drawn(theme: usize) {
    if DRAWN.swap(theme + 1, Ordering::AcqRel) != theme + 1 {
        recolour();
    }
}
pub fn drawn_theme() -> Option<usize> {
    DRAWN.load(Ordering::Acquire).checked_sub(1)
}
/// Phoenix's theme or its colours changed: Evi's pages take them with their next frame
pub fn recolour() {
    STALE.store(true, Ordering::Release);
    crate::render::wake();
}
pub fn stale() -> bool {
    STALE.swap(false, Ordering::AcqRel)
}

/// Phoenix's appearance: its theme, as it draws it (`theme_drawn`) or, until settings was open once,
/// as it synced it for its dark mode (which isn't always the one it shows), and its zoom.
pub fn appearance() -> (String, f32) {
    // Phoenix's settings are in its data folder (`Discord-PhoenixData` for %LOCALAPPDATA%\Discord),
    // as Message Logger's cache is; older builds kept them in `Discord\phoenix`. Without them Evi
    // drew in plain dark at 100% next to a midnight Phoenix at 90%
    let local = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let text = [crate::messages::data_dir(), Some(local.join("Discord-PhoenixData")), Some(local.join(r"Discord\phoenix"))]
        .into_iter()
        .flatten()
        .find_map(|d| std::fs::read_to_string(d.join(r"electron-sync\synced.json")).ok())
        .unwrap_or_default()
        .replace('\\', "");
    let after = |key: &str| text.find(key).map(|i| &text[i + key.len()..]);
    let theme = after("mode_themes\":")
        .and_then(|s| s.find("\"dark\":\"").map(|i| &s[i + 8..]))
        .and_then(|s| s.split('"').next())
        .filter(|t| mana::THEME_IDS.contains(t))
        .unwrap_or("dark");
    let theme = drawn_theme().map_or(theme, |t| mana::THEME_IDS[t]).to_string();
    let zoom = after("appearance.zoom\":")
        .map(|s| s.trim_start_matches([' ', '"']))
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit() && c != '.').next())
        .and_then(|z| z.parse::<f32>().ok())
        .filter(|z| (50.0..=200.0).contains(z))
        .map_or(1.0, |z| z / 100.0);
    (theme, zoom)
}

/// The colours Phoenix runs with: its embedded token JSON as it is in memory, so with the theme the
/// launcher applied before Phoenix started.
pub fn tokens(img: &Image, theme: &str) -> Tokens {
    let mut out = HashMap::new();
    if let Some(start) = img.find_rdata(b"{\n  \"name\": \"Mana\"") {
        let bytes = unsafe { std::slice::from_raw_parts(start as *const u8, 1 << 20) };
        let end = bytes.windows(2).position(|w| w == b"\n}").map_or(bytes.len(), |e| e + 2);
        let json = mana::ManaJson { file_offset: 0, bytes: bytes[..end].to_vec() };
        if let Some(m) = json.colours().get(theme) {
            for (k, v) in m {
                out.insert(k.clone(), Colour::hex(v));
            }
        }
    }
    // Evi's pages stay solid over a wallpaper, like settings around them
    for (k, v) in crate::colours::solid(theme) {
        out.insert(k, Colour::hex(&format!("{v:08x}")));
    }
    Tokens(out)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Font {
    Sans,
    Mono,
}

pub struct TextStyle {
    pub size: f32,
    pub weight: u16,
    pub font: Font,
    pub colour: Colour,
    /// Line height in px (0: the font's own)
    pub line: f32,
}

impl TextStyle {
    pub fn new(size: f32, weight: u16, colour: Colour) -> TextStyle {
        TextStyle { size, weight, font: Font::Sans, colour, line: 0.0 }
    }
    pub fn mono(mut self) -> TextStyle {
        self.font = Font::Mono;
        self
    }
    pub fn line(mut self, line: f32) -> TextStyle {
        self.line = line;
        self
    }
}

pub struct Painter {
    pub ctx: ID2D1DeviceContext,
    pub d2d: ID2D1Factory1,
    dwrite: IDWriteFactory5,
    collection: Option<IDWriteFontCollection1>,
    brush: ID2D1SolidColorBrush,
    families: Option<[String; 2]>,
    formats: RefCell<HashMap<(u32, u16, Font), IDWriteTextFormat>>,
    naturals: RefCell<HashMap<(u32, u16, Font), (f32, f32)>>,
    /// Of plugins' own designs: which fonts take what Discord's doesn't have
    fallback: Option<IDWriteFontFallback>,
    ascents: RefCell<HashMap<(u16, Font), (f32, f32)>>,
    glyphs: RefCell<glyphs::Glyphs>,
    shadows: RefCell<Vec<([u32; 8], ID2D1Effect)>>,
    shapes: RefCell<HashMap<String, Option<std::rc::Rc<rich::Shape>>>>,
    /// A transform under everything drawn (the whole page following Phoenix's settings animation);
    /// widgets set theirs through `set_transform`, which keeps it
    pub base: std::cell::Cell<windows::Foundation::Numerics::Matrix3x2>,
}

/// Where a painter drew before `turn_to`
pub struct Turned {
    target: Option<ID2D1Image>,
    base: windows::Foundation::Numerics::Matrix3x2,
}

impl Painter {
    pub unsafe fn new(img: &Image, dxgi: &IDXGIDevice) -> windows::core::Result<Painter> {
        let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let device = d2d.CreateDevice(dxgi)?;
        let ctx = device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let dwrite: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let brush = ctx.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }, None)?;
        let collection = Self::fonts(img, &dwrite).map_err(|e| crate::log(&format!("pages: fonts: {e}"))).ok();
        let fallback = rich::fallback(&dwrite).map_err(|e| crate::log(&format!("pages: font fallback: {e}"))).ok();
        Ok(Painter { ctx, d2d, dwrite, collection, brush, families: None, formats: RefCell::new(HashMap::new()), naturals: RefCell::new(HashMap::new()), fallback, ascents: Default::default(), glyphs: Default::default(), shadows: Default::default(), shapes: Default::default(), base: std::cell::Cell::new(windows::Foundation::Numerics::Matrix3x2::identity()) })
    }

    /// gg sans and gg mono, straight from Phoenix's image (no copy: the image stays mapped).
    unsafe fn fonts(img: &Image, dwrite: &IDWriteFactory5) -> windows::core::Result<IDWriteFontCollection1> {
        let loader = dwrite.CreateInMemoryFontFileLoader()?;
        dwrite.RegisterFontFileLoader(&loader)?;
        let builder = dwrite.CreateFontSetBuilder()?;
        // Where the fonts are (offset, size), kept per Phoenix build (scans.rs): finding them reads
        // all of Phoenix's data. The key's number goes up whenever fonts::scan changes
        let base = img.base;
        let sfnt = |o: u64| img.contains(base + o as usize) && {
            let h = std::slice::from_raw_parts((base + o as usize) as *const u8, 4);
            h == [0, 1, 0, 0] || h == b"OTTO"
        };
        let found = crate::scans::get(
            img.id,
            "fonts2",
            |v| v.len() % 2 == 0 && v.chunks(2).all(|c| sfnt(c[0]) && img.contains(base + (c[0] + c[1]) as usize - 1)),
            || {
                let mut out = Vec::new();
                for (start, len) in img.data_sections() {
                    let bytes = std::slice::from_raw_parts(start as *const u8, len);
                    for (_, at, size) in fonts::scan(bytes) {
                        out.extend([(start + at - base) as u64, size as u64]);
                    }
                }
                out
            },
        );
        let mut n = 0;
        for c in found.chunks(2) {
            let file = loader.CreateInMemoryFontFileReference(dwrite, (base + c[0] as usize) as *const _, c[1] as u32, None)?;
            builder.AddFontFile(&file)?;
            n += 1;
        }
        crate::log(&format!("pages: {n} of Discord's fonts loaded from Phoenix"));
        let set = builder.CreateFontSet()?;
        let collection = dwrite.CreateFontCollectionFromFontSet(&set)?;
        let mut names = Vec::new();
        for i in 0..collection.GetFontFamilyCount() {
            if let Ok(names_i) = collection.GetFontFamily(i).and_then(|f| f.GetFamilyNames()) {
                let mut buf = [0u16; 64];
                if names_i.GetString(0, &mut buf).is_ok() {
                    names.push(String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)]));
                }
            }
        }
        crate::log(&format!("pages: font families: {}", names.join(", ")));
        Ok(collection)
    }

    pub(crate) fn set_families(&mut self, families: Option<[String; 2]>) {
        if self.families != families {
            self.families = families;
            self.formats.get_mut().clear();
            self.naturals.get_mut().clear();
            self.ascents.get_mut().clear();
        }
    }

    fn format(&self, s: &TextStyle) -> IDWriteTextFormat {
        let key = ((s.size * 100.0) as u32, s.weight, s.font);
        if let Some(f) = self.formats.borrow().get(&key) {
            return f.clone();
        }
        let (family, collection) = if let Some([main, mono]) = &self.families {
            (if s.font == Font::Sans { main.as_str() } else { mono.as_str() }, None)
        } else if let Some(fonts) = &self.collection {
            (if s.font == Font::Sans { "gg sans" } else { "gg sans mono" }, fonts.cast::<IDWriteFontCollection>().ok())
        } else {
            (if s.font == Font::Sans { "Segoe UI" } else { "Consolas" }, None)
        };
        let family = HSTRING::from(family);
        let f = unsafe {
            self.dwrite
                .CreateTextFormat(
                    &family,
                    collection.as_ref(),
                    DWRITE_FONT_WEIGHT(s.weight as i32),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    s.size,
                    w!("en-us"),
                )
                .unwrap()
        };
        self.formats.borrow_mut().insert(key, f.clone());
        f
    }

    /// The format's own line: (height, baseline), for placing text in a CSS line box.
    fn natural(&self, s: &TextStyle) -> (f32, f32) {
        let key = ((s.size * 100.0) as u32, s.weight, s.font);
        if let Some(v) = self.naturals.borrow().get(&key) {
            return *v;
        }
        let v = unsafe {
            let utf16: Vec<u16> = "Hg".encode_utf16().collect();
            let layout = self.dwrite.CreateTextLayout(&utf16, &self.format(s), 1000.0, 1000.0).unwrap();
            let mut lines = [DWRITE_LINE_METRICS::default(); 1];
            let mut n = 0;
            let _ = layout.GetLineMetrics(Some(&mut lines), &mut n);
            (lines[0].height, lines[0].baseline)
        };
        self.naturals.borrow_mut().insert(key, v);
        v
    }

    /// Lays out `text` in a `max_w` x `max_h` box. With a line height, lines are spaced as CSS
    /// spaces them (the glyphs centred in each line box). Text that doesn't fit ends in an ellipsis.
    pub fn layout_box(&self, text: &str, s: &TextStyle, max_w: f32, max_h: f32, wrap: bool) -> (IDWriteTextLayout, f32, f32) {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let layout = self.dwrite.CreateTextLayout(&utf16, &self.format(s), max_w.max(1.0), max_h.max(1.0)).unwrap();
            let _ = layout.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP });
            if let Ok(sign) = self.dwrite.CreateEllipsisTrimmingSign(&self.format(s)) {
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                let _ = layout.SetTrimming(&trim, &sign);
            }
            if s.line > 0.0 {
                let (h, b) = self.natural(s);
                let _ = layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, s.line, (s.line - h) / 2.0 + b);
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            (layout, m.widthIncludingTrailingWhitespace.min(max_w), m.height.min(max_h))
        }
    }

    pub fn layout(&self, text: &str, s: &TextStyle, max_w: f32, wrap: bool) -> (IDWriteTextLayout, f32, f32) {
        self.layout_box(text, s, max_w, 10_000.0, wrap)
    }

    pub fn measure(&self, text: &str, s: &TextStyle) -> f32 {
        self.layout(text, s, 10_000.0, false).1
    }

    /// Draws text with its top-left at (x, y); returns (width, height).
    pub fn text(&self, text: &str, x: f32, y: f32, max_w: f32, s: &TextStyle, wrap: bool) -> (f32, f32) {
        self.text_box(text, x, y, max_w, 10_000.0, s, wrap)
    }

    /// At most `lines` lines, the last cut with an ellipsis (CSS line-clamp)
    pub fn text_lines(&self, text: &str, x: f32, y: f32, max_w: f32, s: &TextStyle, lines: usize) -> (f32, f32) {
        let line = if s.line > 0.0 { s.line } else { self.natural(s).0 };
        self.text_box(text, x, y, max_w, line * lines as f32 + 0.5, s, true)
    }

    pub fn text_box(&self, text: &str, x: f32, y: f32, max_w: f32, max_h: f32, s: &TextStyle, wrap: bool) -> (f32, f32) {
        let (layout, w, h) = self.layout_box(text, s, max_w, max_h, wrap);
        unsafe {
            self.brush.SetColor(&s.colour.d2d());
            self.ctx.DrawTextLayout(D2D_POINT_2F { x, y }, &layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
        (w, h)
    }

    pub fn draw_layout(&self, layout: &IDWriteTextLayout, x: f32, y: f32, c: Colour) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.ctx.DrawTextLayout(D2D_POINT_2F { x, y }, layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Colour) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            if radius > 0.0 {
                self.ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, &self.brush);
            } else {
                self.ctx.FillRectangle(&r.d2d(), &self.brush);
            }
        }
    }

    pub fn stroke(&self, r: Rect, radius: f32, width: f32, c: Colour) {
        let r = r.inset(width / 2.0, width / 2.0);
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.ctx.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, &self.brush, width, None);
        }
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: Colour) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.ctx.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r, radiusY: r }, &self.brush);
        }
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: Colour) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.ctx.DrawLine(D2D_POINT_2F { x: x0, y: y0 }, D2D_POINT_2F { x: x1, y: y1 }, &self.brush, width, None);
        }
    }

    /// One of Evi's icons (icons.rs, 24x24 SVG paths) scaled to `size` at (x, y).
    pub fn icon(&self, name: &str, x: f32, y: f32, size: f32, c: Colour) {
        let Some((even_odd, paths)) = crate::icons::get(name) else { return };
        for path in paths {
            self.path(path, even_odd, x, y, size, c);
        }
    }

    pub fn path(&self, path: &str, even_odd: bool, x: f32, y: f32, size: f32, c: Colour) {
        unsafe {
            let Ok(geo) = self.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            crate::svgpath::build(path, &sink, x, y, size / 24.0, even_odd);
            let _ = sink.Close();
            self.brush.SetColor(&c.d2d());
            self.ctx.FillGeometry(&geo, &self.brush, None);
        }
    }

    pub fn clip(&self, r: Rect) {
        unsafe { self.ctx.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) }
    }

    pub fn unclip(&self) {
        unsafe { self.ctx.PopAxisAlignedClip() }
    }

    /// Starts a frame on `swapchain`'s back buffer at `dpi` (96 × display scale × Phoenix's zoom).
    pub unsafe fn begin(&self, swapchain: &IDXGISwapChain1, dpi: f32) -> windows::core::Result<()> {
        let surface: IDXGISurface = swapchain.GetBuffer(0)?;
        self.begin_surface(&surface, dpi)
    }

    pub unsafe fn begin_surface(&self, surface: &IDXGISurface, dpi: f32) -> windows::core::Result<()> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let bitmap = self.ctx.CreateBitmapFromDxgiSurface(surface, Some(&props))?;
        self.ctx.SetTarget(&bitmap);
        // The context's own DPI is what scales drawing (a target bitmap's DPI doesn't change it)
        self.ctx.SetDpi(dpi, dpi);
        self.ctx.BeginDraw();
        self.ctx.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
        Ok(())
    }

    /// A widget's own transform (identity to undo it), on top of `base`
    pub fn set_transform(&self, m: &windows::Foundation::Numerics::Matrix3x2) {
        unsafe { self.ctx.SetTransform(&(*m * self.base.get())) }
    }

    /// A bitmap of `texture` to draw onto
    pub unsafe fn bitmap_of(&self, texture: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D, dpi: f32) -> windows::core::Result<ID2D1Bitmap1> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        self.ctx.CreateBitmapFromDxgiSurface(&windows::core::Interface::cast::<IDXGISurface>(texture)?, Some(&props))
    }

    /// Between `begin` and `end`: drawing goes onto `bitmap`, with (x, y) at its corner, until `turn_back`
    pub fn turn_to(&self, bitmap: &ID2D1Bitmap1, x: f32, y: f32) -> Turned {
        use windows::Foundation::Numerics::Matrix3x2;
        let base = self.base.replace(Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: -x, M32: -y });
        let target = unsafe {
            let target = self.ctx.GetTarget().ok();
            self.ctx.SetTarget(bitmap);
            self.ctx.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            target
        };
        self.set_transform(&Matrix3x2::identity());
        Turned { target, base }
    }

    pub fn turn_back(&self, was: Turned) {
        unsafe { self.ctx.SetTarget(was.target.as_ref()) };
        self.base.set(was.base);
        self.set_transform(&windows::Foundation::Numerics::Matrix3x2::identity());
    }

    pub unsafe fn end(&self) -> windows::core::Result<()> {
        let r = self.ctx.EndDraw(None, None);
        self.ctx.SetTarget(None);
        r
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D11::*;

    pub(crate) unsafe fn target(dev: &ID3D11Device) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 640,
            Height: 400,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let mut tex = None;
        dev.CreateTexture2D(&desc, None, Some(&mut tex)).unwrap();
        tex.unwrap()
    }

    /// Cards, icons and a switch, as the Plugins page has them
    unsafe fn page(p: &Painter, tex: &ID3D11Texture2D) {
        p.begin_surface(&tex.cast().unwrap(), 120.0).unwrap();
        for i in 0..6 {
            let r = Rect::new(8.0 + (i % 2) as f32 * 250.0, 8.0 + (i / 2) as f32 * 100.0, 240.0, 90.0);
            p.fill(r, 12.0, Colour([1.0, 1.0, 1.0, 0.1]));
            p.stroke(r, 12.0, 1.0, Colour([1.0, 1.0, 1.0, 0.2]));
            p.icon("close", r.x + 180.0, r.y + 60.0, 20.0, Colour([1.0, 1.0, 1.0, 0.7]));
            p.circle(r.x + 200.0, r.y + 20.0, 9.0, Colour([1.0, 1.0, 1.0, 1.0]));
        }
        p.end().unwrap();
    }

    pub(crate) unsafe fn pixels(dev: &ID3D11Device, tex: &ID3D11Texture2D) -> Vec<u8> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut copy = None;
        dev.CreateTexture2D(&desc, None, Some(&mut copy)).unwrap();
        let (copy, ctx) = (copy.unwrap(), dev.GetImmediateContext().unwrap());
        ctx.CopyResource(&copy, tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
        let mut out = Vec::new();
        for y in 0..desc.Height {
            out.extend_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), desc.Width as usize * 4));
        }
        ctx.Unmap(&copy, 0);
        out
    }

    /// How many of `frames` frames of the page come out wrong while a wallpaper is drawn on `back`
    unsafe fn wrong_frames(dev: &ID3D11Device, back: ID3D11Device, frames: usize) -> usize {
        let img = Image::current().unwrap();
        let p = Painter::new(&img, &dev.cast().unwrap()).unwrap();
        let tex = target(dev);
        page(&p, &tex);
        let right = pixels(dev, &tex);
        let stop = AtomicBool::new(false);
        let back = std::sync::Mutex::new(Some(SendDevice(back)));
        std::thread::scope(|s| {
            s.spawn(|| {
                let SendDevice(back) = back.lock().unwrap().take().unwrap();
                let p = Painter::new(&Image::current().unwrap(), &back.cast().unwrap()).unwrap();
                let tex = target(&back);
                while !stop.load(Ordering::Relaxed) {
                    let _ = p.begin_surface(&tex.cast().unwrap(), 96.0);
                    p.fill(Rect::new(0.0, 0.0, 640.0, 400.0), 0.0, Colour([0.1, 0.1, 0.1, 1.0]));
                    let _ = p.end();
                }
            });
            // Also when a check below fails, or the scope would wait for the other thread forever
            struct Stop<'a>(&'a AtomicBool);
            impl Drop for Stop<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Relaxed);
                }
            }
            let _stop = Stop(&stop);
            let mut wrong = 0;
            for _ in 0..frames {
                page(&p, &tex);
                // Rarely (1 frame in 18,000) one edge pixel is a shade off for a single frame, also with
                // two devices. The damage this looks for is whole shapes: hundreds of pixels and more
                let off = pixels(dev, &tex).chunks(4).zip(right.chunks(4)).filter(|(a, b)| a != b).count();
                wrong += (off > 16) as usize;
            }
            wrong
        })
    }
    struct SendDevice(ID3D11Device);
    unsafe impl Send for SendDevice {}

    /// On one shared device this lost the device itself (DXGI_ERROR_DEVICE_REMOVED)
    #[test]
    fn evis_page_and_menus_are_never_see_through() {
        let glass = Colour([0.1, 0.2, 0.3, 0.4]);
        let of = |names: &[&str]| crate::ui::Dl::new(&Tokens(names.iter().map(|n| (n.to_string(), glass)).collect()));
        let c = of(&["background-base-low", "background-surface-higher"]);
        assert_eq!([c.pane, c.popout].map(|c| c.0), [[0.1, 0.2, 0.3, 1.0]; 2]);
        assert_eq!(of(&["background-surface-high"]).popout.0, [0.1, 0.2, 0.3, 1.0]);
    }

    #[test]
    fn emoji_have_their_colours() {
        unsafe {
            let (dev, _) = crate::comp::new_device().unwrap();
            let p = Painter::new(&Image::current().unwrap(), &dev.cast().unwrap()).unwrap();
            let coloured = |text: &str| {
                let tex = target(&dev);
                p.begin_surface(&tex.cast().unwrap(), 96.0).unwrap();
                p.text(text, 8.0, 8.0, 200.0, &crate::ui::ts(48.0, 400, Colour([1.0; 4]), 56.0), false);
                p.end().unwrap();
                pixels(&dev, &tex).chunks(4).filter(|px| px[0].abs_diff(px[2]) > 60).count()
            };
            assert_eq!(coloured("A"), 0);
            assert!(coloured("\u{1f600}") > 200);
        }
    }

    #[test]
    fn the_wallpaper_never_spoils_a_page() {
        unsafe {
            let (page, _) = crate::comp::new_device().unwrap();
            let (back, _) = crate::comp::new_device().unwrap();
            assert_eq!(wrong_frames(&page, back, 300), 0);
        }
    }
}
