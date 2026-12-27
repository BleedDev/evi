//! Drawing with Direct2D, in Phoenix's fonts and its colours as they are now.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use windows::core::{w, Interface, HSTRING};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use super::{then, Colour, Font, Gradient, Hit, Line, Rect, TextStyle, Transform, IDENTITY};
use crate::scan::Image;

mod glyphs;
pub mod rich;

impl Rect {
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
    fn rounded(&self, radius: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT { rect: self.d2d(), radiusX: radius, radiusY: radius }
    }
}

impl Colour {
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0[0], g: self.0[1], b: self.0[2], a: self.0[3] }
    }
}

fn matrix(t: &Transform) -> Matrix3x2 {
    Matrix3x2 { M11: t[0], M12: t[1], M21: t[2], M22: t[3], M31: t[4], M32: t[5] }
}

/// A picture on the graphics card
#[derive(Clone)]
pub struct Bitmap(ID2D1Bitmap1);

/// A picture to draw onto in place of the window (`Painter::turn_to`)
pub type Canvas = ID2D1Bitmap1;

impl Bitmap {
    pub fn size(&self) -> (f32, f32) {
        let s = unsafe { self.0.GetPixelSize() };
        (s.width as f32, s.height as f32)
    }
}

/// A text laid out: clones are the same one
#[derive(Clone)]
pub struct Layout(IDWriteTextLayout);

fn hit(m: &DWRITE_HIT_TEST_METRICS) -> Hit {
    Hit { start: m.textPosition, length: m.length, left: m.left, top: m.top, width: m.width, height: m.height }
}

impl Layout {
    /// (width with the spaces at line ends, height)
    pub fn size(&self) -> (f32, f32) {
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = unsafe { self.0.GetMetrics(&mut m) };
        (m.widthIncludingTrailingWhitespace, m.height)
    }

    /// Where the caret is before (`after`: behind) the character at `at`, and that character
    pub fn caret(&self, at: u32, after: bool) -> (f32, f32, Hit) {
        let (mut x, mut y) = (0.0, 0.0);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        let _ = unsafe { self.0.HitTestTextPosition(at, after, &mut x, &mut y, &mut m) };
        (x, y, hit(&m))
    }

    /// The character at or nearest to (x, y), whether the point is on its second half, and whether it's
    /// on the text at all
    pub fn at(&self, x: f32, y: f32) -> (Hit, bool, bool) {
        let (mut trailing, mut inside) = (BOOL(0), BOOL(0));
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        let _ = unsafe { self.0.HitTestPoint(x, y, &mut trailing, &mut inside, &mut m) };
        (hit(&m), trailing.as_bool(), inside.as_bool())
    }

    /// What a part of the text covers, in one piece or more for each line
    pub fn range(&self, start: u32, length: u32) -> Vec<Hit> {
        unsafe {
            let mut n = 0;
            let _ = self.0.HitTestTextRange(start, length, 0.0, 0.0, None, &mut n);
            let mut m = vec![DWRITE_HIT_TEST_METRICS::default(); n as usize];
            if n == 0 || self.0.HitTestTextRange(start, length, 0.0, 0.0, Some(&mut m), &mut n).is_err() {
                return Vec::new();
            }
            m.iter().take(n as usize).map(hit).collect()
        }
    }

    pub fn lines(&self) -> Vec<Line> {
        unsafe {
            let mut n = 0;
            let _ = self.0.GetLineMetrics(None, &mut n);
            let mut m = vec![DWRITE_LINE_METRICS::default(); n as usize];
            if self.0.GetLineMetrics(Some(&mut m), &mut n).is_err() {
                return Vec::new();
            }
            m.iter().map(|l| Line { length: l.length, newline: l.newlineLength }).collect()
        }
    }

    /// Lines are centred in the layout's width
    pub fn centre(&self) {
        let _ = unsafe { self.0.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
    }

    /// How wide a tab is
    pub fn tabs(&self, width: f32) {
        let _ = unsafe { self.0.SetIncrementalTabStop(width) };
    }

    pub fn weight(&self, weight: u16, start: u32, length: u32) {
        let _ = unsafe { self.0.SetFontWeight(DWRITE_FONT_WEIGHT(weight as i32), DWRITE_TEXT_RANGE { startPosition: start, length }) };
    }

    /// Discord's own code font for all of it, whatever font was chosen
    pub fn code_font(&self) {
        let _ = unsafe { self.0.SetFontFamilyName(w!("gg sans mono"), DWRITE_TEXT_RANGE { startPosition: 0, length: u32::MAX }) };
    }

    /// `after` more behind each character
    pub fn spacing(&self, after: f32, start: u32, length: u32) {
        if let Ok(l) = self.0.cast::<IDWriteTextLayout1>() {
            let _ = unsafe { l.SetCharacterSpacing(0.0, after, 0.0, DWRITE_TEXT_RANGE { startPosition: start, length }) };
        }
    }
}

/// Draws an SVG path into a Direct2D shape: `scale` times as big, from (x, y) on
struct Pen<'a> {
    sink: &'a ID2D1GeometrySink,
    x: f32,
    y: f32,
    scale: f32,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> D2D_POINT_2F {
        D2D_POINT_2F { x: self.x + x * self.scale, y: self.y + y * self.scale }
    }
}

