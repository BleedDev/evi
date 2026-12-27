//! A plugin's menu item as Evi keeps it.

use std::ops::Deref;

use evi_plugin::{links::Destination, MenuItem};

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) item: MenuItem,
    pub(crate) children: Vec<Entry>,
    pub(crate) destination: Option<Destination>,
}
impl From<MenuItem> for Entry {
    fn from(item: MenuItem) -> Self {
        Self { item, children: Vec::new(), destination: None }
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
        Self { item, children, destination: None }
    }
}
