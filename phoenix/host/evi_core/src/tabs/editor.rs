//! Themes > Editor, drawn natively (see ui.rs for the widgets and how a frame works).
//!
//! Evi's theme editor (src/renderer/ui/ThemeEditor.tsx, src/renderer/themeEditor.ts and
//! src/shared/themeEditor.ts): start from Discord's dark or light colours or from a theme you have,
//! pick colours, save it into the themes folder exactly as Evi writes it, and send it to the Theme
//! Store for review. On Phoenix a saved theme that's switched on restyles Phoenix at once
//! (colours.rs); a preview here shows the colours before that.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

use crate::data;
use crate::paint::{Colour, Rect};
use crate::ui::{ts, Ui};

// ---- the model (src/shared/themeEditor.ts) ----------------------------------------------------------

const KEYS: [&str; 13] = ["frame", "chat", "panel", "popout", "input", "text", "strong", "muted", "icon", "accent", "link", "mention", "highlight"];
const FRAME: usize = 0;
const CHAT: usize = 1;
const PANEL: usize = 2;
const POPOUT: usize = 3;
const INPUT: usize = 4;
const TEXT: usize = 5;
const STRONG: usize = 6;
const MUTED: usize = 7;
const ICON: usize = 8;
const ACCENT: usize = 9;
const LINK: usize = 10;
const MENTION: usize = 11;
const HIGHLIGHT: usize = 12;

/// (name, hint) per colour, en.ts themeEditor.color.*
const LABELS: [(&str, &str); 13] = [
    ("App frame", "Server list and title bar"),
    ("Chat", "Messages and the member list"),
    ("Panels", "Channel list, cards and settings"),
    ("Popouts and menus", "Profiles, menus, tooltips and dialogs"),
    ("Message box", "Where you type"),
    ("Text", "Messages and most of what you read"),
    ("Headings and names", "Titles, usernames and icons you point at"),
    ("Muted text", "Timestamps, hints and channel names"),
    ("Icons", "Buttons in toolbars and the chat bar"),
    ("Accent", "Buttons, switches and unread pills"),
    ("Links", "Links in messages"),
    ("Mentions", "@mentions and their pill"),
    ("Mentioned messages", "The tint on messages that mention you"),
];

const GROUPS: [(&str, &[usize]); 3] = [
    ("Backgrounds", &[FRAME, CHAT, PANEL, POPOUT, INPUT]),
    ("Text and icons", &[TEXT, STRONG, MUTED, ICON]),
    ("Accents", &[ACCENT, LINK, MENTION, HIGHLIGHT]),
];

/// The minimum contrast on Chat before a colour gets a warning: body text needs more than the rest
const MIN_CONTRAST: [f32; 13] = [0.0, 0.0, 0.0, 0.0, 0.0, 4.5, 4.5, 3.0, 3.0, 0.0, 3.0, 0.0, 0.0];

/// Discord's own colours, measured from its stylesheet (Dark, and Light)
const PRESET_DARK: [&str; 13] = ["#2c2d32", "#323339", "#36373e", "#393a41", "#393a41", "#f3f3f4", "#ffffff", "#abacb2", "#c5c6ca", "#5865f2", "#76aff6", "#5865f2", "#f8a300"];
const PRESET_LIGHT: [&str; 13] = ["#f3f3f4", "#fbfbfb", "#fbfbfb", "#ffffff", "#ffffff", "#2e2e34", "#28282d", "#6c6d76", "#595a63", "#5865f2", "#006dd4", "#5865f2", "#f8a300"];

const RADIUS_MIN: i32 = 0;
const RADIUS_MAX: i32 = 200;
const RADIUS_STEP: i32 = 25;
const MAX_FONT: usize = 64;
/// Discord's corner radius steps, in px at 100%
const RADII: [(&str, f32); 6] = [("xs", 4.0), ("sm", 8.0), ("md", 12.0), ("lg", 16.0), ("xl", 24.0), ("xxl", 32.0)];
const EXTRA_MARKER: &str = "/* Extra CSS */";
const EDITOR_NOTE: &str = "/* Made with Evi's theme editor. ";
/// src/shared/themes.ts MAX_THEME_BYTES
const MAX_THEME_BYTES: usize = 2 * 1024 * 1024;
const MAX_COMMUNITY_THEME_BYTES: usize = 512 * 1024;
const MAX_SCREENSHOT_BYTES: usize = 1024 * 1024;
const ALLOWED_THEME_HOSTS: [&str; 2] = ["cdn.discordapp.com", "media.discordapp.net"];

#[derive(Clone, PartialEq, Debug)]
struct Draft {
    name: String,
    description: String,
    author: String,
    version: String,
    light: bool,
    colors: [String; 13],
    radius: i32,
    font: String,
    extra_css: String,
    /// (lang, name, description) from `@name:de` tags, kept as they were
    locales: Vec<(String, String, String)>,
}

