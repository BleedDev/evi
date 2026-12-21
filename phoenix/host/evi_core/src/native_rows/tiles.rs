//! Friends and DMs use GPUI's arena, not the retained image builder used by chat.
//! Coalesce the validated SDK raster into solid rectangles once per glyph.
use resvg::tiny_skia::Pixmap;

pub(super) struct Tile {
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
    pub color: [f32; 4],
}
pub(super) fn hsla([r, g, b, a]: [u8; 4]) -> [f32; 4] {
    let [r, g, b] = [r, g, b].map(|n| n as f32 / 255.);
    let hi = r.max(g).max(b);
    let lo = r.min(g).min(b);
    let l = (hi + lo) * 0.5;
    let d = hi - lo;
    let alpha = a as f32 / 255.;
    if d == 0. {
        return [0., 0., l, alpha];
    }
    let h = if hi == r {
        (g - b) / d
    } else if hi == g {
        2. + (b - r) / d
    } else {
        4. + (r - g) / d
    };
    [
        (h / 6.).rem_euclid(1.),
        d / (1. - (2. * l - 1.).abs()),
        l,
        alpha,
    ]
}

fn sample(image: &Pixmap, x: u8, y: u8) -> [u8; 4] {
    // The SDK canvas is 48x48 premultiplied RGBA, the list slot 16x16.
    let mut sum = [0u32; 4];
    for dy in 0..3 {
        let start = ((usize::from(y) * 3 + dy) * 48 + usize::from(x) * 3) * 4;
        for (i, &channel) in image.data()[start..start + 12].iter().enumerate() {
            sum[i % 4] += u32::from(channel);
        }
    }
    let a = sum[3];
    if a < 9 * 16 {
        return [0; 4];
    }
    let mut rgba = sum.map(|v| ((v * 255 + a / 2) / a) as u8);
    rgba[3] = ((a + 4) / 9) as u8;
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
            let start = x;
            let rgba = row[x];
            x += 1;
            while x < 16 && row[x] == rgba {
                x += 1;
            }
            if rgba[3] == 0 {
                continue;
            }
            let color = hsla(rgba);
            let w = (x - start) as u8;
            if let Some(tile) = result
                .iter_mut()
                .rev()
                .find(|t| t.y + t.h == y && t.x == start as u8 && t.w == w && t.color == color)
            {
                tile.h += 1;
            } else {
                result.push(Tile {
                    x: start as u8,
                    y,
                    w,
                    h: 1,
                    color,
                });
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
        assert_eq!(
            tiles
                .iter()
                .map(|t| usize::from(t.w) * usize::from(t.h))
                .sum::<usize>(),
            192
        );
    }
}
