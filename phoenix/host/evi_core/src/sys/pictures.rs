//! Pictures from Discord's servers as pixels, where the system has nothing for it: PNG, JPEG, WebP and
//! GIF, in Rust. What's too large is refused from its header, before there's memory for it.

use std::io::Cursor;

/// Pixels of a picture, red first, not yet dimmed by how clear they are
struct Raw {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

/// An image (PNG, JPEG, GIF: its first frame, WebP) as premultiplied BGRA, at most `edge` px on
/// either side: (width, height, pixels). None when it has over `max_pixels`
pub(crate) fn decode_image(bytes: &[u8], max_pixels: u64, edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    let max_pixels = max_pixels.min(1 << 28);
    let fits = |w: u32, h: u32| w > 0 && h > 0 && u64::from(w) * u64::from(h) <= max_pixels;
    // What a decoder may take beside that: a small picture can ask for a lot in its other parts
    let room = max_pixels * 4 + (16 << 20);
    let mut p = match bytes {
        [0x89, b'P', b'N', b'G', ..] => png(bytes, fits, room)?,
        [0xff, 0xd8, 0xff, ..] => jpeg(bytes, fits)?,
        [b'G', b'I', b'F', b'8', ..] => gif(bytes, fits, room)?,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(bytes, fits, room)?,
        _ => return None,
    };
    if p.rgba.len() as u64 != u64::from(p.w) * u64::from(p.h) * 4 {
        return None;
    }
    for px in p.rgba.chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        let dimmed = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
        (px[0], px[1], px[2]) = (dimmed(px[2]), dimmed(px[1]), dimmed(px[0]));
    }
    if p.w.max(p.h) > edge.max(1) {
        p = smaller(&p, edge.max(1));
    }
    Some((p.w, p.h, p.rgba))
}

fn with_alpha(rgb: &[u8]) -> Vec<u8> {
    rgb.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect()
}

fn png(bytes: &[u8], fits: impl Fn(u32, u32) -> bool, room: u64) -> Option<Raw> {
    use png::{BitDepth, ColorType, Transformations};
    // 8 bits each, a palette as its colours
    let mut d = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: room as usize });
    d.set_transformations(Transformations::normalize_to_color8() | Transformations::ALPHA);
    let mut r = d.read_info().ok()?;
    let (w, h) = (r.info().width, r.info().height);
    if !fits(w, h) {
        return None;
    }
    let mut buf = vec![0; r.output_buffer_size()?];
    let frame = r.next_frame(&mut buf).ok()?;
    buf.truncate(frame.buffer_size());
    if (frame.width, frame.height, frame.bit_depth) != (w, h, BitDepth::Eight) {
        return None;
    }
    let rgba = match frame.color_type {
        ColorType::Rgba => buf,
        ColorType::Rgb => with_alpha(&buf),
        ColorType::GrayscaleAlpha => buf.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        ColorType::Grayscale => buf.iter().flat_map(|&c| [c, c, c, 255]).collect(),
        ColorType::Indexed => return None,
    };
    Some(Raw { w, h, rgba })
}

fn jpeg(bytes: &[u8], fits: impl Fn(u32, u32) -> bool) -> Option<Raw> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let options = DecoderOptions::default().set_max_width(1 << 16).set_max_height(1 << 16).jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    d.decode_headers().ok()?;
    let (w, h) = d.dimensions()?;
    let (w, h) = (u32::try_from(w).ok()?, u32::try_from(h).ok()?);
    if !fits(w, h) {
        return None;
    }
    Some(Raw { w, h, rgba: d.decode().ok()? })
}

fn webp(bytes: &[u8], fits: impl Fn(u32, u32) -> bool, room: u64) -> Option<Raw> {
    let mut d = image_webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
    let (w, h) = d.dimensions();
    if !fits(w, h) {
        return None;
    }
    d.set_memory_limit(room as usize);
    let mut buf = vec![0; d.output_buffer_size()?];
    // (an animation's first frame, on nothing)
    if d.is_animated() {
        let _ = d.set_background_color([0; 4]);
        d.read_frame(&mut buf).ok()?;
    } else {
        d.read_image(&mut buf).ok()?;
    }
    Some(Raw { w, h, rgba: if d.has_alpha() { buf } else { with_alpha(&buf) } })
}

