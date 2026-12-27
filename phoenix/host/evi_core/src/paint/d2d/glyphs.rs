//! Letters as Chromium draws them on Windows: DirectWrite's ClearType coverage averaged to grey, through
//! Skia's contrast and gamma table for the text's lightness, each letter on a quarter of a pixel.
//! Direct2D's own grey text comes out up to a sixth thinner on dark and thicker on light.

use super::rich::Paragraph;
use super::*;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use windows::core::{IUnknown, IUnknown_Vtbl, Result, GUID, HRESULT};
use windows::Win32::Foundation::{BOOL, E_NOINTERFACE, E_POINTER, RECT, S_OK};

/// Skia's setting in Chromium for Windows, measured on its text: ink within 1% on dark and light
const CONTRAST: f32 = 1.0;

struct Letters {
    face: IDWriteFontFace,
    size: f32,
    sideways: bool,
    /// (glyph, its origin from the paragraph's top left)
    glyphs: Vec<(u16, f32, f32)>,
    colour: Option<Colour>,
}

#[derive(Default)]
struct Drawn {
    letters: Vec<Letters>,
    lines: Vec<(Rect, Option<Colour>)>,
    emoji: bool,
}

/// A text renderer that takes down what a layout would draw, in the `RefCell<Drawn>` it's called with.
/// There's one, which nothing lets go of.
static NOTES: &IDWriteTextRenderer_Vtbl = &IDWriteTextRenderer_Vtbl {
    base__: IDWritePixelSnapping_Vtbl {
        base__: IUnknown_Vtbl { QueryInterface: notes_as, AddRef: notes_kept, Release: notes_kept },
        IsPixelSnappingDisabled: not_snapping,
        GetCurrentTransform: no_transform,
        GetPixelsPerDip: one_pixel,
    },
    DrawGlyphRun: note_glyphs,
    DrawUnderline: note_underline,
    DrawStrikethrough: skip_strikethrough,
    DrawInlineObject: note_inside,
};

fn notes() -> IDWriteTextRenderer {
    unsafe { IDWriteTextRenderer::from_raw((&raw const NOTES).cast_mut().cast()) }
}

unsafe extern "system" fn notes_as(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    let known = [IUnknown::IID, IDWritePixelSnapping::IID, IDWriteTextRenderer::IID].contains(&*iid);
    *out = if known { this } else { std::ptr::null_mut() };
    if known { S_OK } else { E_NOINTERFACE }
}
unsafe extern "system" fn notes_kept(_: *mut c_void) -> u32 {
    1
}
unsafe extern "system" fn not_snapping(_: *mut c_void, _: *const c_void, disabled: *mut BOOL) -> HRESULT {
    *disabled = true.into();
    S_OK
}
unsafe extern "system" fn no_transform(_: *mut c_void, _: *const c_void, transform: *mut DWRITE_MATRIX) -> HRESULT {
    *transform = DWRITE_MATRIX { m11: 1.0, m22: 1.0, ..Default::default() };
    S_OK
}
unsafe extern "system" fn one_pixel(_: *mut c_void, _: *const c_void, pixels: *mut f32) -> HRESULT {
    *pixels = 1.0;
    S_OK
}

unsafe fn colour_of(effect: *mut c_void) -> Option<Colour> {
    let c = IUnknown::from_raw_borrowed(&effect)?.cast::<ID2D1SolidColorBrush>().ok()?.GetColor();
    Some(Colour([c.r, c.g, c.b, c.a]))
}

