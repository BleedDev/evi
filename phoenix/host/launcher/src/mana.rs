//! Finds Phoenix's embedded colour themes (`themes/mana.json`) inside Discord.exe and
//! rewrites colour values in place. Every value is `#rrggbbaa`, so edits never change
//! the length of the file and nothing else in the image moves.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MARKER: &[u8] = b"\"generated\": \"mana-gpui/tools/gen_tokens.py";
pub const THEME_IDS: [&str; 4] = ["dark", "light", "midnight", "darker"];

pub struct ManaJson {
    /// File offset of the first byte of the JSON document.
    pub file_offset: u64,
    /// The JSON document as it is on disk.
    pub bytes: Vec<u8>,
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

fn rfind(hay: &[u8], needle: &[u8], before: usize) -> Option<usize> {
    hay[..before].windows(needle.len()).rposition(|w| w == needle)
}

/// Streams the exe looking for the generator marker, then reads the whole JSON around it.
pub fn locate(exe: &Path) -> Result<ManaJson, String> {
    let mut f = File::open(exe).map_err(|e| format!("open {}: {e}", exe.display()))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    const CHUNK: usize = 16 << 20;
    let mut buf = vec![0u8; CHUNK + MARKER.len()];
    let mut pos: u64 = 0;
    let mut hit = None;
    while pos < len {
        f.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
        let n = read_up_to(&mut f, &mut buf)?;
        if let Some(i) = find(&buf[..n], MARKER, 0) {
            hit = Some(pos + i as u64);
            break;
        }
        if n < buf.len() {
            break;
        }
        pos += CHUNK as u64;
    }
    let hit = hit.ok_or("this Phoenix build has no themes/mana.json (theme format changed?)")?;

    // The document is ~220 KB. Read a generous window around the marker.
    let start = hit.saturating_sub(4096);
    let mut win = vec![0u8; 1 << 20];
    f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    let n = read_up_to(&mut f, &mut win)?;
    win.truncate(n);
    let rel = (hit - start) as usize;
    let open = rfind(&win, b"{\n  \"name\": \"Mana\"", rel).ok_or("theme JSON start not found")?;
    let close = find(&win, b"\n}", rel).ok_or("theme JSON end not found")? + 2;
    Ok(ManaJson { file_offset: start + open as u64, bytes: win[open..close].to_vec() })
}

fn read_up_to(f: &mut File, buf: &mut [u8]) -> Result<usize, String> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(n)
}

impl ManaJson {
    /// Byte range of each theme's section, keyed by theme id.
    fn sections(&self) -> HashMap<&'static str, (usize, usize)> {
        let mut starts: Vec<(usize, &'static str)> = THEME_IDS
            .iter()
            .filter_map(|id| find(&self.bytes, format!("\"id\": \"{id}\"").as_bytes(), 0).map(|p| (p, *id)))
            .collect();
        starts.sort();
        let mut out = HashMap::new();
        for (i, (s, id)) in starts.iter().enumerate() {
            let e = starts.get(i + 1).map(|x| x.0).unwrap_or(self.bytes.len());
            out.insert(*id, (*s, e));
        }
        out
    }

    /// The colour of every token, per theme, as stored in the build (`#rrggbbaa`).
    pub fn colours(&self) -> HashMap<&'static str, HashMap<String, String>> {
        let mut out = HashMap::new();
        for (id, (s, e)) in self.sections() {
            let mut m = HashMap::new();
            let sec = &self.bytes[s..e];
            let mut i = 0;
            while let Some(p) = find(sec, b"\": \"#", i) {
                let name_start = rfind(sec, b"\"", p).map(|q| q + 1).unwrap_or(p);
                let name = String::from_utf8_lossy(&sec[name_start..p]).into_owned();
                let val = &sec[p + 4..(p + 13).min(sec.len())];
                if val.len() == 9 && val[1..].iter().all(|c| c.is_ascii_hexdigit()) {
                    m.entry(name).or_insert_with(|| String::from_utf8_lossy(val).into_owned());
                }
                i = p + 5;
            }
            out.insert(id, m);
        }
        out
    }

    /// Overwrites token values. `edits[theme][token] = "#rrggbbaa"`. Returns how many values changed.
    pub fn apply(&mut self, edits: &HashMap<&'static str, HashMap<String, String>>) -> usize {
        let mut changed = 0;
        for (id, (s, e)) in self.sections() {
            let Some(theme_edits) = edits.get(id) else { continue };
            for (token, colour) in theme_edits {
                debug_assert!(colour.len() == 9);
                let needle = format!("\"{token}\": \"#");
                let mut i = s;
                while let Some(p) = find(&self.bytes[..e], needle.as_bytes(), i) {
                    let v = p + needle.len() - 1;
                    self.bytes[v..v + 9].copy_from_slice(colour.as_bytes());
                    changed += 1;
                    i = v + 9;
                }
            }
        }
        changed
    }
}
