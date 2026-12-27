//! Extra controls in the existing plugin dialog. The plugin owns its view state.
use super::{ts, Colour, Rect, Ui};
use crate::plugins::{services, UiItem};
use evi_plugin::extensions::{
    settings::{Control, Field},
    ui::{Image, Scale, Shortcut, Widget},
    Input,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct ImageClock { start: Option<Instant>, deadline: Option<Instant> }

impl ImageClock {
    pub(super) fn frame(&mut self, image: &Image, now: Instant) -> Option<Image> {
        let Image::Frames { svgs, frame_ms } = image else { return Some(image.clone()) };
        if svgs.len() <= 1 { return svgs.first().cloned().map(Image::Svg); }
        let elapsed = now.duration_since(*self.start.get_or_insert(now)).as_millis();
        let period = u128::from((*frame_ms).max(16));
        let next = now + Duration::from_millis((period - elapsed % period) as u64);
        self.deadline = Some(self.deadline.map_or(next, |d| d.min(next)));
        Some(Image::Svg(svgs[((elapsed / period) % svgs.len() as u128) as usize].clone()))
    }
    fn wait(&mut self, now: Instant) -> Option<Duration> {
        self.deadline.take().map(|at| at.saturating_duration_since(now))
    }
}

impl Ui {
    pub(crate) fn image_wait(&mut self) -> Option<Duration> { self.image_clock.wait(Instant::now()) }
}

#[test]
fn panel_images_share_the_earliest_deadline_and_skip_late_frames() {
    let mut clock = ImageClock::default();
    let now = Instant::now();
    let seq = |frame_ms| Image::Frames { svgs: vec!["a".into(), "b".into(), "c".into()], frame_ms };
    let first = seq(100);
    assert_eq!(clock.frame(&first, now), Some(Image::Svg("a".into())));
    clock.frame(&seq(1), now);
    clock.frame(&seq(400), now);
    assert_eq!(clock.wait(now), Some(Duration::from_millis(16)));
    assert_eq!(clock.wait(now), None);
    let later = now + Duration::from_millis(525);
    assert_eq!(clock.frame(&first, later), Some(Image::Svg("c".into())));
    assert_eq!(clock.wait(later), Some(Duration::from_millis(75)));
    clock.frame(&Image::Frames { svgs: vec!["one".into()], frame_ms: 20 }, later);
    assert_eq!(clock.wait(later), None);
}

/// Since when each of a plugin's buttons is where it is, for those drawn in the last frame
#[derive(Default)]
pub(super) struct Settled {
    last: HashMap<String, (Rect, Instant)>,
    now: HashMap<String, (Rect, Instant)>,
}

impl Settled {
    pub(super) fn next_frame(&mut self) {
        self.last = std::mem::take(&mut self.now);
    }
    /// Asked in every frame the button is drawn in: whether a click on it now was meant for it, and not for
    /// what was there before
    pub(super) fn is(&mut self, id: &str, r: Rect, now: Instant) -> bool {
        let (_, since) = self.last.get(id).copied().filter(|(at, _)| *at == r).unwrap_or((r, now));
        self.now.insert(id.into(), (r, since));
        now.duration_since(since) >= Duration::from_millis(500)
    }
}

#[test]
fn a_button_settles_where_it_stays() {
    let (start, mut settled) = (Instant::now(), Settled::default());
    let mut frame = |ms, y: Option<f32>| {
        settled.next_frame();
        y.is_some_and(|y| settled.is("a", Rect::new(0., y, 80., 34.), start + Duration::from_millis(ms)))
    };
    assert!(!frame(0, Some(10.)) && !frame(499, Some(10.)) && frame(500, Some(10.)));
    assert!(!frame(600, Some(50.)), "it moved");
    assert!(frame(1100, Some(50.)));
    assert!(!frame(1200, None) && !frame(1300, Some(50.)), "it was gone");
}

/// The question that's up, and since when
#[derive(Default)]
pub(super) struct Question(Option<(u64, Instant)>);

impl Question {
    const READ_FIRST: Duration = Duration::from_millis(600);

    fn up(&mut self, token: u64, now: Instant) {
        if self.0.is_none_or(|(t, _)| t != token) { self.0 = Some((token, now)); }
    }
    /// A click that comes too early starts the wait again: clicking on doesn't answer
    fn takes_click(&mut self, now: Instant) -> bool {
        let read = self.0.is_some_and(|(_, since)| now.duration_since(since) >= Self::READ_FIRST);
        if !read { self.0 = self.0.map(|(token, _)| (token, now)); }
        read
    }
}

#[test]
fn a_question_takes_a_click_once_it_has_been_up() {
    let mut question = Question::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    question.up(7, at(0));
    assert!(!question.takes_click(at(599)));
    question.up(7, at(700));
    assert!(!question.takes_click(at(1198)), "the early click started the wait again");
    question.up(7, at(1800));
    assert!(question.takes_click(at(1800)));
    question.up(8, at(1800));
    assert!(!question.takes_click(at(1900)), "another question");
}

fn fraction(scale: &Scale, n: f64) -> f32 { ((n - scale.min) / (scale.max - scale.min)).clamp(0., 1.) as f32 }

fn snap(scale: &Scale, t: f32) -> f64 {
    let n = (t.clamp(0., 1.) as f64) * (scale.max - scale.min);
    (scale.min + (n / scale.step).round() * scale.step).clamp(scale.min, scale.max)
}

fn shortcut(text: &str) -> Option<Shortcut> {
    let mut keys = text.split('+').map(str::trim);
    let mut value = Shortcut { key: keys.next_back()?.into(), ctrl: false, alt: false, shift: false };
    for name in keys {
        match name.to_ascii_lowercase().as_str() {
            "ctrl" => value.ctrl = true,
            "alt" => value.alt = true,
            "shift" => value.shift = true,
            _ => return None,
        }
    }
    value.valid().then_some(value)
}

fn chord(s: &Shortcut) -> String {
    format!("{}{}{}{}", if s.ctrl { "Ctrl+" } else { "" }, if s.alt { "Alt+" } else { "" }, if s.shift { "Shift+" } else { "" }, s.key)
}

impl Ui {
    pub(super) fn extension_height(&self, item: &UiItem, w: f32) -> f32 {
        let heading = |title: &str, desc: &str| {
            let h = self.p.layout(title, &ts(16., 500, self.c.strong, 20.), w, true).2.max(20.);
            h + 8. + if desc.is_empty() { 0. } else { 4. + self.p.layout(desc, &ts(14., 400, self.c.subtle, 18.), w, true).2 }
        };
        match item {
            UiItem::Field(f) => heading(&f.title, &f.description) + match &f.control {
                Control::MultiSelect { choices, .. } => choices.len() as f32 * 36.,
                Control::Multiline(_) => 100.,
                _ => 40.,
            },
            UiItem::Viewer(v) => if v.pixels.is_some() { 328. } else { 68. },
            UiItem::Review(p) => heading(&p.title, &p.body) + (p.choices.len() + 1) as f32 * 40.,
            UiItem::Widget { widget, .. } => match widget {
                Widget::Text { value, style, .. } => self.text_node_h(value, *style, w),
                Widget::Picker { style, choices, .. } => self.picker_height(*style, choices, w),
                Widget::Toggle { label, .. } | Widget::Checkbox { label, .. } => self.switch_row_h(label, "", w),
                Widget::Input { multiline: true, .. } => 100.,
                Widget::Image { height, .. } => (*height).min(128) as f32,
                Widget::Range { .. } => 88.,
                _ => 40.,
            },
            // A card or a row of Evi's own controls; a design has `panel_height`
            UiItem::Styled { root, .. } => self.node_height(root, w),
            _ => 0.,
        }
    }

    pub(super) fn extension_item(&mut self, id: &str, item: &UiItem, r: Rect) -> bool {
        let mouse = self.mouse;
        if (!self.view.contains(self.press_at.0, self.press_at.1) && (self.down || self.released))
            || !mouse.is_some_and(|(x, y)| self.view.contains(x, y))
        {
            self.mouse = None;
        }
        let mut changed = false;
        match item {
            UiItem::Field(f) => {
                let value = self.data.plugin_setting(id, &f.key).cloned().unwrap_or(Value::Null);
                if let Some(next) = self.rich_field(id, f, &value, r).filter(|v| v != &value && f.accepts(v)) {
                    self.data.set_plugin_setting(id, &f.key, next);
                    changed = true;
                }
            }
            UiItem::Widget { key, scope, node, widget } => {
                let fid = format!("ext:{id}:{key}:{node}");
                let meant = self.settled.is(&fid, r, Instant::now());
                if let Some(input) = self.widget(id, &fid, widget, r) { services::window_input(id, *scope, *key, *node, input, meant); }
            }
            UiItem::Styled { key, scope, root } => {
                // The view is in its controls' ids: another one of the plugin's can have the same tags
                if let Some((node, input, meant)) = self.draw_node(id, &format!("settings:{key}"), root, r) {
                    services::window_input(id, *scope, *key, node, input, meant);
                }
            }
            UiItem::Viewer(v) => {
                let y = if let Some(px) = &v.pixels {
                    let k = (r.w / px.width() as f32).min(280. / px.height() as f32);
                    let (w, h) = (k * px.width() as f32, k * px.height() as f32);
                    let _ = super::people::draw_photo(self, px, Rect::new(r.x + (r.w - w) / 2., r.y + (280. - h) / 2., w, h));
                    r.y + 288.
                } else {
                    self.heading("Loading image…", "", r)
                };
                let disabled = self.data.read_only || !self.dialog_open;
                if self.button(&format!("close-image:{}", v.token), "Close image", None, r.x, y, false, disabled) && !disabled {
                    services::viewer::close(id, v.token);
                }
            }
            UiItem::Review(request) => {
                let mut y = self.heading(&request.title, &request.body, r);
                let disabled = self.data.read_only || !self.dialog_open;
                self.question.up(request.token, Instant::now());
                let mut said = None;
                for (index, c) in request.choices.iter().enumerate() {
                    let k = format!("review:{}:{index}", request.token);
                    let clicked = if c.danger && !disabled { self.danger_button(&k, &c.label, r.x, y) }
                        else { self.button(&k, &c.label, None, r.x, y, false, disabled) };
                    if clicked { said = Some(Some(index)); }
                    y += 40.;
                }
                if self.button("review-cancel", "Cancel", None, r.x, y, false, disabled) { said = Some(None); }
                if let Some(choice) = said.filter(|_| !disabled && self.question.takes_click(Instant::now())) {
                    services::review::answer(id, request.token, choice);
                }
            }
            _ => (),
        }
        self.mouse = mouse;
        changed
    }

    fn heading(&mut self, title: &str, desc: &str, r: Rect) -> f32 {
        self.option_heading(title, desc, r.x, r.y, r.w, &ts(16., 500, self.c.strong, 20.), &ts(14., 400, self.c.subtle, 18.))
    }

    fn edit_value(&mut self, id: &str, initial: &str, hint: &str, multiline: bool, r: Rect) -> Option<String> {
        let fid = if multiline { format!("lines:{id}") } else { id.to_owned() };
        let editing = self.focus.as_ref() == Some(&fid);
        if !editing { self.text.insert(fid.clone(), initial.into()); }
        if multiline {
            if self.hit(r).clicked { self.focus = Some(fid.clone()); }
            if self.focus.as_ref() == Some(&fid) { self.focus_rect = Some(r); }
            self.p.fill(r, 8., self.c.input);
            self.p.stroke(r, 8., 1., if editing { self.c.focus } else { self.c.control });
            let text = self.text.get(&fid).map_or("", String::as_str);
            let area = Rect::new(r.x + 10., r.y + 10., r.w - 20., r.h - 20.);
            let style = ts(15., 400, if text.is_empty() { self.c.muted } else { self.c.strong }, 20.);
            let shown = if text.is_empty() { hint } else { text };
            let h = self.p.layout(shown, &style, area.w, true).2;
            self.p.clip(area);
            self.p.text(shown, area.x, area.y - if editing { (h - area.h).max(0.) } else { 0. }, area.w, &style, true);
            self.p.unclip();
        } else {
            self.field(&fid, hint, r, None);
        }
        let text = self.text.get(&fid)?;
        (editing && text != initial && text.len() <= 16384).then(|| text.clone())
    }

    fn slider(&mut self, scale: &Scale, value: f64, r: Rect) -> Option<f64> {
        let bar = Rect::new(r.x + 6., r.y + 16., (r.w - 94.).max(1.), 5.);
        let fill = bar.w * fraction(scale, value);
        self.p.fill(bar, 2.5, self.c.control);
        self.p.fill(Rect::new(bar.x, bar.y, fill, bar.h), 2.5, self.c.brand);
        self.p.circle(bar.x + fill, bar.y + 2.5, 6., self.c.strong);
        let label = format!("{value:.4}");
        self.p.text(label.trim_end_matches('0').trim_end_matches('.'), bar.right() + 16., r.y + 8., 70., &ts(14., 500, self.c.strong, 20.), false);
        let hit = self.hit(Rect::new(r.x, r.y, bar.w + 12., 36.));
        if !hit.clicked && !hit.down { return None; }
        let next = snap(scale, (self.mouse?.0 - bar.x) / bar.w);
        (next != value && scale.contains(next)).then_some(next)
    }

    fn rich_field(&mut self, id: &str, f: &Field, value: &Value, r: Rect) -> Option<Value> {
        let key = format!("field:{id}:{}", f.key);
        let y = self.heading(&f.title, &f.description, r);
        let mut field = Rect::new(r.x, y, r.w, 40.);
        let current = f.accepts(value).then_some(value);
        match &f.control {
            Control::MultiSelect { choices, default } => {
                let mut values = current.and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok()).unwrap_or_else(|| default.clone());
                for (i, (k, label)) in choices.iter().enumerate() {
                    let on = values.contains(k);
                    let row = Rect::new(r.x, y + 36. * i as f32, r.w, 34.);
                    let hit = self.hit(row);
                    if hit.hover { self.p.fill(row, 6., self.c.hover); }
                    let check = Rect::new(row.x + 4., row.y + 7., 20., 20.);
                    self.p.stroke(check, 5., 1., self.c.control);
                    if on {
                        self.p.fill(check, 5., self.c.brand);
                        self.icon("check", check.x + 2., check.y + 2., 16., self.c.on_accent);
                    }
                    self.p.text(label, row.x + 34., row.y + 7., row.w - 40., &ts(15., 500, self.c.strong, 20.), false);
                    if hit.clicked {
                        if on { values.retain(|s| s != k); } else { values.push(k.clone()); }
                        return Some(json!(values));
                    }
                }
                None
            }
            Control::Slider { default, scale } => self.slider(scale, current.and_then(Value::as_f64).unwrap_or(*default), field).map(|n| json!(n)),
            Control::Colour(s) => {
                let colour = current.and_then(Value::as_str).unwrap_or(s);
                self.p.fill(Rect::new(field.right() - 36., y + 2., 36., 36.), 8., Colour::hex(colour));
                field.w -= 48.;
                self.edit_value(&key, colour, "#rrggbb", false, field).map(Value::String)
            }
            Control::Number(n) => {
                let initial = current.and_then(Value::as_f64).unwrap_or(*n).to_string();
                self.edit_value(&key, &initial, "Number", false, field)?.parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| json!(n))
            }
            Control::Multiline(s) => {
                field.h = 100.;
                self.edit_value(&key, current.and_then(Value::as_str).unwrap_or(s), "", true, field).map(Value::String)
            }
            Control::Shortcut(s) => {
                let initial = current.and_then(|v| serde_json::from_value::<Shortcut>(v.clone()).ok()).map_or_else(|| chord(s), |s| chord(&s));
                shortcut(&self.edit_value(&key, &initial, "Ctrl+Shift+K", false, field)?).map(|s| json!(s))
            }
            _ => None,
        }
    }

    fn widget(&mut self, plugin: &str, id: &str, widget: &Widget, r: Rect) -> Option<Input> {
        let colour = |rgb: Option<u32>, fallback| rgb.map_or(fallback, |n| Colour::hex(&format!("{:06x}", n & 0xffffff)));
        match widget {
            Widget::Person(person) => {
                if r.bottom() > self.view.y && r.y < self.view.bottom() {
                    if let Ok((_, Some(hover))) = self.person(person, r, self.mouse) { self.mark_hover = Some(hover); }
                }
            }
            Widget::Icon(image) | Widget::Image { image, .. } => {
                if r.bottom() <= self.view.y || r.y >= self.view.bottom() { return None; }
                if let Image::Url(url) = image {
                    self.picture(plugin, url, widget, r);
                    return None;
                }
                let size = match widget { Widget::Image { width, .. } => *width as f32, _ => 24. }.min(r.w).min(r.h);
                let glyph = evi_plugin::extensions::ui::Glyph { image: self.image_clock.frame(image, Instant::now())?, argb: None, fallback: None };
                if let Some(mark) = crate::plugins::people::Mark::glyph(&glyph, "") {
                    let _ = super::people::draw_icon(self, &mark, Rect::new(r.x, r.y + (r.h - size) * 0.5, size, size));
                }
            }
            Widget::Text { value, style, rgb } => {
                self.draw_text_node(value, *style, *rgb, r);
            }
            Widget::Badge { text, rgb } => {
                let style = ts(14., 600, self.c.strong, 18.);
                let w = (self.p.measure(text, &style) + 16.).min(r.w);
                self.p.fill(Rect::new(r.x, r.y, w, 26.), 6., colour(*rgb, self.c.emphasis));
                self.p.text(text, r.x + 8., r.y + 4., w - 16., &style, false);
            }
            Widget::Button { style, label, icon, disabled, active, .. } => {
                let place = Rect::new(r.x, r.y, r.w, 34.);
                return self.dialog_button(id, label, icon.as_ref(), *style, place, *active, *disabled).then_some(Input::Press);
            }
            Widget::Input { value, placeholder, multiline, .. } => {
                let next = self.edit_value(id, value, placeholder, *multiline, r);
                if !multiline && self.focus.as_deref() == Some(id) && self.input.chars.contains(&'\r') {
                    return Some(Input::Submit(next.unwrap_or_else(|| value.clone())));
                }
                if self.input.chars.is_empty() && !self.released { return None; }
                return next.map(Input::Input);
            }
            Widget::Toggle { label, on } | Widget::Checkbox { label, checked: on } => {
                return self.general_switch_row(id, label, "", *on, r.x, r.y, r.w).1.then_some(Input::Toggled(!on));
            }
            Widget::Divider => self.p.fill(Rect::new(r.x, r.y + 18., r.w, 1.), 0., self.c.divider),
            Widget::Picker { style, choices, selected } => {
                return self.draw_picker(id, *style, choices, selected.as_ref(), r).map(Input::Selected);
            }
            Widget::Progress { value, label } => {
                self.p.text(label, r.x, r.y, r.w, &ts(14., 500, self.c.strong, 20.), false);
                self.p.fill(Rect::new(r.x, r.y + 26., r.w, 6.), 3., self.c.control);
                self.p.fill(Rect::new(r.x, r.y + 26., r.w * value, 6.), 3., self.c.brand);
            }
            Widget::Slider { scale, value, .. } => return self.slider(scale, *value, r).map(Input::Slider),
            Widget::Range { scale, low, high } => {
                if let Some(v) = self.slider(scale, *low, r) { return Some(Input::Range(v.min(*high), *high)); }
                let v = self.slider(scale, *high, Rect::new(r.x, r.y + 44., r.w, 40.))?;
                return Some(Input::Range(*low, v.max(*low)));
            }
            _ => (),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::window_tests::bare;
    use evi_plugin::extensions::ui::{Node, TextStyle};
    use std::num::NonZeroU64;
    use std::sync::Arc;

    #[test]
    fn a_text_in_settings_is_as_high_as_in_a_card() {
        let Some((_canvas, ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
        let text = |style, value: &str| Widget::Text { value: value.into(), style, rgb: None };
        let height = |widget: Widget, w| ui.extension_height(&UiItem::Widget { key: NonZeroU64::MIN, scope: 1, node: 1, widget }, w);
        let long = "Words that take more than one line where there is this little room for them";
        assert_eq!(height(text(TextStyle::Title, "Title"), 400.), 20.);
        assert_eq!(height(text(TextStyle::Title, long), 100.), 20., "one line, cut off");
        assert_eq!(height(text(TextStyle::Caption, "Caption"), 400.), 18.);
        let wrapped = height(text(TextStyle::Caption, long), 100.);
        assert!(wrapped >= 36. && wrapped % 18. == 0., "{wrapped}");
        assert_eq!(height(text(TextStyle::Heading, "Heading"), 400.), 22.);
        for style in [TextStyle::Body, TextStyle::Muted, TextStyle::Heading, TextStyle::Label, TextStyle::Code, TextStyle::Title, TextStyle::Caption] {
            assert_eq!(height(text(style, long), 150.), ui.node_height(&Node::new(1, text(style, long)), 150.), "{style:?}");
        }
    }

    #[test]
    fn views_with_the_same_tags_have_controls_of_their_own() {
        let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
        let input = Node::new(3, Widget::Input { value: String::new(), placeholder: String::new(), search: false, multiline: false });
        let select = Node::new(4, Widget::Picker {
            style: evi_plugin::extensions::ui::Picker::Select, choices: vec![("a".into(), "A".into()), ("b".into(), "B".into())], selected: None,
        });
        let root = Arc::new(Node { children: vec![input, select], ..Node::new(0, Widget::Card { gap: 8 }) });
        let item = |key| UiItem::Styled { key: NonZeroU64::new(key).unwrap(), scope: 1, root: root.clone() };
        let place = |n: usize| Rect::new(0., 200. * n as f32, 300., 112.);
        let mut click = |x: f32, y: f32| {
            unsafe { ui.painter().begin_surface(&canvas.surface, 96.).unwrap() };
            ui.view = Rect::new(0., 0., 800., 600.);
            (ui.mouse, ui.press_at, ui.released) = (Some((x, y)), (x, y), true);
            for n in 0..2 { ui.extension_item("p", &item(n as u64 + 1), place(n)); }
            unsafe { ui.painter().end().unwrap() };
            (ui.focus.clone(), ui.menu.as_ref().map(|m| (m.id.clone(), m.anchor.y)))
        };
        let first = click(50., 30.).0.expect("the first view's field");
        let second = click(50., 230.).0.expect("the second view's field");
        assert_ne!(first, second);
        let (one, y) = click(50., 80.).1.expect("the first view's list");
        assert_eq!(y, 60., "only the first view's list is open");
        let (two, y) = click(50., 280.).1.expect("the second view's list");
        assert!(one != two && y == 260.);
    }
}
