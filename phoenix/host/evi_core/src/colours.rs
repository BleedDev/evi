//! Themes on Phoenix: a theme's colours, as Phoenix's own.
//!
//! Phoenix draws with Discord's design tokens ("background-base-low", "text-default", ... the
//! names Discord's web CSS has as variables), from a JSON file in its exe (`themes/mana.json`):
//! four themes (dark, light, midnight, darker), each with every token as "#rrggbbaa". It reads
//! that file once into one table per theme (a u32 per token, in the file's order, which is
//! sorted), and windows keep copies of the one in use.
//!
//! So a theme's CSS variables become Phoenix's colours, by data:
//! - When Phoenix starts (from DllMain, before any of its own code runs), the file's colours are
//!   rewritten in place: Phoenix reads the theme's colours as its own.
//! - When themes or Quick CSS change while it runs, every table (the four and the copies) is
//!   rewritten: found by what it holds now (all of it, so nothing else ever matches), through
//!   Read/WriteProcessMemory on this process, so memory freed meanwhile can't crash it.
//!
//! What's read from a theme: `--token: colour` declarations in `:root`, `html`, `body` and
//! `.theme-dark` / `.theme-light` / `.theme-midnight` / `.theme-darker` rules (also inside @media),
//! `var()` resolved as the browser would, the colour syntaxes themes use (hex, rgb(), hsl(),
//! color-mix() in srgb, names). Rules for Discord's web classes have nothing to apply to.
//! Discord's web reads a different token in each place (chat, lists, panels) where Phoenix often
//! has one more: a colour set for a token goes to the tokens of the same kind (backgrounds,
//! text, borders, icons) that had the same colour in that theme, unless the theme sets them too.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use crate::log;

/// Phoenix's themes, in the file's order
pub const THEMES: [&str; 4] = ["dark", "light", "midnight", "darker"];
const DARK: u8 = 0b1101;
const LIGHT: u8 = 0b0010;
const ALL: u8 = 0b1111;

/// Where mana.json starts
const MANA: &[u8] = b"{\n  \"name\": \"Mana\",\n  \"author\": \"Discord\"";

struct Mana {
    /// The file in Phoenix's read-only data, and its length
    at: usize,
    len: usize,
    names: Vec<String>,
    /// Each theme's colours as Phoenix has them (0xRRGGBBAA), and where each one's 8 hex digits are
    original: Vec<Vec<u32>>,
    spots: Vec<Vec<usize>>,
}

static FILE: OnceLock<Mana> = OnceLock::new();
/// What Phoenix's tables hold now
static NOW: Mutex<Option<Vec<Vec<u32>>>> = Mutex::new(None);

// ---- CSS -------------------------------------------------------------------------------------

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("*/") {
            Some(j) => rest = &rest[i + 2 + j + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// The block from `open` (just after a `{`) to its `}`: (inside, after it)
fn block(s: &str, open: usize) -> (&str, usize) {
    let mut depth = 1;
    let mut quote: Option<char> = None;
    for (i, c) in s[open..].char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '{') => depth += 1,
            (None, '}') => {
                depth -= 1;
                if depth == 0 {
                    return (&s[open..open + i], open + i + 1);
                }
            }
            _ => {}
        }
    }
    (&s[open..], s.len())
}

/// Which of Phoenix's themes a selector is for, and how specific (0 everywhere, 1 dark or
/// light, 2 one theme); None when it's for something on the page
fn targets(selector: &str) -> Option<(u8, u8)> {
    let mut best: Option<(u8, u8)> = None;
    for part in selector.split(',') {
        let part = part.trim();
        if part.is_empty() || part.contains([' ', '>', '+', '~']) {
            continue;
        }
        let (mut mask, mut level) = (ALL, 0u8);
        let mut ok = true;
        // Compound selectors: :root.theme-dark, html.theme-dark.visual-refresh, :is(.theme-dark)
        let cleaned = part.replace(":is(", "").replace(":where(", "").replace(')', "");
        let mut rest = cleaned.as_str();
        while !rest.is_empty() {
            let end = rest[1..].find(['.', ':', '[']).map_or(rest.len(), |i| i + 1);
            let simple = &rest[..end];
            rest = &rest[end..];
            match simple {
                ":root" | "html" | "body" | ".visual-refresh" | "*" => {}
                ".theme-dark" => {
                    mask &= DARK;
                    level = level.max(1);
                }
                ".theme-light" => {
                    mask &= LIGHT;
                    level = level.max(1);
                }
                ".theme-midnight" => {
                    mask &= 0b0100;
                    level = 2;
                }
                ".theme-darker" => {
                    mask &= 0b1000;
                    level = 2;
                }
                s if s.starts_with(".platform-") || s.starts_with("[") => {}
                _ => ok = false,
            }
        }
        if ok && mask != 0 {
            best = Some(match best {
                Some((m, l)) => (m | mask, l.min(level)),
                None => (mask, level),
            });
        }
    }
    best
}

