//! The categories and what can be done to them, by desktop's rules (categories.ts). A DM is in one category
//! at most. Ids of closed DMs are kept: a DM opened again has the same id, so it's back in its category.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const NAME: usize = 32;
pub const CATEGORIES: usize = 50;
/// Across every category. Adding past it drops the oldest additions
pub const DMS: usize = 2000;

/// As Evi on desktop keeps it, each DM's id as text, the one added last first
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub channels: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Categories {
    pub categories: Vec<Category>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    Empty,
    Taken,
    TooMany,
}

impl Wrong {
    /// Its text in `strings`
    pub fn key(self) -> &'static str {
        match self {
            Wrong::Empty => "error.empty",
            Wrong::Taken => "error.taken",
            Wrong::TooMany => "error.max",
        }
    }
}

/// No longer than `units` as JavaScript counts
fn cut(text: &str, units: usize) -> &str {
    let mut left = units;
    let end = text.char_indices().find(|(_, c)| left.checked_sub(c.len_utf16()).map(|rest| left = rest).is_none());
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

/// Trimmed, in one line and not too long, or "" when there's nothing usable
pub fn clean(name: &str) -> String {
    let words: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '\u{feff}').filter(|w| !w.is_empty()).collect();
    cut(&words.join(" "), NAME).into()
}

/// A name as Evi takes one in a list or a menu: without what can't be seen
pub fn shown(name: &str) -> String {
    let hidden = |c: &char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let name: String = name.chars().filter(|c| !hidden(c)).collect();
    if name.trim().is_empty() { "\u{2026}".into() } else { name }
}

