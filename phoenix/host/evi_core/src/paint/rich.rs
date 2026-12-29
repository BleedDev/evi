//! What plugins' own designs need beyond Evi's pages: paragraphs in parts with Chromium's line boxes,
//! blurred shadows, borders of single sides, rounded clips, and SVG icons as outlines.

use super::*;
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Globalization::GetUserDefaultLocaleName;

/// How many lines at the end Chromium breaks again for `text-wrap: pretty`
const PRETTY: usize = 4;
/// Chromium balances texts of up to this many lines
const BALANCED: u32 = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Type {
    pub size: f32,
    pub weight: u16,
    pub line: f32,
    pub mono: bool,
    pub italic: bool,
    pub tabular: bool,
    pub spacing: f32,
    /// `text-wrap: balance`
    pub balance: bool,
    /// `text-wrap: pretty`
    pub pretty: bool,
}

#[derive(Default)]
pub struct Span<'a> {
    pub text: &'a str,
    pub weight: Option<u16>,
    pub italic: bool,
    pub mono: bool,
    pub underline: bool,
    pub size: Option<f32>,
}

/// Radii of the corners, from the top left on clockwise
pub type Round = [f32; 4];

/// As CSS shrinks them when two are longer than the side between them
fn fitted(round: Round, r: Rect) -> Round {
    let [a, b, c, d] = round;
    let k = [(r.w, a + b), (r.h, b + c), (r.w, c + d), (r.h, d + a)].into_iter().filter(|(_, both)| *both > 0.0).map(|(side, both)| side.max(0.0) / both).fold(1.0, f32::min);
    round.map(|v| v * k)
}

fn grown(round: Round, by: f32) -> Round {
    round.map(|v| if v + by <= 0.0 || v == 0.0 && by < 0.0 { 0.0 } else { v + by })
}

/// 0: start, 0.5: centred, 1: end
pub type Along = f32;

#[derive(Clone)]
pub struct Paragraph {
    pub(crate) layout: IDWriteTextLayout,
    pub w: f32,
    pub h: f32,
    /// As wide as it would be on one line
    pub natural: f32,
    /// How far down in a line its letters start, and how tall they are
    pub letters: (f32, f32),
    /// The width its lines are set in: less than `w` for a balanced text
    pub set: f32,
    ranges: Vec<DWRITE_TEXT_RANGE>,
    underlined: Vec<bool>,
    /// The colours its spans have now
    colours: Rc<RefCell<Vec<Option<Colour>>>>,
    pub(super) masks: Rc<RefCell<Option<super::glyphs::Masks>>>,
}

/// One outline of an icon, in its own coordinates; no colour means the text's
struct Outline {
    shape: ID2D1PathGeometry,
    stroke: Option<(f32, ID2D1StrokeStyle)>,
    colour: Option<Colour>,
    opacity: f32,
}

pub struct Shape {
    outlines: Vec<Outline>,
    w: f32,
    h: f32,
}

/// Chromium's font for Chinese, Japanese and Korean brackets goes by the person's own language
fn han(region: &str) -> PCWSTR {
    let of = |tags: &[&str]| tags.iter().any(|t| region.starts_with(t));
    if of(&["ja"]) {
        w!("Yu Gothic")
    } else if of(&["ko"]) {
        w!("Malgun Gothic")
    } else if of(&["zh-TW", "zh-HK", "zh-MO", "zh-Hant"]) {
        w!("Microsoft JhengHei")
    } else {
        w!("Microsoft YaHei")
    }
}

/// Windows picks narrower fonts than Discord for what channel names are often decorated with
pub(super) unsafe fn fallback(dwrite: &IDWriteFactory5) -> windows::core::Result<IDWriteFontFallback> {
    let mut region = [0; 85];
    let len = GetUserDefaultLocaleName(&mut region).max(1) as usize - 1;
    let builder = dwrite.CreateFontFallbackBuilder()?;
    for (first, last, family) in [(0x2500, 0x259f, w!("Arial")), (0x3000, 0x303f, han(&String::from_utf16_lossy(&region[..len])))] {
        builder.AddMapping(&[DWRITE_UNICODE_RANGE { first, last }], &[family.as_ptr()], None, None, None, 1.0)?;
    }
    builder.AddMappings(&dwrite.GetSystemFontFallback()?)?;
    builder.CreateFontFallback()
}