impl crate::svgpath::Pen for Pen<'_> {
    fn begin(&mut self, x: f32, y: f32) {
        unsafe { self.sink.BeginFigure(self.at(x, y), D2D1_FIGURE_BEGIN_FILLED) }
    }
    fn line(&mut self, x: f32, y: f32) {
        unsafe { self.sink.AddLine(self.at(x, y)) }
    }
    fn quad(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        unsafe { self.sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: self.at(x1, y1), point2: self.at(x, y) }) }
    }
    fn cubic(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        unsafe { self.sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: self.at(x1, y1), point2: self.at(x2, y2), point3: self.at(x, y) }) }
    }
    fn arc(&mut self, (rx, ry): (f32, f32), turned: f32, large: bool, clockwise: bool, x: f32, y: f32) {
        let arc = D2D1_ARC_SEGMENT {
            point: self.at(x, y),
            size: D2D_SIZE_F { width: rx * self.scale, height: ry * self.scale },
            rotationAngle: turned,
            sweepDirection: if clockwise { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE },
            arcSize: if large { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
        };
        unsafe { self.sink.AddArc(&arc) }
    }
    fn end(&mut self, closed: bool) {
        unsafe { self.sink.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN }) }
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
    pub base: Cell<Transform>,
    transform: Cell<Transform>,
}

