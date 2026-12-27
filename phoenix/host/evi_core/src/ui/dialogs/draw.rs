//! Plugins' dialogs drawn with Evi's Ui and Painter.

use evi_plugin::extensions::{
    ui::{ButtonStyle, Glyph, Image, Node, Scale, TextStyle as UiTextStyle, Widget},
    Input as ExtInput,
};

use super::*;
use crate::ui::{ts, Colour, Rect, Ui};

fn scale_fraction(scale: &Scale, value: f64) -> f32 {
    ((value - scale.min) / (scale.max - scale.min)).clamp(0.0, 1.0) as f32
}

fn scale_snap(scale: &Scale, t: f32) -> f64 {
    let raw = (t.clamp(0.0, 1.0) as f64) * (scale.max - scale.min);
    (scale.min + (raw / scale.step).round() * scale.step).clamp(scale.min, scale.max)
}

enum PendingAction {
    Close,
    LegacyInput { item_id: String, value: String },
    NodeInput { scope: u64, key: NonZeroU64, node: u32, input: ExtInput },
}

impl Ui {
    /// Renders the currently active plugin modal dialog (if any).
    /// Returns `true` while a plugin dialog is active, `false` once none remains.
    pub(crate) fn plugin_dialog(&mut self, window: Rect, t: f32) -> bool {
        let (mut state, expected_gen) = {
            let Ok(guard) = ACTIVE.lock() else { return false };
            let Some(state) = guard.clone() else { return false };
            (state, generation())
        };
        if matches!(state.kind, DialogKind::Pending) {
            let Some(resolved) = resolve_pending(&state, expected_gen) else {
                self.cleanup_plugin_dialog_state();
                return false;
            };
            state = resolved;
        }

        let w = 520.0_f32.min(window.w - 32.0).max(240.0);
        let inner = w - 32.0;
        let content_h = match &state.kind {
            DialogKind::Legacy { items, .. } => self.legacy_content_h(items, inner),
            DialogKind::Node { root, .. } => self.node_height(root, inner),
            DialogKind::Pending => 0.0,
        };
        let head = 16.0 + 24.0 + 16.0;
        let foot = 16.0 + 34.0 + 16.0;
        let h = (head + content_h + 24.0 + foot).min(window.h - 48.0).max(head + foot + 48.0);
        let body_h = (h - head - foot).max(24.0);
        let x = window.x + (window.w - w) / 2.0;
        let y = window.y + (window.h - h) / 2.0;
        let s = 0.95 + 0.05 * t;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        self.p.set_transform(&crate::paint::scaled(s, cx, cy));
        self.p.push_layer(Rect::new(x - 1.0, y - 1.0, w + 2.0, h + 2.0), t);

        let card = Rect::new(x, y, w, h);
        self.p.fill(card, 12.0, self.c.popout);
        self.p.stroke(card, 12.0, 1.0, self.c.popout_border);
        self.p.text(&state.title, x + 16.0, y + 16.0, inner - 40.0, &ts(20.0, 600, self.c.strong, 24.0), false);

        let mut action: Option<PendingAction> = None;
        if self.icon_button("pd:close", "close", x + w - 16.0 - 32.0 + 6.0, y + 12.0) {
            action = Some(PendingAction::Close);
        }

        // Scrollable body
        let body = Rect::new(x, y + head, w, body_h);
        let max_scroll = (content_h + 24.0 - body_h).max(0.0);
        let mut scroll = *self.anim.get("dialog:scroll").unwrap_or(&0.0);
        if self.mouse.is_some_and(|(mx, my)| body.contains(mx, my)) {
            scroll -= self.input.wheel / 120.0 * 60.0;
        }
        scroll = scroll.clamp(0.0, max_scroll);
        self.anim.insert("dialog:scroll".into(), scroll);

        let saved_view = self.view;
        let saved_mouse = self.mouse;
        if (!body.contains(self.press_at.0, self.press_at.1) && (self.down || self.released))
            || !saved_mouse.is_some_and(|(mx, my)| body.contains(mx, my))
        {
            self.mouse = None;
        }
        self.view = body;
        self.p.clip(body);

        let body_x = x + 16.0;
        let body_y = body.y - scroll;
        match &state.kind {
            DialogKind::Legacy { items, .. } => {
                let ev = self.draw_legacy_items(&state.plugin_id, &state.dialog_id, items, body_x, body_y, inner, body);
                if action.is_none() {
                    action = ev.map(|(item_id, value)| PendingAction::LegacyInput { item_id, value });
                }
            }
            DialogKind::Node { root, mount } => {
                let ev = self.draw_node(&state.plugin_id, &state.dialog_id, root, Rect::new(body_x, body_y, inner, content_h));
                if let (None, Some((scope, key)), Some((node, input))) = (&action, *mount, ev) {
                    action = Some(PendingAction::NodeInput { scope, key, node, input });
                }
            }
            DialogKind::Pending => {}
        }

        self.p.unclip();
        self.view = saved_view;
        self.mouse = saved_mouse;

        // Footer buttons
        let fy = y + h - 16.0 - 34.0;
        match &state.kind {
            DialogKind::Legacy { buttons, .. } if !buttons.is_empty() => {
                let mut bx = x + w - 16.0;
                let mut primary_id: Option<&str> = None;
                for btn in buttons.iter().rev() {
                    if btn.primary && primary_id.is_none() {
                        primary_id = Some(btn.id.as_str());
                    }
                    let bw = self.button_w(&btn.label, None);
                    bx -= bw;
                    let bid = format!("pd:btn:{}:{}:{}", state.plugin_id, state.dialog_id, btn.id);
                    let clicked = if btn.danger {
                        self.danger_button(&bid, &btn.label, bx, fy)
                    } else {
                        self.button(&bid, &btn.label, None, bx, fy, btn.primary, false)
                    };
                    if clicked && action.is_none() {
                        action = Some(PendingAction::LegacyInput {
                            item_id: btn.id.clone(),
                            value: String::new(),
                        });
                    }
                    bx -= 8.0;
                }
                let in_multiline = self.focus.as_deref().is_some_and(|f| f.starts_with("lines:"));
                if action.is_none() && !in_multiline && self.input.chars.contains(&'\r') {
                    if let Some(id) = primary_id {
                        action = Some(PendingAction::LegacyInput {
                            item_id: id.to_string(),
                            value: String::new(),
                        });
                    }
                }
            }
            _ => {
                let cw = self.button_w("Close", None);
                if self.button("pd:done", "Close", None, x + w - 16.0 - cw, fy, true, false) && action.is_none() {
                    action = Some(PendingAction::Close);
                }
            }
        }

        self.p.pop_layer();
        self.p.set_transform(&crate::paint::IDENTITY);

        // Backdrop click closes the dialog.
        if action.is_none()
            && self.released
            && !self.clicked_any
            && !card.contains(self.press_at.0, self.press_at.1)
            && self.mouse.is_some_and(|(mx, my)| !card.contains(mx, my))
        {
            action = Some(PendingAction::Close);
        }

        match action {
            Some(PendingAction::Close) => {
                close_from_ui();
                self.cleanup_plugin_dialog_state();
                self.close_dialog();
                false
            }
            Some(PendingAction::LegacyInput { item_id, value }) => {
                dispatch_legacy_and_refresh(&state.plugin_id, &state.dialog_id, &item_id, &value);
                if !is_open() {
                    self.cleanup_plugin_dialog_state();
                    self.close_dialog();
                    return false;
                }
                true
            }
            Some(PendingAction::NodeInput { scope, key, node, input }) => {
                crate::plugins::services::input(&state.plugin_id, scope, key, node, input);
                true
            }
            None => true,
        }
    }

