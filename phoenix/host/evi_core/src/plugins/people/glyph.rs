use crate::icons;
use evi_plugin::extensions::ui::{Glyph, Image};
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg,
};
use std::{cell::RefCell, sync::Arc};

type Raster = (String, Option<u32>, Arc<Pixmap>);
thread_local! {
    // Only the geometry and resolved colour are shared. Never cache the user’s tooltip here.
    static IMAGES: RefCell<Vec<Raster>> = const { RefCell::new(Vec::new()) };
}

pub(crate) struct Mark {
    pub pixels: Arc<Pixmap>,
    pub tip: String,
}

impl Mark {
    pub(crate) fn data_url(&self) -> Option<String> {
        Self::png(&self.pixels)
    }

    pub(crate) fn png(pixels: &Pixmap) -> Option<String> {
        let bytes = pixels.encode_png().ok()?;
        Some(format!(
            "data:image/png;base64,{}",
            crate::badges::base64(&bytes)
        ))
    }

    pub(crate) fn named(name: &str, token: &str, tip: &str) -> Option<Self> {
        let colour = super::THEME.read().ok().and_then(|g| {
            let theme = g.as_ref()?;
            theme.maybe(token).or_else(|| theme.maybe("icon-muted"))
        });
        let tint = colour.map(|c| {
            let [r, g, b, a] = c.0.map(|v| (v * 255.0).round() as u8);
            u32::from_be_bytes([a, r, g, b])
        });
        Self::from_name(name, tint, tip)
    }

    fn from_name(name: &str, tint: Option<u32>, tip: &str) -> Option<Self> {
        let name = match name {
            "CircleInformation" => "info",
            "Microphone" => "mic",
            n => n,
        };
        let (_, even_odd, paths) = icons::ICONS
            .iter()
            .find(|(n, ..)| n.eq_ignore_ascii_case(name))?;
        let mut svg =
            String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">"#);
        let rule = if *even_odd { "evenodd" } else { "nonzero" };
        for path in *paths {
            svg.push_str(&format!(r#"<path fill-rule="{rule}" d="{path}"/>"#));
        }
        svg.push_str("</svg>");
        Self::svg(&svg, Some(tint.unwrap_or(0xffb5bac1)), tip)
    }

    pub(crate) fn glyph(glyph: &Glyph, text: &str) -> Option<Self> {
        let tip = if text.is_empty() {
            glyph.fallback.as_deref().unwrap_or_default()
        } else {
            text
        };
        match &glyph.image {
            Image::Named(name) => Self::from_name(name, glyph.argb, tip),
            Image::Svg(svg) => Self::svg(svg, glyph.argb, tip),
            Image::Frames { .. } | Image::Url(_) => None,
        }
    }

    fn svg(svg: &str, tint: Option<u32>, tip: &str) -> Option<Self> {
        if svg.len() > 8192 {
            return None;
        }
        let cached = IMAGES.with(|images| {
            images
                .borrow()
                .iter()
                .find(|(src, colour, _)| src == svg && *colour == tint)
                .map(|(_, _, pixels)| Arc::clone(pixels))
        });
        let pixels = match cached {
            Some(pixels) => pixels,
            None => {
                let pixels = Arc::new(Self::rasterize(svg, tint)?);
                IMAGES.with(|images| {
                    let mut images = images.borrow_mut();
                    if images.len() >= 64 {
                        images.remove(0);
                    }
                    images.push((svg.into(), tint, Arc::clone(&pixels)));
                });
                pixels
            }
        };
        Some(Self {
            pixels,
            tip: tip.chars().filter(|c| !c.is_control()).take(120).collect(),
        })
    }
    fn rasterize(svg: &str, tint: Option<u32>) -> Option<Pixmap> {
        let doc = usvg::roxmltree::Document::parse(svg).ok()?;
        // Only geometry. No external images, nested documents or filter buffers.
        for (i, node) in doc.descendants().filter(|n| n.is_element()).enumerate() {
            if i >= 64
                || node.ancestors().count() > 12
                || !matches!(
                    node.tag_name().name(),
                    "svg"
                        | "g"
                        | "path"
                        | "circle"
                        | "ellipse"
                        | "rect"
                        | "line"
                        | "polygon"
                        | "polyline"
                        | "title"
                        | "desc"
                )
            {
                return None;
            }
        }
        let options = usvg::Options {
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_data: Box::new(|_, _, _| None),
                resolve_string: Box::new(|_, _| None),
            },
            ..Default::default()
        };
        let tree = usvg::Tree::from_xmltree(&doc, &options).ok()?;
        let (w, h) = (tree.size().width(), tree.size().height());
        let scale = 48.0 / w.max(h);
        if !scale.is_finite() {
            return None;
        }
        let transform = Transform::from_scale(scale, scale)
            .post_translate((48.0 - w * scale) / 2.0, (48.0 - h * scale) / 2.0);
        let mut pixels = Pixmap::new(48, 48)?;
        resvg::render(&tree, transform, &mut pixels.as_mut());
        if let Some(argb) = tint {
            let [a, r, g, b] = argb.to_be_bytes();
            for pixel in pixels.data_mut().chunks_exact_mut(4) {
                let alpha = u16::from(pixel[3]) * u16::from(a) / 255;
                pixel.copy_from_slice(&[r, g, b, 255].map(|c| (u16::from(c) * alpha / 255) as u8));
            }
        }
        if !pixels.pixels().iter().any(|p| p.alpha() > 0) {
            return None;
        }
        Some(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_external_images_take_no_space() {
        for doc in [
            "<svg/>",
            "<image href='file:///missing.png'/>",
            "<use href='#x'/>",
            "<filter/>",
            "<script/>",
        ] {
            let svg =
                format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8">{doc}</svg>"#);
            assert!(Mark::svg(&svg, None, "").is_none());
        }
        assert!(Mark::named("NotAnIcon", "icon-muted", "").is_none());
        assert!(Mark::from_name("Clock", Some(0), "").is_none());
    }

    #[test]
    fn pixels_are_shared_but_tooltips_and_colours_are_not() {
        let a = Mark::from_name("Clock", None, "one").unwrap();
        let b = Mark::from_name("Clock", None, "two").unwrap();
        let c = Mark::from_name("Clock", Some(0xffff0000), "one").unwrap();
        assert!(Arc::ptr_eq(&a.pixels, &b.pixels));
        assert_eq!(b.tip, "two");
        assert!(!Arc::ptr_eq(&a.pixels, &c.pixels));
    }
    #[test]
    fn tint_is_premultiplied_and_keeps_aspect_ratio() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 6"><rect width="12" height="6"/></svg>"#;
        let mark = Mark::svg(svg, Some(0x80ff0000), "test\nname").unwrap();
        assert_eq!(mark.tip, "testname");
        let pixels = mark.pixels;
        assert_eq!(pixels.pixel(24, 11).unwrap().alpha(), 0);
        let p = pixels.pixel(24, 12).unwrap();
        assert_eq!([p.red(), p.green(), p.blue(), p.alpha()], [128, 0, 0, 128]);
        assert_eq!(pixels.pixel(24, 36).unwrap().alpha(), 0);
    }
}