impl Categories {
    /// What was saved, without what makes no sense: no name, an id twice, a DM in two
    pub fn read(v: &Value) -> Categories {
        let (mut ids, mut seen) = (HashSet::new(), HashSet::new());
        let list = v.get("categories").and_then(Value::as_array).into_iter().flatten();
        let mut categories = Vec::new();
        for c in list {
            let text = |key: &str| c.get(key).and_then(Value::as_str).unwrap_or_default();
            let (id, name) = (text("id"), clean(text("name")));
            if categories.len() >= CATEGORIES || id.is_empty() || id.len() > 64 || name.is_empty() || !ids.insert(id) {
                continue;
            }
            let mut channels = Vec::new();
            for channel in c.get("channels").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                if seen.len() < DMS && channel.parse::<u64>().is_ok_and(|n| n != 0 && seen.insert(n)) {
                    channels.push(channel.into());
                }
            }
            categories.push(Category { id: id.into(), name, collapsed: c.get("collapsed") == Some(&Value::Bool(true)), channels });
        }
        Categories { categories }
    }

    pub fn text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<&Category> {
        self.categories.iter().find(|c| c.id == id)
    }

    pub fn of(&self, channel: &str) -> Option<&Category> {
        self.categories.iter().find(|c| c.channels.iter().any(|id| id == channel))
    }

    /// Why a category can't have this name. `id` is the one being renamed
    pub fn wrong(&self, name: &str, id: Option<&str>) -> Option<Wrong> {
        let name = clean(name).to_lowercase();
        if name.is_empty() {
            Some(Wrong::Empty)
        } else {
            self.categories.iter().any(|c| Some(c.id.as_str()) != id && c.name.to_lowercase() == name).then_some(Wrong::Taken)
        }
    }

    /// Its id, a new one from the time
    pub fn create(&mut self, name: &str, now: u64) -> Result<String, Wrong> {
        if let Some(wrong) = self.wrong(name, None) {
            return Err(wrong);
        }
        if self.categories.len() >= CATEGORIES {
            return Err(Wrong::TooMany);
        }
        let id = (now..).map(|n| format!("{n:x}")).find(|id| self.get(id).is_none()).unwrap_or_default();
        self.categories.push(Category { id: id.clone(), name: clean(name), ..Default::default() });
        Ok(id)
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), Wrong> {
        if let Some(wrong) = self.wrong(name, Some(id)) {
            return Err(wrong);
        }
        if let Some(c) = self.categories.iter_mut().find(|c| c.id == id) {
            c.name = clean(name);
        }
        Ok(())
    }

    pub fn delete(&mut self, id: &str) {
        self.categories.retain(|c| c.id != id);
    }

    /// One up (-1) or down (1)
    pub fn shift(&mut self, id: &str, by: isize) {
        let Some(from) = self.categories.iter().position(|c| c.id == id) else { return };
        if let Some(to) = from.checked_add_signed(by).filter(|to| *to < self.categories.len()) {
            self.categories.swap(from, to);
        }
    }

    pub fn toggle(&mut self, id: &str) {
        if let Some(c) = self.categories.iter_mut().find(|c| c.id == id) {
            c.collapsed = !c.collapsed;
        }
    }

    /// Into a category, out of any other; None takes it out
    pub fn put(&mut self, channel: &str, id: Option<&str>) {
        let current = self.of(channel).map(|c| c.id.as_str());
        if current == id || id.is_some_and(|id| self.get(id).is_none()) {
            return;
        }
        let full = current.is_none() && self.dms() >= DMS;
        for c in &mut self.categories {
            c.channels.retain(|ch| ch != channel);
            if Some(c.id.as_str()) == id {
                c.channels.insert(0, channel.into());
            }
        }
        // Over the limit: the one added first goes, from whichever has the most
        if full {
            let most = self.categories.iter().map(|c| c.channels.len()).max();
            if let Some(biggest) = self.categories.iter_mut().find(|c| Some(c.channels.len()) == most) {
                biggest.channels.pop();
            }
        }
    }

    pub fn dms(&self) -> usize {
        self.categories.iter().map(|c| c.channels.len()).sum()
    }

    pub fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.categories.iter().flat_map(|c| &c.channels).filter_map(|id| id.parse().ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Categories {
        Categories::read(&serde_json::json!({"categories":[{"id":"a","name":"Friends","collapsed":true,"channels":["1","2"]},{"id":"b","name":"Work","collapsed":false,"channels":["3"]}]}))
    }

    #[test]
    fn reads_what_desktop_saved_and_drops_what_is_broken() {
        let c = two();
        assert_eq!(Categories::read(&serde_json::from_str(&c.text()).unwrap()), c);
        let odd = serde_json::json!({"categories":[{"id":"a","name":" A  b ","collapsed":1,"channels":["1","x","1","0",7]},{"id":"a","name":"Twice"},{"id":"c","name":" "},{"id":"d","name":"D","channels":["1","4"]},5,{"id":"e","name":"E","channels":7}]});
        let odd = Categories::read(&odd);
        let read: Vec<_> = odd.categories.iter().map(|c| (c.name.as_str(), c.channels.join(" "))).collect();
        assert_eq!(read, [("A b", "1".into()), ("D", "4".into()), ("E", "".into())]);
        assert!(!odd.categories[0].collapsed);
        for nothing in ["null", "[]", r#"{"categories":3}"#] {
            assert_eq!(Categories::read(&serde_json::from_str(nothing).unwrap()), Categories::default());
        }
        let many: Vec<Value> = (0..60).map(|n| serde_json::json!({"id": format!("c{n}"), "name": format!("C{n}"), "channels": (0..100).map(|m| (n * 100 + m + 1).to_string()).collect::<Vec<_>>()})).collect();
        let many = Categories::read(&serde_json::json!({ "categories": many }));
        assert_eq!((many.categories.len(), many.dms()), (CATEGORIES, DMS));
    }

    #[test]
    fn names() {
        let mut c = two();
        assert_eq!((c.wrong(" ", None), c.wrong("FRIENDS", None), c.wrong("friends", Some("a"))), (Some(Wrong::Empty), Some(Wrong::Taken), None));
        assert_eq!(clean(&"\u{e9}".repeat(40)).chars().count(), 32);
        assert_eq!(clean(&format!("{}\u{1f600}", "x".repeat(31))).len(), 31, "half an emoji is none");
        assert_eq!(clean(" a\u{a0}\n b\t"), "a b");
        assert_eq!((shown("a\u{202e}b\u{200d}"), shown("\u{200b}")), ("ab".into(), "\u{2026}".into()));
        let id = c.create("Gaming", 10).unwrap();
        assert_eq!((id.as_str(), c.rename(&id, "work")), ("c", Err(Wrong::Taken)));
        for n in 3..CATEGORIES {
            c.create(&format!("More {n}"), 10).unwrap();
        }
        assert_eq!((c.create("One too many", 10), c.create("work", 10)), (Err(Wrong::TooMany), Err(Wrong::Taken)));
        assert_eq!(c.rename(&id, "Games"), Ok(()));
    }

    #[test]
    fn moving() {
        let mut c = two();
        c.put("3", Some("a"));
        assert_eq!((c.of("3").unwrap().id.as_str(), c.get("a").unwrap().channels.join(" "), c.dms()), ("a", "3 1 2".into(), 3));
        c.put("3", Some("gone"));
        assert!(c.of("3").is_some());
        c.put("3", None);
        assert_eq!((c.of("3"), c.dms()), (None, 2));
        c.shift("a", -1);
        c.shift("a", 1);
        c.shift("a", 1);
        assert_eq!(c.categories.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        c.toggle("a");
        assert!(!c.get("a").unwrap().collapsed);
        c.delete("a");
        assert_eq!(c.dms(), 0);
    }

    #[test]
    fn past_the_limit_the_oldest_of_the_biggest_goes() {
        let mut c = two();
        for n in 0..DMS as u64 - 3 {
            c.put(&(100 + n).to_string(), Some("a"));
        }
        assert_eq!((c.dms(), c.of("2").is_some()), (DMS, true));
        c.put("9", Some("b"));
        assert_eq!((c.dms(), c.of("2"), c.get("b").unwrap().channels.join(" ")), (DMS, None, "9 3".into()));
        c.put("9", Some("a"));
        assert_eq!(c.dms(), DMS, "moving one adds none");
    }
}
