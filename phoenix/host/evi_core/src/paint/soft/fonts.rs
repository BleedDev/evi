//! The fonts text is drawn in: Discord's own from Phoenix's program, the system's for a family that was
//! chosen, and for characters Discord's fonts don't have.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use swash::{FontRef, Setting};

use crate::paint::Font;

/// A face text is drawn with. Everything in it is for a font size of 1
#[derive(Clone, Copy)]
pub(super) struct Face {
    pub font: FontRef<'static>,
    pub weight: u16,
    /// The weight a variable font is set to
    pub vary: Option<f32>,
    /// Drawn bolder than it is, as there's no bold face
    pub bolder: bool,
    pub ascent: f32,
    pub descent: f32,
    pub gap: f32,
}

const WEIGHT: u32 = u32::from_be_bytes(*b"wght");

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

impl Face {
    fn new(data: &'static [u8], offset: u32, asked: u16) -> Option<Face> {
        let font = FontRef::from_offset(data, offset)?;
        let table = |tag: &[u8; 4]| font.table(u32::from_be_bytes(*tag));
        let own = table(b"OS/2").and_then(|t| u16_at(t, 4)).filter(|w| (1..=1000).contains(w)).unwrap_or(400);
        let varies = font.variations().find_by_tag(WEIGHT);
        // (not `clamp`, which ends Phoenix when a broken font has them the wrong way round)
        let vary = varies.map(|v| (asked as f32).min(v.max_value()).max(v.min_value()));
        let weight = vary.map_or(own, |w| w as u16);
        let em = table(b"head").and_then(|t| u16_at(t, 18)).filter(|&em| em > 0)? as f32;
        let (ascent, descent, gap) = line(table(b"hhea")?, table(b"OS/2"))?;
        Some(Face { font, weight, vary, bolder: asked >= 600 && weight < 550, ascent: ascent / em, descent: descent / em, gap: gap / em })
    }

    pub fn settings(&self) -> impl Iterator<Item = Setting<f32>> {
        self.vary.map(|value| Setting { tag: WEIGHT, value }).into_iter()
    }

    pub fn has(&self, c: char) -> bool {
        self.font.charmap().map(c) != 0
    }
}

/// Ascent, descent and line gap as DirectWrite reads them, in the font's units
fn line(hhea: &[u8], os2: Option<&[u8]>) -> Option<(f32, f32, f32)> {
    let signed = |t: &[u8], at: usize| u16_at(t, at).map(|v| v as i16 as f32);
    let (up, down, gap) = (signed(hhea, 4)?, -signed(hhea, 6)?, signed(hhea, 8)?);
    let Some(os2) = os2.filter(|t| t.len() >= 78) else { return Some((up, down, gap)) };
    // The font asks for its typographic measures
    if u16_at(os2, 62)? & 0x80 != 0 {
        return Some((signed(os2, 68)?, -signed(os2, 70)?, signed(os2, 72)?));
    }
    let (win_up, win_down) = (u16_at(os2, 74)? as f32, u16_at(os2, 76)? as f32);
    if win_up + win_down == 0.0 {
        return Some((up, down, gap));
    }
    Some((win_up, win_down, (gap - (win_up + win_down - up - down)).max(0.0)))
}

/// A face among the system's fonts, read from its file only as far as needed to choose it
struct Listed {
    path: PathBuf,
    offset: u32,
    family: String,
    weight: u16,
    varies: bool,
    italic: bool,
    colour: bool,
    /// Which characters it has, read when first asked
    has: OnceCell<Vec<(u32, u32)>>,
}

