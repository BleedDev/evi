//! Emoji made of shapes with gradients (the second version of a font's COLR table), as Fedora's and
//! Google's emoji are: swash doesn't draw those.

use resvg::tiny_skia as skia;
use skrifa::color::{Brush, ColorGlyphCollection, ColorGlyphFormat, ColorPainter, ColorStop, CompositeMode, Extend, Transform};
use skrifa::instance::LocationRef;
use skrifa::raw::types::{BoundingBox, GlyphId};
use skrifa::raw::TableProvider;
use swash::scale::ScaleContext;
use swash::zeno::Verb;

/// Pictures inside pictures: more than any emoji has
const DEEP: usize = 24;

/// A glyph drawn: (left, top, width, height, pixels), blue in each pixel's lowest byte
pub(super) type Drawn = (i32, i32, u32, u32, Vec<u32>);

struct Canvas<'a> {
    scale: &'a mut ScaleContext,
    font: swash::FontRef<'a>,
    palette: Vec<[u8; 4]>,
    /// From the font's units to pixels
    places: Vec<skia::Transform>,
    clips: Vec<Option<skia::Mask>>,
    layers: Vec<(skia::Pixmap, skia::BlendMode)>,
    em: f32,
    /// More went in than was made room for
    lost: usize,
}

/// The glyph as large as the font at `size` pixels, `part` of a pixel to the right
pub(super) fn draw(scale: &mut ScaleContext, font: swash::FontRef, id: u16, size: f32, part: f32) -> Option<Drawn> {
    let file = skrifa::FontRef::from_index(font.data, index(&font)?).ok()?;
    let glyph = ColorGlyphCollection::new(&file).get_with_format(GlyphId::new(id as u32), ColorGlyphFormat::ColrV1)?;
    let em = file.head().ok()?.units_per_em() as f32;
    let k = size / em;
    // Emoji are about as large as the font; those that say more exactly are taken at their word
    let area = glyph.bounding_box(LocationRef::default(), skrifa::instance::Size::unscaled()).unwrap_or(BoundingBox { x_min: -0.2 * em, y_min: -0.5 * em, x_max: 1.6 * em, y_max: 1.3 * em });
    let (left, top) = ((area.x_min * k + part).floor() - 1.0, (-area.y_max * k).floor() - 1.0);
    let (w, h) = ((area.x_max * k + part).ceil() + 1.0 - left, (-area.y_min * k).ceil() + 1.0 - top);
    if !(w > 0.0 && h > 0.0 && w < 2000.0 && h < 2000.0) {
        return None;
    }
    let cpal = file.cpal().ok()?;
    let colours = cpal.color_records_array()?.ok()?;
    let first = cpal.color_record_indices().first().map_or(0, |i| i.get() as usize);
    let palette = colours.iter().skip(first).take(cpal.num_palette_entries() as usize).map(|c| [c.red, c.green, c.blue, c.alpha]).collect();
    let mut canvas = Canvas {
        scale,
        font,
        palette,
        places: vec![skia::Transform::from_row(k, 0.0, 0.0, -k, part - left, -top)],
        clips: vec![None],
        layers: vec![(skia::Pixmap::new(w as u32, h as u32)?, skia::BlendMode::SourceOver)],
        em,
        lost: 0,
    };
    glyph.paint(LocationRef::default(), &mut canvas).ok()?;
    let (map, _) = canvas.layers.into_iter().next()?;
    let px = map.pixels().iter().map(|p| u32::from_le_bytes([p.blue(), p.green(), p.red(), p.alpha()])).collect();
    Some((left as i32, top as i32, w as u32, h as u32, px))
}

/// Which face of its file a font is
fn index(font: &swash::FontRef) -> Option<u32> {
    if font.data.get(..4)? != b"ttcf" {
        return Some(0);
    }
    let offsets = font.data.get(12..)?.chunks_exact(4).take(64);
    offsets.enumerate().find(|(_, o)| u32::from_be_bytes([o[0], o[1], o[2], o[3]]) == font.offset).map(|(i, _)| i as u32)
}

