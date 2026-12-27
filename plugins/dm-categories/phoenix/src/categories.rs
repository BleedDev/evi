//! The categories and what can be done to them. A DM is in one category at most. Ids of closed DMs
//! are kept: a DM opened again has the same id, so it's back in its category.

use std::collections::HashSet;

use evi_plugin::extensions::ui::{DmList, DmSection};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What Evi's DM list takes, in all
pub const CATEGORIES: usize = 16;
pub const DMS: usize = 64;
const NAME: usize = 32;

/// As Evi on desktop keeps it, each DM's id as text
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
    pub fn words(self) -> &'static str {
        match self {
            Wrong::Empty => "Give it a name.",
            Wrong::Taken => "You already have a category with that name.",
            Wrong::TooMany => "You can't make any more categories.",
        }
    }
}

/// Short, on one line, and without invisible characters: Evi takes no list with those in a name
pub fn clean(name: &str) -> String {
    let hidden = |c: &char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let name: String = name.chars().filter(|c| !hidden(c)).collect();
    let words: Vec<&str> = name.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect();
    words.join(" ").chars().take(NAME).collect::<String>().trim_end().into()
}

impl Categories {
    /// What was saved, without what makes no sense: no name, an id twice, a DM in two
    pub fn read(v: &Value) -> Categories {
        let (mut ids, mut seen) = (HashSet::new(), HashSet::new());
        let list = v.get("categories").and_then(Value::as_array).into_iter().flatten();
        let mut categories = Vec::new();
        for mut c in list.filter_map(|c| Category::deserialize(c).ok()) {
            c.name = clean(&c.name);
            if c.id.is_empty() || c.id.len() > 64 || c.name.is_empty() || !ids.insert(c.id.clone()) {
                continue;
            }
            c.channels.retain(|id| id.parse::<u64>().is_ok_and(|n| n != 0 && seen.insert(n)));
            categories.push(c);
        }
        categories.truncate(CATEGORIES);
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
        } else if self.categories.iter().any(|c| Some(c.id.as_str()) != id && c.name.to_lowercase() == name) {
            Some(Wrong::Taken)
        } else {
            (id.is_none() && self.categories.len() >= CATEGORIES).then_some(Wrong::TooMany)
        }
    }

    pub fn create(&mut self, name: &str, now: u64) -> Result<String, Wrong> {
        if let Some(wrong) = self.wrong(name, None) {
            return Err(wrong);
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

    /// Into a category, out of any other
    pub fn put(&mut self, channel: &str, id: &str) {
        for c in &mut self.categories {
            c.channels.retain(|ch| ch != channel);
            if c.id == id {
                c.channels.insert(0, channel.into());
            }
        }
    }

    pub fn dms(&self) -> usize {
        self.categories.iter().map(|c| c.channels.len()).sum()
    }

    /// For Evi, every DM in it
    pub fn list(&self, recent_first: bool) -> DmList {
        let section = |c: &Category| DmSection {
            id: c.id.clone(),
            name: c.name.clone(),
            rgb: None,
            channels: c.channels.iter().filter_map(|id| id.parse().ok()).collect(),
            collapsed: c.collapsed,
            recent_first,
        };
        DmList { sections: self.categories.iter().map(section).collect(), collapsible: false, collapsed: false }
    }

    /// As many as Evi takes
    pub fn shown(&self, recent_first: bool) -> DmList {
        let mut list = self.list(recent_first);
        let mut room = DMS;
        for s in &mut list.sections {
            s.channels.truncate(room);
            room -= s.channels.len();
        }
        list
    }

    pub fn take(&mut self, list: DmList) {
        let category = |s: DmSection| Category { id: s.id, name: s.name, collapsed: s.collapsed, channels: s.channels.iter().map(u64::to_string).collect() };
        self.categories = list.sections.into_iter().map(category).collect();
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
        let odd = serde_json::json!({"categories":[{"id":"a","name":" A  b ","channels":["1","x","1","0"]},{"id":"a","name":"Twice"},{"id":"c","name":" "},{"id":"d","name":"D","channels":["1","4"]},5,{"id":"e","name":"E","channels":7}]});
        let odd = Categories::read(&odd);
        let read: Vec<_> = odd.categories.iter().map(|c| (c.name.as_str(), c.channels.join(" "))).collect();
        assert_eq!(read, [("A b", "1".into()), ("D", "4".into())]);
        for nothing in ["null", "[]", r#"{"categories":3}"#] {
            assert_eq!(Categories::read(&serde_json::from_str(nothing).unwrap()), Categories::default());
        }
    }

    #[test]
    fn names() {
        let mut c = two();
        assert_eq!((c.wrong(" ", None), c.wrong("FRIENDS", None), c.wrong("friends", Some("a"))), (Some(Wrong::Empty), Some(Wrong::Taken), None));
        assert_eq!(clean(&"é".repeat(40)).chars().count(), 32);
        assert_eq!(clean("a\u{200d}b\u{202e}\n c\0"), "ab c");
        let id = c.create("Gaming", 10).unwrap();
        assert_eq!((id.as_str(), c.rename(&id, "work")), ("c", Err(Wrong::Taken)));
        for n in 3..CATEGORIES {
            c.create(&format!("More {n}"), 10).unwrap();
        }
        assert_eq!(c.create("One too many", 10), Err(Wrong::TooMany));
        assert_eq!(c.rename(&id, "Games"), Ok(()));
    }

    #[test]
    fn moving() {
        let mut c = two();
        c.put("3", "a");
        assert_eq!((c.of("3").unwrap().id.as_str(), c.get("a").unwrap().channels.join(" "), c.dms()), ("a", "3 1 2".into(), 3));
        c.shift("a", -1);
        c.shift("a", 1);
        c.shift("a", 1);
        assert_eq!(c.categories.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        c.delete("a");
        assert_eq!(c.dms(), 0);
    }

    #[test]
    fn evi_gets_what_fits() {
        let mut c = two();
        for n in 100..200u64 {
            c.put(&n.to_string(), "a");
        }
        let shown = c.shown(true);
        assert!(shown.valid() && shown.sections.iter().map(|s| s.channels.len()).sum::<usize>() == DMS);
        assert_eq!(shown.sections[0].channels[0], 199, "the newest");
        let before = c.clone();
        c.take(c.list(true));
        assert_eq!(c, before);
    }
}
