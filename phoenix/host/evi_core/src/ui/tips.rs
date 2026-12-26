//! What opens over a hovered row icon, and the menu of a person in it.
use super::{cards::{room, Float, Floated}, people::draw_photo, ts, Rect, Ui};
use crate::{native_rows::{person_menu::{Item, Menu}, tips::Heard}, paint::Colour, plugins::people::{Popup, Tree}};
use evi_plugin::extensions::ui::Side;

/// In a row's round buttons; other icons fill their spot
const BUTTON_PICTURE: f32 = 20.0;
/// One is open at a time
const FLOAT: &str = "row icon";
const RADIUS: f32 = 8.0;
const TEXT_H: f32 = 16.0;
const EDGE: f32 = 8.0;
const MENU_W: (f32, f32) = (188.0, 320.0);
const MENU_PAD: f32 = 8.0;
const MENU_ICON: f32 = 20.0;

const ID: [&str; 2] = [
    "M15.3 14.48c-.46.45-1.08.67-1.86.67h-1.39V9.2h1.39c.78 0 1.4.22 1.86.67.46.45.68 1.22.68 2.31 0 1.1-.22 1.86-.68 2.31Z",
    "M5 2a3 3 0 0 0-3 3v14a3 3 0 0 0 3 3h14a3 3 0 0 0 3-3V5a3 3 0 0 0-3-3H5Zm1 15h2.04V7.34H6V17Zm4-9.66V17h3.44c1.46 0 2.6-.42 3.38-1.25.8-.83 1.2-2.02 1.2-3.58s-.4-2.75-1.2-3.58c-.79-.83-1.92-1.25-3.38-1.25H10Z",
];

impl Ui {
    /// `icon` is where the hovered icon is, in window CSS px
    pub(crate) fn row_tip(&mut self, window: Rect, icon: Rect, popup: &Popup, heard: &Heard) -> Floated {
        let middle = icon.x + icon.w / 2.0;
        if let Some(lit) = popup.lit.as_ref().filter(|_| heard.input.mouse.is_some_and(|(x, y)| icon.contains(x, y))) {
            let side = icon.w.min(BUTTON_PICTURE);
            let _ = draw_photo(self, lit, Rect::new(middle - side / 2.0, icon.y + (icon.h - side) / 2.0, side, side));
        }
        match &popup.tree {
            Some(Tree { plugin, root, .. }) => {
                if heard.age == 0.0 {
                    self.forget_float(FLOAT);
                }
                self.float(window, Float { plugin, key: FLOAT, node: root, anchor: icon, side: Side::Above, max_w: room(root), input: &heard.input, age: heard.age })
            }
            None => {
                self.draw_box_tip(window, icon, &popup.tip);
                Floated { areas: vec![], said: vec![], hand: false }
            }
        }
    }

    /// Discord's own right-click menu's look. Gives where it is and its rows.
    pub(crate) fn person_menu(&self, window: Rect, at: (f32, f32), menu: &Menu, hovered: Option<usize>) -> (Rect, Vec<Rect>) {
        let label = ts(16.0, 400, self.c.strong, TEXT_H);
        let small = ts(12.0, 400, self.c.muted, TEXT_H);
        let icon_w = |item: &Item| if item.id { MENU_PAD + MENU_ICON } else { 0.0 };
        let widest = menu.items.iter().map(|i| {
            let sub = i.subtext.as_ref().map_or(0.0, |s| self.p.measure(s, &small));
            self.p.measure(&i.label, &label).max(sub).ceil() + icon_w(i)
        });
        let w = (widest.fold(0.0, f32::max) + 4.0 * MENU_PAD + 2.0).clamp(MENU_W.0, MENU_W.1);
        let text_h = |i: &Item| TEXT_H + if i.subtext.is_some() { 2.0 + TEXT_H } else { 0.0 };
        let row_h = |i: &Item| 2.0 * MENU_PAD + text_h(i).max(if i.id { MENU_ICON } else { 0.0 });
        let line_h = |i: &Item| if i.apart { 2.0 * MENU_PAD + 1.0 } else { 0.0 };
        let h = menu.items.iter().map(|i| row_h(i) + line_h(i)).sum::<f32>() + 2.0 * (MENU_PAD + 1.0);
        let x = if at.0 + w + EDGE > window.right() { at.0 - w } else { at.0 }.max(window.x + EDGE).round();
        let y = at.1.min(window.bottom() - EDGE - h).max(window.y + EDGE).round();
        let r = Rect::new(x, y, w, h);
        self.menu_shadow(r);
        self.p.fill(r, RADIUS, self.c.popout);
        self.p.stroke(r, RADIUS, 1.0, self.c.popout_border);
        let mut row = Rect::new(r.x + 1.0 + MENU_PAD, r.y + 1.0 + MENU_PAD, w - 2.0 * (1.0 + MENU_PAD), 0.0);
        let rows = menu.items.iter().enumerate().map(|(n, item)| {
            if item.apart {
                self.p.fill(Rect::new(row.x + MENU_PAD, row.y + MENU_PAD, row.w - 2.0 * MENU_PAD, 1.0), 0.0, self.c.popout_border);
                row.y += line_h(item);
            }
            row.h = row_h(item);
            if hovered == Some(n) {
                self.p.fill(row, 4.0, self.c.hover);
            }
            let colour = if item.danger { self.c.danger } else { self.c.strong };
            let room = row.w - 2.0 * MENU_PAD - icon_w(item);
            let text_y = row.y + (row.h - text_h(item)) / 2.0;
            self.p.text_lines(&item.label, row.x + MENU_PAD, text_y - 1.0, room + 1.0, &ts(16.0, 400, colour, TEXT_H), 1);
            if let Some(sub) = &item.subtext {
                self.p.text_lines(sub, row.x + MENU_PAD, text_y + TEXT_H + 2.0, room + 1.0, &small, 1);
            }
            if item.id {
                for path in ID {
                    self.p.path(path, true, row.right() - MENU_PAD - MENU_ICON, row.y + (row.h - MENU_ICON) / 2.0, MENU_ICON, self.c.interactive);
                }
            }
            let at = row;
            row.y += row.h;
            at
        });
        let rows = rows.collect();
        (r, rows)
    }

    /// Discord's shadow-high: 12px down, blurred over 24
    fn menu_shadow(&self, r: Rect) {
        for i in 0..8 {
            let out = i as f32 * 3.0 - 10.0;
            self.p.fill(Rect::new(r.x - out, r.y + 12.0 - out, r.w + 2.0 * out, r.h + 2.0 * out), (RADIUS + out).max(1.0), Colour([0.0, 0.0, 0.0, 0.03]));
        }
    }
}