    fn cleanup_plugin_dialog_state(&mut self) {
        self.text.retain(|k, _| !k.starts_with("pd:") && !k.starts_with("lines:pd:"));
        self.anim.retain(|k, _| !k.starts_with("pd:"));
    }

    // ---- Legacy layout & draw -------------------------------------------------------------------

    fn legacy_item_h(&self, item: &LegacyItem, w: f32) -> f32 {
        let label_s = ts(16.0, 500, self.c.strong, 20.0);
        let desc_s = ts(14.0, 400, self.c.subtle, 18.0);
        let tw = (w - 16.0 - 132.0).max(80.0);
        match item {
            LegacyItem::Text(text) => self.p.layout(text, &ts(14.0, 400, self.c.default, 18.0), w, true).2.max(18.0),
            LegacyItem::Switch { label, description, .. } => self.switch_row_h(label, description, w),
            LegacyItem::Number { label, description, .. } | LegacyItem::Row { title: label, text: description, .. } => {
                let lh = self.p.layout(label, &label_s, tw, true).2.max(20.0);
                (lh + if description.is_empty() { 0.0 } else { 4.0 + self.p.layout(description, &desc_s, tw, true).2 }).max(34.0)
            }
            LegacyItem::TextField { label, description, .. } | LegacyItem::Select { label, description, .. } => {
                let lh = self.p.layout(label, &label_s, w, true).2.max(20.0);
                lh + if description.is_empty() { 0.0 } else { 4.0 + self.p.layout(description, &desc_s, w, true).2 } + 8.0 + 40.0
            }
            LegacyItem::Check { title, text, .. } => {
                let cw = (w - 34.0).max(80.0);
                let lh = self.p.layout(title, &label_s, cw, true).2.max(20.0);
                let dh = if text.is_empty() { 0.0 } else { 4.0 + self.p.layout(text, &desc_s, cw, true).2 };
                (lh + dh + 10.0).max(34.0)
            }
        }
    }