fn gif(bytes: &[u8], fits: impl Fn(u32, u32) -> bool, room: u64) -> Option<Raw> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    options.set_memory_limit(gif::MemoryLimit::Bytes(std::num::NonZeroU64::new(room)?));
    let mut d = options.read_info(Cursor::new(bytes)).ok()?;
    let (w, h) = (u32::from(d.width()), u32::from(d.height()));
    if !fits(w, h) {
        return None;
    }
    let frame = d.read_next_frame().ok()??;
    // The frame can be a part of the picture, or reach over its edge
    let (left, top, fw) = (usize::from(frame.left), usize::from(frame.top), usize::from(frame.width));
    let mut rgba = vec![0; w as usize * h as usize * 4];
    let row = w as usize * 4;
    if fw > 0 {
        for (line, to) in frame.buffer.chunks_exact(fw * 4).zip(rgba.chunks_exact_mut(row).skip(top)) {
            for (from, to) in line.chunks_exact(4).zip(to.chunks_exact_mut(4).skip(left)) {
                to.copy_from_slice(from);
            }
        }
    }
    Some(Raw { w, h, rgba })
}

/// Each new pixel is the mean of what it covers, so thin lines stay (dimmed pixels already: clear ones
/// don't bring their colour)
fn smaller(p: &Raw, edge: u32) -> Raw {
    let scale = f64::from(edge) / f64::from(p.w.max(p.h));
    let size = |n: u32| ((f64::from(n) * scale).round() as u32).clamp(1, edge);
    let (w, h) = (size(p.w), size(p.h));
    // Across first, then down: what each new one covers, and how much of it (in 1/256)
    let across = covered(p.w, w);
    let row = p.w as usize * 4;
    let mut narrow = Vec::with_capacity(w as usize * p.h as usize * 4);
    for line in p.rgba.chunks_exact(row) {
        for (first, parts) in &across {
            narrow.extend(mean(parts.iter().zip(line[first * 4..].chunks_exact(4))));
        }
    }
    let row = w as usize * 4;
    let mut rgba = Vec::with_capacity(row * h as usize);
    for (first, parts) in covered(p.h, h) {
        for x in 0..w as usize {
            rgba.extend(mean(parts.iter().zip(narrow[first * row + x * 4..].chunks(row).map(|c| &c[..4]))));
        }
    }
    Raw { w, h, rgba }
}

/// For each of `to` pixels: the first of the `from` it covers, and how much it covers of that and those after
fn covered(from: u32, to: u32) -> Vec<(usize, Vec<u32>)> {
    let step = f64::from(from) / f64::from(to);
    (0..to).map(|i| {
        let (start, end) = (f64::from(i) * step, (f64::from(i + 1) * step).min(f64::from(from)));
        let first = start.floor() as u32;
        let last = (end.ceil() as u32).clamp(first + 1, from);
        let part = |x: u32| ((end.min(f64::from(x + 1)) - start.max(f64::from(x))).max(0.0) * 256.0).round() as u32;
        (first as usize, (first..last).map(part).collect())
    }).collect()
}