#[derive(Default)]
pub(super) struct Fonts {
    faces: RefCell<Vec<Face>>,
    /// Discord's own: (its place in `faces`, code font)
    own: Vec<(usize, bool)>,
    /// The families chosen instead of Discord's
    chosen: Option<[String; 2]>,
    system: OnceCell<Vec<Listed>>,
    /// The system's faces in use: (place in `system`, weight asked for) to the place in `faces`
    opened: RefCell<HashMap<(usize, u16), Option<usize>>>,
    files: RefCell<HashMap<PathBuf, Option<&'static [u8]>>>,
    /// Which face a style is drawn with, and which one a character it doesn't have
    styles: RefCell<HashMap<(Font, u16, bool), usize>>,
    others: RefCell<HashMap<(char, u16), Option<usize>>>,
    /// The system's faces in the order they're tried, for a weight, and for pictures or not
    orders: RefCell<HashMap<(u16, bool), Rc<Vec<usize>>>>,
    last: Cell<Option<usize>>,
}

impl Fonts {
    pub fn new(own: &[&'static [u8]]) -> Fonts {
        let mut fonts = Fonts::default();
        for data in own {
            let Some(face) = Face::new(data, 0, 0) else { continue };
            let Some((family, _, _, italic)) = described(&mut std::io::Cursor::new(data), 0).map(|d| (d.family, d.weight, d.varies, d.italic)) else { continue };
            if !italic {
                fonts.own.push((fonts.faces.borrow().len(), family.contains("mono")));
                fonts.faces.borrow_mut().push(face);
            }
        }
        fonts
    }

    pub fn face(&self, at: usize) -> Option<Face> {
        self.faces.borrow().get(at).copied()
    }

    /// Whether that was a change
    pub fn choose(&mut self, families: Option<[String; 2]>) -> bool {
        if self.chosen == families {
            return false;
        }
        self.chosen = families;
        self.styles.get_mut().clear();
        self.others.get_mut().clear();
        self.last.set(None);
        true
    }

    /// The face for a style: the chosen family's, Discord's, or any the system has. `discord`: never a chosen one
    pub fn style(&self, font: Font, weight: u16, discord: bool) -> Option<usize> {
        let key = (font, weight, discord);
        if let Some(&at) = self.styles.borrow().get(&key) {
            return Some(at);
        }
        let chosen = self.chosen.as_ref().filter(|_| !discord).and_then(|[main, mono]| self.family(if font == Font::Sans { main } else { mono }, weight));
        let at = chosen.or_else(|| self.discords(font, weight)).or_else(|| {
            let any: &[&str] = if font == Font::Sans { &["Noto Sans", "DejaVu Sans", "Liberation Sans", "Ubuntu", "Cantarell", "Helvetica Neue", "Arial"] } else { &["Noto Sans Mono", "DejaVu Sans Mono", "Liberation Mono", "Ubuntu Mono", "Menlo"] };
            any.iter().find_map(|family| self.family(family, weight)).or_else(|| self.other('a', weight))
        })?;
        self.styles.borrow_mut().insert(key, at);
        Some(at)
    }

    fn discords(&self, font: Font, weight: u16) -> Option<usize> {
        let faces = self.faces.borrow();
        let at = self.own.iter().filter(|(_, mono)| *mono == (font == Font::Mono)).map(|(at, _)| *at).min_by_key(|&at| faces.get(at).map_or(u32::MAX, |f| further(f.weight, weight)))?;
        let face = *faces.get(at)?;
        drop(faces);
        // There's no bold code font in Phoenix
        if weight >= 600 && face.weight < 550 {
            self.faces.borrow_mut().push(Face { bolder: true, ..face });
            return Some(self.faces.borrow().len() - 1);
        }
        Some(at)
    }

    /// The closest face to `weight` of a family the system has
    fn family(&self, family: &str, weight: u16) -> Option<usize> {
        let system = self.system();
        let (at, _) = system.iter().enumerate().filter(|(_, l)| !l.italic && l.family.eq_ignore_ascii_case(family)).min_by_key(|(_, l)| if l.varies { 0 } else { further(l.weight, weight) })?;
        self.open(at, weight)
    }

    /// A face that has `c`, which the style's own doesn't: the one last taken if it does, so words stay whole
    pub fn other(&self, c: char, weight: u16) -> Option<usize> {
        let key = (c, weight);
        if let Some(&found) = self.others.borrow().get(&key) {
            return found;
        }
        let last = self.last.get().filter(|&at| !emoji(c) && self.face(at).is_some_and(|f| f.has(c) && further(f.weight, weight) <= 200));
        let found = last.or_else(|| {
            let system = self.system();
            let picture = emoji(c);
            let order = self.orders.borrow_mut().entry((weight, picture)).or_insert_with(|| {
                let like = language();
                let mut order: Vec<usize> = (0..system.len()).filter(|&i| !system[i].italic).collect();
                order.sort_by_cached_key(|&i| (rank(&system[i], weight, picture, like), i));
                Rc::new(order)
            }).clone();
            order.iter().filter(|&&i| system[i].covers(c)).find_map(|&i| self.open(i, weight))
        });
        self.last.set(found);
        self.others.borrow_mut().insert(key, found);
        found
    }

    fn open(&self, listed: usize, weight: u16) -> Option<usize> {
        if let Some(&at) = self.opened.borrow().get(&(listed, weight)) {
            return at;
        }
        let l = self.system().get(listed)?;
        // Kept for good, as glyphs are drawn from it all the time: each file once
        let data = *self.files.borrow_mut().entry(l.path.clone()).or_insert_with(|| std::fs::read(&l.path).ok().map(|b| &*Box::leak(b.into_boxed_slice())));
        let at = data.and_then(|data| Face::new(data, l.offset, weight)).map(|mut face| {
            face.bolder &= !l.colour;
            self.faces.borrow_mut().push(face);
            self.faces.borrow().len() - 1
        });
        self.opened.borrow_mut().insert((listed, weight), at);
        at
    }

    fn system(&self) -> &[Listed] {
        self.system.get_or_init(|| {
            let mut out = Vec::new();
            for dir in folders() {
                list(&dir, 0, &mut out);
            }
            out
        })
    }
}

fn further(is: u16, asked: u16) -> u32 {
    // Of two as far away the bolder for bold text, the lighter for the rest, as CSS has it
    is.abs_diff(asked) as u32 * 2 + ((is < asked) == (asked > 500)) as u32
}

/// How the names of the faces for the user's language end: the Chinese, Japanese and Korean ones have
/// the same characters in different shapes
fn language() -> Option<&'static str> {
    let here = std::env::var("LANG").unwrap_or_default();
    [("ja", "jp"), ("ko", "kr"), ("zh_CN", "sc"), ("zh_TW", "tc"), ("zh_HK", "hk")].iter().find(|(l, _)| here.starts_with(l)).map(|(_, f)| *f)
}

