//! Text of plugins' own designs: paragraphs in parts, with Chromium's line boxes.

use super::*;
use std::rc::Rc;
use windows::core::PCWSTR;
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
                for nameTag in [
                    DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_FEATURE_TAG_KERNING, DWRITE_FONT_FEATURE_TAG_STANDARD_LIGATURES, DWRITE_FONT_FEATURE_TAG_REQUIRED_LIGATURES,
                    DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_LIGATURES, DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_ALTERNATES, DWRITE_FONT_FEATURE_TAG_GLYPH_COMPOSITION_DECOMPOSITION,
                    DWRITE_FONT_FEATURE_TAG_LOCALIZED_FORMS, DWRITE_FONT_FEATURE_TAG_MARK_POSITIONING, DWRITE_FONT_FEATURE_TAG_MARK_TO_MARK_POSITIONING,
                ] {
                    figures.AddFontFeature(DWRITE_FONT_FEATURE { nameTag, parameter: 1 })?;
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
