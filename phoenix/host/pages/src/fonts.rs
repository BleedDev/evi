//! Discord's fonts (gg sans, gg mono), taken from Phoenix's exe, where they're embedded as plain
//! OpenType files. Found by their PostScript names; Evi's pages get them as /fonts/<name>.otf.

use std::path::Path;

/// PostScript name, CSS family, weight, style
pub const FACES: [(&str, &str, u16, &str); 12] = [
    ("ggsans-Normal", "gg sans", 400, "normal"),
    ("ggsans-NormalItalic", "gg sans", 400, "italic"),
    ("ggsans-Medium", "gg sans", 500, "normal"),
    ("ggsans-MediumItalic", "gg sans", 500, "italic"),
    ("ggsans-SemiBold", "gg sans", 600, "normal"),
    ("ggsans-SemiBoldItalic", "gg sans", 600, "italic"),
    ("ggsans-Bold", "gg sans", 700, "normal"),
    ("ggsans-BoldItalic", "gg sans", 700, "italic"),
    ("ggsans-ExtraBold", "gg sans", 800, "normal"),
    ("ggsans-ExtraBoldItalic", "gg sans", 800, "italic"),
    ("ggmono-Normal", "gg mono", 400, "normal"),
    ("ggmono-Bold", "gg mono", 700, "normal"),
];

fn be16(b: &[u8], i: usize) -> usize {
    u16::from_be_bytes([b[i], b[i + 1]]) as usize
}
fn be32(b: &[u8], i: usize) -> usize {
    u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize
}

fn utf16be(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|c| c.to_be_bytes()).collect()
}

/// Every embedded font whose name table carries one of FACES' PostScript names: (name, file bytes).
#[allow(dead_code)]
pub fn extract(exe: &Path) -> Vec<(&'static str, Vec<u8>)> {
    let Ok(b) = std::fs::read(exe) else { return Vec::new() };
    scan(&b).into_iter().map(|(n, at, len)| (n, b[at..at + len].to_vec())).collect()
}

/// The fonts inside `b`, as (PostScript name, offset, length).
pub fn scan(b: &[u8]) -> Vec<(&'static str, usize, usize)> {
    let wanted: Vec<(&'static str, Vec<u8>)> = FACES.iter().map(|f| (f.0, utf16be(&format!(";{}", f.0)))).collect();
    let fallback: Vec<(&'static str, Vec<u8>)> = FACES.iter().map(|f| (f.0, utf16be(f.0))).collect();
    let mut out: Vec<(&'static str, usize, usize)> = Vec::new();
    let mut i = 0;
    while i + 12 < b.len() {
        // sfnt header: 00 01 00 00 or OTTO, then numTables
        let Some(p) = b[i..].windows(4).position(|w| w == [0, 1, 0, 0] || w == *b"OTTO") else { break };
        let at = i + p;
        i = at + 1;
        if at + 12 >= b.len() {
            break;
        }
        let tables = be16(&b, at + 4);
        if !(8..=40).contains(&tables) || at + 12 + 16 * tables > b.len() {
            continue;
        }
        let mut name = None;
        let mut end = 0;
        let mut ok = true;
        for k in 0..tables {
            let rec = at + 12 + 16 * k;
            let tag = &b[rec..rec + 4];
            if !tag.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'/' || *c == b' ') {
                ok = false;
                break;
            }
            let (off, len) = (be32(&b, rec + 8), be32(&b, rec + 12));
            end = end.max(off + len);
            if tag == b"name" {
                name = Some((off, len));
            }
        }
        let Some((noff, nlen)) = name else { continue };
        if !ok || end > 4 << 20 || at + end > b.len() || at + noff + nlen > b.len() {
            continue;
        }
        let names = &b[at + noff..at + noff + nlen];
        // The longest match, so ggsans-Bold doesn't take ggsans-BoldItalic
        let longest = |of: &[(&'static str, Vec<u8>)]| of.iter().filter(|(_, n)| names.windows(n.len()).any(|w| w == &n[..])).max_by_key(|(_, n)| n.len()).map(|(ps, _)| *ps);
        // Prefer the exact PostScript name record (the unique id has ";name"), else any record
        let hit = longest(&wanted).or_else(|| longest(&fallback));
        if let Some(ps) = hit {
            if !out.iter().any(|(n, _, _)| *n == ps) {
                out.push((ps, at, end));
            }
            i = at + end;
        }
    }
    out
}

#[test]
fn an_italic_face_isnt_the_upright_one() {
    let font = |id: &str| {
        let names = utf16be(id);
        let mut file = vec![0, 1, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0];
        for tag in [b"name", b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"post", b"glyf"] {
            file.extend([*tag, [0; 4], 140u32.to_be_bytes(), (names.len() as u32).to_be_bytes()].concat());
        }
        file.extend(names);
        file
    };
    let ids = ["1.0;ggsans-NormalItalic", "1.0;ggsans-Normal", "ggsans-SemiBoldItalic", "1.0;ggsans-SemiBold"];
    let found: Vec<_> = scan(&ids.map(font).concat()).into_iter().map(|f| f.0).collect();
    assert_eq!(found, ["ggsans-NormalItalic", "ggsans-Normal", "ggsans-SemiBoldItalic", "ggsans-SemiBold"]);
}

#[allow(dead_code)]
pub fn css(found: &[(&'static str, Vec<u8>)]) -> String {
    let mut s = String::new();
    for (ps, family, weight, style) in FACES {
        if found.iter().any(|(n, _)| *n == ps) {
            s.push_str(&format!(
                "@font-face {{ font-family: \"{family}\"; font-weight: {weight}; font-style: {style}; src: url(/fonts/{ps}.otf); }}\n"
            ));
        }
    }
    s
}