/// `--name: value` declarations in a block
fn declarations(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    let mut push = |d: &str| {
        if let Some((k, v)) = d.split_once(':') {
            let k = k.trim();
            if let Some(name) = k.strip_prefix("--") {
                let v = v.trim();
                let v = v.strip_suffix("!important").unwrap_or(v).trim();
                out.push((name.to_ascii_lowercase(), v.to_string()));
            }
        }
    };
    for (i, c) in body.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ';' if depth <= 0 => {
                push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    push(&body[start..]);
    out
}

/// Every variable a stylesheet sets for each theme: (level, order, name, value)
fn collect(css: &str, order: &mut usize, out: &mut [Vec<(u8, usize, String, String)>; 4]) {
    let mut s = css;
    while let Some(open) = s.find('{') {
        let head = s[..open].trim();
        // The previous rule's `;`-less tail (e.g. an @import) isn't part of this selector
        let head = head.rsplit(';').next().unwrap_or(head).trim();
        let (inside, after) = block(s, open + 1);
        if head.starts_with("@media") || head.starts_with("@supports") || head.starts_with("@layer") || head.starts_with("@container") {
            collect(inside, order, out);
        } else if !head.starts_with('@') {
            if let Some((mask, level)) = targets(head) {
                for (k, v) in declarations(inside) {
                    *order += 1;
                    for (t, list) in out.iter_mut().enumerate() {
                        if mask & (1 << t) != 0 {
                            list.push((level, *order, k.clone(), v.clone()));
                        }
                    }
                }
            }
        }
        s = &s[after..];
    }
}

/// `var(--x, fallback)` resolved, as many levels deep as a browser would go
fn resolve(value: &str, vars: &HashMap<String, String>, depth: u32) -> Option<String> {
    if depth > 24 {
        return None;
    }
    let Some(i) = value.find("var(") else { return Some(value.to_string()) };
    let open = i + 4;
    let mut d = 1;
    let mut close = None;
    for (j, c) in value[open..].char_indices() {
        match c {
            '(' => d += 1,
            ')' => {
                d -= 1;
                if d == 0 {
                    close = Some(open + j);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let inner = &value[open..close];
    let (name, fallback) = match inner.find(',') {
        Some(c) => (inner[..c].trim(), Some(inner[c + 1..].trim())),
        None => (inner.trim(), None),
    };
    let got = name.strip_prefix("--").and_then(|n| vars.get(&n.to_ascii_lowercase())).and_then(|v| resolve(v, vars, depth + 1));
    let sub = match (got, fallback) {
        (Some(v), _) => v,
        (None, Some(f)) => resolve(f, vars, depth + 1)?,
        (None, None) => return None,
    };
    resolve(&format!("{}{}{}", &value[..i], sub, &value[close + 1..]), vars, depth + 1)
}

fn num(s: &str, scale: f32) -> Option<f32> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|v| v / 100.0 * scale);
    }
    s.parse::<f32>().ok()
}

fn hue(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(v) = s.strip_suffix("deg") {
        return v.parse().ok();
    }
    if let Some(v) = s.strip_suffix("turn") {
        return v.parse::<f32>().ok().map(|t| t * 360.0);
    }
    if let Some(v) = s.strip_suffix("rad") {
        return v.parse::<f32>().ok().map(|r| r.to_degrees());
    }
    s.parse().ok()
}

fn pack(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let c = |v: f32| (v.clamp(0.0, 255.0).round()) as u32;
    (c(r) << 24) | (c(g) << 16) | (c(b) << 8) | c(a * 255.0)
}

fn unpack(v: u32) -> [f32; 4] {
    [(v >> 24) as f32, ((v >> 16) & 0xff) as f32, ((v >> 8) & 0xff) as f32, (v & 0xff) as f32 / 255.0]
}

/// rgb()/hsl() arguments: "1, 2, 3, .5", "1 2 3 / 50%"
fn args(inner: &str) -> Vec<String> {
    let (main, alpha) = match inner.split_once('/') {
        Some((m, a)) => (m, Some(a.trim().to_string())),
        None => (inner, None),
    };
    let mut v: Vec<String> = main.split([',', ' ']).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
    v.extend(alpha);
    v
}

fn hsl(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let h = h.rem_euclid(360.0) / 360.0;
    let f = |n: f32| {
        let k = (n + h * 12.0) % 12.0;
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (f(0.0) * 255.0, f(8.0) * 255.0, f(4.0) * 255.0)
}

const NAMED: [(&str, u32); 18] = [
    ("transparent", 0x00000000),
    ("black", 0x000000ff),
    ("white", 0xffffffff),
    ("red", 0xff0000ff),
    ("green", 0x008000ff),
    ("blue", 0x0000ffff),
    ("yellow", 0xffff00ff),
    ("orange", 0xffa500ff),
    ("purple", 0x800080ff),
    ("pink", 0xffc0cbff),
    ("gray", 0x808080ff),
    ("grey", 0x808080ff),
    ("silver", 0xc0c0c0ff),
    ("navy", 0x000080ff),
    ("teal", 0x008080ff),
    ("maroon", 0x800000ff),
    ("lime", 0x00ff00ff),
    ("aqua", 0x00ffffff),
];

/// A CSS colour as 0xRRGGBBAA
pub fn colour(v: &str) -> Option<u32> {
    let v = v.trim().to_ascii_lowercase();
    if let Some(h) = v.strip_prefix('#') {
        let d: Vec<u32> = h.chars().map(|c| c.to_digit(16)).collect::<Option<_>>()?;
        return match d.len() {
            3 => Some((d[0] * 17) << 24 | (d[1] * 17) << 16 | (d[2] * 17) << 8 | 0xff),
            4 => Some((d[0] * 17) << 24 | (d[1] * 17) << 16 | (d[2] * 17) << 8 | d[3] * 17),
            6 => Some(u32::from_str_radix(h, 16).ok()? << 8 | 0xff),
            8 => u32::from_str_radix(h, 16).ok(),
            _ => None,
        };
    }
    if let Some(&(_, c)) = NAMED.iter().find(|(n, _)| *n == v) {
        return Some(c);
    }
    let open = v.find('(')?;
    let inner = v[open + 1..].strip_suffix(')')?;
    match &v[..open] {
        "rgb" | "rgba" => {
            let a = args(inner);
            if a.len() < 3 {
                return None;
            }
            let alpha = a.get(3).map_or(Some(1.0), |s| num(s, 1.0))?;
            Some(pack(num(&a[0], 255.0)?, num(&a[1], 255.0)?, num(&a[2], 255.0)?, alpha))
        }
        "hsl" | "hsla" => {
            let a = args(inner);
            if a.len() < 3 {
                return None;
            }
            let alpha = a.get(3).map_or(Some(1.0), |s| num(s, 1.0))?;
            let pct = |s: &str| s.trim().strip_suffix('%').unwrap_or(s.trim()).parse::<f32>().ok().map(|v| v / 100.0);
            let (r, g, b) = hsl(hue(&a[0])?, pct(&a[1])?, pct(&a[2])?);
            Some(pack(r, g, b, alpha))
        }
        "color-mix" => {
            // color-mix(in srgb, a p%, b q%): the browser's, in sRGB (other spaces come out close)
            let parts = split_top(inner);
            if parts.len() != 3 || !parts[0].trim().starts_with("in ") {
                return None;
            }
            let side = |s: &str| -> Option<(u32, Option<f32>)> {
                let s = s.trim();
                match s.rfind(' ').filter(|&i| s[i + 1..].ends_with('%')) {
                    Some(i) if !s[..i].trim_end().ends_with(',') && colour(&s[..i]).is_some() => Some((colour(&s[..i])?, num(&s[i + 1..], 1.0))),
                    _ => Some((colour(s)?, None)),
                }
            };
            let (a, pa) = side(&parts[1])?;
            let (b, pb) = side(&parts[2])?;
            let (pa, pb) = match (pa, pb) {
                (Some(x), Some(y)) => (x, y),
                (Some(x), None) => (x, 1.0 - x),
                (None, Some(y)) => (1.0 - y, y),
                (None, None) => (0.5, 0.5),
            };
            let sum = pa + pb;
            if sum <= 0.0 {
                return None;
            }
            let (wa, wb) = (pa / sum, pb / sum);
            let (ca, cb) = (unpack(a), unpack(b));
            let alpha = ca[3] * wa + cb[3] * wb;
            let mix = |i: usize| if alpha > 0.0 { (ca[i] * ca[3] * wa + cb[i] * cb[3] * wb) / alpha } else { 0.0 };
            Some(pack(mix(0), mix(1), mix(2), alpha * sum.min(1.0)))
        }
        _ => None,
    }
}

fn split_top(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].to_string());
    out
}

/// Names Discord's web had before its tokens, still in older themes: (old, Phoenix's)
const OLD: [(&str, &str); 14] = [
    ("background-primary", "background-base-lower"),
    ("background-secondary", "background-base-low"),
    ("background-tertiary", "background-base-lowest"),
    ("background-floating", "background-surface-high"),
    ("background-modifier-hover", "background-mod-subtle"),
    ("background-modifier-active", "background-mod-normal"),
    ("background-modifier-selected", "background-mod-strong"),
    ("text-normal", "text-default"),
    ("header-primary", "text-strong"),
    ("header-secondary", "text-muted"),
    ("interactive-normal", "interactive-text-default"),
    ("interactive-hover", "interactive-text-hover"),
    ("interactive-active", "interactive-text-active"),
    ("brand-experiment", "background-brand"),
];

/// What a token is, for carrying a colour to tokens that looked the same
fn kind(name: &str) -> u8 {
    if name.contains("text") || name.ends_with("-placeholder") {
        1
    } else if name.contains("border") {
        2
    } else if name.contains("icon") || name.contains("tint") {
        3
    } else if name.contains("background") || name.ends_with("-bg") || name.contains("-bg-") || name.starts_with("bg-") || name.contains("scrollbar") {
        4
    } else {
        0
    }
}

/// Each of Phoenix's themes' colours with the stylesheets applied: (colours, how many the sheets
/// set, how many followed them)
pub fn apply_css(names: &[String], original: &[Vec<u32>], sheets: &[String]) -> (Vec<Vec<u32>>, [usize; 4], [usize; 4]) {
    let mut per: [Vec<(u8, usize, String, String)>; 4] = Default::default();
    let mut order = 0;
    for css in sheets {
        collect(&strip_comments(css), &mut order, &mut per);
    }
    let index: HashMap<&str, usize> = names.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let mut out = original.to_vec();
    let (mut set_n, mut follow_n) = ([0usize; 4], [0usize; 4]);
    for (t, decls) in per.iter_mut().enumerate() {
        if t >= out.len() {
            break;
        }
        // The cascade: everywhere, then dark/light, then the one theme; later wins
        decls.sort_by_key(|d| (d.0, d.1));
        let mut vars: HashMap<String, String> = HashMap::new();
        for (_, _, k, v) in decls.iter() {
            vars.insert(k.clone(), v.clone());
        }
        let mut set: HashMap<usize, u32> = HashMap::new();
        for (old, new) in OLD {
            if let (Some(v), Some(&i)) = (vars.get(old), index.get(new)) {
                if !vars.contains_key(new) {
                    if let Some(c) = resolve(v, &vars, 0).and_then(|r| colour(&r)) {
                        set.insert(i, c);
                    }
                }
            }
        }
        for (k, v) in &vars {
            if let Some(&i) = index.get(k.as_str()) {
                if let Some(c) = resolve(v, &vars, 0).and_then(|r| colour(&r)) {
                    set.insert(i, c);
                }
            }
        }
        set_n[t] = set.len();
        // Tokens of the same kind that had the same colour follow, the base surfaces' first
        let mut sources: Vec<(usize, u32)> = set.iter().map(|(&i, &c)| (i, c)).collect();
        sources.sort_by_key(|&(i, _)| (!names[i].starts_with("background-base"), !names[i].starts_with("background-surface"), names[i].len(), i));
        let base = &original[t];
        let mut follow: HashMap<usize, u32> = HashMap::new();
        for (i, c) in sources {
            let k = kind(&names[i]);
            if k == 0 {
                continue;
            }
            for (j, &was) in base.iter().enumerate() {
                if was == base[i] && j != i && !set.contains_key(&j) && !follow.contains_key(&j) && kind(&names[j]) == k {
                    follow.insert(j, c);
                }
            }
        }
        follow_n[t] = follow.len();
        for (i, c) in set.into_iter().chain(follow) {
            out[t][i] = c;
        }
    }
    (out, set_n, follow_n)
}

// ---- Phoenix ---------------------------------------------------------------------------------

// Only flat colour rules in plugin sheets. No nested rules or recursive variables.
pub(crate) fn plugin_sheet(css: &str) -> bool {
    if css.len() > 65536 || css.contains('\0') { return false; }
    let clean = strip_comments(css);
    let mut rest = clean.trim();
    let mut count = 0;
    while !rest.is_empty() {
        let Some((selector, body)) = rest.split_once('{') else { return false };
        let Some((body, tail)) = body.split_once('}') else { return false };
        if selector.contains(['@', '}']) || targets(selector.trim()).is_none() || body.contains('{') { return false; }
        for (_, v) in declarations(body) {
            count += 1;
            if count > 512 || v.len() > 128 || v.contains("var(") || colour(&v).is_none() { return false; }
        }
        rest = tail.trim();
    }
    count > 0
}

/// The stylesheets switched on: installed themes, plugin colours, then Quick CSS
pub fn sheets(dir: &Path) -> Vec<String> {
    let settings: Value = std::fs::read_to_string(dir.join("settings.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
    let mut out = Vec::new();
    for f in settings.get("enabledThemes").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str()) {
        if f.contains(['/', '\\']) || f.contains("..") {
            continue;
        }
        if let Ok(css) = std::fs::read_to_string(dir.join("themes").join(f)) {
            out.push(css);
        }
    }
    crate::plugins::services::appearance::append(&mut out);
    if settings.get("quickCss").and_then(|v| v.as_bool()) != Some(false) {
        if let Ok(css) = std::fs::read_to_string(dir.join("quick.css")) {
            out.push(css);
        }
    }
    out
}

/// mana.json in Phoenix's read-only data, read
unsafe fn file(img: &crate::scan::Image) -> Option<&'static Mana> {
    if let Some(m) = FILE.get() {
        return Some(m);
    }
    let at = img.find_rdata(MANA)?;
    // At most the rest of its section: the file ends at its own closing brace
    let max = img.rdata_left(at).min(4 << 20);
    let bytes = std::slice::from_raw_parts(at as *const u8, max);
    let mut it = serde_json::Deserializer::from_slice(bytes).into_iter::<Value>();
    let v = it.next()?.ok()?;
    let len = it.byte_offset();
    let themes = v.get("themes")?.as_array()?;
    let ids: Vec<&str> = themes.iter().filter_map(|t| t.get("id")?.as_str()).collect();
    if ids != THEMES {
        log(&format!("themes: Phoenix's themes are {ids:?}, not the four Evi knows"));
        return None;
    }
    let names: Vec<String> = themes[0].get("colors")?.as_object()?.keys().cloned().collect();
    let text = std::str::from_utf8(&bytes[..len]).ok()?;
    let mut original = Vec::new();
    let mut spots = Vec::new();
    let mut from = 0;
    for t in themes {
        let colors = t.get("colors")?.as_object()?;
        let keys: Vec<&String> = colors.keys().collect();
        if keys.len() != names.len() || keys.iter().zip(&names).any(|(a, b)| *a != b) {
            return None;
        }
        // This theme's block in the text, then each token's value in it, in order
        let id = format!("\"id\": \"{}\"", t.get("id")?.as_str()?);
        let start = from + text[from..].find(&id)?;
        let mut pos = start + text[start..].find("\"colors\": {")?;
        let mut vals = Vec::new();
        let mut at_list = Vec::new();
        for k in &names {
            let key = format!("\"{k}\": \"#");
            pos += text[pos..].find(&key)? + key.len();
            let hex = text.get(pos..pos + 8)?;
            vals.push(u32::from_str_radix(hex, 16).ok()?);
            at_list.push(at + pos);
        }
        from = pos;
        original.push(vals);
        spots.push(at_list);
    }
    let _ = FILE.set(Mana { at, len, names, original, spots });
    FILE.get()
}

unsafe fn write_file(m: &Mana, colours: &[Vec<u32>]) -> Result<(), String> {
    use windows::Win32::System::Memory::{VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
    let mut old = PAGE_PROTECTION_FLAGS(0);
    VirtualProtect(m.at as *const _, m.len, PAGE_READWRITE, &mut old).map_err(|e| format!("VirtualProtect: {e}"))?;
    for (t, list) in m.spots.iter().enumerate() {
        for (i, &spot) in list.iter().enumerate() {
            let hex = format!("{:08x}", colours[t][i]);
            std::ptr::copy_nonoverlapping(hex.as_ptr(), spot as *mut u8, 8);
        }
    }
    let mut tmp = PAGE_PROTECTION_FLAGS(0);
    let _ = VirtualProtect(m.at as *const _, m.len, old, &mut tmp);
    Ok(())
}

/// Phoenix's colours with the themes on, and the panels see-through over a wallpaper
/// (kept without the wallpaper too: settings and Evi's pages stay solid, glass.rs and `solid`)
fn compute(m: &Mana, sheets: &[String], early: bool) -> (Vec<Vec<u32>>, [usize; 4], [usize; 4], usize) {
    let (mut now, set, follow) = apply_css(&m.names, &m.original, sheets);
    // From DllMain Phoenix's frame isn't made yet: it has its alpha, or gets it when a wallpaper is on
    let clear = if early { crate::glass::ready() } else { crate::backdrop::under_panels() };
    let solid = now.clone();
    let panels = match crate::backdrop::wall().filter(|_| clear) {
        Some(w) => crate::backdrop::see_through(&m.names, &mut now, &w),
        None => 0,
    };
    crate::glass::colours(&m.names, &now, &solid, panels > 0);
    *PANELS_SOLID.lock().unwrap_or_else(|e| e.into_inner()) = if panels > 0 { solid } else { Vec::new() };
    (now, set, follow, panels)
}

/// Phoenix's colours without the wallpaper, while its panels are see-through
static PANELS_SOLID: Mutex<Vec<Vec<u32>>> = Mutex::new(Vec::new());

/// The panels' colours in a theme as they are without a wallpaper: Evi's pages are drawn with those, as
/// settings around them is solid too. (token, 0xRRGGBBAA)
pub fn solid(theme: &str) -> Vec<(String, u32)> {
    let g = PANELS_SOLID.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(m), Some(t)) = (FILE.get(), THEMES.iter().position(|x| *x == theme).and_then(|t| g.get(t))) else { return Vec::new() };
    let names = crate::backdrop::PANELS.iter().flat_map(|p| p.1);
    names.filter_map(|n| Some((n.to_string(), t[m.names.iter().position(|x| x == n)?]))).collect()
}

/// The theme's frame colour as Phoenix shows it now (the wallpaper's dim takes it), 0-1
pub fn frame_colour() -> [f32; 3] {
    let theme = crate::paint::appearance().0;
    let t = THEMES.iter().position(|x| *x == theme).unwrap_or(0);
    let v = FILE.get().and_then(|m| {
        let i = m.names.iter().position(|n| n == "app-frame-background")?;
        NOW.lock().ok()?.as_ref().map(|now| now[t][i])
    });
    let v = v.unwrap_or(0x000000ff);
    [(v >> 24) as f32 / 255.0, ((v >> 16) & 0xff) as f32 / 255.0, ((v >> 8) & 0xff) as f32 / 255.0]
}

/// What Phoenix's settings window can be painted with. In any two themes these differ
const SETTINGS_WINDOW: [&str; 5] = ["background-base-low", "background-base-lower", "background-base-lowest", "app-frame-background", "modal-background"];

/// The theme whose settings window has this colour (0xRRGGBB, give or take a rounding). `shown`
/// stays when it's one of them: a theme's CSS can make them alike
fn painted_in(names: &[String], now: &[Vec<u32>], rgb: u32, shown: Option<usize>) -> Option<usize> {
    let near = |v: u32| [24, 16, 8].iter().zip([16, 8, 0]).all(|(a, b)| ((v >> a) & 0xff).abs_diff((rgb >> b) & 0xff) <= 1);
    let spots: Vec<usize> = SETTINGS_WINDOW.iter().filter_map(|w| names.iter().position(|n| n == w)).collect();
    let has = |t: &usize| spots.iter().any(|&i| now[*t].get(i).is_some_and(|&v| near(v)));
    shown.filter(has).or_else(|| (0..now.len()).find(has))
}

/// Phoenix drew its settings window in this colour (its UI thread, each frame: only a new colour is
/// looked up, and no lock is waited for)
pub fn settings_painted(rgb: u32) {
    static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
    if SEEN.load(std::sync::atomic::Ordering::Relaxed) == rgb {
        return;
    }
    let (Some(m), Ok(now)) = (FILE.get(), NOW.try_lock()) else { return };
    let Some(now) = now.as_ref() else { return };
    SEEN.store(rgb, std::sync::atomic::Ordering::Relaxed);
    if let Some(t) = painted_in(&m.names, now, rgb, crate::paint::drawn_theme()) {
        crate::paint::theme_drawn(t);
    }
}

/// For probe.rs: Phoenix's colours are found and read
pub unsafe fn check(img: &crate::scan::Image) -> Result<(), String> {
    let m = file(img).ok_or("themes/mana.json wasn't found or isn't as Evi knows it")?;
    let (_, set, follow) = apply_css(&m.names, &m.original, &sheets(&crate::data::dir()));
    log(&format!("themes: {} colours in each of {:?}; the themes on now set {set:?} (+{follow:?})", m.names.len(), THEMES));
    Ok(())
}

/// From DllMain, before Phoenix reads its themes: the themes switched on go in as Phoenix's colours
pub unsafe fn early(img: &crate::scan::Image) {
    let t = std::time::Instant::now();
    let m = match crate::pulls::hook(img, "themes", || file(img).ok_or("Phoenix's colours (themes/mana.json) weren't found".to_string())) {
        Ok(m) => m,
        Err(e) => {
            log(&format!("themes: {e}; themes don't apply"));
            return;
        }
    };
    let sheets = sheets(&crate::data::dir());
    let (now, set, follow, panels) = compute(m, &sheets, true);
    crate::glass::clear(panels > 0);
    if now != m.original {
        if let Err(e) = write_file(m, &now) {
            log(&format!("themes: couldn't write Phoenix's colours: {e}"));
            return;
        }
    }
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
    log(&format!(
        "themes: {} stylesheets on; Phoenix's colours set {:?} (+{:?} that looked the same) for {:?}, {panels} panels see-through for a wallpaper, in {} ms",
        sheets.len(),
        set,
        follow,
        THEMES,
        t.elapsed().as_millis()
    ));
}

/// Writable memory in this process: (start, size)
fn writable() -> Vec<(usize, usize)> {
    use windows::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_READWRITE};
    let mut out = Vec::new();
    let mut addr = 0usize;
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    unsafe {
        while VirtualQuery(Some(addr as *const _), &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) != 0 {
            let (base, size) = (mbi.BaseAddress as usize, mbi.RegionSize);
            if mbi.State == MEM_COMMIT && mbi.Protect == PAGE_READWRITE && (mbi.Protect & PAGE_GUARD).0 == 0 {
                out.push((base, size));
            }
            addr = base + size;
            if size == 0 || addr >= 1 << 47 {
                break;
            }
        }
    }
    out
}

