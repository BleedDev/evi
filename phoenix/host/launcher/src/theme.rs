//! Reads a Discord `.theme.css` and turns its custom properties into Phoenix colour edits.
//! Phoenix's colour names are Discord's CSS variable names without the `--`, so
//! `--background-base-low: #1e1e2e` sets `background-base-low`.
//!
//! Selectors pick the themes: `.theme-light` → light, `.theme-midnight` / `.theme-darker`
//! → those, `.theme-dark` → every dark theme, anything else (`:root`, `body`…) → all four.

use std::collections::HashMap;

use crate::mana::THEME_IDS;

pub struct Parsed {
    /// Raw declarations per theme, in source order (later wins).
    pub decls: HashMap<&'static str, Vec<(String, String)>>,
}

pub fn parse(css: &str) -> Parsed {
    let css = strip_comments(css);
    let mut decls: HashMap<&'static str, Vec<(String, String)>> = HashMap::new();
    walk(&css, &mut decls);
    Parsed { decls }
}

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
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

/// Walks `selector { body }` blocks. Bodies that hold their own blocks (@media, nesting)
/// are walked again; their own selectors decide the themes.
fn walk(css: &str, out: &mut HashMap<&'static str, Vec<(String, String)>>) {
    let b = css.as_bytes();
    let mut i = 0;
    let mut sel_start = 0;
    while i < b.len() {
        match b[i] {
            b'{' => {
                let selector = css[sel_start..i].trim();
                let mut depth = 1;
                let body_start = i + 1;
                let mut j = body_start;
                while j < b.len() && depth > 0 {
                    match b[j] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                let body = &css[body_start..j.saturating_sub(1).max(body_start)];
                if body.contains('{') {
                    walk(body, out);
                } else if !selector.starts_with('@') {
                    let themes = themes_for(selector);
                    for d in body.split(';') {
                        let Some((k, v)) = d.split_once(':') else { continue };
                        let k = k.trim();
                        if let Some(name) = k.strip_prefix("--") {
                            let v = v.trim().trim_end_matches("!important").trim().to_string();
                            for t in &themes {
                                out.entry(t).or_default().push((name.to_ascii_lowercase(), v.clone()));
                            }
                        }
                    }
                }
                i = j;
                sel_start = j;
            }
            b';' | b'}' => {
                i += 1;
                sel_start = i; // skip @import lines and stray braces
            }
            _ => i += 1,
        }
    }
}

fn themes_for(selector: &str) -> Vec<&'static str> {
    let mut set: Vec<&'static str> = Vec::new();
    for part in selector.to_ascii_lowercase().split(',') {
        let mut picked: Vec<&'static str> = Vec::new();
        if part.contains("theme-light") {
            picked.push("light");
        }
        if part.contains("theme-midnight") {
            picked.push("midnight");
        }
        if part.contains("theme-darker") {
            picked.push("darker");
        }
        if picked.is_empty() && part.contains("theme-dark") {
            picked.extend(["dark", "midnight", "darker"]);
        }
        if picked.is_empty() {
            picked.extend(THEME_IDS);
        }
        for t in picked {
            if !set.contains(&t) {
                set.push(t);
            }
        }
    }
    set
}

/// Resolves each theme's declarations to `#rrggbbaa`. `base` is the build's own colours,
/// used for `var(--token)` references to tokens the theme didn't set.
/// Returns (edits, names the build doesn't have, values that couldn't be read).
pub fn resolve(
    parsed: &Parsed,
    base: &HashMap<&'static str, HashMap<String, String>>,
) -> (HashMap<&'static str, HashMap<String, String>>, Vec<String>, Vec<String>) {
    let mut edits = HashMap::new();
    let mut unknown = Vec::new();
    let mut unreadable = Vec::new();
    for (theme, list) in &parsed.decls {
        let vars: HashMap<&str, &str> = list.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let empty = HashMap::new();
        let known = base.get(theme).unwrap_or(&empty);
        let mut out = HashMap::new();
        for name in vars.keys() {
            if !known.contains_key(*name) {
                if !unknown.contains(&name.to_string()) {
                    unknown.push(name.to_string());
                }
                continue;
            }
            match resolve_value(name, &vars, known, 0).and_then(|v| parse_colour(&v)) {
                Some(c) => {
                    out.insert(name.to_string(), c);
                }
                None => {
                    let s = format!("--{name}: {}", vars[name]);
                    if !unreadable.contains(&s) {
                        unreadable.push(s);
                    }
                }
            }
        }
        edits.insert(*theme, out);
    }
    unknown.sort();
    (edits, unknown, unreadable)
}

fn resolve_value(name: &str, vars: &HashMap<&str, &str>, known: &HashMap<String, String>, depth: u32) -> Option<String> {
    if depth > 16 {
        return None;
    }
    let v = match vars.get(name) {
        Some(v) => v.to_string(),
        None => return known.get(name).cloned(),
    };
    substitute(&v, vars, known, depth)
}

