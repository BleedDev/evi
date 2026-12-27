//! A plugin's own design in its settings dialog (`Mount::SettingsPage` with a styled root): the tree of a
//! window, as wide as the dialog's inside, among Evi's rows and never over them.
use super::plugin_windows;
use super::{Rect, Ui};
use crate::plugins::{services, UiItem};
use evi_plugin::extensions::{ui::Node, Input};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};
use windows::Foundation::Numerics::Matrix3x2;

/// Past its place a focus ring may still show: the next row is 20px away
const RING: f32 = 4.0;

/// (plugin, scope, key, node, what it's told, a click meant for it)
pub(super) type Told = (String, u64, NonZeroU64, u32, Input, bool);

/// The settings under a plugin's popouts: only its own trees hear the mouse there, and what they say waits
/// until the popouts it closes are gone
pub(super) struct Beneath {
    pub mouse: Option<(f32, f32)>,
    pub told: Vec<Told>,
}

type Tree = (String, NonZeroU64, Arc<Node>);
static TREES: Mutex<Vec<Tree>> = Mutex::new(Vec::new());

/// The tree a plugin has there now, the same `Arc` for as long as it's the same tree
pub(crate) fn shared(plugin: &str, key: NonZeroU64, root: &Node) -> Arc<Node> {
    let mut trees = TREES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((.., tree)) = trees.iter_mut().find(|(p, k, _)| p == plugin && *k == key) {
        if **tree != *root {
            *tree = Arc::new(root.clone());
        }
        return tree.clone();
    }
    trees.push((plugin.into(), key, Arc::new(root.clone())));
    trees[trees.len() - 1].2.clone()
}

/// Which trees a plugin still has there
pub(crate) fn keep(plugin: &str, items: &[UiItem]) {
    let has = |k: &NonZeroU64| items.iter().any(|i| matches!(i, UiItem::Styled { key, .. } if key == k));
    TREES.lock().unwrap_or_else(|e| e.into_inner()).retain(|(p, k, _)| p != plugin || has(k));
}

fn name(key: NonZeroU64) -> String {
    format!("settings:{key}")
}

fn find(items: &[UiItem], owner: &str) -> Option<(u64, NonZeroU64)> {
    items.iter().find_map(|item| match item {
        UiItem::Styled { key, scope, .. } if owner.split('>').next() == Some(&name(*key)) => Some((*scope, *key)),
        _ => None,
    })
}

impl Ui {
    /// Before anything of the dialog is drawn: what lies over it takes the mouse. Gives back where that is.
    pub(super) fn begin_panels(&mut self, items: &[UiItem]) -> Option<(f32, f32)> {
        let mouse = self.mouse;
        if self.beneath.is_some() {
            return mouse;
        }
        if self.boxes.as_ref().is_some_and(|b| b.captured) {
            self.mouse = None;
        }
        if !items.iter().any(|i| matches!(i, UiItem::Styled { .. })) {
            self.forget_panels();
            return mouse;
        }
        self.leave_drop();
        let over = self.on_card(mouse) || self.on_drop(mouse);
        if over {
            self.mouse = None;
            self.boxes.iter_mut().for_each(|b| b.captured |= self.pressed);
        }
        mouse
    }

    pub(super) fn panel_height(&mut self, key: NonZeroU64, root: &Arc<Node>, w: f32) -> f32 {
        let age = self.boxes.as_ref().and_then(|b| b.panels.get(&name(key)).copied()).unwrap_or(0.0);
        self.lay_panel(&name(key), root, w, age)
    }