/// The table at `at`, rewritten to `to` if all of it is `from` (`table`: room to read it into)
fn rewrite_table(at: usize, from: &[u32], to: &[u32], table: &mut [u32]) -> bool {
    use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let (process, bytes, mut got) = (unsafe { GetCurrentProcess() }, from.len() * 4, 0usize);
    let read = unsafe { ReadProcessMemory(process, at as *const _, table.as_mut_ptr() as *mut _, bytes, Some(&mut got)) }.is_ok();
    read && got == bytes && *table == *from && unsafe { WriteProcessMemory(process, at as *mut _, to.as_ptr() as *const _, bytes, None) }.is_ok()
}

/// Every table holding `from` (all of it) but Evi's own at `ours`, each rewritten to `to`: (theme, where)
fn rewrite_tables(from: &[Vec<u32>], to: &[Vec<u32>], ours: &[usize]) -> Vec<(usize, usize)> {
    use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows::Win32::System::Threading::GetCurrentProcess;
    let n = from[0].len();
    let bytes = n * 4;
    let heads: Vec<[u32; 4]> = from.iter().map(|t| [t[0], t[1], t[2], t[3]]).collect();
    let mut done = Vec::new();
    let process = unsafe { GetCurrentProcess() };
    const CHUNK: usize = 4 << 20;
    let mut buf = vec![0u32; (CHUNK + bytes) / 4 + 1];
    let mut table = vec![0u32; n];
    let reading = buf.as_ptr() as usize..buf.as_ptr() as usize + buf.len() * 4;
    for (base, size) in writable() {
        let mut off = 0;
        while off < size {
            let want = (size - off).min(CHUNK + bytes);
            let mut got = 0usize;
            let ok = unsafe { ReadProcessMemory(process, (base + off) as *const _, buf.as_mut_ptr() as *mut _, want, Some(&mut got)) }.is_ok();
            if !ok || got < 16 {
                off += CHUNK;
                continue;
            }
            let words = &buf[..got / 4];
            let last = words.len().saturating_sub(3).min(CHUNK / 4);
            for w in 0..last {
                // (themes can begin alike: darker and midnight do)
                let begins = |t: &usize| heads[*t].iter().zip(&words[w..]).all(|(a, b)| a == b);
                for t in (0..heads.len()).filter(begins) {
                    let at = base + off + w * 4;
                    if !ours.contains(&at) && !reading.contains(&at) && to[t] != from[t] && rewrite_table(at, &from[t], &to[t], &mut table) {
                        done.push((t, at));
                        break;
                    }
                }
            }
            off += CHUNK;
        }
    }
    done
}