/// Where in the order a face is tried for a character Discord's fonts don't have (small: early)
fn rank(l: &Listed, weight: u16, picture: bool, like: Option<&str>) -> u32 {
    let name = l.family.to_lowercase();
    let kind = if l.colour {
        if picture { 0 } else { 9 }
    } else if name.contains("mono") || name.contains("serif") && !name.contains("sans") || name.contains("symbol") {
        6
    } else if name.starts_with("noto sans") || name.starts_with("dejavu sans") {
        if like.is_some_and(|f| name.ends_with(f)) { 1 } else { 2 }
    } else if name.contains("sans") {
        3
    } else {
        4
    };
    kind * 10_000 + if l.varies { 0 } else { further(l.weight, weight) }
}

/// Characters shown as pictures, when there's a font with them
fn emoji(c: char) -> bool {
    matches!(c as u32, 0x1f000..=0x1faff | 0x2600..=0x27bf | 0x2b00..=0x2bff | 0x231a..=0x231b | 0x23e9..=0x23f3 | 0x20e3)
}

/// Where a system keeps its fonts, the user's own first
fn folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = crate::sys::home() {
        if cfg!(target_os = "macos") {
            out.push(home.join("Library/Fonts"));
        } else {
            out.extend([home.join(".local/share/fonts"), home.join(".fonts")]);
        }
    }
    if cfg!(target_os = "macos") {
        out.extend(["/Library/Fonts", "/System/Library/Fonts"].map(PathBuf::from));
        return out;
    }
    let shared = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    out.extend(shared.split(':').filter(|d| d.starts_with('/')).map(|d| Path::new(d).join("fonts")));
    out.extend(["/usr/local/share/fonts", "/usr/share/fonts", "/run/current-system/sw/share/X11/fonts"].map(PathBuf::from));
    let mut seen = std::collections::HashSet::new();
    out.retain(|d| std::fs::canonicalize(d).is_ok_and(|d| seen.insert(d)));
    out
}