/// Where a painter drew before `turn_to`
pub struct Turned {
    target: Option<ID2D1Image>,
    base: [f32; 6],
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
        Ok(Painter { ctx, d2d, dwrite, collection, brush, families: None, formats: RefCell::new(HashMap::new()), naturals: RefCell::new(HashMap::new()), fallback, ascents: Default::default(), glyphs: Default::default(), shadows: Default::default(), shapes: Default::default(), base: Cell::new(IDENTITY), transform: Cell::new(IDENTITY) })
    }

    /// gg sans and gg mono, straight from Phoenix's image (no copy: the image stays mapped).
    unsafe fn fonts(img: &Image, dwrite: &IDWriteFactory5) -> windows::core::Result<IDWriteFontCollection1> {
        let loader = dwrite.CreateInMemoryFontFileLoader()?;
        dwrite.RegisterFontFileLoader(&loader)?;
        let builder = dwrite.CreateFontSetBuilder()?;
        let mut n = 0;
        for font in super::theme::fonts(img) {
            let file = loader.CreateInMemoryFontFileReference(dwrite, font.as_ptr() as *const _, font.len() as u32, None)?;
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
    pub fn layout_box(&self, text: &str, s: &TextStyle, max_w: f32, max_h: f32, wrap: bool) -> (Layout, f32, f32) {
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
            (Layout(layout), m.widthIncludingTrailingWhitespace.min(max_w), m.height.min(max_h))
        }
    }

    pub fn layout(&self, text: &str, s: &TextStyle, max_w: f32, wrap: bool) -> (Layout, f32, f32) {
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
            self.ctx.DrawTextLayout(D2D_POINT_2F { x, y }, &layout.0, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
        (w, h)
    }

    pub fn draw_layout(&self, layout: &Layout, x: f32, y: f32, c: Colour) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.ctx.DrawTextLayout(D2D_POINT_2F { x, y }, &layout.0, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
    }

    /// A part of the text in a colour of its own
    pub fn tint(&self, layout: &Layout, c: Colour, start: u32, length: u32) {
        unsafe {
            if let Ok(brush) = self.ctx.CreateSolidColorBrush(&c.d2d(), None) {
                let _ = layout.0.SetDrawingEffect(&brush, DWRITE_TEXT_RANGE { startPosition: start, length });
            }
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
            sink.SetFillMode(if even_odd { D2D1_FILL_MODE_ALTERNATE } else { D2D1_FILL_MODE_WINDING });
            crate::svgpath::build(path, &mut Pen { sink: &sink, x, y, scale: size / 24.0 });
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

    /// A widget's own transform (`IDENTITY` to undo it), on top of `base`
    pub fn set_transform(&self, m: &Transform) {
        self.transform.set(*m);
        unsafe { self.ctx.SetTransform(&matrix(&super::then(m, &self.base.get()))) }
    }

    /// The widget's own transform, as `set_transform` left it
    pub fn transform(&self) -> Transform {
        self.transform.get()
    }

    /// Everything until `pop_layer` is drawn at this opacity as one picture, as far as `r` goes
    pub fn push_layer(&self, r: Rect, opacity: f32) {
        let params = D2D1_LAYER_PARAMETERS1 { contentBounds: r.d2d(), opacity, maskTransform: Matrix3x2::identity(), ..Default::default() };
        unsafe { self.ctx.PushLayer(&params, None) };
    }

    /// Everything until `pop_layer` stays inside `r` with these round corners
    pub fn push_rounded(&self, r: Rect, radius: f32) {
        unsafe {
            let shape = self.d2d.CreateRoundedRectangleGeometry(&r.rounded(radius)).and_then(|g| g.cast::<ID2D1Geometry>());
            let mut params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: r.d2d(),
                geometricMask: std::mem::ManuallyDrop::new(shape.ok()),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                ..Default::default()
            };
            self.ctx.PushLayer(&params, None);
            std::mem::ManuallyDrop::drop(&mut params.geometricMask);
        }
    }

    pub fn pop_layer(&self) {
        unsafe { self.ctx.PopLayer() }
    }

    /// Fills `r` with a gradient through `stops` (where from 0 to 1, colour)
    pub fn gradient(&self, r: Rect, radius: f32, stops: &[(f32, Colour)], along: Gradient) {
        let stops: Vec<D2D1_GRADIENT_STOP> = stops.iter().map(|(at, c)| D2D1_GRADIENT_STOP { position: *at, color: c.d2d() }).collect();
        let brush = || unsafe {
            let target = &self.ctx;
            let stops = target.CreateGradientStopCollection(&stops, D2D1_COLOR_SPACE_SRGB, D2D1_COLOR_SPACE_SRGB, D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP, D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT)?;
            match along {
                Gradient::Linear(x0, y0, x1, y1) => {
                    let ends = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: D2D_POINT_2F { x: x0, y: y0 }, endPoint: D2D_POINT_2F { x: x1, y: y1 } };
                    target.CreateLinearGradientBrush(&ends, None, &stops)?.cast::<ID2D1Brush>()
                }
                Gradient::Radial(cx, cy, rx, ry) => {
                    let ends = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: D2D_POINT_2F { x: cx, y: cy }, gradientOriginOffset: D2D_POINT_2F::default(), radiusX: rx, radiusY: ry };
                    target.CreateRadialGradientBrush(&ends, None, &stops)?.cast::<ID2D1Brush>()
                }
            }
        };
        if let Ok(brush) = brush() {
            unsafe { self.ctx.FillRoundedRectangle(&r.rounded(radius), &brush) };
        }
    }

    /// A picture to draw with, from rows of BGRA (premultiplied) without gaps
    pub fn bitmap(&self, w: u32, h: u32, bgra: &[u8]) -> Option<Bitmap> {
        self.upload(w, h, bgra, DXGI_FORMAT_B8G8R8A8_UNORM)
    }

    /// The same from RGBA
    pub fn bitmap_rgba(&self, w: u32, h: u32, rgba: &[u8]) -> Option<Bitmap> {
        self.upload(w, h, rgba, DXGI_FORMAT_R8G8B8A8_UNORM)
    }

    fn upload(&self, w: u32, h: u32, px: &[u8], format: DXGI_FORMAT) -> Option<Bitmap> {
        if px.len() < w as usize * h as usize * 4 {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        unsafe { self.ctx.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as *const _), w * 4, &props) }.ok().map(Bitmap)
    }

    /// The whole picture, stretched over `r`
    pub fn draw_bitmap(&self, b: &Bitmap, r: Rect) {
        unsafe { self.ctx.DrawBitmap(&b.0, Some(&r.d2d()), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) };
    }

    /// What is inside `r` (round corners) of the picture stretched over `over`; past its edges, their colour goes on
    pub fn fill_bitmap(&self, r: Rect, radius: f32, b: &Bitmap, over: Rect) {
        unsafe {
            let props = D2D1_BITMAP_BRUSH_PROPERTIES1 { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC };
            let Ok(brush) = self.ctx.CreateBitmapBrush(&b.0, Some(&props), None) else { return };
            let (w, h) = b.size();
            brush.SetTransform(&matrix(&[over.w / w, 0.0, 0.0, over.h / h, over.x, over.y]));
            self.ctx.FillRoundedRectangle(&r.rounded(radius), &brush);
        }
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
    pub fn turn_to(&self, bitmap: &Canvas, x: f32, y: f32) -> Turned {
        let base = self.base.replace([1.0, 0.0, 0.0, 1.0, -x, -y]);
        let target = unsafe {
            let target = self.ctx.GetTarget().ok();
            self.ctx.SetTarget(bitmap);
            self.ctx.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            target
        };
        self.set_transform(&IDENTITY);
        Turned { target, base }
    }

    pub fn turn_back(&self, was: Turned) {
        unsafe { self.ctx.SetTarget(was.target.as_ref()) };
        self.base.set(was.base);
        self.set_transform(&IDENTITY);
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
    fn the_wallpaper_never_spoils_a_page() {
        unsafe {
            let (page, _) = crate::comp::new_device().unwrap();
            let (back, _) = crate::comp::new_device().unwrap();
            assert_eq!(wrong_frames(&page, back, 300), 0);
        }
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
}