/// One at a time; and where Phoenix's tables were the last time: (theme, where)
static TABLES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Themes or Quick CSS changed: Phoenix's colours follow, now (on a worker thread)
pub fn refresh() {
    std::thread::spawn(|| {
        let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(m) = FILE.get() else { return };
        let Some(was) = NOW.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return };
        let t = std::time::Instant::now();
        let sheets = sheets(&crate::data::dir());
        let (now, set, _, panels) = compute(m, &sheets, false);
        if panels > 0 {
            crate::glass::clear(true);
        }
        // The wallpaper draws again either way (its picture, crop or dim may be what changed): under the
        // panels before they're see-through, and gone only after they're solid
        if crate::backdrop::wall().is_some() {
            crate::backdrop::refresh();
        }
        if now == was {
            return crate::backdrop::refresh();
        }
        if let Err(e) = unsafe { write_file(m, &now) } {
            log(&format!("themes: couldn't write Phoenix's colours: {e}"));
        }
        // Where they were first, so settings opens solid at once; then all of Phoenix's memory, for new
        // ones. Never Evi's own: `original` is what the panels go solid with
        let mut table = vec![0u32; m.names.len()];
        tables.retain(|&(t, at)| rewrite_table(at, &was[t], &now[t], &mut table));
        let known = tables.len();
        let old = NOW.lock().unwrap_or_else(|e| e.into_inner()).replace(now.clone());
        let show = || {
            crate::paint::recolour();
            crate::render::wake();
            crate::colours::repaint();
        };
        if known > 0 {
            show();
        }
        let first = t.elapsed().as_millis();
        // (NOW's stay where they are: only this, one at a time, puts others there)
        let ours: Vec<usize> = [&m.original, &was, &now].into_iter().chain(&old).chain(NOW.lock().unwrap_or_else(|e| e.into_inner()).as_ref()).flatten().map(|t| t.as_ptr() as usize).collect();
        let new = rewrite_tables(&was, &now, &ours);
        if known == 0 || !new.is_empty() {
            show();
        }
        log(&format!(
            "themes: {} stylesheets on; {set:?} colours set, {panels} panels see-through; {known} of Phoenix's colour tables rewritten in {first} ms, {} more in {} ms",
            sheets.len(),
            new.len(),
            t.elapsed().as_millis()
        ));
        tables.extend(new);
        crate::backdrop::refresh();
    });
}