fn mean<'a>(parts: impl Iterator<Item = (&'a u32, &'a [u8])>) -> [u8; 4] {
    let (mut sum, mut all) = ([0u64; 4], 0u64);
    for (&part, px) in parts {
        all += u64::from(part);
        for (s, &c) in sum.iter_mut().zip(px) {
            *s += u64::from(part) * u64::from(c);
        }
    }
    sum.map(|s| ((s + all / 2) / all.max(1)) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3 x 2: red, half clear blue, clear / black, white, green
    const SMALL: [[u8; 4]; 6] = [[255, 0, 0, 255], [0, 0, 255, 128], [9, 9, 9, 0], [0, 0, 0, 255], [255, 255, 255, 255], [0, 255, 0, 255]];

    fn as_png(w: u32, h: u32, color: png::ColorType, depth: png::BitDepth, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(color);
        e.set_depth(depth);
        e.write_header().unwrap().write_image_data(data).unwrap();
        out
    }

    fn small_png() -> Vec<u8> {
        as_png(3, 2, png::ColorType::Rgba, png::BitDepth::Eight, SMALL.as_flattened())
    }

    #[test]
    fn png_as_dimmed_bgra() {
        let (w, h, px) = decode_image(&small_png(), 6, 100).unwrap();
        assert_eq!((w, h), (3, 2));
        assert_eq!(px, [[0, 0, 255, 255], [128, 0, 0, 128], [0, 0, 0, 0], [0, 0, 0, 255], [255, 255, 255, 255], [0, 255, 0, 255]].as_flattened());
        assert!(decode_image(&small_png(), 5, 100).is_none());
        // Other kinds of PNG
        let gray = as_png(2, 1, png::ColorType::Grayscale, png::BitDepth::Sixteen, &[0x80, 0, 0xff, 0xff]);
        assert_eq!(decode_image(&gray, 100, 100).unwrap().2, [128, 128, 128, 255, 255, 255, 255, 255]);
        let bits = as_png(2, 1, png::ColorType::Grayscale, png::BitDepth::One, &[0b0100_0000]);
        assert_eq!(decode_image(&bits, 100, 100).unwrap().2, [0, 0, 0, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn a_gifs_first_frame() {
        let mut out = Vec::new();
        {
            let mut e = gif::Encoder::new(&mut out, 4, 3, &[]).unwrap();
            let mut px = [[255, 0, 0, 255], [0, 0, 0, 0], [0, 255, 0, 255], [255, 0, 0, 255]].as_flattened().to_vec();
            let mut part = gif::Frame::from_rgba(2, 2, &mut px);
            (part.left, part.top) = (1, 1);
            e.write_frame(&part).unwrap();
            e.write_frame(&gif::Frame::from_rgba(4, 3, &mut [255; 48])).unwrap();
        }
        let (w, h, px) = decode_image(&out, 100, 100).unwrap();
        assert_eq!((w, h), (4, 3));
        let at = |x: usize, y: usize| &px[(y * 4 + x) * 4..][..4];
        assert_eq!((at(0, 0), at(1, 1), at(2, 1), at(1, 2), at(2, 2), at(3, 2)), (&[0; 4][..], &[0, 0, 255, 255][..], &[0; 4][..], &[0, 255, 0, 255][..], &[0, 0, 255, 255][..], &[0; 4][..]));
        assert!(decode_image(&out, 11, 100).is_none());
    }

    #[test]
    fn webp_with_and_without_clear_parts() {
        let encode = |data: &[u8], color| {
            let mut out = Vec::new();
            image_webp::WebPEncoder::new(&mut out).encode(data, 3, 2, color).unwrap();
            out
        };
        let clear = encode(SMALL.as_flattened(), image_webp::ColorType::Rgba8);
        assert_eq!(decode_image(&clear, 6, 100).unwrap().2[..8], [0, 0, 255, 255, 128, 0, 0, 128]);
        let solid = encode(&[10, 20, 30].repeat(6), image_webp::ColorType::Rgb8);
        assert_eq!(decode_image(&solid, 6, 100).unwrap().2, [30, 20, 10, 255].repeat(6));
        assert!(decode_image(&solid, 5, 100).is_none());
    }

    #[test]
    fn made_smaller_by_its_mean() {
        // Black and white columns: gray, at any size
        let px: Vec<u8> = (0..200 * 100).flat_map(|i| if i % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] }).collect();
        let whole = as_png(200, 100, png::ColorType::Rgba, png::BitDepth::Eight, &px);
        for edge in [100, 50, 10] {
            let (w, h, px) = decode_image(&whole, 1 << 20, edge).unwrap();
            assert_eq!((w, h, px.len() as u32), (edge, edge / 2, edge * edge / 2 * 4));
            assert!(px.chunks(4).all(|c| (126..=129).contains(&c[0]) && c[3] == 255), "{:?}", &px[..4]);
        }
        let (w, h, px) = decode_image(&whole, 1 << 20, 73).unwrap();
        assert_eq!((w, h, px.len()), (73, 37, 73 * 37 * 4));
        assert_eq!(decode_image(&whole, 1 << 20, 1).unwrap().2.len(), 4);
        // Very long ones keep a pixel
        let thin = as_png(300, 1, png::ColorType::Grayscale, png::BitDepth::Eight, &[7; 300]);
        assert_eq!(decode_image(&thin, 1 << 20, 30).unwrap().2, [7, 7, 7, 255].repeat(30));
    }

    /// A panic would end Discord, so damaged pictures are tried by the thousand
    #[test]
    fn damaged_pictures_are_refused() {
        let mut webp = Vec::new();
        image_webp::WebPEncoder::new(&mut webp).encode(SMALL.as_flattened(), 3, 2, image_webp::ColorType::Rgba8).unwrap();
        let mut seeds = vec![small_png(), webp];
        // More, from files: EVI_PICTURES is a folder of them
        if let Some(dir) = std::env::var_os("EVI_PICTURES") {
            seeds.extend(std::fs::read_dir(dir).unwrap().flatten().map(|e| std::fs::read(e.path()).unwrap()));
        }
        let rounds = std::env::var("EVI_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut any = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as usize
        };
        for seed in &seeds {
            for n in 0..rounds {
                let mut b = seed.clone();
                for _ in 0..=any() % 6 {
                    let at = if any() % 2 == 0 { any() % b.len().min(200) } else { any() % b.len() };
                    b[at] = if any() % 3 == 0 { [0, 0xff, 0x7f, 0x80][any() % 4] } else { any() as u8 };
                }
                if n % 5 == 0 {
                    b.truncate(any() % b.len());
                }
                if let Some((w, h, px)) = decode_image(&b, 1 << 22, 64) {
                    assert_eq!(px.len(), (w * h * 4) as usize);
                }
            }
        }
    }
}
