//! A plugin's menu item as Evi keeps it.

use std::ops::Deref;

use evi_plugin::{links::Destination, MenuItem};

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) item: MenuItem,
    pub(crate) children: Vec<Entry>,
    pub(crate) destination: Option<Destination>,
    /// Only a line between other entries
    pub(crate) separator: bool,
}
impl From<MenuItem> for Entry {
    fn from(item: MenuItem) -> Self {
        Self { item, children: Vec::new(), destination: None, separator: false }
    }
}
impl Deref for Entry {
    type Target = MenuItem;
    fn deref(&self) -> &MenuItem {
        &self.item
    }
}
impl Entry {
    pub(crate) fn group(item: MenuItem, children: Vec<Entry>) -> Self {
        Self { children, ..item.into() }
    }
    pub(crate) fn separator() -> Self {
        Self { separator: true, ..MenuItem::new("", "").into() }
    }
}
