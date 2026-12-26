//! What opens over a hovered row icon.
use super::{people::draw_photo, Rect, Ui};
use crate::{native_rows::tips::Heard, plugins::people::{Popup, Tree}};
use evi_plugin::extensions::{ui::Node, Input as Said};

/// In a row's round buttons; other icons fill their spot
const BUTTON_PICTURE: f32 = 20.0;

#[derive(Default)]
pub(crate) struct Floated {
    /// Where the popup is, and the cards beside things in it. The mouse there is the popup's
    pub areas: Vec<Rect>,
    /// (node, what to tell the plugin, whether it was a click meant for that)
    pub said: Vec<(u32, Said, bool)>,
    /// The mouse is on something to click
    pub hand: bool,
}

/// Whether a plugin's own tree is drawn over its icon. Without, the icon has its tooltip.
pub(crate) const TREES: bool = false;

pub(crate) fn draws(_: &Node) -> bool {
    TREES || cfg!(test)
}

impl Ui {
    fn tree(&mut self, _: Rect, _: Rect, _: &Tree, _: &Heard) -> Floated {
        Floated::default()
    }

    /// `icon` is where the hovered icon is, in window CSS px
    pub(crate) fn row_tip(&mut self, window: Rect, icon: Rect, popup: &Popup, heard: &Heard) -> Floated {
        let middle = icon.x + icon.w / 2.0;
        if let Some(lit) = popup.lit.as_ref().filter(|_| heard.input.mouse.is_some_and(|(x, y)| icon.contains(x, y))) {
            let side = icon.w.min(BUTTON_PICTURE);
            let _ = draw_photo(self, lit, Rect::new(middle - side / 2.0, icon.y + (icon.h - side) / 2.0, side, side));
        }
        match &popup.tree {
            Some(tree) => self.tree(window, icon, tree, heard),
            None => {
                self.mark_tooltip(window, Rect::new(middle - 9.0, icon.y, 18.0, icon.h), &popup.tip);
                Floated::default()
            }
        }
    }
}