/// Phoenix's windows draw again: all of the main one (redraw.rs), also what GPUI keeps between frames in
/// the colours it had; others when something in them changes (input, mostly)
pub fn repaint() {
    crate::redraw::everything();
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::Graphics::Gdi::{InvalidateRect, RedrawWindow, RDW_ALLCHILDREN, RDW_INVALIDATE};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible};
    unsafe extern "system" fn each(h: HWND, _: LPARAM) -> BOOL {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == GetCurrentProcessId() && IsWindowVisible(h).as_bool() {
            let _ = InvalidateRect(h, None, false);
            let _ = RedrawWindow(h, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        ["background-base-low", "background-base-lower", "chat-background", "text-default", "text-strong", "white"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_phoenixs_tables_change() {
        // Colours no other test has, the third theme beginning as the second
        let theme = |a: u32, b: u32| (0..700).map(|i| if i < 4 { a + i } else { b + i * 7 }).collect::<Vec<u32>>();
        let solid = vec![theme(0x5eed_1000, 0x5eed_2000), theme(0x5eed_3000, 0x5eed_4000), theme(0x5eed_3000, 0x5eed_8000)];
        let glass = vec![solid[0].clone(), theme(0x5eed_a000, 0x5eed_b000), theme(0x5eed_a000, 0x5eed_f000)];
        let (first, second, third, kept) = (solid[0].clone(), solid[1].clone(), solid[2].clone(), solid[2].clone());
        let ours: Vec<usize> = solid.iter().chain(&glass).chain([&kept]).map(|t| t.as_ptr() as usize).collect();
        let now = |t: &Vec<u32>| unsafe { t.as_ptr().add(600).read_volatile() };
        // (more than once: memory another test gives back just then can take what is beside it out of a look)
        let mut found = Vec::new();
        assert!((0..20).any(|_| {
            found.extend(rewrite_tables(&solid, &glass, &ours));
            [now(&second), now(&third)] == [0x5eed_b000 + 4200, 0x5eed_f000 + 4200]
        }));
        assert_eq!(now(&first), 0x5eed_2000 + 4200);
        for (t, table) in [(1, &second), (2, &third)] {
            assert!(found.contains(&(t, table.as_ptr() as usize)));
        }
        // Evi's own copies stay
        assert_eq!([now(&solid[1]), now(&solid[2]), now(&kept)], [0x5eed_4000 + 4200, 0x5eed_8000 + 4200, 0x5eed_8000 + 4200]);
        // Solid again, from where they were; a table that has become something else is left alone
        let mut room = vec![0; 700];
        for (t, table) in [(1, &second), (2, &third)] {
            let at = table.as_ptr() as usize;
            assert!(rewrite_table(at, &glass[t], &solid[t], &mut room));
            assert_eq!(now(table), now(&solid[t]));
            assert!(!rewrite_table(at, &glass[t], &solid[t], &mut room));
        }
    }

    #[test]
    fn the_theme_settings_is_drawn_in() {
        let names: Vec<String> = SETTINGS_WINDOW.iter().map(|s| s.to_string()).collect();
        // 2.0.102170's: dark, light, midnight, darker
        let now = vec![
            vec![0x36373eff, 0x323339ff, 0x2c2d32ff, 0x25262aff, 0x393a41ff],
            vec![0xfbfbfbff, 0xfbfbfbff, 0xf3f3f4ff, 0xe8e8eaff, 0xffffffff],
            vec![0x000000ff, 0x000000ff, 0x000000ff, 0x000000ff, 0x0a0a0cff],
            vec![0x202024ff, 0x1a1a1eff, 0x121214ff, 0x070709ff, 0x242429ff],
        ];
        for (t, colours) in now.iter().enumerate() {
            for c in colours {
                assert_eq!(painted_in(&names, &now, c >> 8, None), Some(t), "{c:x}");
            }
        }
        assert_eq!(painted_in(&names, &now, 0x202123, Some(0)), Some(3));
        // Halfway from one theme to another
        assert_eq!(painted_in(&names, &now, 0x1b1c1f, Some(0)), None);
        // The same in every theme: the one shown stays
        let same = vec![vec![0x112233ff; 5]; 4];
        assert_eq!(painted_in(&names, &same, 0x112233, Some(3)), Some(3));
    }

    #[test]
    fn colours_parse() {
        assert_eq!(colour("#fff"), Some(0xffffffff));
        assert_eq!(colour("#11223344"), Some(0x11223344));
        assert_eq!(colour("rgb(255, 0, 0)"), Some(0xff0000ff));
        assert_eq!(colour("rgba(0 0 255 / 50%)"), Some(0x0000ff80));
        assert_eq!(colour("hsl(0, 100%, 50%)"), Some(0xff0000ff));
        assert_eq!(colour("hsl(240deg 100% 50% / .5)"), Some(0x0000ff80));
        assert_eq!(colour("transparent"), Some(0));
        assert_eq!(colour("color-mix(in srgb, #ff0000 50%, #0000ff)"), Some(0x800080ff));
        assert_eq!(colour("url(x.png)"), None);
    }

    #[test]
    fn selectors() {
        assert_eq!(targets(":root"), Some((ALL, 0)));
        assert_eq!(targets(".theme-dark"), Some((DARK, 1)));
        assert_eq!(targets("html.theme-light.visual-refresh"), Some((LIGHT, 1)));
        assert_eq!(targets(".theme-dark.theme-midnight"), Some((0b0100, 2)));
        assert_eq!(targets(".theme-dark .chat_abc"), None);
        assert_eq!(targets(".container_abc"), None);
        assert_eq!(targets(".theme-dark, .theme-light"), Some((ALL, 1)));
    }

    #[test]
    fn a_theme_applies() {
        let n = names();
        // dark, light, midnight, darker
        let o = vec![
            vec![0x111111ff, 0x222222ff, 0x222222ff, 0xeeeeeeff, 0xffffffff, 0xffffffff],
            vec![0xf0f0f0ff, 0xffffffff, 0xffffffff, 0x111111ff, 0x000000ff, 0xffffffff],
            vec![0x000000ff, 0x000000ff, 0x000000ff, 0xeeeeeeff, 0xffffffff, 0xffffffff],
            vec![0x0a0a0aff, 0x101010ff, 0x101010ff, 0xeeeeeeff, 0xffffffff, 0xffffffff],
        ];
        let css = "/* x */ @import url(a.css);\n:root { --accent: #c792ea; }\n.theme-dark { --background-base-lower: #1b1d2b; --text-strong: var(--accent) !important; }\n.theme-midnight { --background-base-lower: rgb(1 2 3); }\n.theme-dark .x { --background-base-low: red }\n@media (min-width: 1px) { .theme-light { --text-normal: #123456 } }".to_string();
        let (out, set, follow) = apply_css(&n, &o, &[css]);
        // dark: base-lower and what had its colour (chat), text-strong but not "white" (not a text token)
        assert_eq!(out[0], vec![0x111111ff, 0x1b1d2bff, 0x1b1d2bff, 0xeeeeeeff, 0xc792eaff, 0xffffffff]);
        assert_eq!((set[0], follow[0]), (2, 1));
        // midnight: its own rule wins, and base-low had the same black, so it follows
        assert_eq!(out[2][1], 0x010203ff);
        assert_eq!(out[2][2], 0x010203ff);
        assert_eq!(out[2][0], 0x010203ff);
        // light: the old name lands on text-default
        assert_eq!(out[1][3], 0x123456ff);
        assert_eq!(out[1][1], 0xffffffff);
        // darker: a dark theme, so .theme-dark applies
        assert_eq!(out[3][1], 0x1b1d2bff);
    }

    /// EVI_TEST_MANA=<mana.json> EVI_TEST_CSS=<theme.css>: what a real theme does to Phoenix's colours
    #[test]
    fn real_theme() {
        let (Ok(mana), Ok(css)) = (std::env::var("EVI_TEST_MANA"), std::env::var("EVI_TEST_CSS")) else { return };
        let v: Value = serde_json::from_str(&std::fs::read_to_string(mana).unwrap()).unwrap();
        let themes = v["themes"].as_array().unwrap();
        let names: Vec<String> = themes[0]["colors"].as_object().unwrap().keys().cloned().collect();
        let original: Vec<Vec<u32>> = themes.iter().map(|t| t["colors"].as_object().unwrap().values().map(|c| u32::from_str_radix(&c.as_str().unwrap()[1..], 16).unwrap()).collect()).collect();
        let (out, set, follow) = apply_css(&names, &original, &[std::fs::read_to_string(css).unwrap()]);
        println!("set {set:?} follow {follow:?}");
        for (t, id) in THEMES.iter().enumerate() {
            let changed: Vec<String> = (0..names.len()).filter(|&i| out[t][i] != original[t][i]).map(|i| format!("{}={:08x}", names[i], out[t][i])).collect();
            println!("{id}: {} changed: {}", changed.len(), changed.join(" "));
        }
    }

    #[test]
    fn nothing_on_nothing_changes() {
        let n = names();
        let o = vec![vec![1, 2, 3, 4, 5, 6]; 4];
        assert_eq!(apply_css(&n, &o, &[]).0, o);
        assert_eq!(apply_css(&n, &o, &[".app { --background-base-low: red }".into()]).0, o);
    }
}
