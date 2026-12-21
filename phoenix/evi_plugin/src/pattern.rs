//! Byte ranges and replacement strings for plugins ported from JavaScript.
//! Patterns use Rust's [`regex`] syntax. Lookaround and backreferences in a pattern are unsupported.
use regex::{Captures, Regex, RegexBuilder};
use std::ops::Range;

#[derive(Default, Debug, Clone, Copy)]
pub struct Flags {
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Found {
    pub whole: Range<usize>,
    pub groups: Vec<Option<Range<usize>>>,
}

pub struct Pattern {
    regex: Regex,
    global: bool,
}
impl Pattern {
    pub fn parse(source: &str, flags: Flags) -> Result<Self, regex::Error> {
        let regex = RegexBuilder::new(source)
            .case_insensitive(flags.ignore_case)
            .multi_line(flags.multiline)
            .dot_matches_new_line(flags.dot_all)
            .build()?;
        Ok(Self {
            regex,
            global: flags.global,
        })
    }
    pub fn find<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Found> + 'a {
        self.regex
            .captures_iter(text)
            .take(if self.global { usize::MAX } else { 1 })
            .map(|caps| Found {
                whole: caps.get(0).unwrap().range(),
                groups: caps.iter().skip(1).map(|m| m.map(|m| m.range())).collect(),
            })
    }
    pub fn replace(&self, text: &str, replacement: &str) -> String {
        let named = self.regex.capture_names().any(|name| name.is_some());
        let mut out = String::new();
        let mut start = 0;
        for caps in self.regex.captures_iter(text) {
            let whole = caps.get(0).unwrap();
            out.push_str(&text[start..whole.start()]);
            expand(&mut out, &caps, text, replacement, named);
            start = whole.end();
            if !self.global {
                break;
            }
        }
        out.push_str(&text[start..]);
        out
    }
}

fn expand(out: &mut String, caps: &Captures<'_>, text: &str, mut rest: &str, named: bool) {
    let whole = caps.get(0).unwrap();
    while let Some((literal, tail)) = rest.split_once('$') {
        out.push_str(literal);
        rest = tail;
        let mut consumed = 1;
        match tail.as_bytes().first() {
            Some(b'$') => out.push('$'),
            Some(b'&') => out.push_str(whole.as_str()),
            Some(b'`') => out.push_str(&text[..whole.start()]),
            Some(b'\'') => out.push_str(&text[whole.end()..]),
            Some(b'<') if named => {
                let Some((name, after)) = tail[1..].split_once('>') else {
                    out.push('$');
                    continue;
                };
                if let Some(value) = caps.name(name) {
                    out.push_str(value.as_str());
                }
                rest = after;
                continue;
            }
            Some(b'0'..=b'9') => {
                let mut index = usize::from(tail.as_bytes()[0] - b'0');
                // $12 falls back to capture 1 followed by "2" if there aren't twelve groups.
                if let Some(second) = tail.as_bytes().get(1).filter(|b| b.is_ascii_digit()) {
                    let two = index * 10 + usize::from(second - b'0');
                    if two < caps.len() {
                        index = two;
                        consumed = 2;
                    }
                }
                if index == 0 || index >= caps.len() {
                    out.push('$');
                    continue;
                }
                if let Some(value) = caps.get(index) {
                    out.push_str(value.as_str());
                }
            }
            _ => {
                out.push('$');
                continue;
            }
        }
        rest = &tail[consumed..];
    }
    out.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges_are_bytes_and_unmatched_groups_are_absent() {
        let p = Pattern::parse(
            "(?<x>é)(z)?",
            Flags {
                ignore_case: true,
                global: true,
                ..Default::default()
            },
        )
        .unwrap();
        let found: Vec<_> = p.find("É!éz").collect();
        assert_eq!(
            found[0],
            Found {
                whole: 0..2,
                groups: vec![Some(0..2), None]
            }
        );
        assert_eq!(found[1].whole, 3..6);
        assert_eq!(p.replace("É!éz", "[$<x>:$2]"), "[É:]![é:z]");
    }
    #[test]
    fn replacement_keeps_literal_dollars_and_handles_missing_groups() {
        let p = Pattern::parse("(a)", Flags::default()).unwrap();
        assert_eq!(
            p.replace("baac", "$$/$&/$1/$12/$2/$`/$'/$<x>/$猫"),
            "b$/a/a/a2/$2/b/ac/$<x>/$猫ac"
        );
        assert!(Pattern::parse("[", Flags::default()).is_err());
    }
}