/// Puts line breaks into `text` where Chromium has them for `text-wrap: pretty`; whether there was a need
unsafe fn leave_no_word(layout: &IDWriteTextLayout, text: &mut [u16], max_w: f32, count: u32) -> windows::core::Result<bool> {
    const WRAPS: u16 = 1;
    const SPACE: u16 = 2;
    let (mut lines, mut n) = (vec![DWRITE_LINE_METRICS::default(); count as usize], 0);
    layout.GetLineMetrics(Some(&mut lines), &mut n)?;
    if lines.iter().any(|l| l.newlineLength > 0) {
        return Ok(false);
    }
    let last = &lines[lines.len().saturating_sub(PRETTY)..];
    let from = text.len() - last.iter().map(|l| l.length as usize).sum::<usize>();
    let _ = layout.GetClusterMetrics(None, &mut n);
    let mut clusters = vec![DWRITE_CLUSTER_METRICS::default(); n as usize];
    layout.GetClusterMetrics(Some(&mut clusters), &mut n)?;
    // (left, right) of each word, and the space after it
    let (mut words, mut spaces, mut x, mut at, mut start) = (vec![], vec![], 0.0, 0, None);
    for c in clusters {
        let next = at + usize::from(c.length);
        if at >= from {
            if c._bitfield & SPACE == 0 {
                start.get_or_insert(x);
            } else if let Some(left) = start.filter(|_| c._bitfield & WRAPS != 0 && text[at] == 32) {
                words.push((left, x));
                spaces.push(at);
                start = None;
            }
        }
        (x, at) = (x + c.width, next);
    }
    words.extend(start.map(|left| (left, x)));
    let first_of_last = text.len() - last[last.len() - 1].length as usize;
    let alone = spaces.last().is_some_and(|at| at + 1 == first_of_last) && words.last().is_some_and(|(left, right)| right - left < max_w / 3.0);
    let Some(breaks) = alone.then(|| broken_again(&words, max_w, last.len())).flatten() else { return Ok(false) };
    breaks.into_iter().for_each(|word| text[spaces[word - 1]] = 10);
    Ok(true)
}

/// The first word of each line but the first, in as many lines and with two words or more on the last one,
/// with the least sum of squares of what's left empty on the others
fn broken_again(words: &[(f32, f32)], max_w: f32, lines: usize) -> Option<Vec<usize>> {
    let wide = |a: usize, b: usize| words[b - 1].1 - words[a].0;
    // For each number of lines so far and words in them: (cost, where the last of them starts)
    let mut best = vec![vec![(f32::INFINITY, 0); words.len() + 1]; lines];
    best[0][0].0 = 0.0;
    for line in 1..lines {
        for a in 0..words.len() {
            let so_far = best[line - 1][a].0;
            for b in (a + 1..=words.len()).take_while(|&b| so_far.is_finite() && wide(a, b) <= max_w) {
                let cost = so_far + (max_w - wide(a, b)).powi(2);
                if cost < best[line][b].0 {
                    best[line][b] = (cost, a);
                }
            }
        }
    }
    let end = words.len().checked_sub(2)?;
    let (mut at, least) = (1..=end).filter(|&a| wide(a, words.len()) <= max_w).map(|a| (a, best[lines - 1][a].0)).min_by(|a, b| a.1.total_cmp(&b.1))?;
    let mut breaks = vec![];
    for line in (1..lines).rev() {
        breaks.push(at);
        at = best[line][at].1;
    }
    breaks.reverse();
    least.is_finite().then_some(breaks)
}

/// What a line has over its letters, in whole px. Halved in whole 64ths as Blink does it: a line 1/64 less
/// high than its letters has nothing to share out.
pub(crate) fn over_letters(line: f32, letters: f32) -> f32 {
    (((line - letters) * 64.0) as i32 / 2).div_euclid(64) as f32
}

impl Painter {
    /// Device pixels in a CSS px, as far as this frame is concerned
    pub fn scale(&self) -> f32 {
        let (mut x, mut y) = (96.0, 96.0);
        unsafe { self.ctx.GetDpi(&mut x, &mut y) };
        x / 96.0
    }

    /// (ascent, descent) of a font for a size of 1
    fn ascent(&self, format: &IDWriteTextFormat, s: &TextStyle) -> (f32, f32) {
        let key = (s.weight, s.font);
        if let Some(found) = self.ascents.borrow().get(&key) {
            return *found;
        }
        let read = || unsafe {
            let mut name = [0u16; 128];
            format.GetFontFamilyName(&mut name)?;
            let fonts = format.GetFontCollection()?;
            let (mut at, mut exists) = (0, false.into());
            fonts.FindFamilyName(PCWSTR(name.as_ptr()), &mut at, &mut exists)?;
            let font = fonts.GetFontFamily(at)?.GetFirstMatchingFont(DWRITE_FONT_WEIGHT(s.weight as i32), DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)?;
            let mut m = DWRITE_FONT_METRICS::default();
            font.GetMetrics(&mut m);
            windows::core::Result::Ok((m.ascent as f32 / m.designUnitsPerEm as f32, m.descent as f32 / m.designUnitsPerEm as f32))
        };
        let found = read().unwrap_or_else(|_| {
            let (h, baseline) = self.natural(s);
            (baseline / s.size, (h - baseline) / s.size)
        });
        self.ascents.borrow_mut().insert(key, found);
        found
    }