unsafe extern "system" fn note_glyphs(_: *mut c_void, into: *const c_void, x: f32, y: f32, _: DWRITE_MEASURING_MODE, run: *const DWRITE_GLYPH_RUN, _: *const DWRITE_GLYPH_RUN_DESCRIPTION, effect: *mut c_void) -> HRESULT {
    let run = &*run;
    let Some(face) = run.fontFace.as_ref().cloned() else { return E_POINTER };
    let count = run.glyphCount as usize;
    let backwards = run.bidiLevel % 2 == 1;
    let mut pen = x;
    let glyphs = (0..count).map(|n| {
        let (glyph, advance) = (*run.glyphIndices.add(n), *run.glyphAdvances.add(n));
        let off = if run.glyphOffsets.is_null() { DWRITE_GLYPH_OFFSET::default() } else { *run.glyphOffsets.add(n) };
        if backwards {
            pen -= advance;
        }
        let at = (glyph, pen + if backwards { -off.advanceOffset } else { off.advanceOffset }, y - off.ascenderOffset);
        if !backwards {
            pen += advance;
        }
        at
    });
    let mut drawn = (*into.cast::<RefCell<Drawn>>()).borrow_mut();
    drawn.emoji |= face.cast::<IDWriteFontFace2>().is_ok_and(|f| f.IsColorFont().as_bool());
    let letters = Letters { size: run.fontEmSize, sideways: run.isSideways.as_bool(), glyphs: glyphs.collect(), colour: colour_of(effect), face };
    drawn.letters.push(letters);
    S_OK
}
unsafe extern "system" fn note_underline(_: *mut c_void, into: *const c_void, x: f32, y: f32, line: *const DWRITE_UNDERLINE, effect: *mut c_void) -> HRESULT {
    let line = &*line;
    let mut drawn = (*into.cast::<RefCell<Drawn>>()).borrow_mut();
    drawn.lines.push((Rect::new(x, y + line.offset, line.width, line.thickness), colour_of(effect)));
    S_OK
}
unsafe extern "system" fn skip_strikethrough(_: *mut c_void, _: *const c_void, _: f32, _: f32, _: *const DWRITE_STRIKETHROUGH, _: *mut c_void) -> HRESULT {
    S_OK
}
/// The three dots of a text that's cut off
unsafe extern "system" fn note_inside(_: *mut c_void, into: *const c_void, x: f32, y: f32, object: *mut c_void, sideways: BOOL, backwards: BOOL, effect: *mut c_void) -> HRESULT {
    let Some(object) = IDWriteInlineObject::from_raw_borrowed(&object) else { return E_POINTER };
    object.Draw(Some(into), &notes(), x, y, sideways, backwards, IUnknown::from_raw_borrowed(&effect)).into()
}

/// One letter's coverage at a quarter of a pixel, from its origin
struct Coverage {
    left: i32,
    top: i32,
    w: i32,
    h: i32,
    grey: Vec<u8>,
}

/// The letters of one colour in a paragraph
struct Part {
    mask: ID2D1Bitmap1,
    /// Device pixels from the paragraph's origin, rounded down
    at: (i32, i32),
    size: (i32, i32),
    colour: Option<Colour>,
}

/// What a mask was made for: where the paragraph is within a pixel, the scale, how light its text is, and
/// whether it's underlined
type Made = (i32, i32, u32, u8, bool);

pub(super) struct Masks {
    made: Made,
    parts: Vec<Part>,
    lines: Vec<(Rect, Option<Colour>)>,
    emoji: bool,
}

#[derive(Default)]
pub(super) struct Glyphs {
    known: HashMap<(usize, u16, u32, u8, bool), std::rc::Rc<Coverage>>,
    /// Kept so an address in `known` stays that font's
    faces: HashMap<usize, IDWriteFontFace>,
}

fn light_of(srgb: f32) -> f32 {
    if srgb <= 0.04045 { srgb / 12.92 } else { ((srgb + 0.055) / 1.055).powf(2.4) }
}

fn srgb_of(light: f32) -> f32 {
    if light <= 0.003_130_8 { light * 12.92 } else { 1.055 * light.powf(1.0 / 2.4) - 0.055 }
}

/// Skia sorts texts into eight kinds of lightness
fn lightness(c: Colour) -> u8 {
    let [r, g, b, _] = c.0.map(|v| light_of(v.clamp(0.0, 1.0)));
    (srgb_of(r * 0.2126 + g * 0.7152 + b * 0.0722) * 255.0).round() as u8 >> 5
}