impl Canvas<'_> {
    fn place(&self) -> skia::Transform {
        self.places.last().copied().unwrap_or_default()
    }

    fn outline(&mut self, id: GlyphId) -> Option<skia::Path> {
        let outline = self.scale.builder(self.font).size(self.em).hint(false).build().scale_outline(id.to_u32().try_into().ok()?)?;
        let mut path = skia::PathBuilder::new();
        let mut points = outline.points().iter();
        for verb in outline.verbs() {
            let mut p = || points.next().map(|p| (p.x, p.y));
            match verb {
                Verb::MoveTo => p().map(|a| path.move_to(a.0, a.1))?,
                Verb::LineTo => p().map(|a| path.line_to(a.0, a.1))?,
                Verb::QuadTo => {
                    let (a, b) = (p()?, p()?);
                    path.quad_to(a.0, a.1, b.0, b.1);
                }
                Verb::CurveTo => {
                    let (a, b, c) = (p()?, p()?, p()?);
                    path.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
                }
                Verb::Close => path.close(),
            }
        }
        path.finish()
    }

    fn clip(&mut self, path: Option<skia::Path>) {
        let Some((map, _)) = self.layers.first() else { return };
        let now = self.clips.last().cloned().flatten();
        let place = self.place();
        let mask = match (now, path) {
            (Some(mut m), Some(p)) => {
                m.intersect_path(&p, skia::FillRule::Winding, true, place);
                Some(m)
            }
            (None, Some(p)) => skia::Mask::new(map.width(), map.height()).map(|mut m| {
                m.fill_path(&p, skia::FillRule::Winding, true, place);
                m
            }),
            // Without a shape nothing is inside
            (_, None) => skia::Mask::new(map.width(), map.height()),
        };
        self.clips.push(mask);
    }

    fn colour(&self, index: u16, alpha: f32) -> skia::Color {
        // 0xffff: the text's own colour, which emoji hardly use
        let [r, g, b, a] = self.palette.get(index as usize).copied().unwrap_or([128, 128, 128, 255]);
        skia::Color::from_rgba(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, (a as f32 / 255.0 * alpha).clamp(0.0, 1.0)).unwrap_or(skia::Color::TRANSPARENT)
    }

    fn stops(&self, stops: &[ColorStop]) -> Vec<skia::GradientStop> {
        stops.iter().map(|s| skia::GradientStop::new(s.offset, self.colour(s.palette_index, s.alpha))).collect()
    }
}

fn spread(e: Extend) -> skia::SpreadMode {
    match e {
        Extend::Repeat => skia::SpreadMode::Repeat,
        Extend::Reflect => skia::SpreadMode::Reflect,
        _ => skia::SpreadMode::Pad,
    }
}

fn point(p: skrifa::raw::types::Point<f32>) -> skia::Point {
    skia::Point::from_xy(p.x, p.y)
}

