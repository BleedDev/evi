//! Shows the tree in its settings, `{"root": …}` with a `Node` as it goes on the wire: for the preview, to try
//! a design or hold it against the page it comes from. Its window is called "tree"; it's a dialog, or with
//! `"popout": true` a popout, with `"card": 5000` a card in the corner for 5 seconds, or with `"page": true` in
//! the plugin's settings. What's done in it is in the log.
use evi_plugin::extensions::{ui::*, Event, Handle, Reply, Resource};
use evi_plugin::{Evi, Plugin};
use std::sync::Mutex;

pub struct Tree { evi: Evi, view: Mutex<Option<Handle>> }

#[derive(serde::Deserialize)]
struct Shown { #[serde(default)] popout: bool, #[serde(default)] page: bool, card: Option<u32>, #[serde(default)] corner: Corner, root: Node }

impl Plugin for Tree {
    fn new(evi: Evi) -> Self { Self { evi, view: Mutex::default() } }

    fn settings(&self, json: &str) {
        let shown = match serde_json::from_str::<Shown>(json) {
            Ok(shown) => shown,
            Err(e) => return self.evi.log(&format!("tree: {e}")),
        };
        let id = "tree".to_string();
        let at = match shown.card {
            Some(ms) => Mount::Card { id, corner: shown.corner, ms },
            None if shown.page => Mount::SettingsPage,
            None if shown.popout => Mount::Popout { id },
            None => Mount::Dialog { id },
        };
        let view = Resource::View { at, root: shown.root };
        match self.evi.register(0, view) {
            Ok(view) => *self.view.lock().unwrap_or_else(|e| e.into_inner()) = Some(view),
            Err(e) => self.evi.log(&format!("tree: {e:?}")),
        }
    }

    fn extension(&self, event: Event) -> Reply {
        let Event::Input { node, input, .. } = event else { return Reply::Pass };
        self.evi.log(&format!("tree: {node} {input:?}"));
        Reply::Handled
    }
}

evi_plugin::export!(Tree);