fn list(dir: &Path, deep: usize, out: &mut Vec<Listed>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if deep < 6 {
                list(&path, deep + 1, out);
            }
            continue;
        }
        let kind = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(kind.as_str(), "ttf" | "otf" | "ttc" | "otc") || out.len() >= 5000 || !path.is_file() {
            continue;
        }
        let Ok(mut file) = std::fs::File::open(&path) else { continue };
        for offset in faces_in(&mut file) {
            if let Some(d) = described(&mut file, offset) {
                out.push(Listed { path: path.clone(), offset, family: d.family, weight: d.weight, varies: d.varies, italic: d.italic, colour: d.colour, has: OnceCell::new() });
            }
        }
    }
}

fn read(file: &mut (impl Read + Seek), at: u64, n: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut b = Vec::new();
    file.take(n as u64).read_to_end(&mut b).ok()?;
    (b.len() == n).then_some(b)
}

/// Where each face of a font file starts
fn faces_in(file: &mut (impl Read + Seek)) -> Vec<u32> {
    let Some(head) = read(file, 0, 12) else { return Vec::new() };
    if head[..4] != *b"ttcf" {
        return vec![0];
    }
    let n = u32_at(&head, 8).unwrap_or(0).min(64) as usize;
    read(file, 12, n * 4).map_or(Vec::new(), |b| (0..n).filter_map(|i| u32_at(&b, i * 4)).collect())
}

/// A face's tables: (tag, where, how long)
fn tables(file: &mut (impl Read + Seek), offset: u32) -> Option<Vec<([u8; 4], u64, usize)>> {
    let n = u16_at(&read(file, offset as u64, 12)?, 4)?.min(128) as usize;
    let list = read(file, offset as u64 + 12, n * 16)?;
    list.chunks_exact(16).map(|t| Some((t[..4].try_into().ok()?, u32_at(t, 8)? as u64, u32_at(t, 12)? as usize))).collect()
}

struct Described {
    family: String,
    weight: u16,
    varies: bool,
    italic: bool,
    colour: bool,
}

fn described(file: &mut (impl Read + Seek), offset: u32) -> Option<Described> {
    let tables = tables(file, offset)?;
    let has = |tag: &[u8; 4]| tables.iter().any(|t| t.0 == *tag);
    let mut table = |tag: &[u8; 4]| tables.iter().find(|t| t.0 == *tag).filter(|t| t.2 < 1 << 20).and_then(|t| read(file, t.1, t.2));
    let family = family(&table(b"name")?)?;
    let os2 = table(b"OS/2").unwrap_or_default();
    Some(Described {
        family,
        weight: u16_at(&os2, 4).filter(|w| (1..=1000).contains(w)).unwrap_or(400),
        varies: has(b"fvar"),
        italic: u16_at(&os2, 62).unwrap_or(0) & 1 != 0,
        colour: has(b"CBDT") || has(b"sbix") || has(b"COLR"),
    })
}

/// The family a font is in, from its names: the typographic one, else the plain one
fn family(name: &[u8]) -> Option<String> {
    let (n, texts) = (u16_at(name, 2)? as usize, u16_at(name, 4)? as usize);
    let mut best: Option<(u8, String)> = None;
    for record in (0..n).filter_map(|i| name.get(6 + i * 12..18 + i * 12)) {
        let (platform, language, id) = (u16_at(record, 0)?, u16_at(record, 4)?, u16_at(record, 6)?);
        let (len, at) = (u16_at(record, 8)? as usize, texts + u16_at(record, 10)? as usize);
        // The kinds with UTF-16 texts, in English
        if !(platform == 0 || platform == 3 && language == 0x409) || !(id == 1 || id == 16) {
            continue;
        }
        let rank = (id == 1) as u8;
        if best.as_ref().is_none_or(|b| rank < b.0) {
            let units: Vec<u16> = name.get(at..at + len)?.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            best = Some((rank, String::from_utf16_lossy(&units)));
        }
    }
    best.map(|b| b.1)
}

