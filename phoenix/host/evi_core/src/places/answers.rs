//! What the starter answers: where each place is in one Phoenix build. Its own file, as both the
//! starter (which writes it) and Evi (which reads it) have it.
use super::code::mix;
use std::{collections::BTreeMap, path::PathBuf};

/// Of the answers' format and how they're found: other answers are looked for again
const VERSION: u64 = 2;

/// Which list of places, found how: answers for another one don't count
pub fn key(places: impl IntoIterator<Item = u32>) -> u64 {
    places.into_iter().fold(VERSION, |h, r| mix(h, r as u64))
}

/// Where the answers for a Phoenix build are kept
pub fn file(build: u64, key: u64) -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Evi\phoenix\places").join(format!("{build:016x}-{key:016x}.txt")))
}

/// (place in the known build) -> (place in this one, sure enough of it to call it)
pub type Places = BTreeMap<u32, (u32, bool)>;

pub fn write(places: &Places) -> String {
    let mut s = String::from("evi-places\n");
    for (was, (now, sure)) in places {
        s.push_str(&format!("{was:x} {now:x} {}\n", u8::from(*sure)));
    }
    s.push_str("end\n");
    s
}

pub fn parse(text: &str) -> Option<Places> {
    let body = text.strip_prefix("evi-places\n")?.strip_suffix("end\n")?;
    body.lines()
        .map(|l| {
            let mut w = l.split(' ');
            let mut hex = || u32::from_str_radix(w.next()?, 16).ok();
            Some((hex()?, (hex()?, hex()? == 1)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_round_trip_and_cut_off_ones_dont_count() {
        let p: Places = [(0x10, (0x20, true)), (0xffff_0000, (0x30, false))].into();
        let text = write(&p);
        assert_eq!(parse(&text), Some(p));
        assert_eq!(parse(&text[..text.len() - 6]), None);
        assert_eq!(parse(""), None);
        assert_ne!(key([1, 2]), key([2, 1]));
    }
}