/// `SkTMaskGamma_build_correcting_lut`: how much of a letter shows for each coverage
fn correction(kind: u8) -> [u8; 256] {
    let source = f32::from(kind << 5 | kind << 2 | kind >> 1) / 255.0;
    let behind = 1.0 - source;
    let (light, dark) = (light_of(source), light_of(behind));
    let contrast = CONTRAST * dark;
    std::array::from_fn(|n| {
        let raw = n as f32 / 255.0;
        let cover = raw + (1.0 - raw) * contrast * raw;
        let shown = if (behind - source).abs() < 1.0 / 256.0 { cover } else { (srgb_of(light * cover + dark * (1.0 - cover)) - behind) / (source - behind) };
        (shown * 255.0 + 0.5) as u8
    })
}

impl Painter {
    fn coverage(&self, letters: &Letters, glyph: u16, k: f32, quarter: u8) -> Result<std::rc::Rc<Coverage>> {
        let face = letters.face.as_raw() as usize;
        let key = (face, glyph, (letters.size * k).to_bits(), quarter, letters.sideways);
        if let Some(known) = self.glyphs.borrow().known.get(&key) {
            return Ok(known.clone());
        }
        let run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(letters.face.clone())),
            fontEmSize: letters.size * k,
            glyphCount: 1,
            glyphIndices: &glyph,
            glyphAdvances: &0.0,
            glyphOffsets: std::ptr::null(),
            isSideways: letters.sideways.into(),
            bidiLevel: 0,
        };
        let made = unsafe {
            self.dwrite
                .CreateGlyphRunAnalysis(&run, None, DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC, DWRITE_MEASURING_MODE_NATURAL, DWRITE_GRID_FIT_MODE_DEFAULT, DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE, f32::from(quarter) / 4.0, 0.0)
                .and_then(|a| {
                    let r: RECT = a.GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1)?;
                    let (w, h) = ((r.right - r.left).max(0), (r.bottom - r.top).max(0));
                    let mut three = vec![0u8; (w * h * 3) as usize];
                    if !three.is_empty() {
                        a.CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &r, &mut three)?;
                    }
                    let grey = three.chunks_exact(3).map(|c| ((u16::from(c[0]) + u16::from(c[1]) + u16::from(c[2])) / 3) as u8).collect();
                    Ok(Coverage { left: r.left, top: r.top, w, h, grey })
                })
        };
        drop(ManuallyDrop::into_inner(run.fontFace));
        let made = std::rc::Rc::new(made?);
        let mut glyphs = self.glyphs.borrow_mut();
        if glyphs.known.len() >= 8192 {
            glyphs.known.clear();
            glyphs.faces.clear();
        }
        glyphs.faces.entry(face).or_insert_with(|| letters.face.clone());
        glyphs.known.insert(key, made.clone());
        Ok(made)
    }

    fn masks(&self, p: &Paragraph, origin: (f32, f32), k: f32, colour: Colour, made: Made) -> Result<Masks> {
        let drawn = RefCell::<Drawn>::default();
        unsafe { p.layout.0.Draw(Some((&raw const drawn).cast()), &notes(), 0.0, 0.0)? };
        let Drawn { letters, lines, emoji } = drawn.into_inner();
        if emoji {
            return Ok(Masks { made, parts: vec![], lines: vec![], emoji });
        }
        let start = (origin.0.floor(), origin.1.floor());
        let mut parts = Vec::new();
        let mut left: Vec<&Letters> = letters.iter().collect();
        while let Some(first) = left.first().map(|l| l.colour) {
            let (same, rest): (Vec<_>, Vec<_>) = left.into_iter().partition(|l| l.colour == first);
            left = rest;
            let mut placed = Vec::new();
            for l in same {
                for &(glyph, x, y) in &l.glyphs {
                    // Skia: to the quarter pixel it's in once an eighth is added, down to whole ones
                    let (x, y) = (origin.0 + x * k + 0.125, (origin.1 + y * k + 0.5).floor());
                    let whole = x.floor();
                    let c = self.coverage(l, glyph, k, ((x - whole) * 4.0) as u8)?;
                    if !c.grey.is_empty() {
                        placed.push(((whole - start.0) as i32 + c.left, (y - start.1) as i32 + c.top, c));
                    }
                }
            }
            let Some(x0) = placed.iter().map(|g| g.0).min() else { continue };
            let y0 = placed.iter().map(|g| g.1).min().unwrap_or(0);
            let (w, h) = (placed.iter().map(|g| g.0 + g.2.w).max().unwrap_or(0) - x0, placed.iter().map(|g| g.1 + g.2.h).max().unwrap_or(0) - y0);
            if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
                return Err(E_POINTER.into());
            }
            let shown = correction(lightness(first.unwrap_or(colour)));
            let mut all = vec![0u8; (w * h) as usize];
            for (x, y, c) in placed {
                for (row, line) in c.grey.chunks_exact(c.w as usize).enumerate() {
                    let at = ((y - y0 + row as i32) * w + x - x0) as usize;
                    for (to, from) in all[at..at + c.w as usize].iter_mut().zip(line) {
                        let from = u16::from(shown[*from as usize]);
                        *to = (u16::from(*to) + from - (u16::from(*to) * from + 127) / 255) as u8;
                    }
                }
            }
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let mask = unsafe { self.ctx.CreateBitmap(D2D_SIZE_U { width: w as u32, height: h as u32 }, Some(all.as_ptr().cast()), w as u32, &props)? };
            parts.push(Part { mask, at: (x0, y0), size: (w, h), colour: first });
        }
        Ok(Masks { made, parts, lines, emoji })
    }

    /// False for a text with emoji or one that couldn't be made: Direct2D draws those
    pub(super) fn draw_masks(&self, p: &Paragraph, x: f32, y: f32, colour: Colour, underline: bool) -> bool {
        let k = self.scale();
        let origin = (x * k, y * k);
        let part = |v: f32| ((v - v.floor()) * 64.0) as i32;
        let made = (part(origin.0), part(origin.1), k.to_bits(), lightness(colour), underline);
        let mut kept = p.masks.borrow_mut();
        if kept.as_ref().is_none_or(|m| m.made != made) {
            *kept = self.masks(p, origin, k, colour, made).ok();
        }
        let Some(masks) = kept.as_ref().filter(|m| !m.emoji) else { return false };
        let start = (origin.0.floor(), origin.1.floor());
        unsafe {
            // The mask has the edges already
            self.ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            for part in &masks.parts {
                self.brush.SetColor(&part.colour.map_or(colour, |c| c.alpha(colour.0[3])).d2d());
                let (left, top) = ((start.0 + part.at.0 as f32) / k, (start.1 + part.at.1 as f32) / k);
                let to = D2D_RECT_F { left, top, right: left + part.size.0 as f32 / k, bottom: top + part.size.1 as f32 / k };
                self.ctx.FillOpacityMask(&part.mask, &self.brush, Some(&to), None);
            }
            self.ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        for (line, own) in &masks.lines {
            let at = |v: f32| (v * k).round() / k;
            let thick = (line.h * k).round().max(1.0) / k;
            self.fill(Rect::new(x + line.x, at(y + line.y), line.w, thick), 0.0, own.unwrap_or(colour));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_letters_show_more_and_dark_ones_less() {
        let (white, black) = (correction(7), correction(0));
        assert_eq!((white[0], white[255], black[0], black[255]), (0, 255, 0, 255));
        assert!(white[128] > 160 && black[128] < 128, "{} {}", white[128], black[128]);
        assert_eq!([Colour([1.0; 4]), Colour::hex("#abacb2"), Colour([0.0, 0.0, 0.0, 1.0])].map(lightness), [7, 5, 0]);
    }
}