    /// Draws one in its place, as much of it as `body` shows
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_panel(&mut self, plugin: &str, (scope, key, root): (u64, NonZeroU64, &Arc<Node>), place: Rect, body: Rect, transform: Matrix3x2) {
        let name = name(key);
        let dt = self.dt;
        let age = self.boxes.as_mut().map_or(0.0, |b| {
            let age = b.panels.entry(name.clone()).or_default();
            *age += dt;
            *age
        });
        self.lay_panel(&name, root, place.w, age);
        let around = place.inset(-RING, -RING);
        let top = around.y.max(body.y);
        let shown = Rect::new(around.x, top, around.w, (around.bottom().min(body.bottom()) - top).max(0.0));
        let mouse = self.mouse;
        self.mouse = self.beneath.as_ref().map_or(mouse, |b| b.mouse).filter(|&(x, y)| shown.contains(x, y));
        let keys = self.beneath.is_some().then(|| (std::mem::take(&mut self.input.keys), std::mem::take(&mut self.input.chars)));
        self.p.clip(shown);
        let (said, pressed) = self.draw_boxes(plugin, &name, (place.x, place.y), true, age, transform, shown);
        if let Some((keys, chars)) = keys {
            (self.input.keys, self.input.chars) = (keys, chars);
        }
        self.p.unclip();
        self.p.set_transform(&transform);
        self.mouse = mouse;
        if let Some(r) = pressed {
            plugin_windows::pressed_at(plugin, r);
        }
        let told = said.into_iter().map(|(node, input, meant)| (plugin.to_string(), scope, key, node, input, meant));
        match &mut self.beneath {
            Some(b) => b.told.extend(told),
            None => told.for_each(|(plugin, scope, key, node, input, meant)| services::window_input(&plugin, scope, key, node, input, meant)),
        }
    }

    /// After the dialog: the cards, list or calendar its trees opened, over it
    pub(super) fn end_panels(&mut self, window: Rect, plugin: &str, items: &[UiItem], mouse: Option<(f32, f32)>) {
        if self.beneath.is_some() {
            return;
        }
        if self.released {
            self.boxes.iter_mut().for_each(|b| (b.captured, b.shut) = (false, None));
        }
        if self.boxes.as_ref().is_none_or(|b| b.panels.is_empty()) {
            return;
        }
        let under = std::mem::replace(&mut self.mouse, mouse);
        let dropped = self.boxes.as_ref().is_some_and(|b| b.drop.is_some());
        let mut told = self.draw_cards(window, !dropped);
        let owner = self.boxes.as_ref().and_then(|b| b.drop.as_ref()).map(|d| d.owner.clone());
        told.extend(self.draw_drop(window).map(|(node, input)| (owner.unwrap_or_default(), node, input, false)));
        if let Some((rect, text)) = self.box_tip.take() {
            self.draw_box_tip(window, rect, &text);
        }
        self.mouse = under;
        for (owner, node, input, meant) in told {
            if let Some((scope, key)) = find(items, &owner) {
                services::window_input(plugin, scope, key, node, input, meant);
            }
        }
    }

    /// The dialog is gone, or Evi asks something in it
    pub(super) fn forget_panels(&mut self) {
        let Some(boxes) = &mut self.boxes else { return };
        for name in std::mem::take(&mut boxes.panels).into_keys() {
            boxes.forget(&name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_leaves_the_desktops_space_around_it() {
        let room = |w, h| crate::ui::settings_room(Rect::new(0.0, 0.0, w, h));
        assert_eq!([room(1280.0, 900.0), room(560.0, 480.0), room(608.0, 768.0)], [(560.0, 720.0), (512.0, 432.0), (560.0, 720.0)]);
    }

    #[test]
    fn a_tree_stays_the_same_until_it_changes() {
        let key = |n| NonZeroU64::new(n).unwrap();
        let tree = |tag| Node::column(1).child(Node::row(tag).press());
        let (first, other) = (shared("panels-test", key(1), &tree(2)), shared("panels-test", key(12), &tree(2)));
        assert!(Arc::ptr_eq(&first, &shared("panels-test", key(1), &tree(2))));
        let second = shared("panels-test", key(1), &tree(3));
        assert!(!Arc::ptr_eq(&first, &second) && *second == tree(3));
        let items = [UiItem::Styled { key: key(12), scope: 7, root: second.clone() }, UiItem::Styled { key: key(1), scope: 8, root: second }];
        assert!(Arc::ptr_eq(&other, &shared("panels-test", key(12), &tree(2))), "a plugin can have two");
        keep("panels-test", &items[1..]);
        assert!(!Arc::ptr_eq(&other, &shared("panels-test", key(12), &tree(2))), "gone when the plugin took it away");
        keep("panels-test", &[]);
        assert_eq!((find(&items, "settings:1>5"), find(&items, "settings:12"), find(&items, "settings:2")), (Some((8, key(1))), Some((7, key(12))), None));
    }
}
