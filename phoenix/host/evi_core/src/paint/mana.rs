//! Phoenix's embedded colour themes (`themes/mana.json`): each theme's tokens and their colours.
//! Every value is `#rrggbbaa`.

use std::collections::HashMap;

pub const THEME_IDS: [&str; 4] = ["dark", "light", "midnight", "darker"];

pub struct ManaJson {
    /// The JSON document as it is in Phoenix.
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
}