    /// (top, height, baseline) of the letters in a line: Chromium rounds the font's ascent and descent to
    /// device pixels and puts the odd one of the rest below the text
    fn letters(&self, t: &Type) -> (f32, f32, f32) {
        let s = TextStyle { size: t.size, weight: t.weight, font: if t.mono { Font::Mono } else { Font::Sans }, colour: Colour::TRANSPARENT, line: 0.0 };
        let (up, down) = self.ascent(&self.format(&s), &s);
        let k = self.scale();
        let (up, down) = ((up * t.size * k).round(), (down * t.size * k).round());
        let top = over_letters(t.line * k, up + down);
        (top / k, (up + down) / k, (top + up) / k)
    }

    /// How tall the letters of a line are, which can be more than the line
    pub fn tall(&self, t: &Type) -> f32 {
        self.letters(t).1
    }

    /// `lines` 0 is as many as it takes
    pub fn paragraph(&self, spans: &[Span], t: &Type, max_w: f32, lines: u16, along: Along) -> windows::core::Result<Paragraph> {
        let s = TextStyle { size: t.size, weight: t.weight, font: if t.mono { Font::Mono } else { Font::Sans }, colour: Colour::TRANSPARENT, line: t.line };
        let format = self.format(&s);
        let mut text: Vec<u16> = Vec::new();
        let mut ranges = Vec::with_capacity(spans.len());
        for span in spans {
            let start = text.len() as u32;
            if lines == 1 { text.extend(span.text.encode_utf16().map(|c| if c == 10 || c == 13 { 32 } else { c })) } else { text.extend(span.text.encode_utf16()) }
            ranges.push(DWRITE_TEXT_RANGE { startPosition: start, length: text.len() as u32 - start });
        }
        let whole = DWRITE_TEXT_RANGE { startPosition: 0, length: text.len() as u32 };
        let (top, tall, baseline) = self.letters(t);
        let set = |text: &[u16]| unsafe {
            let layout = self.dwrite.CreateTextLayout(text, &format, f32::from(u16::MAX), f32::from(u16::MAX))?;
            layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, t.line, baseline)?;
            if let Some(fallback) = &self.fallback {
                layout.cast::<IDWriteTextLayout2>()?.SetFontFallback(fallback)?;
            }
            if t.italic {
                layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, whole)?;
            }
            if t.tabular {
                let figures = self.dwrite.CreateTypography()?;
                // Setting one feature drops those that are on by themselves
                for name_tag in [
                    DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_FEATURE_TAG_KERNING, DWRITE_FONT_FEATURE_TAG_STANDARD_LIGATURES, DWRITE_FONT_FEATURE_TAG_REQUIRED_LIGATURES,
                    DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_LIGATURES, DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_ALTERNATES, DWRITE_FONT_FEATURE_TAG_GLYPH_COMPOSITION_DECOMPOSITION,
                    DWRITE_FONT_FEATURE_TAG_LOCALIZED_FORMS, DWRITE_FONT_FEATURE_TAG_MARK_POSITIONING, DWRITE_FONT_FEATURE_TAG_MARK_TO_MARK_POSITIONING,
                ] {
                    figures.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: name_tag, parameter: 1 })?;
                }
                layout.SetTypography(&figures, whole)?;
            }
            if t.spacing != 0.0 {
                layout.cast::<IDWriteTextLayout1>()?.SetCharacterSpacing(0.0, t.spacing, 0.0, whole)?;
            }
            for (span, range) in spans.iter().zip(&ranges) {
                if let Some(weight) = span.weight {
                    layout.SetFontWeight(DWRITE_FONT_WEIGHT(weight as i32), *range)?;
                }
                if span.italic {
                    layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, *range)?;
                }
                if span.mono && !t.mono {
                    let mono = self.format(&TextStyle { size: t.size, weight: t.weight, font: Font::Mono, colour: Colour::TRANSPARENT, line: 0.0 });
                    let mut name = [0u16; 128];
                    mono.GetFontFamilyName(&mut name)?;
                    layout.SetFontFamilyName(PCWSTR(name.as_ptr()), *range)?;
                }
                if let Some(size) = span.size {
                    layout.SetFontSize(size, *range)?;
                }
            }
            windows::core::Result::Ok(layout)
        };
        unsafe {
            let layout = set(&text)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            let natural = m.width;
            let mut p = Paragraph { layout, w: natural, h: m.lineCount.max(1) as f32 * t.line, natural, letters: (top, tall), ranges: ranges.clone(), underlined: spans.iter().map(|s| s.underline).collect(), set: natural, colours: Default::default(), masks: Default::default() };
            // Laid out in exactly its own width, rounding would break it
            const SLACK: f32 = 0.02;
            if natural > max_w + SLACK {
                p.w = max_w;
                if lines != 1 {
                    p.layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
                }
                if lines > 0 {
                    p.layout.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 }, &self.dwrite.CreateEllipsisTrimmingSign(&format)?)?;
                }
            }
            p.layout.SetMaxWidth(p.w.max(0.0) + SLACK)?;
            let side = if along == 0.0 { DWRITE_TEXT_ALIGNMENT_LEADING } else if along < 1.0 { DWRITE_TEXT_ALIGNMENT_CENTER } else { DWRITE_TEXT_ALIGNMENT_TRAILING };
            p.layout.SetTextAlignment(side)?;
            if natural > max_w + SLACK && lines != 1 {
                if lines > 0 {
                    p.layout.SetMaxHeight(f32::from(lines) * t.line + 0.5)?;
                }
                p.layout.GetMetrics(&mut m)?;
                p.set = max_w;
                let whole = lines == 0 || m.lineCount <= u32::from(lines);
                if t.balance && whole && m.lineCount <= BALANCED {
                    p.set = self.narrowest(&p.layout, max_w, m.lineCount)?;
                } else if t.pretty && whole && leave_no_word(&p.layout, &mut text, max_w, m.lineCount)? {
                    p.layout = set(&text)?;
                    p.layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
                    p.layout.SetMaxWidth(max_w + SLACK)?;
                    p.layout.SetTextAlignment(side)?;
                }
                p.h = if lines > 0 { m.lineCount.min(lines as u32) as f32 * t.line } else { m.lineCount as f32 * t.line };
            }
            Ok(p)
        }
    }

    /// Leaves the layout at the least width that takes no more lines
    unsafe fn narrowest(&self, layout: &IDWriteTextLayout, max_w: f32, lines: u32) -> windows::core::Result<f32> {
        let (mut low, mut high) = (layout.DetermineMinWidth()?.min(max_w), max_w);
        let mut m = DWRITE_TEXT_METRICS::default();
        while high - low > 0.5 {
            let middle = (low + high) / 2.0;
            layout.SetMaxWidth(middle)?;
            layout.GetMetrics(&mut m)?;
            if m.lineCount > lines { low = middle } else { high = middle }
        }
        layout.SetMaxWidth(high)?;
        Ok(high)
    }

    /// Its longest word
    pub fn longest_word(&self, p: &Paragraph) -> f32 {
        unsafe { p.layout.DetermineMinWidth().unwrap_or(p.natural).min(p.natural) }
    }

    /// `parts` are the colours of its spans that have one of their own
    pub fn draw_paragraph(&self, p: &Paragraph, x: f32, y: f32, colour: Colour, parts: &[Option<Colour>], underline: bool) {
        unsafe {
            let whole = DWRITE_TEXT_RANGE { startPosition: 0, length: u32::MAX };
            let _ = p.layout.SetUnderline(underline, whole);
            for (range, _) in p.ranges.iter().zip(&p.underlined).filter(|(_, on)| **on && !underline) {
                let _ = p.layout.SetUnderline(true, *range);
            }
            if *p.colours.borrow() != parts {
                for (range, own) in p.ranges.iter().zip(parts) {
                    let brush: Option<windows::core::IUnknown> = own.and_then(|c| self.ctx.CreateSolidColorBrush(&c.d2d(), None).ok()?.cast().ok());
                    let _ = p.layout.SetDrawingEffect(brush.as_ref(), *range);
                }
                p.colours.replace(parts.to_vec());
                p.masks.replace(None);
            }
            if self.draw_masks(p, x, y, colour, underline) {
                return;
            }
            self.brush.SetColor(&colour.d2d());
            self.ctx.DrawTextLayout(D2D_POINT_2F { x, y }, &p.layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
    }

    /// CSS's `box-shadow: 0 down blur colour` of a rounded box, which it isn't drawn under
    pub fn shadow(&self, r: Rect, radius: Round, down: f32, blur: f32, colour: Colour) {
        let radius = fitted(radius, r);
        let draw = || unsafe {
            let k = self.scale();
            let (w, h) = ((r.w * k).ceil() as u32, (r.h * k).ceil() as u32);
            let target = self.ctx.GetTarget()?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: k * 96.0,
                dpiY: k * 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };
            let [a, b, c, d] = radius;
            let key = [r.w, r.h, blur, k, a, b, c, d].map(f32::to_bits);
            let known = self.shadows.borrow().iter().find(|(kept, _)| *kept == key).map(|(_, effect)| effect.clone());
            let effect = match known {
                Some(effect) => effect,
                None => {
                    let shape = self.ctx.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &props)?;
                    let mut at = Matrix3x2::identity();
                    self.ctx.GetTransform(&mut at);
                    self.ctx.SetTarget(&shape);
                    self.ctx.SetTransform(&Matrix3x2::identity());
                    self.ctx.Clear(None);
                    self.fill_round(Rect::new(0.0, 0.0, r.w, r.h), radius, Colour([0.0, 0.0, 0.0, 1.0]));
                    self.ctx.SetTarget(&target);
                    self.ctx.SetTransform(&at);
                    let effect = self.ctx.CreateEffect(&CLSID_D2D1Shadow)?;
                    effect.SetInput(0, &shape, true);
                    effect.SetValue(D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &(blur / 2.0).to_ne_bytes())?;
                    effect.SetValue(D2D1_SHADOW_PROP_OPTIMIZATION.0 as u32, D2D1_PROPERTY_TYPE_ENUM, &D2D1_SHADOW_OPTIMIZATION_QUALITY.0.to_ne_bytes())?;
                    let mut kept = self.shadows.borrow_mut();
                    if kept.len() >= 16 {
                        kept.remove(0);
                    }
                    kept.push((key, effect.clone()));
                    effect
                }
            };
            let [red, green, blue, alpha] = colour.0;
            let mut bytes = [0u8; 16];
            for (to, from) in bytes.chunks_exact_mut(4).zip([red, green, blue, alpha]) {
                to.copy_from_slice(&from.to_ne_bytes());
            }
            effect.SetValue(D2D1_SHADOW_PROP_COLOR.0 as u32, D2D1_PROPERTY_TYPE_VECTOR4, &bytes)?;
            let image = effect.GetOutput()?;
            // Chromium leaves the box itself out, which shows where the box lets things through
            let out = blur * 1.5 + down.abs() + 1.0;
            let around = self.around(r, radius, out)?;
            self.clip_to(&around, r.inset(-out, -out));
            self.ctx.DrawImage(&image, Some(&D2D_POINT_2F { x: r.x, y: r.y + down }), None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
            self.ctx.PopLayer();
            windows::core::Result::Ok(())
        };
        let _ = draw();
    }

    pub fn fill_round(&self, r: Rect, round: Round, c: Colour) {
        let round = fitted(round, r);
        if round.iter().all(|v| *v == round[0]) {
            return self.fill(r, round[0], c);
        }
        if let Ok(shape) = self.rounded(r, round) {
            unsafe {
                self.brush.SetColor(&c.d2d());
                self.ctx.FillGeometry(&shape, &self.brush, None);
            }
        }
    }

    /// Fills it with a picture
    pub fn fill_with(&self, r: Rect, round: Round, brush: &ID2D1Brush) -> windows::core::Result<()> {
        let shape = self.rounded(r, round)?;
        unsafe { self.ctx.FillGeometry(&shape, brush, None) };
        Ok(())
    }

    fn rounded(&self, r: Rect, round: Round) -> windows::core::Result<ID2D1Geometry> {
        let round = fitted(round, r);
        if round.iter().all(|v| *v == round[0]) {
            return unsafe { self.d2d.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: round[0], radiusY: round[0] })?.cast() };
        }
        self.cornered(r, round.map(|v| (v, v)))?.cast()
    }

    /// Everything up to `out` from the box, but not the box
    fn around(&self, r: Rect, radius: Round, out: f32) -> windows::core::Result<ID2D1Geometry> {
        unsafe {
            let outer = self.d2d.CreateRectangleGeometry(&r.inset(-out, -out).d2d())?;
            let group = self.d2d.CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &[Some(outer.cast()?), Some(self.rounded(r, radius)?)])?;
            group.cast()
        }
    }

    unsafe fn clip_to(&self, shape: &ID2D1Geometry, bounds: Rect) {
        self.ctx.PushLayer(
            &D2D1_LAYER_PARAMETERS1 {
                contentBounds: bounds.d2d(),
                geometricMask: std::mem::ManuallyDrop::new(Some(shape.clone())),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                ..Default::default()
            },
            None,
        );
    }

    /// Until `unlayer`: everything at this opacity, and cut to a rounded box if there is one
    pub fn layer(&self, bounds: Rect, cut: Option<(Rect, Round)>, opacity: f32) {
        let shape = cut.and_then(|(r, radius)| self.rounded(r, radius).ok());
        unsafe {
            self.ctx.PushLayer(
                &D2D1_LAYER_PARAMETERS1 {
                    contentBounds: bounds.d2d(),
                    geometricMask: std::mem::ManuallyDrop::new(shape),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity,
                    ..Default::default()
                },
                None,
            );
        }
    }

    pub fn unlayer(&self) {
        unsafe { self.ctx.PopLayer() }
    }

    /// A border as CSS draws it: inside `r`, its inner corners rounder by its width. `widths` are top,
    /// right, bottom, left.
    pub fn border(&self, r: Rect, radius: Round, widths: [f32; 4], c: Colour, dashed: bool) {
        let radius = fitted(radius, r);
        let same = radius.iter().all(|v| *v == radius[0]);
        let [top, right, bottom, left] = widths;
        let even = top == right && top == bottom && top == left;
        if dashed && even {
            let _ = self.dashes(r, radius, top, c);
        } else if even {
            let half = top / 2.0;
            unsafe {
                self.brush.SetColor(&c.d2d());
                let middle = r.inset(half, half);
                let radius = grown(radius, -half);
                if !same {
                    if let Ok(shape) = self.rounded(middle, radius) {
                        self.ctx.DrawGeometry(&shape, &self.brush, top, None);
                    }
                } else if radius[0] > 0.0 {
                    let radius = radius[0];
                    self.ctx.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: middle.d2d(), radiusX: radius, radiusY: radius }, &self.brush, top, None);
                } else {
                    self.ctx.DrawRectangle(&middle.d2d(), &self.brush, top, None);
                }
            }
        } else {
            // Sides of their own follow the corners, so they're the box less its inside
            let inner = Rect::new(r.x + left, r.y + top, r.w - left - right, r.h - top - bottom);
            if radius != [0.0; 4] {
                let corner = |v: f32, x: f32, y: f32| ((v - x).max(0.0), (v - y).max(0.0));
                let corners = [corner(radius[0], left, top), corner(radius[1], right, top), corner(radius[2], right, bottom), corner(radius[3], left, bottom)];
                if let (Ok(outer), Ok(inside)) = (self.rounded(r, radius), self.cornered(inner, corners)) {
                    if let Ok(shape) = self.without(&outer, &inside) {
                        unsafe {
                            self.brush.SetColor(&c.d2d());
                            self.ctx.FillGeometry(&shape, &self.brush, None);
                        }
                        return;
                    }
                }
            }
            for side in [Rect::new(r.x, r.y, r.w, top), Rect::new(r.x, r.bottom() - bottom, r.w, bottom), Rect::new(r.x, r.y + top, left, inner.h), Rect::new(r.right() - right, r.y + top, right, inner.h)] {
                if side.w > 0.0 && side.h > 0.0 {
                    self.fill(side, 0.0, c);
                }
            }
        }
    }

    /// A box with an ellipse at each corner, (across, down)
    fn cornered(&self, r: Rect, [tl, tr, br, bl]: [(f32, f32); 4]) -> windows::core::Result<ID2D1PathGeometry> {
        unsafe {
            let shape = self.d2d.CreatePathGeometry()?;
            let sink = shape.Open()?;
            let at = |x: f32, y: f32| D2D_POINT_2F { x, y };
            let arc = |to: D2D_POINT_2F, (w, h): (f32, f32)| sink.AddArc(&D2D1_ARC_SEGMENT { point: to, size: D2D_SIZE_F { width: w, height: h }, rotationAngle: 0.0, sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE, arcSize: D2D1_ARC_SIZE_SMALL });
            sink.BeginFigure(at(r.x + tl.0, r.y), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(at(r.right() - tr.0, r.y));
            arc(at(r.right(), r.y + tr.1), tr);
            sink.AddLine(at(r.right(), r.bottom() - br.1));
            arc(at(r.right() - br.0, r.bottom()), br);
            sink.AddLine(at(r.x + bl.0, r.bottom()));
            arc(at(r.x, r.bottom() - bl.1), bl);
            sink.AddLine(at(r.x, r.y + tl.1));
            arc(at(r.x + tl.0, r.y), tl);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            shape.cast()
        }
    }

    fn without(&self, outer: &ID2D1Geometry, inner: &ID2D1PathGeometry) -> windows::core::Result<ID2D1PathGeometry> {
        unsafe {
            let shape = self.d2d.CreatePathGeometry()?;
            let sink = shape.Open()?;
            outer.CombineWithGeometry(inner, D2D1_COMBINE_MODE_EXCLUDE, None, 0.05, &sink)?;
            sink.Close()?;
            shape.cast()
        }
    }

    /// Chromium's dashes are two or three widths long, the gaps near that, so a side ends on a dash
    fn dashes(&self, r: Rect, radius: Round, width: f32, c: Colour) -> windows::core::Result<()> {
        let shape = self.rounded(r.inset(width / 2.0, width / 2.0), grown(radius, -width / 2.0))?;
        unsafe {
            let length = shape.ComputeLength(None, 0.1)? / width;
            let dash = if width >= 3.0 { 2.0 } else { 3.0 };
            let gap = length / (length / (2.0 * dash)).round().max(1.0) - dash;
            let style = self.d2d.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES1 { dashStyle: D2D1_DASH_STYLE_CUSTOM, miterLimit: 10.0, ..Default::default() }, Some(&[dash, gap]))?;
            self.brush.SetColor(&c.d2d());
            self.ctx.DrawGeometry(&shape, &self.brush, width, &style);
        }
        Ok(())
    }

    /// Read once for each SVG; black in it is the text's colour
    pub fn shape(&self, svg: &str) -> Option<Rc<Shape>> {
        if let Some(known) = self.shapes.borrow().get(svg) {
            return known.clone();
        }
        let read = crate::plugins::people::svg_tree(svg).and_then(|tree| self.outlines(&tree).ok().flatten()).map(Rc::new);
        let mut kept = self.shapes.borrow_mut();
        if kept.len() >= 512 {
            kept.clear();
        }
        kept.insert(svg.to_string(), read.clone());
        read
    }

    fn outlines(&self, tree: &resvg::usvg::Tree) -> windows::core::Result<Option<Shape>> {
        use resvg::usvg;
        fn paths<'t>(group: &'t usvg::Group, opacity: f32, out: &mut Vec<(&'t usvg::Path, f32)>) {
            let opacity = opacity * group.opacity().get();
            for node in group.children() {
                match node {
                    usvg::Node::Group(g) => paths(g, opacity, out),
                    usvg::Node::Path(p) if p.is_visible() => out.push((p, opacity)),
                    _ => {}
                }
            }
        }
        let mut found = Vec::new();
        paths(tree.root(), 1.0, &mut found);
        let colour = |paint: &usvg::Paint| match paint {
            usvg::Paint::Color(c) if (c.red, c.green, c.blue) == (0, 0, 0) => Some(None),
            usvg::Paint::Color(c) => Some(Some(Colour([c.red as f32 / 255.0, c.green as f32 / 255.0, c.blue as f32 / 255.0, 1.0]))),
            _ => None,
        };
        let flat = |paint: Option<&usvg::Paint>| paint.is_none_or(|p| colour(p).is_some());
        if !found.iter().all(|(path, _)| flat(path.fill().map(|f| f.paint())) && flat(path.stroke().map(|s| s.paint()))) {
            return Ok(None);
        }
        let mut outlines = Vec::new();
        for (path, opacity) in found {
            if let Some(fill) = path.fill() {
                if let Some(colour) = colour(fill.paint()) {
                    let shape = self.outline(path, fill.rule() == usvg::FillRule::EvenOdd)?;
                    outlines.push(Outline { shape, stroke: None, colour, opacity: opacity * fill.opacity().get() });
                }
            }
            if let Some(stroke) = path.stroke() {
                if let Some(colour) = colour(stroke.paint()) {
                    let t = path.abs_transform();
                    let width = stroke.width().get() * (t.sx * t.sy - t.kx * t.ky).abs().sqrt();
                    let cap = match stroke.linecap() {
                        usvg::LineCap::Butt => D2D1_CAP_STYLE_FLAT,
                        usvg::LineCap::Round => D2D1_CAP_STYLE_ROUND,
                        usvg::LineCap::Square => D2D1_CAP_STYLE_SQUARE,
                    };
                    let join = match stroke.linejoin() {
                        usvg::LineJoin::Round => D2D1_LINE_JOIN_ROUND,
                        usvg::LineJoin::Bevel => D2D1_LINE_JOIN_BEVEL,
                        _ => D2D1_LINE_JOIN_MITER,
                    };
                    let props = D2D1_STROKE_STYLE_PROPERTIES1 { startCap: cap, endCap: cap, dashCap: cap, lineJoin: join, miterLimit: stroke.miterlimit().get(), ..Default::default() };
                    let style = unsafe { self.d2d.CreateStrokeStyle(&props, None)? };
                    outlines.push(Outline { shape: self.outline(path, false)?, stroke: Some((width, style.cast()?)), colour, opacity: opacity * stroke.opacity().get() });
                }
            }
        }
        Ok((!outlines.is_empty()).then(|| Shape { outlines, w: tree.size().width(), h: tree.size().height() }))
    }

    fn outline(&self, path: &resvg::usvg::Path, even_odd: bool) -> windows::core::Result<ID2D1PathGeometry> {
        use resvg::tiny_skia::{PathSegment, Point};
        let t = path.abs_transform();
        let at = |p: Point| D2D_POINT_2F { x: p.x * t.sx + p.y * t.kx + t.tx, y: p.x * t.ky + p.y * t.sy + t.ty };
        unsafe {
            let shape = self.d2d.CreatePathGeometry()?;
            let sink = shape.Open()?;
            sink.SetFillMode(if even_odd { D2D1_FILL_MODE_ALTERNATE } else { D2D1_FILL_MODE_WINDING });
            let mut open = false;
            for segment in path.data().segments() {
                match segment {
                    PathSegment::MoveTo(p) => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        }
                        sink.BeginFigure(at(p), D2D1_FIGURE_BEGIN_FILLED);
                        open = true;
                    }
                    PathSegment::LineTo(p) => sink.AddLine(at(p)),
                    PathSegment::QuadTo(a, p) => sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: at(a), point2: at(p) }),
                    PathSegment::CubicTo(a, b, p) => sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: at(a), point2: at(b), point3: at(p) }),
                    PathSegment::Close => {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                    }
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            shape.cast()
        }
    }

    /// As large as fits in `r`, in its middle. `at` is the transform `r` is in.
    pub fn draw_shape(&self, shape: &Shape, r: Rect, ink: Colour, at: &Matrix3x2) {
        let k = (r.w / shape.w).min(r.h / shape.h);
        let (x, y) = (r.x + (r.w - shape.w * k) / 2.0, r.y + (r.h - shape.h * k) / 2.0);
        self.set_transform(&(Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: x, M32: y } * *at));
        for o in &shape.outlines {
            unsafe {
                self.brush.SetColor(&o.colour.map_or(ink, |c| c.alpha(ink.0[3])).alpha(o.opacity).d2d());
                match &o.stroke {
                    Some((width, style)) => self.ctx.DrawGeometry(&o.shape, &self.brush, *width, style),
                    None => self.ctx.FillGeometry(&o.shape, &self.brush, None),
                }
            }
        }
        self.set_transform(at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_share_what_they_have_over_as_in_chromium() {
        let shared = [(20.0, 18.0), (20.0, 19.0), (17.984375, 18.0), (16.0, 18.0), (16.0, 21.0)].map(|(line, letters)| over_letters(line, letters));
        assert_eq!(shared, [1.0, 0.0, 0.0, -1.0, -3.0]);
    }

    /// Word places in gg sans at 14 px, and where Chromium 159 breaks them
    #[test]
    fn a_last_word_gets_company_as_in_chromium() {
        let german = [(0.0, 19.5), (22.6, 96.2), (99.3, 143.4), (146.4, 161.0), (164.1, 235.8), (238.8, 288.8)];
        assert_eq!(broken_again(&german, 237.0, 2), Some(vec![4]));
        let short = [(0.0, 57.8), (60.9, 102.5), (105.6, 120.5), (123.5, 174.1), (177.2, 214.8), (217.9, 261.2), (264.3, 282.9)];
        assert_eq!(broken_again(&short, 105.0, 4), Some(vec![1, 3, 5]));
        let long = [(0.0, 36.5), (39.6, 122.0), (125.1, 139.1), (142.2, 190.5), (193.6, 233.1), (236.2, 253.5), (256.5, 271.7), (274.8, 294.0), (297.1, 319.3), (322.4, 358.1), (361.2, 410.3), (413.4, 435.9), (439.0, 454.1), (457.2, 497.2), (500.2, 552.7), (555.7, 611.2)];
        assert_eq!(broken_again(&long, 204.0, 4), Some(vec![3, 9, 14]));
        assert_eq!(broken_again(&german[4..], 80.0, 2), None, "two words don't fit on one line");
    }
}