/// Replaces every `var(--x[, fallback])` in a value.
fn substitute(v: &str, vars: &HashMap<&str, &str>, known: &HashMap<String, String>, depth: u32) -> Option<String> {
    let mut s = v.to_string();
    while let Some(i) = s.find("var(") {
        let mut depth_p = 0;
        let mut end = None;
        for (j, c) in s[i..].char_indices() {
            match c {
                '(' => depth_p += 1,
                ')' => {
                    depth_p -= 1;
                    if depth_p == 0 {
                        end = Some(i + j);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end?;
        let inner = &s[i + 4..end];
        let (refname, fallback) = match inner.split_once(',') {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (inner.trim(), None),
        };
        let refname = refname.trim_start_matches("--").to_ascii_lowercase();
        let rep = match resolve_value(&refname, vars, known, depth + 1) {
            Some(r) => r,
            None => substitute(fallback?, vars, known, depth + 1)?,
        };
        s.replace_range(i..=end, &rep);
    }
    Some(s)
}

/// CSS colour → `#rrggbbaa`. Hex, rgb()/rgba(), hsl()/hsla(), transparent, white, black.
pub fn parse_colour(v: &str) -> Option<String> {
    let v = v.trim().to_ascii_lowercase();
    let rgba: [f32; 4] = if let Some(h) = v.strip_prefix('#') {
        let h: Vec<u8> = h.bytes().collect();
        let d = |c: u8| (c as char).to_digit(16).map(|x| x as f32);
        match h.len() {
            3 | 4 => {
                let mut o = [0.0, 0.0, 0.0, 255.0];
                for k in 0..h.len() {
                    o[k] = d(h[k])? * 17.0;
                }
                o
            }
            6 | 8 => {
                let mut o = [0.0, 0.0, 0.0, 255.0];
                for k in 0..h.len() / 2 {
                    o[k] = d(h[2 * k])? * 16.0 + d(h[2 * k + 1])?;
                }
                o
            }
            _ => return None,
        }
    } else if v == "transparent" {
        [0.0; 4]
    } else if v == "white" {
        [255.0, 255.0, 255.0, 255.0]
    } else if v == "black" {
        [0.0, 0.0, 0.0, 255.0]
    } else if let Some(args) = func_args(&v, &["rgba", "rgb"]) {
        let n = args.len();
        if n < 3 {
            return None;
        }
        let ch = |s: &str| -> Option<f32> {
            Some(match s.strip_suffix('%') {
                Some(p) => p.parse::<f32>().ok()? * 2.55,
                None => s.parse::<f32>().ok()?,
            })
        };
        [ch(&args[0])?, ch(&args[1])?, ch(&args[2])?, if n > 3 { alpha(&args[3])? } else { 255.0 }]
    } else if let Some(args) = func_args(&v, &["hsla", "hsl"]) {
        if args.len() < 3 {
            return None;
        }
        let h = args[0].trim_end_matches("deg").parse::<f32>().ok()?;
        let s = args[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
        let l = args[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
        let a = if args.len() > 3 { alpha(&args[3])? } else { 255.0 };
        let (r, g, b) = hsl_to_rgb(h, s, l);
        [r * 255.0, g * 255.0, b * 255.0, a]
    } else {
        return None;
    };
    let c = |x: f32| x.round().clamp(0.0, 255.0) as u8;
    Some(format!("#{:02x}{:02x}{:02x}{:02x}", c(rgba[0]), c(rgba[1]), c(rgba[2]), c(rgba[3])))
}

fn alpha(s: &str) -> Option<f32> {
    Some(match s.strip_suffix('%') {
        Some(p) => p.parse::<f32>().ok()? * 2.55,
        None => s.parse::<f32>().ok()? * 255.0,
    })
}

/// `rgb(1 2 3 / 50%)` and `rgba(1, 2, 3, .5)` both → ["1","2","3","50%"].
fn func_args(v: &str, names: &[&str]) -> Option<Vec<String>> {
    for n in names {
        if let Some(rest) = v.strip_prefix(n).and_then(|r| r.trim_start().strip_prefix('(')) {
            let inner = rest.strip_suffix(')')?;
            return Some(
                inner
                    .replace('/', " ")
                    .replace(',', " ")
                    .split_whitespace()
                    .map(|s| s.to_string())
                    .collect(),
            );
        }
    }
    None
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let h = ((h % 360.0) + 360.0) % 360.0 / 360.0;
    if s == 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| {
        if t < 0.0 {
            t += 1.0
        }
        if t > 1.0 {
            t -= 1.0
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(parse_colour("#fff").unwrap(), "#ffffffff");
        assert_eq!(parse_colour("#1e1e2e").unwrap(), "#1e1e2eff");
        assert_eq!(parse_colour("#1e1e2e80").unwrap(), "#1e1e2e80");
        assert_eq!(parse_colour("rgba(255, 0, 0, .5)").unwrap(), "#ff000080");
        assert_eq!(parse_colour("rgb(0 255 0 / 100%)").unwrap(), "#00ff00ff");
        assert_eq!(parse_colour("hsl(0, 100%, 50%)").unwrap(), "#ff0000ff");
        assert!(parse_colour("linear-gradient(red, blue)").is_none());
    }

    #[test]
    fn selectors_and_vars() {
        let css = "/* hi */ @import url(x.css);\n:root { --accent: #ff0000; --background-brand: var(--accent); }\n\
                   .theme-light { --text-default: #000 !important; }\n.theme-dark { --text-default: var(--nope, #eee); }";
        let p = parse(css);
        let mut base: HashMap<&'static str, HashMap<String, String>> = HashMap::new();
        for t in THEME_IDS {
            let mut m = HashMap::new();
            m.insert("background-brand".into(), "#5865f2ff".into());
            m.insert("text-default".into(), "#ffffffff".into());
            base.insert(t, m);
        }
        let (e, unknown, bad) = resolve(&p, &base);
        assert_eq!(e["light"]["background-brand"], "#ff0000ff");
        assert_eq!(e["light"]["text-default"], "#000000ff");
        assert_eq!(e["darker"]["text-default"], "#eeeeeeff");
        assert_eq!(unknown, vec!["accent".to_string()]);
        assert!(bad.is_empty());
    }
}