    fn legacy_content_h(&self, items: &[LegacyItem], w: f32) -> f32 {
        let sum: f32 = items.iter().map(|it| self.legacy_item_h(it, w)).sum();
        sum + 16.0 * items.len().saturating_sub(1) as f32
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_legacy_items(
        &mut self,
        plugin_id: &str,
        dialog_id: &str,
        items: &[LegacyItem],
        x: f32,
        mut y: f32,
        w: f32,
        body: Rect,
    ) -> Option<(String, String)> {
        let label_s = ts(16.0, 500, self.c.strong, 20.0);
        let desc_s = ts(14.0, 400, self.c.subtle, 18.0);
        let tw = (w - 16.0 - 132.0).max(80.0);
        let inside = body.contains(self.press_at.0, self.press_at.1);
        let mut fired: Option<(String, String)> = None;

        for item in items {
            let ih = self.legacy_item_h(item, w);
            match item {
                LegacyItem::Text(text) => {
                    self.p.text(text, x, y, w, &ts(14.0, 400, self.c.default, 18.0), true);
                }
                LegacyItem::Switch { key, label, description, on } => {
                    let (_, clicked) = self.general_switch_row(&format!("pd:{plugin_id}:{dialog_id}:sw:{key}"), label, description, *on, x, y, w);
                    if clicked && inside && fired.is_none() {
                        fired = Some((key.clone(), if *on { "0" } else { "1" }.into()));
                    }
                }
                LegacyItem::Number { key, label, description, value, min, max, step } => {
                    self.p.text(label, x, y, tw, &label_s, true);
                    let lh = self.p.layout(label, &label_s, tw, true).2.max(20.0);
                    if !description.is_empty() {
                        self.p.text(description, x, y + lh + 4.0, tw, &desc_s, true);
                    }
                    let bw = self.button_w("+", None);
                    let vw = 56.0;
                    let bx = x + w - bw * 2.0 - vw;
                    let by = y + (ih - 34.0) / 2.0;
                    if self.button(&format!("pd:{plugin_id}:{dialog_id}:n-:{key}"), "\u{2212}", None, bx, by, false, *value <= *min)
                        && inside
                        && fired.is_none()
                    {
                        fired = Some((key.clone(), (*value - *step).max(*min).to_string()));
                    }
                    let vs = ts(16.0, 600, self.c.strong, 20.0);
                    let txt = value.to_string();
                    let tw2 = self.p.measure(&txt, &vs);
                    self.p.text(&txt, bx + bw + (vw - tw2) / 2.0, by + 7.0, vw, &vs, false);
                    if self.button(&format!("pd:{plugin_id}:{dialog_id}:n+:{key}"), "+", None, bx + bw + vw, by, false, *value >= *max)
                        && inside
                        && fired.is_none()
                    {
                        fired = Some((key.clone(), (*value + *step).min(*max).to_string()));
                    }
                }
                LegacyItem::TextField { key, label, description, value, placeholder, max, secret } => {
                    let fid = format!("pd:{plugin_id}:{dialog_id}:tf:{key}");
                    let fy = self.option_heading(label, description, x, y, w, &label_s, &desc_s);
                    if self.focus.as_deref() != Some(fid.as_str()) {
                        self.text.insert(fid.clone(), value.clone());
                    }
                    if let Some(t) = self.text.get_mut(&fid) {
                        if t.len() > *max {
                            let mut cut = *max;
                            while cut > 0 && !t.is_char_boundary(cut) {
                                cut -= 1;
                            }
                            t.truncate(cut);
                        }
                    }
                    self.field_masked(&fid, placeholder, Rect::new(x, fy, w, 40.0), None, *secret);
                    let now = self.text.get(&fid).cloned().unwrap_or_default();
                    if self.focus.as_deref() == Some(fid.as_str()) && now != *value && fired.is_none() {
                        fired = Some((key.clone(), now));
                    }
                }
                LegacyItem::Select { key, label, description, value, choices } => {
                    let sel = choices.iter().position(|c| c.0 == *value).unwrap_or(0);
                    let fy = self.option_heading(label, description, x, y, w, &label_s, &desc_s);
                    let labels: Vec<String> = choices.iter().map(|c| c.1.clone()).collect();
                    if let Some(i) = self.dropdown(&format!("pd:{plugin_id}:{dialog_id}:sel:{key}"), labels, sel, Rect::new(x, fy, w, 40.0)) {
                        if let Some(choice) = choices.get(i).filter(|c| c.0 != *value && fired.is_none()) {
                            fired = Some((key.clone(), choice.0.clone()));
                        }
                    }
                }
                LegacyItem::Check { id, title, text, on } => {
                    let row = Rect::new(x, y, w, ih);
                    let hit = self.hit(row);
                    if hit.hover {
                        self.p.fill(row, 6.0, self.c.hover);
                    }
                    let check = Rect::new(row.x + 4.0, row.y + 7.0, 20.0, 20.0);
                    self.p.stroke(check, 5.0, 1.0, self.c.control);
                    if *on {
                        self.p.fill(check, 5.0, self.c.brand);
                        self.icon("check", check.x + 2.0, check.y + 2.0, 16.0, self.c.on_accent);
                    }
                    let cw = (w - 34.0).max(80.0);
                    self.p.text(title, row.x + 34.0, row.y + 5.0, cw, &label_s, true);
                    if !text.is_empty() {
                        let lh = self.p.layout(title, &label_s, cw, true).2.max(20.0);
                        self.p.text(text, row.x + 34.0, row.y + 5.0 + lh + 4.0, cw, &desc_s, true);
                    }
                    if hit.clicked && inside && fired.is_none() {
                        fired = Some((id.clone(), if *on { "0" } else { "1" }.into()));
                    }
                }
                LegacyItem::Row { id, title, text, button, danger, enabled } => {
                    self.p.text(title, x, y, tw, &label_s, true);
                    let lh = self.p.layout(title, &label_s, tw, true).2.max(20.0);
                    if !text.is_empty() {
                        self.p.text(text, x, y + lh + 4.0, tw, &desc_s, true);
                    }
                    if let Some(label) = button {
                        let bw = self.button_w(label, None);
                        let (bx, by) = (x + w - bw, y + (ih - 34.0) / 2.0);
                        let bid = format!("pd:{plugin_id}:{dialog_id}:row:{id}");
                        let clicked = if *danger && *enabled {
                            self.danger_button(&bid, label, bx, by)
                        } else {
                            self.button(&bid, label, None, bx, by, false, !*enabled)
                        };
                        if clicked && *enabled && inside && fired.is_none() {
                            fired = Some((id.clone(), String::new()));
                        }
                    }
                }
            }
            y += ih + 16.0;
        }
        fired
    }

    // ---- Declarative Node layout & draw ---------------------------------------------------------

    fn node_text_style(&self, style: UiTextStyle, rgb: Option<u32>) -> crate::paint::TextStyle {
        let base_col = match style {
            UiTextStyle::Muted | UiTextStyle::Label => self.c.subtle,
            _ => self.c.strong,
        };
        let col = rgb.map_or(base_col, |n| Colour::hex(&format!("{:06x}", n & 0xffffff)));
        match style {
            UiTextStyle::Heading => ts(18.0, 600, col, 22.0),
            UiTextStyle::Label => ts(12.0, 600, col, 16.0),
            UiTextStyle::Code | UiTextStyle::HighlightedCode => ts(13.0, 400, col, 18.0).mono(),
            UiTextStyle::Muted => ts(14.0, 400, col, 18.0),
            _ => ts(14.0, 400, col, 20.0),
        }
    }

    fn node_height(&self, node: &Node, w: f32) -> f32 {
        match &node.widget {
            Widget::Stack { horizontal: false, gap, .. } => {
                let g = f32::from(*gap).min(48.0);
                let sum: f32 = node.children.iter().map(|c| self.node_height(c, w)).sum();
                sum + g * node.children.len().saturating_sub(1) as f32
            }
            Widget::Stack { horizontal: true, gap, .. } => {
                if node.children.is_empty() {
                    return 0.0;
                }
                let g = f32::from(*gap).min(48.0);
                let n = node.children.len() as f32;
                let cw = ((w - g * (n - 1.0)) / n).max(40.0);
                node.children.iter().map(|c| self.node_height(c, cw)).fold(0.0_f32, f32::max)
            }
            Widget::Text { value, style, rgb } => {
                let st = self.node_text_style(*style, *rgb);
                self.p.layout(value, &st, w, true).2.max(18.0)
            }
            Widget::Toggle { label, .. } | Widget::Checkbox { label, .. } => self.switch_row_h(label, "", w).max(32.0),
            Widget::Input { multiline: true, .. } => 100.0,
            Widget::Input { multiline: false, .. } | Widget::Picker { .. } => 40.0,
            Widget::Image { height, .. } => (*height).clamp(16, 160) as f32,
            Widget::Icon(_) => 28.0,
            Widget::Badge { .. } => 26.0,
            Widget::Divider => 16.0,
            Widget::Progress { .. } | Widget::Slider { .. } => 36.0,
            Widget::Range { .. } => 84.0,
            // Button, Person, and future widgets default to standard control row height.
            _ => 34.0,
        }
    }

    fn draw_node(&mut self, plugin_id: &str, dialog_id: &str, node: &Node, r: Rect) -> Option<(u32, ExtInput)> {
        let mut out: Option<(u32, ExtInput)> = None;
        match &node.widget {
            Widget::Stack { horizontal: false, gap, .. } => {
                let g = f32::from(*gap).min(48.0);
                let mut y = r.y;
                for child in &node.children {
                    let h = self.node_height(child, r.w);
                    let ev = self.draw_node(plugin_id, dialog_id, child, Rect::new(r.x, y, r.w, h));
                    if out.is_none() {
                        out = ev;
                    }
                    y += h + g;
                }
            }
            Widget::Stack { horizontal: true, gap, .. } => {
                if node.children.is_empty() {
                    return None;
                }
                let g = f32::from(*gap).min(48.0);
                let n = node.children.len() as f32;
                let cw = ((r.w - g * (n - 1.0)) / n).max(40.0);
                let mut x = r.x;
                for child in &node.children {
                    let h = self.node_height(child, cw);
                    let ev = self.draw_node(plugin_id, dialog_id, child, Rect::new(x, r.y, cw, h));
                    if out.is_none() {
                        out = ev;
                    }
                    x += cw + g;
                }
            }
            _ => {
                let fid = format!("pd:{plugin_id}:{dialog_id}:n:{}", node.tag);
                if let Some(input) = self.draw_dialog_widget(&fid, &node.widget, r) {
                    out = Some((node.tag, input));
                }
            }
        }
        out
    }

    fn draw_dialog_widget(&mut self, id: &str, widget: &Widget, r: Rect) -> Option<ExtInput> {
        let colour = |rgb: Option<u32>, fallback| rgb.map_or(fallback, |n| Colour::hex(&format!("{:06x}", n & 0xffffff)));
        match widget {
            Widget::Person(person) => {
                if r.bottom() > self.view.y && r.y < self.view.bottom() {
                    if let Ok((_, Some(hover))) = self.person(person, r, self.mouse) {
                        self.mark_hover = Some(hover);
                    }
                }
            }
            Widget::Icon(image) | Widget::Image { image, .. } => {
                if r.bottom() <= self.view.y || r.y >= self.view.bottom() {
                    return None;
                }
                let size = match widget {
                    Widget::Image { width, .. } => *width as f32,
                    _ => 24.0,
                }
                .min(r.w)
                .min(r.h);
                let static_img = match image {
                    Image::Frames { svgs, .. } => Image::Svg(svgs.first()?.clone()),
                    other => other.clone(),
                };
                let glyph = Glyph { image: static_img, argb: None, fallback: None };
                if let Some(mark) = crate::plugins::people::Mark::glyph(&glyph, "") {
                    let _ = crate::ui::people::draw_icon(self, &mark, Rect::new(r.x, r.y + (r.h - size) * 0.5, size, size));
                }
            }
            Widget::Text { value, style, rgb } => {
                let st = self.node_text_style(*style, *rgb);
                self.p.text(value, r.x, r.y, r.w, &st, true);
            }
            Widget::Badge { text, rgb } => {
                let style = ts(13.0, 600, self.c.strong, 18.0);
                let w = (self.p.measure(text, &style) + 16.0).min(r.w);
                self.p.fill(Rect::new(r.x, r.y, w, 26.0), 6.0, colour(*rgb, self.c.emphasis));
                self.p.text(text, r.x + 8.0, r.y + 4.0, (w - 16.0).max(0.0), &style, false);
            }
            Widget::Button { style, label, disabled, active, .. } => {
                let hit = if *style == ButtonStyle::Danger && !disabled {
                    self.danger_button(id, label, r.x, r.y)
                } else {
                    self.button(id, label, None, r.x, r.y, *active || *style == ButtonStyle::Primary, *disabled)
                };
                return hit.then_some(ExtInput::Press);
            }
            Widget::Input { value, placeholder, search, multiline } => {
                let fid = if *multiline { format!("lines:{id}") } else { id.to_owned() };
                let editing = self.focus.as_deref() == Some(fid.as_str());
                if !editing {
                    self.text.insert(fid.clone(), value.clone());
                }
                if *multiline {
                    if self.hit(r).clicked {
                        self.focus = Some(fid.clone());
                    }
                    if self.focus.as_deref() == Some(fid.as_str()) {
                        self.focus_rect = Some(r);
                    }
                    self.p.fill(r, 8.0, self.c.input);
                    self.p.stroke(r, 8.0, 1.0, if editing { self.c.focus } else { self.c.control });
                    let text = self.text.get(&fid).map_or("", String::as_str);
                    let area = Rect::new(r.x + 10.0, r.y + 10.0, (r.w - 20.0).max(1.0), (r.h - 20.0).max(1.0));
                    let style = ts(15.0, 400, if text.is_empty() { self.c.muted } else { self.c.strong }, 20.0);
                    let shown = if text.is_empty() { placeholder.as_str() } else { text };
                    let h = self.p.layout(shown, &style, area.w, true).2;
                    self.p.clip(area);
                    self.p.text(shown, area.x, area.y - if editing { (h - area.h).max(0.0) } else { 0.0 }, area.w, &style, true);
                    self.p.unclip();
                } else {
                    self.field(&fid, placeholder, r, (*search).then_some("search"));
                }
                let text = self.text.get(&fid)?;
                let changed = editing && text != value && text.len() <= 16384;
                if !multiline && editing && self.input.chars.contains(&'\r') {
                    return Some(ExtInput::Submit(text.clone()));
                }
                if !self.input.chars.is_empty() || self.released {
                    return changed.then(|| ExtInput::Input(text.clone()));
                }
            }
            Widget::Toggle { label, on } | Widget::Checkbox { label, checked: on } => {
                return self.general_switch_row(id, label, "", *on, r.x, r.y, r.w).1.then_some(ExtInput::Toggled(!on));
            }
            Widget::Divider => {
                self.p.fill(Rect::new(r.x, r.y + r.h * 0.5, r.w, 1.0), 0.0, self.c.divider);
            }
            Widget::Picker { choices, selected, .. } => {
                let sel = choices.iter().position(|(k, _)| selected.as_ref() == Some(k)).unwrap_or(0);
                let idx = self.dropdown(id, choices.iter().map(|(_, label)| label.clone()).collect(), sel, r)?;
                return Some(ExtInput::Selected(choices.get(idx)?.0.clone()));
            }
            Widget::Progress { value, label } => {
                self.p.text(label, r.x, r.y, r.w, &ts(14.0, 500, self.c.strong, 20.0), false);
                self.p.fill(Rect::new(r.x, r.y + 24.0, r.w, 6.0), 3.0, self.c.control);
                self.p.fill(Rect::new(r.x, r.y + 24.0, r.w * value.clamp(0.0, 1.0), 6.0), 3.0, self.c.brand);
            }
            Widget::Slider { scale, value, .. } => {
                return self.dialog_slider(scale, *value, r).map(ExtInput::Slider);
            }
            Widget::Range { scale, low, high } => {
                if let Some(v) = self.dialog_slider(scale, *low, Rect::new(r.x, r.y, r.w, 36.0)) {
                    return Some(ExtInput::Range(v.min(*high), *high));
                }
                let v = self.dialog_slider(scale, *high, Rect::new(r.x, r.y + 44.0, r.w, 36.0))?;
                return Some(ExtInput::Range(*low, v.max(*low)));
            }
            _ => {}
        }
        None
    }

    fn dialog_slider(&mut self, scale: &Scale, value: f64, r: Rect) -> Option<f64> {
        let bar = Rect::new(r.x + 6.0, r.y + 16.0, (r.w - 94.0).max(1.0), 5.0);
        let fill = bar.w * scale_fraction(scale, value);
        self.p.fill(bar, 2.5, self.c.control);
        self.p.fill(Rect::new(bar.x, bar.y, fill, bar.h), 2.5, self.c.brand);
        self.p.circle(bar.x + fill, bar.y + 2.5, 6.0, self.c.strong);
        let label = format!("{value:.4}");
        self.p.text(
            label.trim_end_matches('0').trim_end_matches('.'),
            bar.right() + 16.0,
            r.y + 8.0,
            70.0,
            &ts(14.0, 500, self.c.strong, 20.0),
            false,
        );
        let hit = self.hit(Rect::new(r.x, r.y, bar.w + 12.0, 36.0));
        if !hit.clicked && !hit.down {
            return None;
        }
        let next = scale_snap(scale, (self.mouse?.0 - bar.x) / bar.w);
        (next != value && scale.contains(next)).then_some(next)
    }
}