impl ColorPainter for Canvas<'_> {
    fn push_transform(&mut self, t: Transform) {
        let t = skia::Transform::from_row(t.xx, t.yx, t.xy, t.yy, t.dx, t.dy);
        self.places.push(self.place().pre_concat(t));
    }
    fn pop_transform(&mut self) {
        if self.places.len() > 1 {
            self.places.pop();
        }
    }
    fn push_clip_glyph(&mut self, id: GlyphId) {
        let path = self.outline(id);
        self.clip(path);
    }
    fn push_clip_box(&mut self, b: BoundingBox<f32>) {
        let r = skia::Rect::from_ltrb(b.x_min, b.y_min, b.x_max, b.y_max);
        self.clip(r.map(skia::PathBuilder::from_rect));
    }
    fn pop_clip(&mut self) {
        if self.clips.len() > 1 {
            self.clips.pop();
        }
    }
    fn fill(&mut self, brush: Brush) {
        let place = self.place();
        let shader = match brush {
            Brush::Solid { palette_index, alpha } => Some(skia::Shader::SolidColor(self.colour(palette_index, alpha))),
            Brush::LinearGradient { p0, p1, color_stops, extend } => skia::LinearGradient::new(point(p0), point(p1), self.stops(color_stops), spread(extend), place),
            Brush::RadialGradient { c0, r0, c1, r1, color_stops, extend } => skia::RadialGradient::new(point(c0), r0.max(0.0), point(c1), r1.max(0.0), self.stops(color_stops), spread(extend), place),
            Brush::SweepGradient { c0, start_angle, end_angle, color_stops, extend } => skia::SweepGradient::new(point(c0), start_angle, end_angle, self.stops(color_stops), spread(extend), place),
        };
        let mask = self.clips.last().and_then(|c| c.as_ref());
        let Some((map, _)) = self.layers.last_mut() else { return };
        let (Some(shader), Some(all)) = (shader, skia::Rect::from_xywh(0.0, 0.0, map.width() as f32, map.height() as f32)) else { return };
        map.fill_rect(all, &skia::Paint { shader, ..Default::default() }, skia::Transform::identity(), mask);
    }
    fn push_layer(&mut self, mode: CompositeMode) {
        let size = self.layers.first().map(|(m, _)| (m.width(), m.height()));
        match size.filter(|_| self.layers.len() < DEEP).and_then(|(w, h)| skia::Pixmap::new(w, h)) {
            Some(map) => self.layers.push((map, blend(mode))),
            None => self.lost += 1,
        }
    }
    fn pop_layer(&mut self) {
        if self.lost > 0 {
            self.lost -= 1;
            return;
        }
        if self.layers.len() < 2 {
            return;
        }
        let (Some((top, mode)), Some((under, _))) = (self.layers.pop(), self.layers.last_mut()) else { return };
        let paint = skia::PixmapPaint { blend_mode: mode, ..Default::default() };
        under.draw_pixmap(0, 0, top.as_ref(), &paint, skia::Transform::identity(), self.clips.last().and_then(|c| c.as_ref()));
    }
}

fn blend(m: CompositeMode) -> skia::BlendMode {
    use skia::BlendMode as B;
    match m {
        CompositeMode::Clear => B::Clear,
        CompositeMode::Src => B::Source,
        CompositeMode::Dest => B::Destination,
        CompositeMode::DestOver => B::DestinationOver,
        CompositeMode::SrcIn => B::SourceIn,
        CompositeMode::DestIn => B::DestinationIn,
        CompositeMode::SrcOut => B::SourceOut,
        CompositeMode::DestOut => B::DestinationOut,
        CompositeMode::SrcAtop => B::SourceAtop,
        CompositeMode::DestAtop => B::DestinationAtop,
        CompositeMode::Xor => B::Xor,
        CompositeMode::Plus => B::Plus,
        CompositeMode::Screen => B::Screen,
        CompositeMode::Overlay => B::Overlay,
        CompositeMode::Darken => B::Darken,
        CompositeMode::Lighten => B::Lighten,
        CompositeMode::ColorDodge => B::ColorDodge,
        CompositeMode::ColorBurn => B::ColorBurn,
        CompositeMode::HardLight => B::HardLight,
        CompositeMode::SoftLight => B::SoftLight,
        CompositeMode::Difference => B::Difference,
        CompositeMode::Exclusion => B::Exclusion,
        CompositeMode::Multiply => B::Multiply,
        CompositeMode::HslHue => B::Hue,
        CompositeMode::HslSaturation => B::Saturation,
        CompositeMode::HslColor => B::Color,
        CompositeMode::HslLuminosity => B::Luminosity,
        _ => B::SourceOver,
    }
}
