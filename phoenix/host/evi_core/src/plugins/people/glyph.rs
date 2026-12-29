use crate::icons;
use evi_plugin::extensions::ui::{Glyph, Image, Node, Piece};
use resvg::{tiny_skia::{Pixmap, Transform}, usvg};
use std::{borrow::Cow, sync::{Arc, LazyLock, Mutex}};

type Raster = (String, Option<u32>, Arc<Pixmap>);
// Only geometry and resolved colour are shared. Never cache user tooltips here.
static IMAGES: Mutex<Vec<Raster>> = Mutex::new(Vec::new());

/// The SDK's icons that Evi's own pages don't have, as outlines
const OUTLINES: [(&str, &str); 12] = [
    ("VoiceNormal", r#"<path d="M4 9.5h3l5-4.5v14l-5-4.5H4z"/><path d="M15.5 9a4.2 4.2 0 0 1 0 6"/><path d="M18.5 6a8.5 8.5 0 0 1 0 12"/>"#),
    ("MicrophoneSlash", r#"<path d="M9 9.5V6a3 3 0 0 1 6 0v3"/><path d="M9.6 13.2A3 3 0 0 0 12 14.5"/><path d="M5.5 11.5a6.5 6.5 0 0 0 9.6 5.7"/><path d="M18.5 11.5a6.4 6.4 0 0 1-.6 2.7"/><path d="M12 18v3"/><path d="M4 21 20 3"/>"#),
    ("Headphones", r#"<path d="M4 17v-5a8 8 0 0 1 16 0v5"/><rect x="4" y="14" width="4" height="6.5" rx="1.5"/><rect x="16" y="14" width="4" height="6.5" rx="1.5"/>"#),
    ("HeadphonesSlash", r#"<path d="M4 15.5V12a8 8 0 0 1 12.7-6.5"/><path d="M19.4 9a8 8 0 0 1 .6 3v5"/><rect x="16" y="14" width="4" height="6.5" rx="1.5"/><path d="M4 21 20 3"/>"#),
    ("ScreenStream", r#"<rect x="3" y="4" width="18" height="13" rx="2"/><path d="M8.5 21h7"/><path d="M10.5 8v5l4-2.5z"/>"#),
    ("Video", r#"<rect x="2.5" y="6" width="12.5" height="12" rx="2.5"/><path d="m15 11 6-3.5v9L15 13"/>"#),
    ("Calendar", r#"<rect x="3.5" y="5" width="17" height="16" rx="2.5"/><path d="M3.5 10.5h17"/><path d="M8 3v4"/><path d="M16 3v4"/>"#),
    ("Eye", r#"<path d="M2 12s3.6-6.5 10-6.5S22 12 22 12s-3.6 6.5-10 6.5S2 12 2 12z"/><circle cx="12" cy="12" r="2.8"/>"#),
    ("EyeSlash", r#"<path d="M4.9 15.5C3 13.8 2 12 2 12C2 12 5.6 5.5 12 5.5C12.6 5.5 13.1 5.5 13.6 5.6"/><path d="M19.1 8.5C21 10.2 22 12 22 12C22 12 18.4 18.5 12 18.5C11.4 18.5 10.9 18.5 10.4 18.4"/><path d="M15.2 12A3.2 3.2 0 0 1 12.4 15.2"/><path d="M11.6 8.8A3.2 3.2 0 0 0 8.8 12"/><path d="M4 21 20 3"/>"#),
    ("Pin", r#"<path d="M9 3h6l-.8 7 3.3 3.5h-11L9.8 10z"/><path d="M12 13.5V21"/>"#),
    ("Lock", r#"<rect x="4.5" y="10.5" width="15" height="10.5" rx="2.5"/><path d="M8 10.5V7.5a4 4 0 0 1 8 0v3"/>"#),
    ("GlobeEarth", r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3c-5.5 5.5-5.5 12.5 0 18"/><path d="M12 3c5.5 5.5 5.5 12.5 0 18"/>"#),
];

pub(crate) struct Mark {
    pub pixels: Arc<Pixmap>,
    pub tip: String,
    /// What opens over it instead of the tooltip
    pub popup: Option<Tree>,
    pub click: Option<super::Click>,
    /// An SVG in `currentColor`, which has the theme's colour and lights up under the mouse
    pub themed: Option<Arc<str>>,
    /// A muted text and how high it is, instead of a picture (`pixels` is empty)
    pub text: Option<(Arc<str>, u8)>,
}

/// A popup's tree, and whose it is
#[derive(Clone)]
pub(crate) struct Tree {
    pub plugin: Arc<str>,
    pub root: Arc<Node>,
    pub from: super::Click,
}

pub(crate) struct Popup {
    pub tip: String,
    pub tree: Option<Tree>,
    /// The icon as it is under the mouse
    pub lit: Option<Arc<Pixmap>>,
}

impl Mark {
    fn new(pixels: Arc<Pixmap>, tip: &str) -> Self {
        Self { pixels, tip: tip.chars().filter(|c| !c.is_control()).take(120).collect(), popup: None, click: None, themed: None, text: None }
    }

    pub(crate) fn popup(&self) -> Option<Popup> {
        let lit = || Some(Self::in_colour(self.themed.as_ref()?, "interactive-text-hover", "")?.pixels);
        (!self.tip.is_empty()).then(|| Popup { tip: self.tip.clone(), tree: self.popup.clone(), lit: lit() })
    }

    /// A text has none
    pub(crate) fn data_url(&self) -> Option<String> {
        if self.text.is_some() { return None; }
        Self::png(&self.pixels)
    }

    /// The text a row draws for this piece
    pub(crate) fn small_text(piece: &Piece) -> Option<Self> {
        static NOTHING: LazyLock<Option<Arc<Pixmap>>> = LazyLock::new(|| Pixmap::new(1, 1).map(Arc::new));
        let px = piece.px?.clamp(10, 16);
        let text: String = piece.text.chars().filter(|c| !c.is_control()).take(48).collect();
        if text.trim().is_empty() { return None; }
        let tip = piece.tip.as_deref().unwrap_or_default();
        Some(Self { text: Some((text.into(), px)), ..Self::new(NOTHING.clone()?, tip) })
    }

    pub(crate) fn png(pixels: &Pixmap) -> Option<String> {
        Some(format!("data:image/png;base64,{}", crate::badges::base64(&pixels.encode_png().ok()?)))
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
        Self::svg(&named_svg(name)?, Some(tint.unwrap_or(0xffb5bac1)), tip)
    }

    pub(crate) fn glyph(glyph: &Glyph, text: &str) -> Option<Self> {
        let tip = if text.is_empty() { glyph.fallback.as_deref().unwrap_or_default() } else { text };
        match &glyph.image {
            Image::Named(name) => Self::from_name(name, glyph.argb, tip),
            Image::Svg(svg) if glyph.argb.is_none() && svg.contains("currentColor") => {
                Some(Self { themed: Some(svg.as_str().into()), ..Self::in_colour(svg, "interactive-text-default", tip)? })
            }
            Image::Svg(svg) => Self::svg(&in_theme(svg), glyph.argb, tip),
            // Only `native_ui::motion` can move them
            Image::Frames { svgs, .. } | Image::Cued { svgs, .. } => {
                Self::glyph(&Glyph { image: Image::Svg(svgs.first()?.clone()), ..glyph.clone() }, text)
            }
            _ => None,
        }
    }

    /// Its `currentColor` only: other colours in it stay
    fn in_colour(svg: &str, token: &str, tip: &str) -> Option<Self> {
        let [a, r, g, b] = super::token_argb(&[token]).to_be_bytes();
        Self::svg(&svg.replace("currentColor", &format!("#{r:02x}{g:02x}{b:02x}{a:02x}")), None, tip)
    }

    fn svg(svg: &str, tint: Option<u32>, tip: &str) -> Option<Self> {
        if svg.len() > 8192 { return None; }
        let cached = IMAGES.lock().ok().and_then(|images| {
            images.iter().find(|(src, c, _)| src == svg && *c == tint).map(|(_, _, px)| Arc::clone(px))
        });
        let pixels = match cached {
            Some(pixels) => pixels,
            None => {
                let pixels = Arc::new(Self::rasterize(svg, tint)?);
                if let Ok(mut images) = IMAGES.lock() {
                    if let Some((_, _, existing)) = images.iter().find(|(src, c, _)| src == svg && *c == tint) {
                        return Some(Self::new(Arc::clone(existing), tip));
                    }
                    if images.len() >= 64 { images.remove(0); }
                    images.push((svg.into(), tint, Arc::clone(&pixels)));
                }
                pixels
            }
        };
        Some(Self::new(pixels, tip))
    }

    /// One of a moving icon's pictures. It may have nearly as many as `IMAGES` holds, so in there they'd push
    /// out the other icons, and they're kept side by side in one anyway
    pub(crate) fn unkept(svg: &str, argb: u32) -> Option<Pixmap> {
        Self::rasterize(&in_theme(svg), Some(argb))
    }

    fn rasterize(svg: &str, tint: Option<u32>) -> Option<Pixmap> {
        let tree = svg_tree(svg)?;
        let (w, h) = (tree.size().width(), tree.size().height());
        let scale = 48.0 / w.max(h);
        if !scale.is_finite() { return None; }
        let transform = Transform::from_scale(scale, scale).post_translate((48.0 - w * scale) / 2.0, (48.0 - h * scale) / 2.0);
        let mut pixels = Pixmap::new(48, 48)?;
        resvg::render(&tree, transform, &mut pixels.as_mut());
        if let Some(argb) = tint {
            let [a, r, g, b] = argb.to_be_bytes();
            for pixel in pixels.data_mut().chunks_exact_mut(4) {
                let alpha = u16::from(pixel[3]) * u16::from(a) / 255;
                pixel.copy_from_slice(&[r, g, b, 255].map(|c| (u16::from(c) * alpha / 255) as u8));
            }
        }
        pixels.pixels().iter().any(|p| p.alpha() > 0).then_some(pixels)
    }
}

/// With the theme's colours in place of `var(--icon-muted)`, as an SVG in Discord's own pages would have them
fn in_theme(svg: &str) -> Cow<'_, str> {
    if !svg.contains("var(--") { return Cow::Borrowed(svg); }
    let mut parts = svg.split("var(--");
    let mut out = String::from(parts.next().unwrap_or_default());
    for part in parts {
        let Some((name, rest)) = part.split_once(')') else { return Cow::Borrowed(svg) };
        let [a, r, g, b] = super::token_argb(&[name.trim()]).to_be_bytes();
        out.push_str(&format!("#{r:02x}{g:02x}{b:02x}{a:02x}{rest}"));
    }
    Cow::Owned(out)
}

fn say_missing(name: &str) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let name: String = name.chars().take(40).collect();
    let Ok(mut said) = SAID.lock() else { return };
    if said.len() < 64 && !said.contains(&name) {
        crate::log(&format!("icons: a plugin asked for {name:?}, which Evi doesn't have"));
        said.push(name);
    }
}

/// An icon by the name plugins ask for it with, black
pub(crate) fn named_svg(name: &str) -> Option<String> {
    if let Some((_, shapes)) = OUTLINES.iter().find(|(n, _)| *n == name) {
        return Some(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{shapes}</g></svg>"#));
    }
    let name = match name { "CircleInformation" => "info", "Microphone" => "mic", n => n };
    let Some((_, even_odd, paths)) = icons::ICONS.iter().find(|(n, ..)| n.eq_ignore_ascii_case(name)) else {
        say_missing(name);
        return None;
    };
    let rule = if *even_odd { "evenodd" } else { "nonzero" };
    let mut svg = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">"#);
    for path in *paths { svg.push_str(&format!(r#"<path fill-rule="{rule}" d="{path}"/>"#)); }
    svg.push_str("</svg>");
    Some(svg)
}

/// Only shapes: nothing that reads files, repeats itself or takes long
pub(crate) fn svg_tree(svg: &str) -> Option<usvg::Tree> {
    if svg.len() > 8192 { return None; }
    let doc = usvg::roxmltree::Document::parse(svg).ok()?;
    for (i, node) in doc.descendants().filter(|n| n.is_element()).enumerate() {
        if i >= 64 || node.ancestors().count() > 12
            || !matches!(node.tag_name().name(), "svg" | "g" | "path" | "circle" | "ellipse" | "rect" | "line" | "polygon" | "polyline" | "title" | "desc" | "linearGradient" | "radialGradient" | "stop" | "mask")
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
    usvg::Tree::from_xmltree(&doc, &options).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_external_images_take_no_space() {
        for doc in ["<svg/>", "<image href='file:///missing.png'/>", "<use href='#x'/>", "<filter/>", "<script/>"] {
            let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8">{doc}</svg>"#);
            assert!(Mark::svg(&svg, None, "").is_none());
        }
        assert!(Mark::named("NotAnIcon", "icon-muted", "").is_none());
        assert!(Mark::from_name("Clock", Some(0), "").is_none());
    }

    #[test]
    fn every_icon_the_sdk_names_has_a_picture() {
        use evi_plugin::Icon;
        for icon in [
            Icon::VOICE, Icon::MICROPHONE, Icon::MUTED, Icon::HEADPHONES, Icon::DEAFENED, Icon::STREAMING, Icon::VIDEO, Icon::CLOCK, Icon::CALENDAR, Icon::STAR,
            Icon::HEART, Icon::BELL, Icon::EYE, Icon::PIN, Icon::LOCK, Icon::GLOBE, Icon::INFO, Icon::CHECK, Icon::WARNING,
        ] {
            assert!(Mark::from_name(icon.name(), None, "").is_some(), "{icon:?}");
        }
    }

    #[test]
    fn an_svg_in_the_themes_colour_lights_up() {
        let svg = |fill: &str| format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><path fill="{fill}" d="M0 0h8v8H0Z"/></svg>"#);
        let popup = |glyph: Glyph| Mark::glyph(&glyph, "In voice").unwrap().popup().unwrap();
        assert!(popup(Glyph::svg(svg("currentColor"), None)).lit.is_some());
        assert!(popup(Glyph::svg(svg("currentColor"), Some(0xff11_2233))).lit.is_none());
        assert!(popup(Glyph::svg(svg("#fff"), None)).lit.is_none());
        let both = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><path fill="currentColor" d="M0 0h4v8H0Z"/><path fill="#ff0000" d="M4 0h4v8H4Z"/></svg>"##;
        let lit = popup(Glyph::svg(both, None)).lit.unwrap();
        let at = |x| lit.pixel(x, 24).unwrap().demultiply();
        assert_eq!((at(40).red(), at(40).green(), at(40).blue()), (255, 0, 0), "its own colour stays");
        assert_ne!(at(8), at(40));
    }

    #[test]
    fn a_mask_and_the_themes_colours_are_drawn() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><mask id="m"><rect width="24" height="24" fill="white"/><circle cx="18" cy="18" r="6" fill="black"/></mask><g mask="url(#m)"><path fill="var(--icon-muted)" d="M0 0h24v24H0Z"/></g></svg>"##;
        let mark = Mark::glyph(&Glyph::svg(svg, None), "").unwrap();
        let at = |x, y| mark.pixels.pixel(x, y).unwrap().demultiply();
        let [a, r, g, b] = super::super::token_argb(&["icon-muted"]).to_be_bytes();
        let near = |x: u8, y: u8| x.abs_diff(y) < 4;
        let shown = at(8, 8);
        assert!(near(shown.red(), r) && near(shown.green(), g) && near(shown.blue(), b) && near(shown.alpha(), a));
        assert_eq!(at(36, 36).alpha(), 0, "cut out");
        assert_eq!(in_theme("a var(--icon-muted b"), "a var(--icon-muted b");
    }

    #[test]
    fn gradients_are_drawn() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><linearGradient id="g"><stop offset="0" stop-color="#ff0000"/><stop offset="1" stop-color="#0000ff"/></linearGradient><path fill="url(#g)" d="M0 0h8v8H0Z"/></svg>"##;
        let mark = Mark::glyph(&Glyph::svg(svg, None), "").unwrap();
        let at = |x| mark.pixels.pixel(x, 24).unwrap();
        assert!(at(2).red() > 200 && at(2).blue() < 50 && at(45).blue() > 200 && at(45).red() < 50);
    }

    #[test]
    fn pixels_are_shared_but_tooltips_and_colours_are_not() {
        let a = Mark::from_name("Clock", None, "one").unwrap();
        let b = Mark::from_name("Clock", None, "two").unwrap();
        let c = Mark::from_name("Clock", Some(0xffff0000), "one").unwrap();
        assert!(Arc::ptr_eq(&a.pixels, &b.pixels) && b.tip == "two" && !Arc::ptr_eq(&a.pixels, &c.pixels));
    }

    #[test]
    fn tint_is_premultiplied_and_keeps_aspect_ratio() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 6"><rect width="12" height="6"/></svg>"#;
        let mark = Mark::svg(svg, Some(0x80ff0000), "test\nname").unwrap();
        assert_eq!(mark.tip, "testname");
        let p = mark.pixels.pixel(24, 12).unwrap();
        assert_eq!(mark.pixels.pixel(24, 11).unwrap().alpha(), 0);
        assert_eq!([p.red(), p.green(), p.blue(), p.alpha()], [128, 0, 0, 128]);
        assert_eq!(mark.pixels.pixel(24, 36).unwrap().alpha(), 0);
    }
}