fn blank_draft(light: bool) -> Draft {
    let preset = if light { PRESET_LIGHT } else { PRESET_DARK };
    Draft {
        name: String::new(),
        description: String::new(),
        author: String::new(),
        version: "1.0.0".into(),
        light,
        colors: preset.map(String::from),
        radius: 100,
        font: String::new(),
        extra_css: String::new(),
        locales: Vec::new(),
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// #rgb, #rrggbb, #rrggbbaa (alpha dropped) and rgb()/rgba() as #rrggbb
fn to_hex(raw: &str) -> Option<String> {
    let v = raw.trim().to_lowercase();
    let hex = |s: &str| s.chars().all(|c| c.is_ascii_hexdigit());
    if let Some(h) = v.strip_prefix('#') {
        if h.len() == 3 && hex(h) {
            let c: Vec<char> = h.chars().collect();
            return Some(format!("#{0}{0}{1}{1}{2}{2}", c[0], c[1], c[2]));
        }
        if (h.len() == 6 || h.len() == 8) && hex(h) {
            return Some(format!("#{}", &h[..6]));
        }
        return None;
    }
    let rest = v.strip_prefix("rgba(").or_else(|| v.strip_prefix("rgb("))?;
    let b = rest.as_bytes();
    let mut i = 0;
    let skip_ws = |i: &mut usize| {
        while *i < b.len() && b[*i].is_ascii_whitespace() {
            *i += 1;
        }
    };
    let num = |i: &mut usize| -> Option<u32> {
        let s = *i;
        while *i < b.len() && b[*i].is_ascii_digit() && *i - s < 3 {
            *i += 1;
        }
        if *i == s {
            return None;
        }
        rest[s..*i].parse().ok()
    };
    let sep = |i: &mut usize| -> bool {
        let s = *i;
        while *i < b.len() && (b[*i].is_ascii_whitespace() || b[*i] == b',') {
            *i += 1;
        }
        *i > s
    };
    skip_ws(&mut i);
    let r = num(&mut i)?;
    if !sep(&mut i) {
        return None;
    }
    let g = num(&mut i)?;
    if !sep(&mut i) {
        return None;
    }
    let bl = num(&mut i)?;
    // \b after the last digit
    if i < b.len() && is_word(b[i] as char) {
        return None;
    }
    if r > 255 || g > 255 || bl > 255 {
        return None;
    }
    Some(format!("#{r:02x}{g:02x}{bl:02x}"))
}

/// The colour a hex field's text means: the leading # can be left out
fn field_hex(text: &str) -> Option<String> {
    let v = text.trim();
    if v.starts_with('#') || v.to_lowercase().starts_with("rgb") && v.contains('(') {
        to_hex(v)
    } else {
        to_hex(&format!("#{v}"))
    }
}

fn rgb_of(hex: &str) -> [f32; 3] {
    let c = Colour::hex(hex);
    [c.0[0], c.0[1], c.0[2]]
}

/// WCAG contrast ratio of two #rrggbb colours, 1 to 21
fn contrast(a: &str, b: &str) -> f32 {
    let lum = |hex: &str| {
        let [r, g, b] = rgb_of(hex).map(|c| if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (x, y) = (lum(a), lum(b));
    let (hi, lo) = if x > y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

fn mix(color: &str, percent: i32, other: &str) -> String {
    format!("color-mix(in oklab, {color} {percent}%, {other})")
}

fn tint(color: &str, percent: i32) -> String {
    format!("color-mix(in srgb, {color} {percent}%, transparent)")
}

/// A header value on one line, with nothing that would end the comment or start another tag
fn header_value(value: &str) -> String {
    let s = value.replace("*/", "");
    let mut collapsed = String::new();
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !space {
                collapsed.push(' ');
            }
            space = true;
        } else {
            collapsed.push(c);
            space = false;
        }
    }
    let chars: Vec<char> = collapsed.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let at_start = i == 0 || chars[i - 1].is_whitespace();
        if c == '@' && at_start && chars.get(i + 1).is_some_and(|n| is_word(*n)) {
            continue;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// Font family names only: letters, digits, spaces and dashes, so a font can't close the declaration
fn clean_font(font: &str) -> String {
    let kept: String = font.chars().filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '_' || *c == '-' || c.is_whitespace()).collect();
    let collapsed = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(MAX_FONT).collect::<String>().trim().to_string()
}

fn clamp_radius(radius: f32) -> i32 {
    let r = if radius.is_finite() { radius } else { 100.0 };
    let stepped = ((r / RADIUS_STEP as f32) + 0.5).floor() as i32 * RADIUS_STEP;
    stepped.clamp(RADIUS_MIN, RADIUS_MAX)
}

/// The variables each part of the theme sets, grouped and commented the way the file shows them
fn sections(d: &Draft) -> Vec<(String, Vec<(String, String)>)> {
    let c = |k: usize| d.colors[k].as_str();
    let toward = if d.light { "#000000" } else { "#ffffff" };
    let v = |pairs: Vec<(&str, String)>| pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Vec<_>>();
    let s = |x: &str| x.to_string();
    let mut out = vec![
        (
            s("Backgrounds"),
            v(vec![
                ("--background-base-lowest", s(c(FRAME))),
                ("--app-frame-background", s(c(FRAME))),
                ("--background-base-lower", s(c(CHAT))),
                ("--background-base-low", s(c(PANEL))),
                ("--background-surface-high", s(c(POPOUT))),
                ("--background-surface-higher", mix(c(POPOUT), 96, c(STRONG))),
                ("--background-surface-highest", mix(c(POPOUT), 92, c(STRONG))),
                ("--modal-background", s(c(POPOUT))),
                ("--modal-footer-background", s(c(POPOUT))),
                ("--chat-background-default", s(c(INPUT))),
                ("--channeltextarea-background", s(c(INPUT))),
                ("--scrollbar-auto-thumb", mix(c(MUTED), 40, c(CHAT))),
                ("--scrollbar-thin-thumb", mix(c(MUTED), 40, c(CHAT))),
            ]),
        ),
        (
            s("Names older Discord builds use for the same surfaces"),
            v(vec![
                ("--background-tertiary", s(c(FRAME))),
                ("--background-primary", s(c(CHAT))),
                ("--chat-background", s(c(CHAT))),
                ("--background-secondary", s(c(PANEL))),
                ("--background-secondary-alt", s(c(POPOUT))),
                ("--background-floating", s(c(POPOUT))),
            ]),
        ),
        (
            s("Text"),
            v(vec![
                ("--text-default", s(c(TEXT))),
                ("--text-normal", s(c(TEXT))),
                ("--input-text-default", s(c(TEXT))),
                ("--text-strong", s(c(STRONG))),
                ("--header-primary", s(c(STRONG))),
                ("--interactive-text-hover", s(c(STRONG))),
                ("--interactive-text-active", s(c(STRONG))),
                ("--text-subtle", mix(c(TEXT), 50, c(MUTED))),
                ("--interactive-text-default", mix(c(TEXT), 50, c(MUTED))),
                ("--text-muted", s(c(MUTED))),
                ("--header-secondary", s(c(MUTED))),
                ("--chat-text-muted", s(c(MUTED))),
                ("--channels-default", s(c(MUTED))),
                ("--input-placeholder-text-default", s(c(MUTED))),
            ]),
        ),
        (
            s("Icons"),
            v(vec![
                ("--icon-default", s(c(ICON))),
                ("--icon-subtle", s(c(ICON))),
                ("--interactive-icon-default", s(c(ICON))),
                ("--interactive-normal", s(c(ICON))),
                ("--input-icon-default", s(c(ICON))),
                ("--icon-strong", s(c(STRONG))),
                ("--interactive-icon-hover", s(c(STRONG))),
                ("--interactive-icon-active", s(c(STRONG))),
                ("--interactive-hover", s(c(STRONG))),
                ("--interactive-active", s(c(STRONG))),
                ("--icon-muted", s(c(MUTED))),
                ("--interactive-muted", mix(c(MUTED), 60, c(CHAT))),
            ]),
        ),
        (
            s("Accent: buttons, switches, unread pills"),
            v(vec![
                ("--control-primary-background-default", s(c(ACCENT))),
                ("--control-primary-background-hover", mix(c(ACCENT), 88, "#000000")),
                ("--control-primary-background-active", mix(c(ACCENT), 76, "#000000")),
                ("--background-brand", s(c(ACCENT))),
                ("--badge-background-brand", s(c(ACCENT))),
                ("--interactive-accent-background-hover", s(c(ACCENT))),
                ("--interactive-accent-background-selected", s(c(ACCENT))),
                ("--input-border-active", s(c(ACCENT))),
                ("--brand-500", s(c(ACCENT))),
                ("--brand-560", mix(c(ACCENT), 88, "#000000")),
                ("--brand-360", mix(c(ACCENT), 70, toward)),
                ("--control-brand-foreground", mix(c(ACCENT), 70, toward)),
                ("--control-brand-foreground-new", mix(c(ACCENT), 70, toward)),
                ("--text-brand", mix(c(ACCENT), 70, toward)),
                ("--icon-brand", mix(c(ACCENT), 70, toward)),
            ]),
        ),
        (
            s("Links and mentions"),
            v(vec![
                ("--text-link", s(c(LINK))),
                ("--icon-link", s(c(LINK))),
                ("--mention-background", tint(c(MENTION), 24)),
                ("--mention-foreground", mix(c(MENTION), 45, c(STRONG))),
                ("--message-mentioned-background-default", tint(c(HIGHLIGHT), 10)),
                ("--message-mentioned-background-hover", tint(c(HIGHLIGHT), 6)),
                ("--background-mentioned", tint(c(HIGHLIGHT), 10)),
                ("--background-mentioned-hover", tint(c(HIGHLIGHT), 6)),
                ("--info-warning-foreground", s(c(HIGHLIGHT))),
            ]),
        ),
    ];
    let radius = clamp_radius(d.radius as f32);
    if radius != 100 {
        out.push((
            format!("Corners, {radius}% of Discord's"),
            RADII.iter().map(|(step, px)| (format!("--radius-{step}"), format!("{}px", (px * radius as f32 / 100.0 + 0.5).floor() as i32))).collect(),
        ));
    }
    let font = clean_font(&d.font);
    if !font.is_empty() {
        out.push((s("Font"), vec![(s("--font-primary"), format!("\"{font}\", \"gg sans\", \"Noto Sans\", sans-serif"))]));
    }
    out
}

/// The theme file for a draft: a BetterDiscord-style header, the variables, then any extra CSS
fn build_css(d: &Draft) -> String {
    let mut header: Vec<(String, String)> = vec![
        ("name".into(), {
            let n = header_value(&d.name);
            if n.is_empty() {
                "Untitled theme".into()
            } else {
                n
            }
        }),
        ("description".into(), header_value(&d.description)),
        ("author".into(), header_value(&d.author)),
        ("version".into(), {
            let v = header_value(&d.version);
            if v.is_empty() {
                "1.0.0".into()
            } else {
                v
            }
        }),
        ("base".into(), if d.light { "light" } else { "dark" }.into()),
    ];
    for (lang, name, desc) in &d.locales {
        header.push((format!("name:{lang}"), header_value(name)));
        header.push((format!("description:{lang}"), header_value(desc)));
    }
    let header: Vec<String> = header.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!(" * @{k} {v}")).collect();
    let selectors: &[&str] = if d.light { &[".theme-light"] } else { &[".theme-dark", ".theme-darker", ".theme-midnight"] };
    let scope = if d.light { "Discord's light mode only: the dark modes stay as they are." } else { "Discord's dark modes only: light mode stays as it is." };
    let body = sections(d)
        .into_iter()
        .map(|(title, decls)| {
            let mut lines = vec![format!("    /* {title} */")];
            lines.extend(decls.into_iter().map(|(k, v)| format!("    {k}: {v};")));
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let is = format!(":is({})", selectors.join(", "));
    let gradients = ["lowest", "lower", "low", "high", "higher", "highest", "chat", "chat-preview", "app-frame"]
        .iter()
        .map(|g| format!("    --background-gradient-{g}: initial;"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut parts = vec![
        format!("/**\n{}\n */", header.join("\n")),
        format!("{EDITOR_NOTE}{scope} */\n{} {{\n{body}\n}}", selectors.join(",\n")),
        [
            "/*".to_string(),
            " * Nitro colour themes paint the chat, sidebars and title bar with these gradients instead of the".into(),
            " * colours above. Every use falls back to a --background-base-* colour, so clearing them is enough.".into(),
            " */".into(),
            format!(".custom-theme-background{is},\n{is} .custom-theme-background,\n.custom-theme-background {is} {{\n{gradients}\n}}"),
        ]
        .join("\n"),
    ];
    let extra = d.extra_css.trim();
    if !extra.is_empty() {
        parts.push(format!("{EXTRA_MARKER}\n{extra}"));
    }
    format!("{}\n", parts.join("\n\n"))
}

/// Where each colour is read from, first match wins: the editor's own variable, then older names
const READ_FROM: [&[&str]; 13] = [
    &["--background-base-lowest", "--app-frame-background", "--background-tertiary"],
    &["--background-base-lower", "--background-primary", "--chat-background"],
    &["--background-base-low", "--background-secondary"],
    &["--background-surface-high", "--background-floating", "--modal-background"],
    &["--chat-background-default", "--channeltextarea-background"],
    &["--text-default", "--text-normal"],
    &["--text-strong", "--header-primary"],
    &["--text-muted", "--header-secondary"],
    &["--icon-default", "--interactive-normal"],
    &["--control-primary-background-default", "--brand-500", "--brand-experiment"],
    &["--text-link"],
    &["--mention-background"],
    &["--info-warning-foreground", "--message-mentioned-background-default", "--background-mentioned"],
];

/// Comments out of the way, so a commented-out declaration isn't read
fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        match rest[start + 2..].find("*/") {
            Some(end) => {
                out.push_str(&rest[..start]);
                rest = &rest[start + 2 + end + 2..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

/// The first value `css` gives a custom property
fn declared(css: &str, name: &str) -> Option<String> {
    let b = css.as_bytes();
    let mut from = 0;
    while let Some(p) = css[from..].find(name) {
        let at = from + p;
        from = at + 1;
        if at > 0 && !matches!(b[at - 1], b';' | b'{' | b' ' | b'\t' | b'\n' | b'\r' | 0x0c) {
            continue;
        }
        let mut i = at + name.len();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() || b[i] != b':' {
            continue;
        }
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let s = i;
        while i < b.len() && !matches!(b[i], b';' | b'{' | b'}') {
            i += 1;
        }
        if i > s {
            return Some(css[s..i].trim().to_string());
        }
    }
    None
}

/// A colour from a declared value: the value itself, or the first colour in a color-mix()
fn color_of(value: Option<String>) -> Option<String> {
    let value = value?;
    if let Some(h) = to_hex(&value) {
        return Some(h);
    }
    let lower = value.to_lowercase();
    let b = lower.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'#' {
            let mut n = 0;
            while i + 1 + n < b.len() && b[i + 1 + n].is_ascii_hexdigit() {
                n += 1;
            }
            let after_ok = i + 1 + n >= b.len() || !is_word(b[i + 1 + n] as char);
            if (3..=8).contains(&n) && after_ok {
                return to_hex(&lower[i..i + 1 + n]);
            }
        // Bytes: `i` can be inside a letter (a custom property's name in Chinese)
        } else if b[i..].starts_with(b"rgb(") || b[i..].starts_with(b"rgba(") {
            if let Some(close) = lower[i..].find(')') {
                return to_hex(&lower[i..i + close + 1]);
            }
        }
    }
    None
}

fn is_editor_theme(css: &str) -> bool {
    css.contains(EDITOR_NOTE)
}

/// The leading `/* ... */` of a file: (whole comment, its inside)
fn header_comment(css: &str) -> Option<(&str, &str)> {
    let start = css.len() - css.trim_start().len();
    let rest = &css[start..];
    if !rest.starts_with("/*") {
        return None;
    }
    let end = rest[2..].find("*/")?;
    Some((&rest[..end + 4], &rest[2..end + 2]))
}

struct Meta {
    name: String,
    description: String,
    author: String,
    version: String,
    locales: Vec<(String, String, String)>,
}

/// parseThemeMeta (src/shared/themes.ts): the header's @tags
fn parse_meta(css: &str, file: &str) -> Meta {
    let header: Vec<char> = header_comment(css).map_or("", |h| h.1).chars().collect();
    let mut tags: Vec<(String, String)> = Vec::new();
    let mut locales: Vec<(String, String, String)> = Vec::new();
    let n = header.len();
    let mut i = 0;
    while i < n {
        if header[i] != '@' || !(i == 0 || header[i - 1].is_whitespace()) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < n && is_word(header[j]) {
            j += 1;
        }
        if j == i + 1 {
            i += 1;
            continue;
        }
        let key: String = header[i + 1..j].iter().collect::<String>().to_lowercase();
        let mut lang = String::new();
        if j < n && header[j] == ':' {
            let mut k = j + 1;
            while k < n && header[k].is_ascii_alphabetic() {
                k += 1;
            }
            let letters = k - (j + 1);
            if (2..=3).contains(&letters) {
                let mut end = k;
                if k < n && header[k] == '-' {
                    let mut m = k + 1;
                    while m < n && header[m].is_ascii_alphanumeric() {
                        m += 1;
                    }
                    if (2..=8).contains(&(m - k - 1)) {
                        end = m;
                    }
                }
                lang = header[j + 1..end].iter().collect();
                j = end;
            } else {
                i += 1;
                continue;
            }
        }
        let mut k = j;
        while k < n && (header[k] == ' ' || header[k] == '\t') {
            k += 1;
        }
        if k == j {
            i += 1;
            continue;
        }
        // The value runs to the next tag or the line's end
        let start = k;
        let mut p = start;
        let ends_here = |p: usize| -> bool {
            let mut q = p;
            while q < n && (header[q] == ' ' || header[q] == '\t') {
                q += 1;
            }
            if q >= n || header[q] == '\n' || (header[q] == '\r' && q + 1 < n && header[q + 1] == '\n') {
                return true;
            }
            if q > p && header[q] == '@' {
                let mut r = q + 1;
                while r < n && is_word(header[r]) {
                    r += 1;
                }
                if r > q + 1 {
                    if r < n && header[r] == ':' {
                        let mut t = r + 1;
                        while t < n && (is_word(header[t]) || header[t] == '-') {
                            t += 1;
                        }
                        if t > r + 1 {
                            r = t;
                        }
                    }
                    return r < n && (header[r] == ' ' || header[r] == '\t');
                }
            }
            false
        };
        while p < n && header[p] != '\n' && !ends_here(p) {
            p += 1;
        }
        let text: String = header[start..p].iter().collect::<String>().trim().to_string();
        i = p.max(i + 1);
        if text.is_empty() {
            continue;
        }
        if !lang.is_empty() {
            if key != "name" && key != "description" {
                continue;
            }
            let at = match locales.iter().position(|l| l.0 == lang) {
                Some(at) => at,
                None => {
                    locales.push((lang.clone(), String::new(), String::new()));
                    locales.len() - 1
                }
            };
            let l = &mut locales[at];
            let slot = if key == "name" { &mut l.1 } else { &mut l.2 };
            if slot.is_empty() {
                *slot = text;
            }
        } else if !tags.iter().any(|t| t.0 == key) {
            tags.push((key, text));
        }
    }
    let tag = |k: &str| tags.iter().find(|t| t.0 == k).map(|t| t.1.clone());
    let file_name = if file.to_lowercase().ends_with(".css") { &file[..file.len() - 4] } else { file };
    Meta {
        name: tag("name").unwrap_or_else(|| file_name.to_string()),
        description: tag("description").unwrap_or_default(),
        author: tag("author").unwrap_or_default(),
        version: tag("version").unwrap_or_else(|| "1.0.0".into()),
        locales,
    }
}

/// A draft from a theme file: colours it doesn't set, or sets unreadably, are the preset's
fn parse_theme_css(css: &str, file: &str) -> (Draft, Meta) {
    let meta = parse_meta(css, file);
    let header_base = header_comment(css).and_then(|(whole, _)| {
        let lower = whole.to_lowercase();
        let cs: Vec<char> = lower.chars().collect();
        let mut found = None;
        let mut from = 0;
        while let Some(p) = lower[from..].find("@base") {
            let at = from + p;
            from = at + 1;
            let ci = lower[..at].chars().count();
            if ci > 0 && !cs[ci - 1].is_whitespace() {
                continue;
            }
            let rest = &lower[at + 5..];
            let trimmed = rest.trim_start_matches([' ', '\t']);
            if trimmed.len() == rest.len() {
                continue;
            }
            for b in ["dark", "light"] {
                if trimmed.starts_with(b) && !trimmed[b.len()..].chars().next().is_some_and(is_word) {
                    found = Some(b == "light");
                }
            }
            if found.is_some() {
                break;
            }
        }
        found
    });
    let extra_at = css.find(EXTRA_MARKER);
    let editor_part = strip_comments(extra_at.map_or(css, |e| &css[..e]));
    let word_after = |s: &str, pat: &str| {
        let mut from = 0;
        while let Some(p) = s[from..].find(pat) {
            let end = from + p + pat.len();
            if !s[end..].chars().next().is_some_and(|c| is_word(c) || c == '-') || !s[end..].chars().next().is_some_and(is_word) {
                return true;
            }
            from = end;
        }
        false
    };
    let light = match header_base {
        Some(l) => l,
        None => word_after(&editor_part, ".theme-light") && !word_after(&editor_part, ".theme-dark") && !word_after(&editor_part, ".theme-darker") && !word_after(&editor_part, ".theme-midnight"),
    };
    let mut d = blank_draft(light);
    for (k, names) in READ_FROM.iter().enumerate() {
        for name in names.iter() {
            if let Some(c) = color_of(declared(&editor_part, name)) {
                d.colors[k] = c;
                break;
            }
        }
    }
    if let Some(sm) = declared(&editor_part, "--radius-sm") {
        if let Some(num) = sm.strip_suffix("px") {
            let ok = !num.is_empty() && num.chars().all(|c| c.is_ascii_digit() || c == '.') && num.starts_with(|c: char| c.is_ascii_digit()) && num.matches('.').count() <= 1 && !num.ends_with('.');
            if let (true, Ok(v)) = (ok, num.parse::<f32>()) {
                d.radius = clamp_radius(v / 8.0 * 100.0);
            }
        }
    }
    if let Some(f) = declared(&editor_part, "--font-primary") {
        let mut cs = f.chars();
        if let Some(q @ ('"' | '\'')) = cs.next() {
            let inner: String = cs.clone().take_while(|c| *c != '"' && *c != '\'').collect();
            let closed = f[1 + inner.len()..].starts_with(['"', '\'']);
            let _ = q;
            if !inner.is_empty() && closed && inner.to_lowercase() != "gg sans" {
                d.font = clean_font(&inner);
            }
        }
    }
    d.name = meta.name.clone();
    d.description = meta.description.clone();
    d.author = meta.author.clone();
    d.version = meta.version.clone();
    d.extra_css = extra_at.map_or(String::new(), |e| css[e + EXTRA_MARKER.len()..].trim().to_string());
    d.locales = meta.locales.clone();
    (d, meta)
}

/// isVersion (src/shared/store.ts)
fn is_version(v: &str) -> bool {
    let (core, pre) = match v.find('-') {
        Some(i) => (&v[..i], Some(&v[i + 1..])),
        None => (v, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.is_empty() || parts.len() > 4 || !parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    match pre {
        None => true,
        Some(p) => !p.is_empty() && p.len() <= 32 && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'),
    }
}

/// isPluginId: lowercase letters, digits and dashes, 1 to 64, no dash at either end
fn is_store_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !id.starts_with('-') && !id.ends_with('-')
}

/// A store id (and file name) for a theme name: "Ocean Night" -> "ocean-night"
fn theme_slug(name: &str) -> String {
    // NFKD and dropped marks, for the letters people use
    let fold = |c: char| -> Option<&'static str> {
        Some(match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
            'ç' | 'ć' | 'č' => "c",
            'ď' => "d",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => "i",
            'ñ' | 'ń' | 'ň' => "n",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ō' | 'ő' => "o",
            'ř' => "r",
            'ś' | 'š' | 'ş' => "s",
            'ť' | 'ţ' => "t",
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => "u",
            'ý' | 'ÿ' => "y",
            'ź' | 'ż' | 'ž' => "z",
            _ => return None,
        })
    };
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        match fold(c) {
            Some(f) => s.push_str(f),
            None => s.push(c),
        }
    }
    let mut slug = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(64).collect();
    let slug = slug.trim_end_matches('-').to_string();
    if is_store_id(&slug) {
        slug
    } else {
        "theme".into()
    }
}

/// whyNotCss (src/shared/themes.ts), for text Evi itself wrote
fn why_not_css(text: &str) -> Option<String> {
    if text.contains('\0') {
        return Some("That file is binary, not CSS".into());
    }
    if text.trim_start().starts_with('<') {
        return Some("That link points to a web page, not a CSS file. For GitHub, use the Raw link".into());
    }
    if !text.contains(['{', '}']) && !text.contains("@import") {
        return Some("That file doesn't contain any CSS rules".into());
    }
    None
}

/// whyNotCommunityCss (src/shared/themeSubmissions.ts), the parts that matter for the editor's own
/// output: no @import, and nothing loaded from anywhere but Discord's CDN. evi.rest checks it again.
fn why_not_community_css(css: &str) -> Option<String> {
    if css.len() > MAX_COMMUNITY_THEME_BYTES {
        return Some(format!("The theme is {} KB; community themes can be at most {} KB", css.len().div_ceil(1024), MAX_COMMUNITY_THEME_BYTES / 1024));
    }
    if let Some(p) = why_not_css(css) {
        return Some(p);
    }
    let plain = strip_comments(css).to_lowercase();
    if plain.contains("@import") {
        return Some("Themes can't use @import: it loads a stylesheet from somewhere else every time Discord starts. Put the CSS in the theme itself".into());
    }
    // data: URLs load nothing; take them out before looking for addresses
    let mut look = String::new();
    let mut rest = plain.as_str();
    while let Some(p) = rest.find("data:") {
        look.push_str(&rest[..p]);
        let after = &rest[p..];
        let end = after.find([')', '"', '\'']).unwrap_or(after.len());
        rest = &after[end..];
    }
    look.push_str(rest);
    let mut from = 0;
    while let Some(p) = look[from..].find("//") {
        let at = from + p + 2;
        from = at;
        let host: String = look[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect();
        let host = host.trim_end_matches(['.', '-']).to_string();
        if host.is_empty() || !host.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            continue;
        }
        let scheme_http = look[..at - 2].ends_with("http:");
        if scheme_http || !ALLOWED_THEME_HOSTS.contains(&host.as_str()) {
            let shown = if scheme_http { format!("http://{host}") } else { host };
            return Some(format!("Themes can't load anything from {shown}: it would learn who uses the theme, and when. Embed images and fonts as data: URLs, or host images on Discord"));
        }
    }
    None
}

// ---- colours for the picker and the preview ------------------------------------------------------

fn hsv_of(hex: &str) -> (f32, f32, f32) {
    let [r, g, b] = rgb_of(hex);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

fn hex_of_hsv(h: f32, s: f32, v: f32) -> String {
    let c = v * s;
    let hp = (h.rem_euclid(360.0)) / 60.0;
    let x = c * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let to = |u: f32| ((u + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", to(r), to(g), to(b))
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(c: f32) -> f32 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn oklab(c: Colour) -> [f32; 3] {
    let [r, g, b] = [to_linear(c.0[0]), to_linear(c.0[1]), to_linear(c.0[2])];
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn from_oklab([l, a, b]: [f32; 3]) -> Colour {
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let r = 4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_;
    let g = -1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_;
    let bl = -0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_;
    Colour([from_linear(r).clamp(0.0, 1.0), from_linear(g).clamp(0.0, 1.0), from_linear(bl).clamp(0.0, 1.0), 1.0])
}

/// color-mix(in oklab, a p%, b)
fn mix_ok(a: Colour, p: f32, b: Colour) -> Colour {
    let (x, y) = (oklab(a), oklab(b));
    from_oklab([0, 1, 2].map(|i| x[i] * p + y[i] * (1.0 - p)))
}

// ---- files ----------------------------------------------------------------------------------------

fn themes_dir() -> std::path::PathBuf {
    data::dir().join("themes")
}

/// Theme files the store put there: the editor saves a copy of those instead
fn store_theme_files() -> Vec<String> {
    std::fs::read_to_string(data::dir().join("store-themes.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().map(|o| o.values().filter_map(|t| t.get("file").and_then(|f| f.as_str()).map(String::from)).collect()))
        .unwrap_or_default()
}

fn is_plain_theme_file(file: &str) -> bool {
    !file.is_empty() && !file.contains(['/', '\\']) && file != "." && file != ".." && !file.starts_with('.') && file.to_lowercase().ends_with(".css")
}

/// Uses a name that's free, unless the same theme is already there
fn pick_file(wanted: &str, css: &str) -> String {
    let base = if wanted.to_lowercase().ends_with(".css") { &wanted[..wanted.len() - 4] } else { wanted };
    let mut i = 1;
    loop {
        let file = if i == 1 { wanted.to_string() } else { format!("{base}-{i}.css") };
        let path = themes_dir().join(&file);
        if !path.exists() || std::fs::read_to_string(&path).ok().as_deref() == Some(css) {
            return file;
        }
        i += 1;
    }
}

/// saveTheme (src/main/themes.ts): replacing a file is only for ones the editor wrote and the store
/// doesn't manage; anything else gets a new file named after the theme
fn save_theme(css: &str, name: &str, file: Option<&str>) -> Result<String, String> {
    if css.len() > MAX_THEME_BYTES {
        return Err("That theme is too large to save".into());
    }
    if let Some(p) = why_not_css(css) {
        return Err(p);
    }
    let mut target = None;
    if let Some(f) = file {
        if !is_plain_theme_file(f) {
            return Err("That isn't a theme file name".into());
        }
        if let Ok(current) = std::fs::read_to_string(themes_dir().join(f)) {
            if is_editor_theme(&current) && !store_theme_files().iter().any(|s| s == f) {
                target = Some(f.to_string());
            }
        }
    }
    let target = target.unwrap_or_else(|| pick_file(&format!("{}.css", theme_slug(name)), css));
    std::fs::create_dir_all(themes_dir()).map_err(|e| e.to_string())?;
    // Write then rename, so a watcher never reads half a file
    let tmp = themes_dir().join(format!(".{target}.evi-tmp"));
    std::fs::write(&tmp, css).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, themes_dir().join(&target)).map_err(|e| e.to_string())?;
    crate::log(&format!("pages: saved theme {target} from the editor"));
    // A theme switched on was edited: Phoenix's colours follow
    crate::colours::refresh();
    Ok(target)
}

// ---- evi.rest (src/main/evirest.ts, account.ts, themeSubmit.ts) ---------------------------------

fn api_url() -> String {
    if let Some(v) = std::env::var_os("EVI_API_URL").and_then(|v| v.into_string().ok()).filter(|v| v.starts_with("https://")) {
        return v.trim_end_matches('/').to_string();
    }
    std::fs::read_to_string(data::dir().join("store.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("apiUrl").and_then(|u| u.as_str()).map(|u| u.trim().trim_end_matches('/').to_string()))
        .filter(|u| u.starts_with("https://"))
        .unwrap_or_else(|| "https://evi.rest/v1".into())
}

/// This install's id, as Evi on Discord's desktop app made it (evi.rest links accounts to it)
fn install_id() -> Option<String> {
    let id = std::fs::read_to_string(data::dir().join("install-id")).ok()?.trim().to_string();
    let ok = id.len() == 36 && id.chars().enumerate().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { c == '-' } else { c.is_ascii_hexdigit() });
    ok.then_some(id)
}

fn api_error(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let json: Option<Value> = r.into_string().ok().and_then(|t| serde_json::from_str(&t).ok());
            json.and_then(|j| j.get("error").and_then(|e| e.as_str()).map(|e| e.chars().take(200).collect()))
                .unwrap_or_else(|| format!("The API answered {code}"))
        }
        ureq::Error::Transport(t) => t.to_string(),
    }
}

fn api_agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).user_agent("Evi-Phoenix").build()
}

/// GET /link: whether this install is linked to an account
fn account_linked(id: &str) -> Result<bool, String> {
    let r = api_agent().get(&format!("{}/link", api_url())).set("X-Evi-Install", id).set("Accept", "application/json").call().map_err(api_error)?;
    let v: Value = r.into_json().map_err(|_| "The API answered without JSON".to_string())?;
    let user = v.get("user");
    let id_ok = user.and_then(|u| u.get("id")).and_then(|i| i.as_str()).is_some_and(|i| (17..=20).contains(&i.len()) && i.bytes().all(|b| b.is_ascii_digit()));
    Ok(id_ok && user.and_then(|u| u.get("username")).is_some_and(|n| n.is_string()))
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[derive(Clone)]
struct Shot {
    name: String,
    kind: &'static str,
    data: String,
}

/// Asks for an image with Windows' own open dialog, on its own thread
fn choose_image() -> Result<Option<Shot>, String> {
    use windows::core::{w, HSTRING};
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    let path = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        let filter = [COMDLG_FILTERSPEC { pszName: w!("Images"), pszSpec: w!("*.png;*.jpg;*.jpeg;*.webp") }];
        let _ = dialog.SetFileTypes(&filter);
        let _ = dialog.SetTitle(&HSTRING::from("Choose image"));
        if dialog.Show(None).is_err() {
            return Ok(None);
        }
        let item = dialog.GetResult().map_err(|e| e.to_string())?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|e| e.to_string())?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    };
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let starts = |m: &[u8]| bytes.starts_with(m);
    let kind = if starts(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        "image/png"
    } else if starts(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        return Err("Use a PNG, JPEG or WebP image".into());
    };
    if bytes.len() > MAX_SCREENSHOT_BYTES {
        return Err("That image is over 1 MB".into());
    }
    let name = std::path::Path::new(&path).file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
    Ok(Some(Shot { name, kind, data: base64(&bytes) }))
}

fn clipboard_text() -> String {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    unsafe {
        if OpenClipboard(None).is_err() {
            return String::new();
        }
        let mut out = String::new();
        if let Ok(h) = GetClipboardData(13) {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if !p.is_null() {
                let max = GlobalSize(g) / 2;
                let mut n = 0;
                while n < max && *p.add(n) != 0 {
                    n += 1;
                }
                out = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                let _ = GlobalUnlock(g);
            }
        }
        let _ = CloseClipboard();
        out.replace("\r\n", "\n").replace('\r', "\n")
    }
}

fn set_clipboard_text(text: &str) -> bool {
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let wide: Vec<u16> = text.replace('\n', "\r\n").encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(g);
                ok = SetClipboardData(13, HANDLE(g.0)).is_ok();
            }
            if !ok {
                let _ = GlobalFree(HGLOBAL(g.0));
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// UTF-16 position of byte index `b` in `s`, and back
fn utf16_at(s: &str, b: usize) -> u32 {
    s[..b.min(s.len())].encode_utf16().count() as u32
}

fn byte_at(s: &str, u: u32) -> usize {
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n >= u {
            return i;
        }
        n += c.len_utf16() as u32;
    }
    s.len()
}

// ---- state ------------------------------------------------------------------------------------------

struct Session {
    draft: Draft,
    /// The file it's saved to: set once saved, or from the start when editing the editor's own theme
    file: Option<String>,
    /// The CSS as last saved, to tell unsaved changes apart
    saved_css: Option<String>,
    /// The installed theme it started from, by name, when it isn't being edited in place
    started_from: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Discard,
    Publish,
}

#[derive(Clone, PartialEq)]
enum Account {
    Checking,
    Linked,
    Unlinked,
    Offline(String),
}

enum Msg {
    Account(Result<bool, String>),
    Sent(Result<String, String>),
    Shot(Result<Option<Shot>, String>),
}

struct Picker {
    key: usize,
    /// The swatch it opened from, where it was drawn this frame
    anchor: Rect,
    h: f32,
    s: f32,
    v: f32,
    open: bool,
    /// 1 while dragging in the square, 2 on the hue bar
    drag: u8,
}

#[derive(Default)]
struct Problems {
    name: Option<String>,
    version: Option<String>,
    save: Option<String>,
}

pub struct State {
    session: Option<Session>,
    /// build_css of `css_of`, rebuilt when the draft changes
    css: String,
    css_of: Option<Draft>,
    opened: bool,
    /// Phoenix is in light mode
    phoenix_light: bool,
    from: usize,
    problems: Problems,
    copied: bool,
    folds: [bool; 2],
    picker: Option<Picker>,
    pop_rect: Option<Rect>,
    bar_rect: Option<Rect>,
    dialog_rect: Option<Rect>,
    radius_drag: bool,
    carets: HashMap<String, usize>,
    ask: Option<Ask>,
    ask_open: bool,
    /// Opened this frame: the press that opened it isn't a press on the backdrop
    ask_fresh: bool,
    discarding: bool,
    account: Account,
    last_check: Option<Instant>,
    checking: bool,
    inbox: Arc<Mutex<Vec<Msg>>>,
    shot: Option<Shot>,
    picking: bool,
    problem: String,
    sending: bool,
    sent: Option<(String, String)>,
    sends: Vec<Instant>,
    /// The page's scroll as this tab left it last frame: put back while something holds the wheel
    page_scroll: Option<(f32, f32)>,
    css_scroll: (f32, f32),
    css_layout: Option<(String, IDWriteTextLayout, f32, f32)>,
}

impl Default for State {
    fn default() -> State {
        State {
            session: None,
            css: String::new(),
            css_of: None,
            opened: false,
            phoenix_light: false,
            from: 0,
            problems: Problems::default(),
            copied: false,
            folds: [false; 2],
            picker: None,
            pop_rect: None,
            bar_rect: None,
            dialog_rect: None,
            radius_drag: false,
            carets: HashMap::new(),
            ask: None,
            ask_open: false,
            ask_fresh: false,
            discarding: false,
            account: Account::Checking,
            last_check: None,
            checking: false,
            inbox: Arc::new(Mutex::new(Vec::new())),
            shot: None,
            picking: false,
            problem: String::new(),
            sending: false,
            sent: None,
            sends: Vec::new(),
            page_scroll: None,
            css_scroll: (0.0, 0.0),
            css_layout: None,
        }
    }
}

const SCROLL_KEY: &str = "themes/editor";
const ESC_FOCUS: &str = "code:te-esc";

// Text styles: Discord's variants
fn heading_xl(c: Colour) -> crate::paint::TextStyle {
    ts(24.0, 400, c, 30.0)
}

impl Ui {
    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_theme_editor(&mut self, x: f32, y: f32, w: f32) -> f32 {
        if !self.tabs.editor.opened {
            self.tabs.editor.opened = true;
            self.tabs.editor.phoenix_light = crate::paint::appearance().0 == "light";
        }
        self.editor_poll();
        self.editor_keys();

        let real_mouse = self.mouse;
        let modal = self.tabs.editor.ask.is_some();
        if modal {
            // The dialog has the wheel and the mouse
            self.editor_hold_scroll();
            self.mouse = None;
        } else if let Some(m) = self.mouse {
            let over = |r: Option<Rect>| r.is_some_and(|r| r.contains(m.0, m.1));
            if over(self.tabs.editor.pop_rect) || over(self.tabs.editor.bar_rect) {
                self.mouse = None;
            }
        }

        let bottom = if self.tabs.editor.session.is_some() { self.editor_view(x, y, w, real_mouse, modal) } else { self.editor_start(x, y, w) };

        self.mouse = if modal { None } else { real_mouse };
        self.editor_picker();
        self.mouse = real_mouse;
        self.editor_dialog();
        if let Some(s) = self.scroll.get(SCROLL_KEY) {
            self.tabs.editor.page_scroll = Some(*s);
        }
        bottom
    }

    /// For Themes > Installed's edit button: opens the editor on an installed theme
    #[allow(dead_code)]
    pub(crate) fn editor_start_from(&mut self, file: &str) {
        if !is_plain_theme_file(file) {
            return;
        }
        let Ok(css) = std::fs::read_to_string(themes_dir().join(file)) else { return };
        let (draft, meta) = parse_theme_css(&css, file);
        if is_editor_theme(&css) {
            self.editor_begin(Session { draft, file: Some(file.to_string()), saved_css: Some(css), started_from: None });
        } else {
            // Someone else's theme becomes yours: a name of its own, and a first version
            let copy = Draft { name: format!("{} copy", meta.name), author: String::new(), version: "1.0.0".into(), ..draft };
            self.editor_begin(Session { draft: copy, file: None, saved_css: None, started_from: Some(meta.name) });
        }
    }

    fn editor_begin(&mut self, s: Session) {
        let d = &s.draft;
        for (id, v) in [("te:name", &d.name), ("te:author", &d.author), ("te:description", &d.description), ("te:version", &d.version), ("te:font", &d.font)] {
            self.text.insert(id.into(), v.clone());
        }
        for k in 0..KEYS.len() {
            self.text.insert(format!("te:hex:{k}"), d.colors[k].clone());
        }
        let st = &mut self.tabs.editor;
        st.session = Some(s);
        st.problems = Problems::default();
        st.copied = false;
        st.picker = None;
        st.css_scroll = (0.0, 0.0);
        st.carets.clear();
        self.focus = None;
        crate::render::wake();
    }

    fn editor_close(&mut self) {
        let st = &mut self.tabs.editor;
        st.session = None;
        st.picker = None;
        st.problems = Problems::default();
        st.bar_rect = None;
        self.focus = None;
    }

    /// Answers from background work (account check, sending, the image dialog)
    fn editor_poll(&mut self) {
        let msgs: Vec<Msg> = std::mem::take(&mut *self.tabs.editor.inbox.lock().unwrap());
        let st = &mut self.tabs.editor;
        for m in msgs {
            match m {
                Msg::Account(r) => {
                    st.checking = false;
                    st.last_check = Some(Instant::now());
                    st.account = match r {
                        Ok(true) => Account::Linked,
                        Ok(false) => Account::Unlinked,
                        // While linking, a failed check keeps what was shown
                        Err(e) => {
                            if st.account == Account::Unlinked {
                                Account::Unlinked
                            } else {
                                Account::Offline(e)
                            }
                        }
                    };
                }
                Msg::Sent(r) => {
                    st.sending = false;
                    match r {
                        Ok(version) => {
                            let name = st.session.as_ref().map_or(String::new(), |s| s.draft.name.trim().to_string());
                            st.sent = Some((name, version));
                        }
                        Err(e) => st.problem = e,
                    }
                }
                Msg::Shot(r) => {
                    st.picking = false;
                    match r {
                        Ok(Some(s)) => st.shot = Some(s),
                        Ok(None) => {}
                        Err(e) => st.problem = e,
                    }
                }
            }
        }
        // Checked every few seconds while it isn't linked, so linking elsewhere moves on by itself
        if st.ask == Some(Ask::Publish) && st.ask_open && st.account != Account::Linked && !st.checking {
            let due = st.last_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(3));
            if due {
                st.checking = true;
                let inbox = st.inbox.clone();
                std::thread::spawn(move || {
                    let r = match install_id() {
                        Some(id) => account_linked(&id),
                        None => Ok(false),
                    };
                    inbox.lock().unwrap().push(Msg::Account(r));
                    crate::render::wake();
                });
            }
            self.animating = true;
        }
    }

    /// Escape closes the dialog, then the colour picker; they hold the keyboard while open
    fn editor_keys(&mut self) {
        let st = &self.tabs.editor;
        let holding = st.ask.is_some() && st.ask_open || st.picker.as_ref().is_some_and(|p| p.open);
        if holding && self.focus.is_none() {
            self.focus = Some(ESC_FOCUS.into());
        }
        if self.focus.as_deref() == Some(ESC_FOCUS) {
            if !holding {
                self.focus = None;
            } else if self.input.chars.contains(&'\u{1b}') {
                if self.tabs.editor.ask.is_some() && self.tabs.editor.ask_open {
                    self.tabs.editor.ask_open = false;
                } else if let Some(p) = self.tabs.editor.picker.as_mut() {
                    p.open = false;
                }
                self.focus = None;
            }
        }
    }

    /// Puts the page's scroll back where it was: something else had the wheel this frame
    fn editor_hold_scroll(&mut self) {
        if let Some(s) = self.tabs.editor.page_scroll {
            self.scroll.insert(SCROLL_KEY.into(), s);
        }
    }

    // ---- small pieces -------------------------------------------------------------------------------

    /// Evi's Section head: a heading-xl title and a line under it; returns the bottom plus the 20px gap
    fn editor_section_head(&mut self, title: &str, description: Option<&str>, x: f32, y: f32, w: f32) -> f32 {
        let mut y = y;
        if self.editor_visible(y, 30.0) {
            self.p.text(title, x, y, w, &heading_xl(self.c.strong), false);
        }
        y += 30.0;
        if let Some(d) = description {
            y += 4.0;
            let s = ts(14.0, 400, self.c.subtle, 18.0);
            let h = self.p.layout(d, &s, w, true).2;
            if self.editor_visible(y, h) {
                self.p.text(d, x, y, w, &s, true);
            }
            y += h;
        }
        y + 20.0
    }

    fn editor_visible(&self, y: f32, h: f32) -> bool {
        y + h >= self.view.y && y <= self.view.bottom()
    }

    /// Evi's Status: a 14px icon and 12px words in the tone's colour; returns its width
    fn editor_status(&mut self, tone: &str, text: &str, x: f32, y: f32, max_w: f32) -> f32 {
        let (icon, colour) = match tone {
            "success" => ("circleCheck", self.c.positive),
            "warning" => ("warning", self.c.warning),
            "danger" => ("circleError", self.c.critical),
            _ => ("clock", self.c.subtle),
        };
        self.icon(icon, x, y + 1.0, 14.0, colour);
        let (tw, _) = self.p.text(text, x + 18.0, y, max_w - 18.0, &ts(12.0, 500, colour, 16.0), false);
        18.0 + tw
    }

    /// Discord's info notice: an icon and a calm line
    fn editor_notice(&mut self, text: &str, x: f32, y: f32, w: f32) -> f32 {
        let s = ts(14.0, 400, self.c.default, 18.0);
        let tw = w - 32.0 - 20.0 - 12.0;
        let th = self.p.layout(text, &s, tw, true).2;
        let h = th + 24.0;
        if self.editor_visible(y, h) {
            let r = Rect::new(x, y, w, h);
            self.p.fill(r, 8.0, self.c.brand.alpha(0.08));
            self.p.stroke(r, 8.0, 1.0, self.c.brand.alpha(0.35));
            self.icon("info", x + 16.0, y + (h - 20.0) / 2.0, 20.0, self.c.brand);
            self.p.text(text, x + 16.0 + 20.0 + 12.0, y + 12.0, tw, &s, true);
        }
        h
    }

    /// A one-line field with its label over it and an error under it (Evi's Field)
    #[allow(clippy::too_many_arguments)]
    fn editor_labelled(&mut self, id: &str, label: &str, hint: Option<&str>, placeholder: &str, error: Option<&str>, x: f32, y: f32, w: f32) -> f32 {
        let mut cy = y;
        self.p.text(label, x, cy, w, &ts(16.0, 500, self.c.strong, 20.0), false);
        cy += 20.0 + 8.0;
        if let Some(h) = hint {
            let s = ts(14.0, 400, self.c.subtle, 18.0);
            cy += self.p.text(h, x, cy, w, &s, true).1 + 8.0;
        }
        self.field(id, placeholder, Rect::new(x, cy, w, 40.0), None);
        if error.is_some() {
            // aria-invalid: the field's border says it too
            self.p.stroke(Rect::new(x, cy, w, 40.0), 8.0, 1.0, self.c.critical);
        }
        cy += 40.0;
        if let Some(e) = error {
            cy += 8.0;
            self.editor_status("danger", e, x, cy, w);
            cy += 16.0;
        }
        cy - y
    }

    /// The hex field of a colour (dl-color-hex): gg mono 14, 104 wide. Typing goes through Evi's
    /// one-line field input (self.text); invalid text gets the critical border.
    fn editor_hex(&mut self, id: &str, r: Rect) {
        let resp = self.hit(r);
        if resp.clicked {
            self.focus = Some(id.to_string());
            self.caret_t = 0.0;
        }
        let focused = self.focus.as_deref() == Some(id);
        let value = self.text.get(id).cloned().unwrap_or_default();
        let invalid = field_hex(&value).is_none();
        self.p.fill(r, 8.0, self.c.input);
        let border = if invalid {
            self.c.critical
        } else if focused {
            self.c.focus
        } else {
            self.c.control
        };
        self.p.stroke(r, 8.0, 1.0, border);
        let s = ts(14.0, 400, self.c.strong, 18.0).mono();
        let tx = r.x + 13.0;
        let tw = r.w - 25.0;
        self.p.clip(Rect::new(tx - 1.0, r.y, tw + 2.0, r.h));
        let (w, _) = self.p.text(&value, tx, r.y + (r.h - 18.0) / 2.0, tw, &s, false);
        if focused && (self.caret_t % 1.06) < 0.53 {
            self.p.fill(Rect::new((tx + w + 1.0).min(tx + tw), r.y + (r.h - 18.0) / 2.0, 1.0, 18.0), 0.0, self.c.strong);
        }
        self.p.unclip();
    }

    /// The swatch (dl-color-swatch): 40x40, the colour inset 3px
    fn editor_swatch(&mut self, id: &str, hex: &str, r: Rect, open: bool) -> bool {
        let resp = self.hit(r);
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        self.p.fill(r, 8.0, Colour::TRANSPARENT);
        self.p.stroke(r, 8.0, 1.0, if open { self.c.focus } else { self.c.control.mix(self.c.interactive, 1.0 - 0.4 * hover) });
        self.p.fill(r.inset(4.0, 4.0), 5.0, Colour::hex(hex));
        resp.clicked
    }

    /// A folded section's toggle (dl-disclosure): the chevron turns as it opens
    fn editor_disclosure(&mut self, id: &str, title: &str, open: bool, x: f32, y: f32) -> bool {
        let s = ts(14.0, 600, self.c.subtle, 18.0);
        let tw = self.p.measure(title, &s);
        let r = Rect::new(x, y, 16.0 + 6.0 + tw, 26.0);
        let resp = self.hit(r);
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let turn = self.ease(&format!("{id}:turn"), open as u8 as f32, 0.2);
        let colour = self.c.strong.mix(self.c.subtle, hover);
        self.icon_turned("chevronRight", x, y + 5.0, 16.0, colour, turn * 0.5);
        self.p.text(title, x + 22.0, y + 4.0, tw + 4.0, &ts(14.0, 600, colour, 18.0), false);
        resp.clicked
    }

    /// The list frame Evi's rows sit in (dl-list)
    fn editor_list(&self, x: f32, y: f32, w: f32, h: f32) {
        if self.editor_visible(y, h) {
            let r = Rect::new(x, y, w, h);
            self.p.fill(r, 12.0, self.c.group);
            self.p.stroke(r, 12.0, 1.0, self.c.border_group);
        }
    }

    // ---- start -------------------------------------------------------------------------------------

    fn editor_start(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let mut y = self.editor_section_head(
            "Make a theme",
            Some("Pick colours and see them in the preview here. Nothing is saved until you say so."),
            x,
            y,
            w,
        );
        // The two blank starts, side by side (minmax(220px, 1fr))
        let cols = if w >= 220.0 * 2.0 + 8.0 { 2 } else { 1 };
        let cw = (w - 8.0 * (cols - 1) as f32) / cols as f32;
        for (i, light) in [false, true].into_iter().enumerate() {
            let r = Rect::new(x + (i % cols) as f32 * (cw + 8.0), y + (i / cols) as f32 * (82.0 + 8.0), cw, 82.0);
            if self.editor_start_button(light, r) {
                self.editor_begin(Session { draft: blank_draft(light), file: None, saved_css: None, started_from: None });
                return y;
            }
        }
        y += (2_usize.div_ceil(cols)) as f32 * 82.0 + (2_usize.div_ceil(cols) - 1) as f32 * 8.0;

        let themes: Vec<(String, String)> = self.data.themes.iter().map(|t| (t.file.clone(), t.name.clone())).collect();
        if !themes.is_empty() {
            y += 20.0;
            self.p.text("Or start from a theme you have", x, y, w, &ts(16.0, 500, self.c.strong, 20.0), false);
            y += 20.0 + 8.0;
            let sel = self.tabs.editor.from.min(themes.len() - 1);
            let bw = self.button_w("Start from this theme", Some("pencil"));
            let names: Vec<String> = themes.iter().map(|t| t.1.clone()).collect();
            if let Some(i) = self.dropdown("te-from", names, sel, Rect::new(x, y, w - 8.0 - bw, 40.0)) {
                self.tabs.editor.from = i;
            }
            if self.button("te-start-from", "Start from this theme", Some("pencil"), x + w - bw, y + 3.0, false, false) {
                let file = themes[sel].0.clone();
                self.editor_start_from(&file);
            }
            y += 40.0;
        }
        y
    }

    fn editor_start_button(&mut self, light: bool, r: Rect) -> bool {
        let id = if light { "te-blank-light" } else { "te-blank-dark" };
        let resp = self.hit(r);
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let press = self.ease(&format!("{id}:p"), resp.down as u8 as f32, 0.2);
        let s = 1.0 - 0.02 * press;
        let r2 = Rect::new(r.x + r.w * (1.0 - s) / 2.0, r.y + r.h * (1.0 - s) / 2.0, r.w * s, r.h * s);
        self.p.fill(r2, 12.0, self.c.group);
        if hover > 0.0 {
            self.p.fill(r2, 12.0, self.c.hover.alpha(hover));
        }
        self.p.stroke(r2, 12.0, 1.0, self.c.border_group);
        self.editor_mini(light, r.x + 13.0, r.y + 13.0);
        let (name, hint) = if light { ("Light", "Starts from Discord\u{2019}s light colours") } else { ("Dark", "Starts from Discord\u{2019}s dark colours") };
        let tx = r.x + 13.0 + 88.0 + 12.0;
        let tw = r.right() - 13.0 - tx;
        self.p.text(name, tx, r.y + 21.0, tw, &ts(16.0, 600, self.c.strong, 20.0), false);
        self.p.text(hint, tx, r.y + 43.0, tw, &ts(14.0, 400, self.c.subtle, 18.0), false);
        resp.clicked
    }

    /// Discord's own colours in miniature (dl-editor-mini): frame, panel, chat, a line of text and the accent
    fn editor_mini(&self, light: bool, x: f32, y: f32) {
        let c = |k: usize| Colour::hex(if light { PRESET_LIGHT[k] } else { PRESET_DARK[k] });
        let r = Rect::new(x, y, 88.0, 56.0);
        self.p.fill(r, 6.0, c(FRAME));
        self.p.stroke(r, 6.0, 1.0, Colour([0.5, 0.5, 0.5, 0.2]));
        self.p.fill(Rect::new(x + 4.0, y + 4.0, 22.0, 48.0), 3.0, c(PANEL));
        let chat = Rect::new(x + 29.0, y + 4.0, 55.0, 48.0);
        self.p.fill(chat, 3.0, c(CHAT));
        let inner = chat.w - 12.0;
        self.p.fill(Rect::new(chat.x + 6.0, chat.y + 7.0, inner * 0.6, 4.0), 2.0, c(STRONG));
        self.p.fill(Rect::new(chat.x + 6.0, chat.y + 16.0, inner * 0.85, 4.0), 2.0, c(MUTED).alpha(0.8));
        self.p.fill(Rect::new(chat.x + 6.0, chat.bottom() - 7.0 - 8.0, 18.0, 8.0), 4.0, c(ACCENT));
    }

    // ---- the editor --------------------------------------------------------------------------------

    fn editor_css(&mut self) -> String {
        let st = &mut self.tabs.editor;
        let Some(s) = st.session.as_ref() else { return String::new() };
        if st.css_of.as_ref() != Some(&s.draft) {
            st.css = build_css(&s.draft);
            st.css_of = Some(s.draft.clone());
        }
        st.css.clone()
    }

    /// Reads the fields back into the draft (maxLength as Evi's inputs have it)
    fn editor_sync_fields(&mut self) {
        let mut get = |id: &str, max: usize| -> String {
            let t = self.text.entry(id.to_string()).or_default();
            if t.chars().count() > max {
                *t = t.chars().take(max).collect();
            }
            t.clone()
        };
        let name = get("te:name", 80);
        let author = get("te:author", 80);
        let description = get("te:description", 300);
        let version = get("te:version", 32).trim().to_string();
        let font = get("te:font", 200);
        let hexes: Vec<String> = (0..KEYS.len()).map(|k| get(&format!("te:hex:{k}"), 9)).collect();
        let focus = self.focus.clone();
        let Some(s) = self.tabs.editor.session.as_mut() else { return };
        let d = &mut s.draft;
        if d.name != name {
            self.tabs.editor.problems.name = None;
        }
        if d.version != version {
            self.tabs.editor.problems.version = None;
        }
        d.name = name;
        d.author = author;
        d.description = description;
        d.version = version;
        d.font = font;
        for (k, text) in hexes.iter().enumerate() {
            let id = format!("te:hex:{k}");
            let focused = focus.as_deref() == Some(id.as_str());
            match field_hex(text) {
                // Typed: the colour follows
                Some(h) if focused => d.colors[k] = h,
                // Picked with the swatch, or a new start: the field follows; on blur an invalid one goes back
                Some(h) if h == d.colors[k] => {}
                _ if !focused => {
                    let v = d.colors[k].clone();
                    self.text.insert(id, v);
                }
                _ => {}
            }
        }
    }

    fn editor_view(&mut self, x: f32, y: f32, w: f32, real_mouse: Option<(f32, f32)>, modal: bool) -> f32 {
        self.editor_sync_fields();
        let css = self.editor_css();
        let (dirty, saved, name, light, started_from, file) = {
            let s = self.tabs.editor.session.as_ref().unwrap();
            let name = s.draft.name.trim();
            (
                s.saved_css.as_deref() != Some(css.as_str()),
                s.saved_css.is_some(),
                if name.is_empty() { "Untitled theme".to_string() } else { name.to_string() },
                s.draft.light,
                s.started_from.clone(),
                s.file.clone().unwrap_or_default(),
            )
        };

        // The bar's place; drawn last, over what scrolls under it
        let bar_y = y;
        let bar_h = 64.0;
        let mut cy = y + bar_h + 24.0;

        // Phoenix takes a saved theme's colours at once when it's switched on (colours.rs)
        let note = if dirty {
            "Save, and Phoenix takes these colours at once while this theme is switched on."
        } else {
            "Phoenix shows this theme\u{2019}s colours while it\u{2019}s switched on."
        };
        cy += self.editor_notice(note, x, cy, w) + 24.0;
        if self.tabs.editor.phoenix_light != light {
            let msg = if light {
                "This theme styles Discord\u{2019}s light mode. Discord is in a dark mode, so switch in Discord\u{2019}s Appearance settings to see it."
            } else {
                "This theme styles Discord\u{2019}s dark modes. Discord is in light mode, so switch in Discord\u{2019}s Appearance settings to see it."
            };
            cy += self.editor_notice(msg, x, cy, w) + 24.0;
        }
        if let Some(from) = &started_from {
            cy += self.editor_notice(&format!("Started from {from}. Saving makes a new theme, and {from} stays as it is."), x, cy, w) + 24.0;
        }

        cy = self.editor_details(x, cy, w) + 24.0;
        cy = self.editor_colours(x, cy, w) + 24.0;
        cy = self.editor_shape(x, cy, w) + 24.0;
        cy = self.editor_extra(x, cy, w) + 24.0;
        cy = self.editor_see_css(x, cy, w, &css);

        // Save and discard stay in reach while the colours scroll past (position: sticky)
        let top = bar_y.max(self.view.y).min(cy - bar_h);
        self.mouse = if modal { None } else { real_mouse };
        if self.mouse.is_some_and(|m| self.tabs.editor.pop_rect.is_some_and(|r| r.contains(m.0, m.1))) {
            self.mouse = None;
        }
        let bar = Rect::new(x, top, w, bar_h);
        self.tabs.editor.bar_rect = if top > bar_y { Some(bar) } else { None };
        self.editor_bar(bar, &name, dirty, saved, &file, &css);
        cy
    }

    fn editor_bar(&mut self, r: Rect, name: &str, dirty: bool, saved: bool, file: &str, css: &str) {
        self.p.fill(r, 12.0, self.c.pane);
        self.p.stroke(r, 12.0, 1.0, self.c.divider);
        // Buttons from the right end
        let mut bx = r.right() - 13.0;
        let mut save_clicked = false;
        let mut publish_clicked = false;
        if dirty || !saved {
            let label = "Save theme";
            bx -= self.button_w(label, None);
            save_clicked = self.button("te-save", label, None, bx, r.y + 15.0, true, false);
            bx -= 8.0;
        }
        if saved && !dirty {
            let label = "Publish to store";
            bx -= self.button_w(label, Some("store"));
            publish_clicked = self.button("te-publish", label, Some("store"), bx, r.y + 15.0, false, false);
            bx -= 8.0;
        }
        let close_label = if dirty { "Discard changes" } else { "Close editor" };
        bx -= self.button_w(close_label, None);
        if self.button("te-close", close_label, None, bx, r.y + 15.0, false, false) {
            if dirty {
                self.editor_ask(Ask::Discard);
            } else {
                self.editor_close();
                return;
            }
        }
        let tw = bx - 8.0 - (r.x + 17.0);
        self.p.text(name, r.x + 17.0, r.y + 13.0, tw, &ts(16.0, 600, self.c.strong, 20.0), false);
        let sy = r.y + 13.0 + 22.0;
        let save_problem = self.tabs.editor.problems.save.clone();
        if let Some(p) = save_problem {
            self.editor_status("danger", &p, r.x + 17.0, sy, tw);
        } else if dirty {
            self.editor_status("muted", "Unsaved changes", r.x + 17.0, sy, tw);
        } else {
            self.editor_status("success", &format!("Saved as {file} and turned on"), r.x + 17.0, sy, tw);
        }
        if save_clicked {
            self.editor_save(css);
        }
        if publish_clicked {
            self.editor_ask(Ask::Publish);
        }
    }

    fn editor_save(&mut self, css: &str) {
        let (name, version, file) = {
            let s = self.tabs.editor.session.as_ref().unwrap();
            (s.draft.name.clone(), s.draft.version.clone(), s.file.clone())
        };
        let p = &mut self.tabs.editor.problems;
        p.name = name.trim().is_empty().then(|| "Give your theme a name".to_string());
        p.version = (!is_version(&version)).then(|| "Use a version like 1.0.0".to_string());
        p.save = None;
        if p.name.is_some() {
            self.focus = Some("te:name".into());
            return;
        }
        if p.version.is_some() {
            self.focus = Some("te:version".into());
            return;
        }
        let result = if self.data.read_only {
            // Previews never write: show the saved state as if it had
            Ok(file.unwrap_or_else(|| format!("{}.css", theme_slug(&name))))
        } else {
            save_theme(css, &name, file.as_deref())
        };
        match result {
            Ok(target) => {
                if let Some(s) = self.tabs.editor.session.as_mut() {
                    s.file = Some(target.clone());
                    s.saved_css = Some(css.to_string());
                    s.started_from = None;
                }
                if !self.data.read_only {
                    // Themes.setEnabled(file, true): the saved theme is the one that's on
                    self.data = data::Data::load();
                    self.data.settings["enabledThemes"] = json!([target]);
                    self.data.save();
                    if let Some(e) = self.data.error.clone() {
                        self.tabs.editor.problems.save = Some(e);
                    }
                }
            }
            Err(e) => self.tabs.editor.problems.save = Some(e),
        }
    }

    fn editor_details(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let mut y = self.editor_section_head("Details", None, x, y, w);
        let cw = (w - 16.0) / 2.0;
        let (pn, pv) = (self.tabs.editor.problems.name.clone(), self.tabs.editor.problems.version.clone());
        let h1 = self.editor_labelled("te:name", "Name", None, "Untitled theme", pn.as_deref(), x, y, cw);
        let h2 = self.editor_labelled("te:author", "Author", None, "", None, x + cw + 16.0, y, cw);
        y += h1.max(h2) + 20.0;
        y += self.editor_labelled("te:description", "Description", None, "", None, x, y, w) + 20.0;
        y += self.editor_labelled("te:version", "Version", None, "", pv.as_deref(), x, y, cw);
        y
    }

    fn editor_colours(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let mut y = self.editor_section_head("Colours", Some("The preview shows them as you pick."), x, y, w);
        y = self.editor_preview(x, y, w) + 20.0;
        let colors = self.tabs.editor.session.as_ref().unwrap().draft.colors.clone();
        for (gi, (title, keys)) in GROUPS.iter().enumerate() {
            if gi > 0 {
                y += 20.0;
            }
            if self.editor_visible(y, 18.0) {
                self.p.text(title, x, y, w, &ts(14.0, 600, self.c.subtle, 18.0), false);
            }
            y += 18.0 + 8.0;
            // Row heights first: a low-contrast warning adds a line
            let heights: Vec<f32> = keys.iter().map(|&k| if self.editor_low_contrast(k, &colors).is_some() { 64.0 + 18.0 } else { 64.0 }).collect();
            let list_h = heights.iter().sum::<f32>() + (keys.len() - 1) as f32 + 2.0;
            self.editor_list(x, y, w, list_h);
            let mut ry = y + 1.0;
            for (i, &k) in keys.iter().enumerate() {
                if i > 0 {
                    if self.editor_visible(ry, 1.0) {
                        self.p.fill(Rect::new(x + 1.0, ry, w - 2.0, 1.0), 0.0, self.c.divider);
                    }
                    ry += 1.0;
                }
                self.editor_colour_row(k, &colors, x + 1.0, ry, w - 2.0, heights[i]);
                ry += heights[i];
            }
            y += list_h;
        }
        y
    }

    fn editor_low_contrast(&self, k: usize, colors: &[String; 13]) -> Option<f32> {
        let min = MIN_CONTRAST[k];
        if min == 0.0 || k == CHAT {
            return None;
        }
        let ratio = contrast(&colors[k], &colors[CHAT]);
        (ratio < min).then_some(ratio)
    }

    fn editor_colour_row(&mut self, k: usize, colors: &[String; 13], x: f32, y: f32, w: f32, h: f32) {
        let (name, hint) = LABELS[k];
        let controls_w = 40.0 + 8.0 + 104.0;
        let cx = x + w - 16.0 - controls_w;
        let cy = y + (h - 40.0) / 2.0;
        let swatch = Rect::new(cx, cy, 40.0, 40.0);
        let open = self.tabs.editor.picker.as_ref().is_some_and(|p| p.key == k && p.open);
        if let Some(p) = self.tabs.editor.picker.as_mut().filter(|p| p.key == k) {
            p.anchor = swatch;
        }
        if !self.editor_visible(y, h) {
            return;
        }
        let tw = cx - 16.0 - (x + 16.0);
        let text_h = if h > 64.0 { 20.0 + 2.0 + 18.0 + 2.0 + 16.0 } else { 40.0 };
        let ty = y + (h - text_h) / 2.0;
        self.p.text(name, x + 16.0, ty, tw, &ts(16.0, 600, self.c.strong, 20.0), false);
        self.p.text(hint, x + 16.0, ty + 22.0, tw, &ts(14.0, 400, self.c.subtle, 18.0), false);
        if let Some(ratio) = self.editor_low_contrast(k, colors) {
            self.editor_status("warning", &format!("Hard to read on Chat ({ratio:.1}:1)"), x + 16.0, ty + 42.0, tw);
        }
        if self.editor_swatch(&format!("te:sw:{k}"), &colors[k], swatch, open) {
            self.editor_toggle_picker(k, swatch);
        }
        self.editor_hex(&format!("te:hex:{k}"), Rect::new(cx + 48.0, cy, 104.0, 40.0));
    }

    fn editor_toggle_picker(&mut self, k: usize, anchor: Rect) {
        let st = &mut self.tabs.editor;
        if st.picker.as_ref().is_some_and(|p| p.key == k && p.open) {
            st.picker.as_mut().unwrap().open = false;
            return;
        }
        let hex = st.session.as_ref().map_or(String::new(), |s| s.draft.colors[k].clone());
        let (h, s, v) = hsv_of(&hex);
        let reopen = st.picker.as_ref().is_some_and(|p| p.key != k);
        st.picker = Some(Picker { key: k, anchor, h, s, v, open: true, drag: 0 });
        if reopen {
            // Another swatch: it moves there fresh
            self.anim.remove("te:pick");
            self.anim.insert("te:pick".into(), 0.0);
        }
        self.text.insert("te:pick-hex".into(), hex);
    }

    /// Discord at a glance in the draft's colours: the app frame and server list, the channel list,
    /// chat with a link, a mention and a mentioned message, the message box and a popout
    fn editor_preview(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let h = 272.0;
        if !self.editor_visible(y, h) {
            return y + h;
        }
        let d = self.tabs.editor.session.as_ref().unwrap().draft.clone();
        let col = |k: usize| Colour::hex(&d.colors[k]);
        let rad = |px: f32| px * clamp_radius(d.radius as f32) as f32 / 100.0;
        let subtle = mix_ok(col(TEXT), 0.5, col(MUTED));
        let r = Rect::new(x, y, w, h);
        // Everything inside the card's rounded corners
        let mask = unsafe {
            self.p.d2d.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }, radiusX: 12.0, radiusY: 12.0 }).ok()
        };
        if let Some(m) = &mask {
            unsafe {
                self.p.ctx.PushLayer(
                    &D2D1_LAYER_PARAMETERS1 {
                        contentBounds: D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() },
                        geometricMask: std::mem::ManuallyDrop::new(Some(m.clone().into())),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: Matrix3x2::identity(),
                        opacity: 1.0,
                        ..Default::default()
                    },
                    None,
                );
            }
        }
        self.p.fill(r, 0.0, col(FRAME));
        // Servers
        let sx = x + 12.0;
        for i in 0..3 {
            let sy = y + 14.0 + i as f32 * 48.0;
            if i == 1 {
                self.p.fill(Rect::new(x, sy + 10.0, 4.0, 20.0), 2.0, col(STRONG));
                self.p.fill(Rect::new(sx, sy, 40.0, 40.0), rad(12.0), col(ACCENT));
                self.p.text("E", sx + 15.0, sy + 10.0, 20.0, &ts(16.0, 700, Colour::hex("#ffffff"), 20.0), false);
            } else {
                self.p.circle(sx + 20.0, sy + 20.0, 20.0, col(CHAT));
                let letter = if i == 0 { "D" } else { "P" };
                self.p.text(letter, sx + 14.0, sy + 10.0, 20.0, &ts(16.0, 600, col(TEXT), 20.0), false);
            }
        }
        // Channel list
        let px = x + 64.0;
        let pw = 176.0;
        let panel = Rect::new(px, y + 8.0, pw, h - 8.0);
        self.p.fill(Rect::new(px, y + 8.0, pw + 20.0, h), rad(8.0), col(PANEL));
        self.p.text("Evi", px + 16.0, panel.y + 14.0, pw - 32.0, &ts(14.0, 600, col(STRONG), 18.0), false);
        self.p.fill(Rect::new(px, panel.y + 44.0, pw, 1.0), 0.0, col(FRAME));
        for (i, ch) in ["general", "themes", "off-topic"].iter().enumerate() {
            let ry = panel.y + 54.0 + i as f32 * 34.0;
            let selected = i == 0;
            if selected {
                self.p.fill(Rect::new(px + 8.0, ry, pw - 16.0, 30.0), rad(6.0), mix_ok(col(MUTED), 0.24, col(PANEL)));
            }
            let c = if selected { col(STRONG) } else { col(MUTED) };
            self.p.text("#", px + 16.0, ry + 6.0, 12.0, &ts(16.0, 500, if selected { col(ICON) } else { col(MUTED) }, 18.0), false);
            self.p.text(ch, px + 34.0, ry + 6.0, pw - 50.0, &ts(14.0, 500, c, 18.0), false);
            if i == 1 {
                // An unread pill in the accent
                self.p.fill(Rect::new(px + pw - 16.0 - 22.0, ry + 7.0, 22.0, 16.0), 8.0, col(ACCENT));
                self.p.text("2", px + pw - 16.0 - 22.0 + 8.0, ry + 7.0, 12.0, &ts(12.0, 700, Colour::hex("#ffffff"), 16.0), false);
            }
        }
        // Chat
        let chx = px + pw;
        let chat = Rect::new(chx, y + 8.0, x + w - chx, h - 8.0);
        self.p.fill(Rect::new(chat.x, chat.y, chat.w, chat.h), 0.0, col(CHAT));
        self.p.fill(Rect::new(chat.x, chat.y, 1.0, chat.h), 0.0, col(FRAME).alpha(0.6));
        let mx = chat.x + 16.0;
        let tw = chat.w - 32.0 - 48.0;
        // A message with a link
        let my = chat.y + 14.0;
        self.p.circle(mx + 18.0, my + 18.0, 18.0, mix_ok(col(ACCENT), 0.7, col(CHAT)));
        let (nw, _) = self.p.text("Mira", mx + 48.0, my, 120.0, &ts(15.0, 600, col(STRONG), 20.0), false);
        self.p.text("Today at 12:04", mx + 48.0 + nw + 8.0, my + 3.0, 140.0, &ts(12.0, 400, col(MUTED), 16.0), false);
        let body = ts(15.0, 400, col(TEXT), 20.0);
        let (bw, _) = self.p.text("Made a theme for the server,", mx + 48.0, my + 21.0, tw, &body, false);
        let lx = mx + 48.0 + bw + 5.0;
        let (lw, _) = self.p.text("evi.rest/themes", lx, my + 21.0, tw - bw, &ts(15.0, 400, col(LINK), 20.0), false);
        self.p.fill(Rect::new(lx, my + 38.0, lw, 1.0), 0.0, col(LINK).alpha(0.6));
        // A message that mentions you, with its tint
        let hy = my + 52.0;
        let hl = Colour::hex(&d.colors[HIGHLIGHT]);
        self.p.fill(Rect::new(chat.x, hy, chat.w, 48.0), 0.0, hl.alpha(0.10));
        self.p.fill(Rect::new(chat.x, hy, 2.0, 48.0), 0.0, hl);
        self.p.circle(mx + 18.0, hy + 24.0, 18.0, mix_ok(col(LINK), 0.6, col(CHAT)));
        let (nw, _) = self.p.text("Noor", mx + 48.0, hy + 5.0, 120.0, &ts(15.0, 600, col(STRONG), 20.0), false);
        self.p.text("Today at 12:06", mx + 48.0 + nw + 8.0, hy + 8.0, 140.0, &ts(12.0, 400, col(MUTED), 16.0), false);
        let mention_fg = mix_ok(col(MENTION), 0.45, col(STRONG));
        let pill_s = ts(15.0, 500, mention_fg, 20.0);
        let pw2 = self.p.measure("@you", &pill_s) + 6.0;
        let pill = Rect::new(mx + 48.0, hy + 26.0, pw2, 20.0);
        self.p.fill(pill, 3.0, Colour::hex(&d.colors[MENTION]).alpha(0.24));
        self.p.text("@you", pill.x + 3.0, pill.y, pw2, &pill_s, false);
        self.p.text("want to try it tonight?", pill.right() + 5.0, hy + 26.0, tw - pw2, &body, false);
        // The message box
        let ib = Rect::new(chat.x + 16.0, chat.bottom() - 16.0 - 44.0, chat.w - 32.0, 44.0);
        self.p.fill(ib, rad(8.0), col(INPUT));
        self.p.circle(ib.x + 24.0, ib.y + 22.0, 11.0, col(ICON));
        self.p.fill(Rect::new(ib.x + 19.0, ib.y + 21.0, 10.0, 2.0), 1.0, col(INPUT));
        self.p.fill(Rect::new(ib.x + 23.0, ib.y + 17.0, 2.0, 10.0), 1.0, col(INPUT));
        self.p.text("Message #general", ib.x + 48.0, ib.y + 12.0, ib.w - 100.0, &ts(15.0, 400, col(MUTED), 20.0), false);
        self.icon("image", ib.right() - 36.0, ib.y + 11.0, 22.0, col(ICON));
        // A popout over the chat: a small profile with the accent button
        let pop = Rect::new(chat.right() - 16.0 - 168.0, ib.y - 8.0 - 84.0, 168.0, 84.0);
        let pop_bg = col(POPOUT);
        for i in 0..4 {
            let f = i as f32;
            self.p.fill(Rect::new(pop.x - f, pop.y - f + 4.0, pop.w + 2.0 * f, pop.h + 2.0 * f), rad(8.0) + f, Colour([0.0, 0.0, 0.0, 0.06]));
        }
        self.p.fill(pop, rad(8.0), pop_bg);
        self.p.stroke(pop, rad(8.0), 1.0, mix_ok(col(POPOUT), 0.88, col(STRONG)));
        self.p.text("Mira", pop.x + 12.0, pop.y + 10.0, 140.0, &ts(14.0, 600, col(STRONG), 18.0), false);
        self.p.text("mira.makes", pop.x + 12.0, pop.y + 28.0, 140.0, &ts(12.0, 400, subtle, 16.0), false);
        let btn = Rect::new(pop.x + 12.0, pop.bottom() - 12.0 - 26.0, pop.w - 24.0, 26.0);
        self.p.fill(btn, rad(8.0), col(ACCENT));
        let bs = ts(13.0, 500, Colour::hex("#ffffff"), 16.0);
        let bw = self.p.measure("Message", &bs);
        self.p.text("Message", btn.x + (btn.w - bw) / 2.0, btn.y + 5.0, btn.w, &bs, false);
        if mask.is_some() {
            unsafe { self.p.ctx.PopLayer() };
        }
        self.p.stroke(r, 12.0, 1.0, self.c.border_group);
        y + h
    }

    fn editor_shape(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let mut y = self.editor_section_head("Shape and type", None, x, y, w);
        let font_hint = "A font installed on this computer. Leave it empty for Discord\u{2019}s.";
        let hint_h = self.p.layout(font_hint, &ts(14.0, 400, self.c.subtle, 18.0), w - 32.0, true).2;
        let row1 = 64.0;
        let row2 = 24.0 + 20.0 + 8.0 + hint_h + 8.0 + 40.0;
        let list_h = row1 + 1.0 + row2 + 2.0;
        self.editor_list(x, y, w, list_h);
        let ry = y + 1.0;
        // Corners: a range of 0-200% in steps of 25
        let radius = self.tabs.editor.session.as_ref().unwrap().draft.radius;
        let tw = w - 32.0 - 180.0 - 12.0 - 64.0 - 16.0;
        self.p.text("Corners", x + 17.0, ry + 12.0, tw, &ts(16.0, 600, self.c.strong, 20.0), false);
        self.p.text("How round Discord\u{2019}s corners are", x + 17.0, ry + 34.0, tw, &ts(14.0, 400, self.c.subtle, 18.0), false);
        let vx = x + w - 17.0 - 64.0;
        let track = Rect::new(vx - 12.0 - 180.0, ry + 24.0, 180.0, 16.0);
        if let Some(v) = self.editor_range("te-radius", radius, track) {
            if let Some(s) = self.tabs.editor.session.as_mut() {
                s.draft.radius = v;
            }
        }
        let label = match radius {
            100 => "Discord\u{2019}s".to_string(),
            0 => "Square".to_string(),
            r => format!("{r}%"),
        };
        let vs = ts(14.0, 500, self.c.default, 18.0);
        let lw = self.p.measure(&label, &vs);
        self.p.text(&label, vx + 64.0 - lw, ry + 23.0, 64.0 + 20.0, &vs, false);
        self.p.fill(Rect::new(x + 1.0, ry + row1, w - 2.0, 1.0), 0.0, self.c.divider);
        // Font
        self.editor_labelled("te:font", "Font", Some(font_hint), "gg sans", None, x + 17.0, ry + row1 + 1.0 + 12.0, w - 34.0);
        y += list_h;
        y
    }

    /// A range input with Discord's accent (dl-editor-range): click or drag along the track
    fn editor_range(&mut self, id: &str, value: i32, r: Rect) -> Option<i32> {
        let resp = self.hit(r);
        let steps = ((RADIUS_MAX - RADIUS_MIN) / RADIUS_STEP) as f32;
        let at = |mx: f32| {
            let t = ((mx - r.x - 8.0) / (r.w - 16.0)).clamp(0.0, 1.0);
            RADIUS_MIN + (t * steps).round() as i32 * RADIUS_STEP
        };
        if self.pressed && r.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some() {
            self.tabs.editor.radius_drag = true;
        }
        let mut out = None;
        if self.tabs.editor.radius_drag {
            if let Some((mx, _)) = self.mouse {
                let v = at(mx);
                if v != value {
                    out = Some(v);
                }
            }
            if self.released || !self.down {
                self.tabs.editor.radius_drag = false;
            }
            self.clicked_any = true;
        }
        let shown = out.unwrap_or(value);
        let t = self.ease(&format!("{id}:t"), (shown - RADIUS_MIN) as f32 / (RADIUS_MAX - RADIUS_MIN) as f32, 0.1);
        let hover = self.ease(&format!("{id}:h"), (resp.hover || self.tabs.editor.radius_drag) as u8 as f32, 0.15);
        let ty = r.y + r.h / 2.0 - 2.0;
        let kx = r.x + 8.0 + (r.w - 16.0) * t;
        self.p.fill(Rect::new(r.x, ty, r.w, 4.0), 2.0, self.c.control);
        self.p.fill(Rect::new(r.x, ty, kx - r.x, 4.0), 2.0, self.c.brand);
        self.p.circle(kx, r.y + r.h / 2.0, 8.0 + hover, self.c.brand);
        out
    }

    fn editor_extra(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let open = self.tabs.editor.folds[0];
        if self.editor_disclosure("te-fold-extra", "Extra CSS", open, x, y) {
            self.tabs.editor.folds[0] = !open;
        }
        let mut y = y + 26.0;
        let t = self.ease("te-fold-extra:open", self.tabs.editor.folds[0] as u8 as f32, 0.2);
        if t <= 0.001 {
            return y;
        }
        let hint = "Added after the colours, as you write it.";
        let hs = ts(14.0, 400, self.c.subtle, 18.0);
        let hint_h = self.p.layout(hint, &hs, w, true).2;
        let text = self.tabs.editor.session.as_ref().unwrap().draft.extra_css.clone();
        let code_h = self.editor_code_height("te-extra", &text, w, 420.0, true);
        let full = 8.0 + hint_h + 8.0 + code_h;
        let shown = full * t;
        self.p.clip(Rect::new(x - 4.0, y, w + 8.0, shown));
        if t < 1.0 {
            // Half open: nothing in it takes clicks
            let m = self.mouse.take();
            self.editor_extra_body(hint, hint_h, &text, x, y, w);
            self.mouse = m;
        } else {
            self.editor_extra_body(hint, hint_h, &text, x, y, w);
        }
        self.p.unclip();
        y += shown;
        y
    }

    fn editor_extra_body(&mut self, hint: &str, hint_h: f32, text: &str, x: f32, y: f32, w: f32) {
        self.p.text(hint, x, y + 8.0, w, &ts(14.0, 400, self.c.subtle, 18.0), true);
        if let Some(next) = self.editor_code("te-extra", text, "", x, y + 8.0 + hint_h + 8.0, w, 420.0, true) {
            if let Some(s) = self.tabs.editor.session.as_mut() {
                s.draft.extra_css = next;
            }
        }
    }

    fn editor_see_css(&mut self, x: f32, y: f32, w: f32, css: &str) -> f32 {
        let open = self.tabs.editor.folds[1];
        if self.editor_disclosure("te-fold-css", "See the CSS", open, x, y) {
            self.tabs.editor.folds[1] = !open;
            self.tabs.editor.copied = false;
        }
        let y = y + 26.0;
        let t = self.ease("te-fold-css:open", self.tabs.editor.folds[1] as u8 as f32, 0.2);
        if t <= 0.001 {
            return y;
        }
        // The CSS, laid out once per change
        let s = ts(12.0, 400, self.c.default, 18.0).mono();
        let stale = self.tabs.editor.css_layout.as_ref().is_none_or(|(c, ..)| c != css);
        if stale {
            let (layout, lw, lh) = self.p.layout(css, &s, 100_000.0, false);
            self.tabs.editor.css_layout = Some((css.to_string(), layout, lw, lh));
        }
        let (layout, _lw, lh) = {
            let (_, l, lw, lh) = self.tabs.editor.css_layout.as_ref().unwrap();
            (l.clone(), *lw, *lh)
        };
        let box_h = (lh + 24.0 + 2.0).min(360.0);
        let full = 8.0 + box_h + 8.0 + 34.0;
        let shown = full * t;
        self.p.clip(Rect::new(x - 4.0, y, w + 8.0, shown));
        let m = if t < 1.0 { self.mouse.take() } else { self.mouse };
        let pre = Rect::new(x, y + 8.0, w, box_h);
        // Its own scroll (overflow: auto), with the wheel while the pointer is over it
        let max = (lh + 24.0 + 2.0 - box_h).max(0.0);
        let (mut cur, mut target) = self.tabs.editor.css_scroll;
        if self.mouse.is_some_and(|(mx, my)| pre.contains(mx, my)) && self.input.wheel != 0.0 {
            let next = (target - self.input.wheel / 120.0 * 100.0).clamp(0.0, max);
            if next != target {
                target = next;
                self.editor_hold_scroll();
            }
        }
        target = target.clamp(0.0, max);
        cur = self.approach(cur, target, 0.12).clamp(0.0, max);
        self.tabs.editor.css_scroll = (cur, target);
        if self.editor_visible(pre.y, pre.h) {
            self.p.fill(pre, 8.0, self.c.input);
            self.p.stroke(pre, 8.0, 1.0, self.c.divider);
            self.p.clip(pre.inset(1.0, 1.0));
            self.p.draw_layout(&layout, pre.x + 13.0, pre.y + 13.0 - cur, self.c.default);
            self.p.unclip();
        }
        let by = pre.bottom() + 8.0;
        if self.button("te-copy", "Copy CSS", Some("copy"), x, by, false, false) {
            // Previews leave the clipboard alone
            self.tabs.editor.copied = self.data.read_only || set_clipboard_text(css);
        }
        if self.tabs.editor.copied {
            let bw = self.button_w("Copy CSS", Some("copy"));
            self.editor_status("success", "Copied", x + bw + 8.0, by + 9.0, 200.0);
        }
        self.mouse = m;
        self.p.unclip();
        y + shown
    }

    // ---- a minimal multi-line editor (the full code editor replaces it later) -------------------

    fn editor_code_style(&self, mono: bool) -> crate::paint::TextStyle {
        if mono {
            ts(14.0, 400, self.c.strong, 21.0).mono()
        } else {
            ts(14.0, 400, self.c.strong, 18.0)
        }
    }

    fn editor_code_height(&self, _id: &str, text: &str, w: f32, min_h: f32, mono: bool) -> f32 {
        let s = self.editor_code_style(mono);
        let probe = if text.is_empty() || text.ends_with('\n') { format!("{text} ") } else { text.to_string() };
        let h = self.p.layout(&probe, &s, w - 26.0, true).2;
        (h + 18.0).max(min_h)
    }

    /// A text area: click to place the caret, type, Enter, Tab, Backspace/Delete, arrows, Home/End,
    /// Ctrl+V. Returns the new text when it changed.
    #[allow(clippy::too_many_arguments)]
    fn editor_code(&mut self, id: &str, text: &str, placeholder: &str, x: f32, y: f32, w: f32, min_h: f32, mono: bool) -> Option<String> {
        let focus_id = format!("code:{id}");
        let s = self.editor_code_style(mono);
        let h = self.editor_code_height(id, text, w, min_h, mono);
        let r = Rect::new(x, y, w, h);
        let (tx, ty) = (x + 13.0, y + 9.0);
        let probe = if text.is_empty() || text.ends_with('\n') { format!("{text} ") } else { text.to_string() };
        let (layout, _, _) = self.p.layout(&probe, &s, w - 26.0, true);
        let resp = self.hit(r);
        let mut caret = *self.tabs.editor.carets.get(id).unwrap_or(&text.len());
        caret = caret.min(text.len());
        while !text.is_char_boundary(caret) {
            caret -= 1;
        }
        let hit_pos = |mx: f32, my: f32| -> usize {
            let mut trailing = windows::Win32::Foundation::BOOL(0);
            let mut inside = windows::Win32::Foundation::BOOL(0);
            let mut m = DWRITE_HIT_TEST_METRICS::default();
            unsafe {
                let _ = layout.HitTestPoint(mx - tx, my - ty, &mut trailing, &mut inside, &mut m);
            }
            let u = m.textPosition + if trailing.as_bool() { m.length } else { 0 };
            byte_at(text, u).min(text.len())
        };
        if resp.clicked || (self.pressed && resp.hover) {
            if let Some((mx, my)) = self.mouse {
                caret = hit_pos(mx, my);
            }
            self.focus = Some(focus_id.clone());
            self.caret_t = 0.0;
            self.clicked_any = true;
        }
        let focused = self.focus.as_deref() == Some(focus_id.as_str());
        let mut out = text.to_string();
        let mut changed = false;
        if focused {
            let caret_point = |s: &str, c: usize, layout: &IDWriteTextLayout| -> (f32, f32) {
                let (mut px, mut py) = (0.0f32, 0.0f32);
                let mut m = DWRITE_HIT_TEST_METRICS::default();
                unsafe {
                    let _ = layout.HitTestTextPosition(utf16_at(s, c), false, &mut px, &mut py, &mut m);
                }
                (px, py)
            };
            for &ch in &self.input.chars.clone() {
                match ch {
                    '\u{8}' => {
                        if let Some(prev) = out[..caret].chars().next_back() {
                            caret -= prev.len_utf8();
                            out.remove(caret);
                            changed = true;
                        }
                    }
                    '\u{7f}' => {
                        let before = out[..caret].trim_end_matches([' ', '\t']);
                        let cut = before.rfind([' ', '\t', '\n']).map_or(0, |i| i + 1);
                        out.replace_range(cut..caret, "");
                        caret = cut;
                        changed = true;
                    }
                    '\r' | '\n' => {
                        out.insert(caret, '\n');
                        caret += 1;
                        changed = true;
                    }
                    '\t' => {
                        out.insert_str(caret, "    ");
                        caret += 4;
                        changed = true;
                    }
                    '\u{1b}' => {
                        self.focus = None;
                    }
                    '\u{16}' => {
                        let paste = clipboard_text();
                        out.insert_str(caret, &paste);
                        caret += paste.len();
                        changed = true;
                    }
                    c if !c.is_control() => {
                        out.insert(caret, c);
                        caret += c.len_utf8();
                        changed = true;
                    }
                    _ => {}
                }
            }
            for &k in &self.input.keys.clone() {
                match k {
                    37 => {
                        if let Some(p) = out[..caret].chars().next_back() {
                            caret -= p.len_utf8();
                        }
                    }
                    39 => {
                        if let Some(n) = out[caret..].chars().next() {
                            caret += n.len_utf8();
                        }
                    }
                    36 => caret = out[..caret].rfind('\n').map_or(0, |i| i + 1),
                    35 => caret = out[caret..].find('\n').map_or(out.len(), |i| caret + i),
                    46 => {
                        if caret < out.len() {
                            out.remove(caret);
                            changed = true;
                        }
                    }
                    38 | 40 => {
                        // A line up or down, through the layout as it's drawn
                        let probe = if out.is_empty() || out.ends_with('\n') { format!("{out} ") } else { out.clone() };
                        let (l, _, _) = self.p.layout(&probe, &s, w - 26.0, true);
                        let (px, py) = caret_point(&out, caret, &l);
                        let ny = if k == 38 { py - s.line / 2.0 } else { py + s.line * 1.5 };
                        if ny >= 0.0 {
                            let mut trailing = windows::Win32::Foundation::BOOL(0);
                            let mut inside = windows::Win32::Foundation::BOOL(0);
                            let mut m = DWRITE_HIT_TEST_METRICS::default();
                            unsafe {
                                let _ = l.HitTestPoint(px, ny, &mut trailing, &mut inside, &mut m);
                            }
                            let u = m.textPosition + if trailing.as_bool() { m.length } else { 0 };
                            caret = byte_at(&out, u).min(out.len());
                        } else {
                            caret = 0;
                        }
                    }
                    _ => {}
                }
            }
            if changed || !self.input.keys.is_empty() {
                self.caret_t = 0.0;
            }
        }
        self.tabs.editor.carets.insert(id.to_string(), caret);
        if self.editor_visible(r.y, r.h) {
            self.p.fill(r, 8.0, self.c.input);
            self.p.stroke(r, 8.0, 1.0, if focused { self.c.focus } else { self.c.control });
            let (layout, _, _) = if changed {
                let probe = if out.is_empty() || out.ends_with('\n') { format!("{out} ") } else { out.clone() };
                self.p.layout(&probe, &s, w - 26.0, true)
            } else {
                (layout.clone(), 0.0, 0.0)
            };
            if out.is_empty() && !placeholder.is_empty() {
                self.p.text(placeholder, tx, ty, w - 26.0, &ts(s.size, 400, self.c.muted, s.line), true);
            } else {
                self.p.draw_layout(&layout, tx, ty, self.c.strong);
            }
            if focused && (self.caret_t % 1.06) < 0.53 {
                let (mut px, mut py) = (0.0f32, 0.0f32);
                let mut m = DWRITE_HIT_TEST_METRICS::default();
                unsafe {
                    let _ = layout.HitTestTextPosition(utf16_at(&out, caret), false, &mut px, &mut py, &mut m);
                }
                self.p.fill(Rect::new(tx + px, ty + py, 1.0, s.line), 0.0, self.c.strong);
            }
        }
        changed.then_some(out)
    }

    // ---- the colour picker popover ----------------------------------------------------------------

    fn editor_picker(&mut self) {
        let Some(p) = self.tabs.editor.picker.as_ref() else {
            self.tabs.editor.pop_rect = None;
            return;
        };
        let (key, anchor, open) = (p.key, p.anchor, p.open);
        let t = self.ease("te:pick", open as u8 as f32, if open { 0.2 } else { 0.15 });
        if !open && t <= 0.01 {
            self.tabs.editor.picker = None;
            self.tabs.editor.pop_rect = None;
            self.anim.remove("te:pick");
            if self.focus.as_deref() == Some("te:pick-hex") {
                self.focus = None;
            }
            return;
        }
        let (pw, ph) = (232.0, 12.0 + 136.0 + 14.0 + 12.0 + 14.0 + 40.0 + 12.0);
        let px = (anchor.x + 40.0 + 8.0 + 104.0 - pw).max(self.view.x + 8.0);
        let below = anchor.bottom() + 8.0;
        let py = if below + ph > self.view.bottom() - 8.0 && anchor.y - 8.0 - ph > self.view.y { anchor.y - 8.0 - ph } else { below };
        let r = Rect::new(px, py, pw, ph);
        self.tabs.editor.pop_rect = Some(r);

        // A press anywhere else closes it (the swatch toggles it itself)
        if open && self.pressed && !r.contains(self.press_at.0, self.press_at.1) && !anchor.contains(self.press_at.0, self.press_at.1) {
            if let Some(p) = self.tabs.editor.picker.as_mut() {
                p.open = false;
            }
        }

        // Discord's popout motion: fades and grows from 95%, from the swatch's side
        let s = 0.95 + 0.05 * t;
        let (ox, oy) = (r.right() - 76.0, if py >= anchor.bottom() { r.y } else { r.bottom() });
        unsafe {
            self.p.set_transform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: ox - s * ox, M32: oy - s * oy });
            self.p.ctx.PushLayer(
                &D2D1_LAYER_PARAMETERS1 {
                    contentBounds: D2D_RECT_F { left: r.x - 12.0, top: r.y - 12.0, right: r.right() + 12.0, bottom: r.bottom() + 16.0 },
                    opacity: t,
                    maskTransform: Matrix3x2::identity(),
                    ..Default::default()
                },
                None,
            );
        }
        for i in 0..6 {
            let f = i as f32;
            self.p.fill(Rect::new(r.x - f, r.y - f + 6.0, r.w + 2.0 * f, r.h + 2.0 * f), 8.0 + f, Colour([0.0, 0.0, 0.0, 0.05]));
        }
        self.p.fill(r, 8.0, self.c.popout);
        self.p.stroke(r, 8.0, 1.0, self.c.popout_border);

        let (mut h, mut sat, mut val) = {
            let p = self.tabs.editor.picker.as_ref().unwrap();
            (p.h, p.s, p.v)
        };
        let current = self.tabs.editor.session.as_ref().map_or(String::new(), |s| s.draft.colors[key].clone());
        // Typed elsewhere: the picker follows (keeping its hue on greys)
        if hex_of_hsv(h, sat, val) != current {
            let (nh, ns, nv) = hsv_of(&current);
            if ns > 0.0 && nv > 0.0 {
                h = nh;
            }
            sat = ns;
            val = nv;
        }
        let sv = Rect::new(r.x + 12.0, r.y + 12.0, pw - 24.0, 136.0);
        let hue = Rect::new(r.x + 12.0, sv.bottom() + 14.0 + 1.0, pw - 24.0, 12.0);
        let mut picked = None;
        if open {
            let sv_resp = self.hit(sv);
            let hue_resp = self.hit(Rect::new(hue.x - 6.0, hue.y - 6.0, hue.w + 12.0, hue.h + 12.0));
            let drag = self.tabs.editor.picker.as_ref().unwrap().drag;
            let mut drag = drag;
            if self.pressed && sv_resp.hover {
                drag = 1;
            } else if self.pressed && hue_resp.hover {
                drag = 2;
            }
            if let (1 | 2, Some((mx, my))) = (drag, self.mouse) {
                if drag == 1 {
                    sat = ((mx - sv.x) / sv.w).clamp(0.0, 1.0);
                    val = 1.0 - ((my - sv.y) / sv.h).clamp(0.0, 1.0);
                } else {
                    h = ((mx - hue.x) / hue.w).clamp(0.0, 1.0) * 360.0;
                    if h >= 360.0 {
                        h = 359.9;
                    }
                }
                picked = Some(hex_of_hsv(h, sat, val));
                self.clicked_any = true;
            }
            if self.released || !self.down {
                drag = 0;
            }
            if let Some(p) = self.tabs.editor.picker.as_mut() {
                p.drag = drag;
            }
        }
        if let Some(p) = self.tabs.editor.picker.as_mut() {
            p.h = h;
            p.s = sat;
            p.v = val;
        }

        // The square: white to the hue across, to black down
        let pure = Colour::hex(&hex_of_hsv(h, 1.0, 1.0));
        self.editor_gradient(sv, 6.0, &[(0.0, Colour::hex("#ffffff")), (1.0, pure)], true);
        self.editor_gradient(sv, 6.0, &[(0.0, Colour([0.0, 0.0, 0.0, 0.0])), (1.0, Colour([0.0, 0.0, 0.0, 1.0]))], false);
        let (kx, ky) = (sv.x + sat * sv.w, sv.y + (1.0 - val) * sv.h);
        let shown = Colour::hex(&hex_of_hsv(h, sat, val));
        self.p.circle(kx, ky, 9.0, Colour([0.0, 0.0, 0.0, 0.3]));
        self.p.circle(kx, ky, 8.0, Colour::hex("#ffffff"));
        self.p.circle(kx, ky, 6.0, shown);
        // The hue bar
        let stops: Vec<(f32, Colour)> = (0..=6).map(|i| (i as f32 / 6.0, Colour::hex(&hex_of_hsv(i as f32 * 60.0, 1.0, 1.0)))).collect();
        self.editor_gradient(hue, 6.0, &stops, true);
        let hx = hue.x + (h / 360.0) * hue.w;
        self.p.circle(hx, hue.y + hue.h / 2.0, 9.0, Colour([0.0, 0.0, 0.0, 0.3]));
        self.p.circle(hx, hue.y + hue.h / 2.0, 8.0, Colour::hex("#ffffff"));
        self.p.circle(hx, hue.y + hue.h / 2.0, 6.0, pure);
        // The colour and its hex
        let fy = hue.bottom() + 14.0;
        let chip = Rect::new(r.x + 12.0, fy, 40.0, 40.0);
        self.p.fill(chip, 8.0, shown);
        self.p.stroke(chip, 8.0, 1.0, self.c.control);
        if !open {
            let m = self.mouse.take();
            self.editor_hex("te:pick-hex", Rect::new(chip.right() + 8.0, fy, r.right() - 12.0 - chip.right() - 8.0, 40.0));
            self.mouse = m;
        } else {
            self.editor_hex("te:pick-hex", Rect::new(chip.right() + 8.0, fy, r.right() - 12.0 - chip.right() - 8.0, 40.0));
        }
        unsafe {
            self.p.ctx.PopLayer();
            self.p.set_transform(&Matrix3x2::identity());
        }

        // The popover's hex field and the row's follow each other
        let typed = self.text.get("te:pick-hex").cloned().unwrap_or_default();
        if self.focus.as_deref() == Some("te:pick-hex") {
            if let Some(hx) = field_hex(&typed) {
                if hx != current {
                    picked = Some(hx);
                }
            }
        }
        if let Some(hex) = picked {
            if let Some(s) = self.tabs.editor.session.as_mut() {
                s.draft.colors[key] = hex.clone();
            }
            self.text.insert(format!("te:hex:{key}"), hex.clone());
            if self.focus.as_deref() != Some("te:pick-hex") {
                self.text.insert("te:pick-hex".into(), hex);
            }
        } else if self.focus.as_deref() != Some("te:pick-hex") && field_hex(&typed).as_deref() != Some(current.as_str()) {
            self.text.insert("te:pick-hex".into(), current);
        }
    }

    /// A rounded rect filled with a linear gradient, across (or down)
    fn editor_gradient(&self, r: Rect, radius: f32, stops: &[(f32, Colour)], across: bool) {
        unsafe {
            let stops: Vec<D2D1_GRADIENT_STOP> = stops
                .iter()
                .map(|(p, c)| D2D1_GRADIENT_STOP { position: *p, color: D2D1_COLOR_F { r: c.0[0], g: c.0[1], b: c.0[2], a: c.0[3] } })
                .collect();
            let rt: &ID2D1RenderTarget = &self.p.ctx;
            let Ok(collection) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: D2D_POINT_2F { x: r.x, y: r.y },
                endPoint: if across { D2D_POINT_2F { x: r.right(), y: r.y } } else { D2D_POINT_2F { x: r.x, y: r.bottom() } },
            };
            let Ok(brush) = rt.CreateLinearGradientBrush(&props, None, &collection) else { return };
            let rr = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }, radiusX: radius, radiusY: radius };
            self.p.ctx.FillRoundedRectangle(&rr, &brush);
        }
    }

    // ---- dialogs ----------------------------------------------------------------------------------

    fn editor_ask(&mut self, ask: Ask) {
        let st = &mut self.tabs.editor;
        st.ask = Some(ask);
        st.ask_open = true;
        st.ask_fresh = true;
        st.discarding = false;
        if let Some(p) = st.picker.as_mut() {
            p.open = false;
        }
        if ask == Ask::Publish {
            let name = st.session.as_ref().map_or(String::new(), |s| s.draft.name.clone());
            st.account = Account::Checking;
            st.last_check = None;
            st.problem.clear();
            st.shot = None;
            st.sent = None;
            st.sending = false;
            self.text.insert("te:store-id".into(), theme_slug(&name));
            self.tabs.editor.carets.remove("te-notes");
            self.text.insert("te:notes".into(), String::new());
        }
        self.anim.insert("te:dialog".into(), 0.0);
        self.focus = None;
    }

    /// The open dialog over the pane: the backdrop fades, the dialog fades and grows from 95%
    fn editor_dialog(&mut self) {
        let Some(ask) = self.tabs.editor.ask else {
            self.tabs.editor.dialog_rect = None;
            return;
        };
        let open = self.tabs.editor.ask_open;
        let t = self.ease("te:dialog", open as u8 as f32, if open { 0.2 } else { 0.15 });
        if !open && t <= 0.01 {
            let st = &mut self.tabs.editor;
            st.ask = None;
            st.dialog_rect = None;
            self.anim.remove("te:dialog");
            if st.discarding {
                st.discarding = false;
                self.editor_close();
            }
            if self.focus.as_deref().is_some_and(|f| f.starts_with("te:store-id") || f == "code:te-notes") {
                self.focus = None;
            }
            return;
        }
        let view = self.view;
        self.p.fill(view, 0.0, Colour([0.0, 0.0, 0.0, 0.7 * t]));
        let w = 560.0_f32.min(view.w - 48.0);
        let title = match ask {
            Ask::Discard => "Discard your changes?".to_string(),
            Ask::Publish => {
                let name = self.tabs.editor.session.as_ref().map_or(String::new(), |s| s.draft.name.trim().to_string());
                format!("Publish {name}")
            }
        };
        // Laid out once to know its height, then drawn where it's centred
        let body_h = match ask {
            Ask::Discard => self.editor_discard_body(0.0, -10_000.0, w - 48.0, false),
            Ask::Publish => self.editor_publish_body(0.0, -10_000.0, w - 48.0, false),
        };
        let h = (64.0 + body_h + 24.0).min(view.h - 48.0);
        let x = (view.x + (view.w - w) / 2.0).round();
        let y = (view.y + (view.h - h) / 2.0).round();
        let r = Rect::new(x, y, w, h);
        self.tabs.editor.dialog_rect = Some(r);
        let s = 0.95 + 0.05 * t;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        unsafe {
            self.p.set_transform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * cx, M32: cy - s * cy });
            self.p.ctx.PushLayer(
                &D2D1_LAYER_PARAMETERS1 {
                    contentBounds: D2D_RECT_F { left: x - 1.0, top: y - 1.0, right: x + w + 1.0, bottom: y + h + 1.0 },
                    opacity: t,
                    maskTransform: Matrix3x2::identity(),
                    ..Default::default()
                },
                None,
            );
        }
        let real = self.mouse;
        if !open {
            self.mouse = None;
        }
        self.p.fill(r, 16.0, self.c.popout);
        self.p.stroke(r, 16.0, 1.0, self.c.divider);
        self.p.text(&title, x + 24.0, y + 16.0 + 6.0, w - 24.0 - 16.0 - 32.0 - 12.0, &ts(20.0, 600, self.c.strong, 24.0), false);
        if self.icon_button("te-dialog-close", "close", x + w - 16.0 - 32.0, y + 16.0) {
            self.tabs.editor.ask_open = false;
        }
        self.p.clip(Rect::new(x, y + 52.0, w, h - 52.0));
        match ask {
            Ask::Discard => self.editor_discard_body(x + 24.0, y + 16.0 + 36.0 + 12.0, w - 48.0, true),
            Ask::Publish => self.editor_publish_body(x + 24.0, y + 16.0 + 36.0 + 12.0, w - 48.0, true),
        };
        self.p.unclip();
        unsafe {
            self.p.ctx.PopLayer();
            self.p.set_transform(&Matrix3x2::identity());
        }
        // A press on the backdrop closes it
        if open && !self.tabs.editor.ask_fresh && self.pressed && !r.contains(self.press_at.0, self.press_at.1) && view.contains(self.press_at.0, self.press_at.1) {
            self.tabs.editor.ask_open = false;
        }
        self.tabs.editor.ask_fresh = false;
        self.mouse = real;
        if self.mouse.is_some_and(|(mx, my)| view.contains(mx, my)) {
            self.clicked_any = self.clicked_any || self.released;
        }
    }

    fn editor_discard_body(&mut self, x: f32, y: f32, w: f32, draw: bool) -> f32 {
        // Evi says Discord goes back to how it looked; nothing was previewed on Phoenix itself
        let body = "Your unsaved changes are thrown away. Themes you saved stay.";
        let s = ts(14.0, 400, self.c.subtle, 18.0);
        let th = self.p.layout(body, &s, w, true).2;
        if !draw {
            return th + 8.0 + 34.0;
        }
        self.p.text(body, x, y, w, &s, true);
        let by = y + th + 8.0;
        if self.danger_button("te-discard-yes", "Discard changes", x, by) {
            self.tabs.editor.discarding = true;
            self.tabs.editor.ask_open = false;
        }
        let dw = self.button_w("Discard changes", None);
        if self.button("te-discard-no", "Keep editing", None, x + dw + 8.0, by, false, false) {
            self.tabs.editor.ask_open = false;
        }
        th + 8.0 + 34.0
    }

    /// The publish dialog's body (stack-loose: 20 apart); measures when `draw` is false
    fn editor_publish_body(&mut self, x: f32, y: f32, w: f32, draw: bool) -> f32 {
        let st = &self.tabs.editor;
        let account = st.account.clone();
        let sent = st.sent.clone();
        let saved_css = st.session.as_ref().and_then(|s| s.saved_css.clone()).unwrap_or_default();
        let sub = ts(14.0, 400, self.c.subtle, 18.0);
        let mut cy = y;
        if let Some((name, version)) = sent {
            if draw {
                self.editor_status("success", &format!("Sent {name} {version} for review. The result shows on your dashboard."), x, cy, w);
            }
            cy += 16.0 + 20.0;
            if draw {
                if self.button("te-dashboard", "Open dashboard", None, x, cy, true, false) {
                    let api = api_url();
                    if let Some(origin) = api.strip_prefix("https://").and_then(|r| r.split('/').next()) {
                        data::open_url(&format!("https://{origin}/dashboard"));
                    }
                }
                let ow = self.button_w("Open dashboard", None);
                if self.button("te-sent-close", "Close", None, x + ow + 8.0, cy, false, false) {
                    self.tabs.editor.ask_open = false;
                }
            }
            return cy + 34.0 - y;
        }
        let intro = "Evi\u{2019}s team reviews every theme before it\u{2019}s listed in the Theme Store under your author name.";
        cy += if draw { self.p.text(intro, x, cy, w, &sub, true).1 } else { self.p.layout(intro, &sub, w, true).2 };
        cy += 20.0;
        let policy = "Themes can\u{2019}t load anything from the internet: no @import, and images only embedded or from Discord\u{2019}s CDN. That way nobody learns who uses them.";
        let ph = self.p.layout(policy, &sub, w - 24.0, true).2;
        if draw {
            self.icon("info", x, cy + 1.0, 16.0, self.c.muted);
            self.p.text(policy, x + 24.0, cy, w - 24.0, &sub, true);
        }
        cy += ph;
        let policy_problem = why_not_community_css(&saved_css);
        if let Some(p) = &policy_problem {
            cy += 20.0;
            if draw {
                self.editor_status("danger", p, x, cy, w);
            }
            cy += 16.0;
        }
        match account {
            Account::Checking => {
                cy += 20.0;
                if draw {
                    self.editor_status("muted", "Checking your account\u{2026}", x, cy, w);
                }
                cy += 16.0;
            }
            Account::Offline(e) => {
                cy += 20.0;
                if draw {
                    self.editor_status("danger", &e, x, cy, w);
                }
                cy += 16.0;
            }
            Account::Unlinked => {
                cy += 20.0;
                let need = "Link this Evi to your Discord account first. Only verified authors can publish.";
                let s = ts(14.0, 400, self.c.default, 18.0);
                cy += if draw { self.p.text(need, x, cy, w, &s, true).1 } else { self.p.layout(need, &s, w, true).2 };
                cy += 8.0;
                let where_ = "Link it in General, under Account. This moves on by itself once it\u{2019}s linked.";
                cy += if draw { self.p.text(where_, x, cy, w, &sub, true).1 } else { self.p.layout(where_, &sub, w, true).2 };
            }
            Account::Linked => {
                cy += 20.0;
                cy += self.editor_publish_form(x, cy, w, draw, policy_problem.is_some());
            }
        }
        cy - y
    }

    fn editor_publish_form(&mut self, x: f32, y: f32, w: f32, draw: bool, blocked: bool) -> f32 {
        let sub = ts(14.0, 400, self.c.subtle, 18.0);
        let mut cy = y;
        // Store id
        let id_hint = "Its address in the store. Use the same one for every version.";
        if draw {
            cy += self.editor_labelled("te:store-id", "Store id", Some(id_hint), "", None, x, cy, w);
            let t = self.text.entry("te:store-id".into()).or_default();
            let clean = t.trim().to_lowercase();
            if *t != clean {
                *t = clean;
            }
        } else {
            cy += 20.0 + 8.0 + self.p.layout(id_hint, &sub, w, true).2 + 8.0 + 40.0;
        }
        cy += 20.0;
        // What changed
        let notes_hint = "Optional. One line per change.";
        let notes = self.text.get("te:notes").cloned().unwrap_or_default();
        if draw {
            self.p.text("What changed", x, cy, w, &ts(16.0, 500, self.c.strong, 20.0), false);
            self.p.text(notes_hint, x, cy + 28.0, w, &sub, true);
        }
        cy += 20.0 + 8.0 + self.p.layout(notes_hint, &sub, w, true).2 + 8.0;
        let notes_h = self.editor_code_height("te-notes", &notes, w, 72.0, false);
        if draw {
            if let Some(next) = self.editor_code("te-notes", &notes, "", x, cy, w, 72.0, false) {
                let capped: String = next.chars().take(3000).collect();
                self.text.insert("te:notes".into(), capped);
            }
        }
        cy += notes_h + 20.0;
        // Screenshot
        let shot_hint = "Optional. PNG, JPEG or WebP, up to 1 MB. Check it shows nothing private.";
        if draw {
            self.p.text("Screenshot", x, cy, w, &ts(16.0, 500, self.c.strong, 20.0), false);
            self.p.text(shot_hint, x, cy + 28.0, w, &sub, true);
        }
        cy += 20.0 + 8.0 + self.p.layout(shot_hint, &sub, w, true).2 + 8.0;
        if draw {
            let picking = self.tabs.editor.picking;
            if self.button("te-shot", "Choose image", Some("folder"), x, cy, false, picking) && !self.data.read_only {
                self.tabs.editor.picking = true;
                self.tabs.editor.problem.clear();
                let inbox = self.tabs.editor.inbox.clone();
                std::thread::spawn(move || {
                    let r = choose_image();
                    inbox.lock().unwrap().push(Msg::Shot(r));
                    crate::render::wake();
                });
            }
            if let Some(shot) = self.tabs.editor.shot.clone() {
                let cw = self.button_w("Choose image", Some("folder"));
                let rw = self.button_w("Remove", None);
                let nx = x + cw + 8.0;
                self.p.text(&shot.name, nx, cy + 8.0, w - cw - 8.0 - rw - 16.0, &ts(14.0, 400, self.c.default, 18.0).mono(), false);
                if self.button("te-shot-remove", "Remove", None, x + w - rw, cy, false, false) {
                    self.tabs.editor.shot = None;
                }
            }
        }
        cy += 34.0;
        let problem = self.tabs.editor.problem.clone();
        if !problem.is_empty() {
            cy += 20.0;
            if draw {
                self.editor_status("danger", &problem, x, cy, w);
            }
            cy += 16.0;
        }
        cy += 20.0;
        if draw {
            let sending = self.tabs.editor.sending;
            let label = if sending { "Sending\u{2026}" } else { "Send for review" };
            if self.button("te-send", label, Some("store"), x, cy, true, sending || blocked) {
                self.editor_send();
            }
            let sw = self.button_w(label, Some("store"));
            if self.button("te-send-cancel", "Cancel", None, x + sw + 8.0, cy, false, false) {
                self.tabs.editor.ask_open = false;
            }
        }
        cy += 34.0;
        cy - y
    }

    /// POST /me/theme-submissions as this install's linked account
    fn editor_send(&mut self) {
        let st = &mut self.tabs.editor;
        if st.sending {
            return;
        }
        st.problem.clear();
        let Some(s) = st.session.as_ref() else { return };
        let id = self.text.get("te:store-id").cloned().unwrap_or_default();
        let notes: Vec<String> = self.text.get("te:notes").cloned().unwrap_or_default().split('\n').map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect();
        let d = &s.draft;
        let css = s.saved_css.clone().unwrap_or_default();
        // validateThemeSubmission, as evi.rest checks it
        let problem = if !is_store_id(&id) {
            Some("The id must be lowercase letters, digits and dashes, like ocean-night".to_string())
        } else if d.name.trim().is_empty() || d.name.chars().count() > 80 {
            Some("The name must be 1-80 characters".into())
        } else if d.description.chars().count() > 300 {
            Some("The description must be at most 300 characters".into())
        } else if !is_version(&d.version) {
            Some("The version must look like 1.0.0".into())
        } else if notes.len() > 10 || notes.iter().any(|n| n.chars().count() > 300) {
            Some("What changed: at most 10 lines of 300 characters".into())
        } else if css.trim().is_empty() {
            Some("The theme's CSS is missing".into())
        } else {
            why_not_community_css(&css)
        };
        if let Some(p) = problem {
            st.problem = p;
            return;
        }
        st.sends.retain(|t| t.elapsed() < Duration::from_secs(3600));
        if st.sends.len() >= 10 {
            st.problem = "That's a lot of uploads for one hour. Try again later.".into();
            return;
        }
        let mut body = json!({
            "id": id,
            "name": d.name.trim(),
            "description": d.description.trim(),
            "version": d.version,
            "tags": [if d.light { "light" } else { "dark" }],
            "notes": notes,
            "css": css,
        });
        if let Some(shot) = &st.shot {
            body["screenshot"] = json!({ "type": shot.kind, "data": shot.data });
        }
        if self.data.read_only {
            // Previews never send
            return;
        }
        let Some(install) = install_id() else {
            st.problem = "Link this Evi to your Discord account first. Only verified authors can publish.".into();
            return;
        };
        st.sending = true;
        st.sends.push(Instant::now());
        let inbox = st.inbox.clone();
        std::thread::spawn(move || {
            let r = api_agent()
                .post(&format!("{}/me/theme-submissions", api_url()))
                .set("X-Evi-Install", &install)
                .set("Accept", "application/json")
                .send_json(body)
                .map_err(api_error)
                .and_then(|r| r.into_json::<Value>().map_err(|_| "The API answered without JSON".to_string()))
                .and_then(|v| {
                    let s = v.get("submission");
                    match (s.and_then(|s| s.get("id")).and_then(|i| i.as_u64()), s.and_then(|s| s.get("version")).and_then(|v| v.as_str())) {
                        (Some(_), Some(version)) => Ok(version.to_string()),
                        _ => Err("The server sent something unexpected".into()),
                    }
                });
            inbox.lock().unwrap().push(Msg::Sent(r));
            crate::render::wake();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex() {
        assert_eq!(to_hex("#ABC").as_deref(), Some("#aabbcc"));
        assert_eq!(to_hex("#11223344").as_deref(), Some("#112233"));
        assert_eq!(to_hex("rgb(255, 0, 10)").as_deref(), Some("#ff000a"));
        assert_eq!(to_hex("#12345"), None);
        assert_eq!(field_hex("5865f2").as_deref(), Some("#5865f2"));
        assert_eq!(color_of(Some("color-mix(in srgb, #5865F2 24%, transparent)".into())).as_deref(), Some("#5865f2"));
    }

    #[test]
    fn colours_beside_names_in_any_language() {
        let of = |v: &str| color_of(Some(v.into()));
        for name in ["\u{4e3b}\u{8272}", "\u{bc30}\u{acbd}", "\u{1f319}", "\u{e9}"] {
            assert_eq!(of(&format!("var(--{name})")), None);
            assert_eq!(of(&format!("var(--{name}, rgb(1, 2, 3))")).as_deref(), Some("#010203"));
            assert_eq!(of(&format!("var(--{name}, rgba(1, 2, 3, .5))")).as_deref(), Some("#010203"));
            assert_eq!(of(&format!("var(--{name}, #abc)")).as_deref(), Some("#aabbcc"));
            // Text it can't read keeps the preset's colour, with the names around it in that language too
            let css = format!("/** @name {name} @base light */\n:root{{--{name}: #fff; --background-base-low: var(--{name}); --text-link: rgb(1, 2, 3) /* {name} */; --font-primary: \"{name}\"}}");
            let (d, meta) = parse_theme_css(&css, &format!("{name}.css"));
            assert_eq!((meta.name.as_str(), d.light), (name, true));
            assert_eq!(d.colors[2], blank_draft(true).colors[2]);
            assert!(d.colors.iter().any(|c| c == "#010203"));
            assert_eq!(parse_theme_css(":root{}", &format!("{name}.css")).1.name, name);
        }
    }

    #[test]
    fn round_trip() {
        let mut d = blank_draft(false);
        d.name = "Ocean Night".into();
        d.author = "Mira".into();
        d.colors[ACCENT] = "#ff00aa".into();
        d.radius = 50;
        d.font = "Inter".into();
        d.extra_css = ".x { color: red; }".into();
        let css = build_css(&d);
        assert!(css.starts_with("/**\n * @name Ocean Night\n * @author Mira\n * @version 1.0.0\n * @base dark\n */\n\n/* Made with Evi's theme editor."));
        assert!(css.contains("    --radius-sm: 4px;"));
        assert!(is_editor_theme(&css));
        let (back, _) = parse_theme_css(&css, "ocean-night.css");
        assert_eq!(back, d);
        assert_eq!(build_css(&back), css);
        let mut l = blank_draft(true);
        l.name = "Day".into();
        assert_eq!(parse_theme_css(&build_css(&l), "day.css").0, l);
    }

    #[test]
    fn meta_and_slug() {
        let m = parse_meta("/**\n * @name Midnight @author Evi\n * @version 1.1.2\n * @name:de Mitternacht\n */\n:root{}", "midnight.css");
        assert_eq!(m.name, "Midnight");
        assert_eq!(m.author, "Evi");
        assert_eq!(m.version, "1.1.2");
        assert_eq!(m.locales, vec![("de".to_string(), "Mitternacht".to_string(), String::new())]);
        assert_eq!(theme_slug("Ocean Night!"), "ocean-night");
        assert_eq!(theme_slug("Café"), "cafe");
        assert_eq!(theme_slug("***"), "theme");
        assert!(is_version("1.0.0") && is_version("2.1-beta.1") && !is_version("v1"));
        assert_eq!(header_value("a */ @b  c"), "a b c");
        assert!(why_not_community_css(".a{background:url(https://example.com/x.png)}").is_some());
        assert!(why_not_community_css(".a{background:url(https://cdn.discordapp.com/x.png)}").is_none());
    }
}