impl Listed {
    fn covers(&self, c: char) -> bool {
        let ranges = self.has.get_or_init(|| {
            let read = || {
                let mut file = std::fs::File::open(&self.path).ok()?;
                let cmap = tables(&mut file, self.offset)?.into_iter().find(|t| t.0 == *b"cmap").filter(|t| t.2 < 8 << 20)?;
                covered(&read(&mut file, cmap.1, cmap.2)?)
            };
            read().unwrap_or_default()
        });
        let c = c as u32;
        let after = ranges.partition_point(|r| r.0 <= c);
        after > 0 && ranges[after - 1].1 >= c
    }
}

/// The characters in a `cmap` table, as (first, last) in order
fn covered(cmap: &[u8]) -> Option<Vec<(u32, u32)>> {
    let subtables = (0..u16_at(cmap, 2)? as usize).filter_map(|i| cmap.get(u32_at(cmap, 8 + i * 8)? as usize..));
    let mut out: Vec<(u32, u32)> = Vec::new();
    for t in subtables {
        match u16_at(t, 0)? {
            4 => {
                let n = u16_at(t, 6)? as usize / 2;
                out.extend((0..n).filter_map(|i| Some((u16_at(t, 16 + n * 2 + i * 2)? as u32, u16_at(t, 14 + i * 2)? as u32))).filter(|r| r.0 <= r.1 && r.0 != 0xffff));
            }
            12 => {
                let n = (u32_at(t, 12)? as usize).min(t.len() / 12);
                out.extend((0..n).filter_map(|i| Some((u32_at(t, 16 + i * 12)?, u32_at(t, 20 + i * 12)?))).filter(|r| r.0 <= r.1));
            }
            _ => {}
        }
    }
    // Overlapping ones joined, so the one starting before a character is the only one to look at
    out.sort_unstable();
    let mut joined: Vec<(u32, u32)> = Vec::with_capacity(out.len());
    for r in out {
        match joined.last_mut() {
            Some(last) if r.0 <= last.1.saturating_add(1) => last.1 = last.1.max(r.1),
            _ => joined.push(r),
        }
    }
    Some(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_says_which_characters_it_has() {
        // A `cmap` with one table of each kind Evi reads: U+0041-0043 and U+1F600-1F601
        let mut t = vec![0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 20, 0, 3, 0, 10, 0, 0, 0, 52];
        for v in [4u16, 32, 0, 4, 0, 0, 0, 0x43, 0xffff, 0, 0x41, 0xffff, 0, 0, 0, 0] {
            t.extend(v.to_be_bytes());
        }
        for v in [12u32 << 16, 28, 0, 1, 0x1f600, 0x1f601, 5] {
            t.extend(v.to_be_bytes());
        }
        assert_eq!(covered(&t), Some(vec![(0x41, 0x43), (0x1f600, 0x1f601)]));
        assert!(covered(&t[..30]).is_none_or(|r| r.is_empty()));
    }

    #[test]
    fn a_missing_weight_takes_the_closest() {
        let pick = |asked: u16| [400u16, 500, 600, 700].into_iter().min_by_key(|&w| further(w, asked)).unwrap();
        assert_eq!((pick(400), pick(450), pick(650), pick(900)), (400, 400, 700, 700));
    }

    /// Any file with a font's name can be among the system's fonts
    #[test]
    fn files_that_are_no_fonts_are_left_out() {
        for bytes in [&b""[..], b"ttcf", b"ttcf\0\x01\0\0\xff\xff\xff\xff", b"\0\x01\0\0\xff\xff\0\0\0\0\0\0name", &[0xff; 300]] {
            let mut file = std::io::Cursor::new(bytes);
            assert!(faces_in(&mut file).into_iter().all(|at| described(&mut file, at).is_none()), "{bytes:?}");
        }
    }
}
