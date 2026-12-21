//! Friends and DMs use GPUI's arena, not the retained image builder used by chat.
//! Coalesce the validated SDK raster into quantized solid rectangles once per glyph.
use crate::gpui_abi;
use resvg::tiny_skia::Pixmap;

pub(super) struct Tile {
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
    pub color: [f32; 4],
}

fn quantize(v: u8, step: u8) -> u8 {
    if v == 0 || v == 255 {
        return v;
    }
    let s = u16::from(step);
    (((u16::from(v) + s / 2) / s) * s).min(255) as u8
}

fn sample(image: &Pixmap, x: u8, y: u8) -> [u8; 4] {
    // 48x48 premultiplied RGBA canvas -> 16x16 list slot.
    let mut sum = [0u32; 4];
    for dy in 0..3 {
        let start = ((usize::from(y) * 3 + dy) * 48 + usize::from(x) * 3) * 4;
        for (i, &c) in image.data()[start..start + 12].iter().enumerate() {
            sum[i % 4] += u32::from(c);
        }
    }
    let a = sum[3];
    if a < 9 * 16 {
        return [0; 4];
    }
    let mut rgba = sum.map(|v| quantize(((v * 255 + a / 2) / a).min(255) as u8, 8));
    rgba[3] = quantize(((a + 4) / 9).min(255) as u8, 16);
    rgba
}

pub(super) fn compile(image: &Pixmap) -> Vec<Tile> {
    if image.width() != 48 || image.height() != 48 {
        return Vec::new();
    }
    let mut result = Vec::<Tile>::new();
    for y in 0..16 {
        let row: [_; 16] = std::array::from_fn(|x| sample(image, x as u8, y));
        let mut x = 0;
        while x < 16 {
            let (start, rgba) = (x, row[x]);
            x += 1;
            while x < 16 && row[x] == rgba {
                x += 1;
            }
            if rgba[3] == 0 {
                continue;
            }
            let (color, w) = (gpui_abi::rgb_to_hsla(rgba), (x - start) as u8);
            if let Some(tile) = result.iter_mut().rev().find(|t| t.y + t.h == y && t.x == start as u8 && t.w == w && t.color == color) {
                tile.h += 1;
            } else {
                result.push(Tile { x: start as u8, y, w, h: 1, color });
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_solid_areas_without_filling_the_hole() {
        let mut image = Pixmap::new(48, 48).unwrap();
        assert!(compile(&image).is_empty());
        image.fill(resvg::tiny_skia::Color::from_rgba8(255, 0, 0, 128));
        let tiles = compile(&image);
        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles[0].color, [0., 1., 0.5, 128. / 255.]);
        for y in 12..36 {
            image.data_mut()[(y * 48 + 12) * 4..(y * 48 + 36) * 4].fill(0);
        }
        let tiles = compile(&image);
        assert_eq!(tiles.len(), 4);
        assert_eq!(tiles.iter().map(|t| usize::from(t.w) * usize::from(t.h)).sum::<usize>(), 192);
    }
}
