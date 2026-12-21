//! Extra controls in the existing plugin dialog. The plugin owns its view state.
use super::{ts, Colour, Rect, Ui};
use crate::plugins::{services, UiItem};
use evi_plugin::extensions::{
    commands::{Command, Outcome, Shape},
    settings::{Control, Field},
    ui::{ButtonStyle, Image, Scale, Shortcut, TextStyle, Widget},
    Input,
};
use serde_json::{json, Value};

use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct ImageClock {
    start: Option<Instant>,
    deadline: Option<Instant>,
}
impl ImageClock {
    fn frame(&mut self, image: &Image, now: Instant) -> Option<Image> {
        let Image::Frames { svgs, frame_ms } = image else {
            return Some(image.clone());
        };
        if svgs.len() <= 1 {
            return svgs.first().cloned().map(Image::Svg);
        }
        let elapsed = now
            .duration_since(*self.start.get_or_insert(now))
            .as_millis();
        let period = u128::from((*frame_ms).max(16));
        let next = now + Duration::from_millis((period - elapsed % period) as u64);
        self.deadline = Some(self.deadline.map_or(next, |d| d.min(next)));
        let index = (elapsed / period) % svgs.len() as u128;
        Some(Image::Svg(svgs[index as usize].clone()))
    }
    // Only images drawn on the next pass get to set another deadline.
    fn wait(&mut self, now: Instant) -> Option<Duration> {
        self.deadline
            .take()
            .map(|at| at.saturating_duration_since(now))
    }
}
impl Ui {
    pub(crate) fn image_wait(&mut self) -> Option<Duration> {
        self.image_clock.wait(Instant::now())
    }
}

#[test]
fn panel_images_share_the_earliest_deadline_and_skip_late_frames() {
    let mut clock = ImageClock::default();
    let now = Instant::now();
    let sequence = |frame_ms| Image::Frames {
        svgs: vec!["a".into(), "b".into(), "c".into()],
        frame_ms,
    };
    let first = sequence(100);
    assert_eq!(clock.frame(&first, now), Some(Image::Svg("a".into())));
    clock.frame(&sequence(1), now);
    clock.frame(&sequence(400), now);
    assert_eq!(clock.wait(now), Some(Duration::from_millis(16)));
    assert_eq!(clock.wait(now), None);
    let later = now + Duration::from_millis(525);
    assert_eq!(clock.frame(&first, later), Some(Image::Svg("c".into())));
    assert_eq!(clock.wait(later), Some(Duration::from_millis(75)));
    clock.frame(
        &Image::Frames {
            svgs: vec!["one".into()],
            frame_ms: 20,
        },
        later,
    );
    assert_eq!(clock.wait(later), None);
}

fn fraction(scale: &Scale, n: f64) -> f32 {
    ((n - scale.min) / (scale.max - scale.min)).clamp(0., 1.) as f32
}
fn snap(scale: &Scale, t: f32) -> f64 {
    let n = (t.clamp(0., 1.) as f64) * (scale.max - scale.min);
    (scale.min + (n / scale.step).round() * scale.step).clamp(scale.min, scale.max)
}

fn shortcut(text: &str) -> Option<Shortcut> {
    let mut keys = text.split('+').map(str::trim);
    let mut value = Shortcut {
        key: keys.next_back()?.into(),
        ctrl: false,
        alt: false,
        shift: false,
    };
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
    format!(
        "{}{}{}{}",
        if s.ctrl { "Ctrl+" } else { "" },
        if s.alt { "Alt+" } else { "" },
        if s.shift { "Shift+" } else { "" },
        s.key
    )
}
pub(super) struct Hints {
    field: String,
    text: String,
    items: Vec<(String, String)>,
}
impl Ui {
    pub(super) fn extension_height(&self, item: &UiItem, w: f32) -> f32 {
        let heading = |title: &str, desc: &str| {
            let h = self
                .p
                .layout(title, &ts(16., 500, self.c.strong, 20.), w, true)
                .2
                .max(20.);
            h + 8.
                + if desc.is_empty() {
                    0.
                } else {
                    4. + self
                        .p
                        .layout(desc, &ts(14., 400, self.c.subtle, 18.), w, true)
                        .2
                }
        };
        match item {
            UiItem::Field(f) => {
                heading(&f.title, &f.description)
                    + match &f.control {
                        Control::MultiSelect { choices, .. } => choices.len() as f32 * 36.,
                        Control::Multiline(_) => 100.,
                        _ => 40.,
                    }
            }
            UiItem::Viewer(v) => {
                if v.pixels.is_some() {
                    328.
                } else {
                    68.
                }
            }
            UiItem::Review(p) => heading(&p.title, &p.body) + (p.choices.len() + 1) as f32 * 40.,
            UiItem::Command(c) => heading(&c.name, &c.description) + 92.,
            UiItem::Widget { widget, .. } => match widget {
                Widget::Text { value, .. } => {
                    self.p
                        .layout(value, &ts(16., 600, self.c.strong, 20.), w, true)
                        .2
                }
                Widget::Toggle { label, .. } | Widget::Checkbox { label, .. } => {
                    self.switch_row_h(label, "", w)
                }
                Widget::Input {
                    multiline: true, ..
                } => 100.,
                Widget::Image { height, .. } => (*height).min(128) as f32,
                Widget::Range { .. } => 88.,
                _ => 40.,
            },
            _ => 0.,
        }
    }
    pub(super) fn extension_item(&mut self, id: &str, item: &UiItem, r: Rect) -> bool {
        let mouse = self.mouse;
        if !self.view.contains(self.press_at.0, self.press_at.1) && (self.down || self.released)
            || !mouse.is_some_and(|(x, y)| self.view.contains(x, y))
        {
            self.mouse = None;
        }
        let mut changed = false;
        match item {
            UiItem::Field(f) => {
                let value = self
                    .data
                    .plugin_setting(id, &f.key)
                    .cloned()
                    .unwrap_or(Value::Null);
                if let Some(next) = self
                    .rich_field(id, f, &value, r)
                    .filter(|v| v != &value && f.accepts(v))
                {
                    self.data.set_plugin_setting(id, &f.key, next);
                    changed = true;
                }
            }
            UiItem::Widget { key, node, widget } => {
                let fid = format!("ext:{id}:{key}:{node}");
                if let Some(input) = self.widget(&fid, widget, r) {
                    services::input(id, *key, *node, input);
                }
            }
            UiItem::Viewer(v) => {
                let y = if let Some(px) = &v.pixels {
                    let k = (r.w / px.width() as f32).min(280. / px.height() as f32);
                    let (w, h) = (k * px.width() as f32, k * px.height() as f32);
                    let rect = Rect::new(r.x + (r.w - w) / 2., r.y + (280. - h) / 2., w, h);
                    let _ = super::people::draw_photo(self, px, rect);
                    r.y + 288.
                } else {
                    self.heading("Loading image…", "", r)
                };
                let disabled = self.data.read_only || !self.dialog_open;
                if self.button(
                    &format!("close-image:{}", v.token),
                    "Close image",
                    None,
                    r.x,
                    y,
                    false,
                    disabled,
                ) && !disabled
                {
                    services::viewer::close(id, v.token);
                }
            }
            UiItem::Review(request) => {
                let mut y = self.heading(&request.title, &request.body, r);
                let disabled = self.data.read_only || !self.dialog_open;
                for (index, c) in request.choices.iter().enumerate() {
                    let k = format!("review:{}:{index}", request.token);
                    let clicked = if c.danger && !disabled {
                        self.danger_button(&k, &c.label, r.x, y)
                    } else {
                        self.button(&k, &c.label, None, r.x, y, false, disabled)
                    };
                    if clicked && !disabled {
                        services::review::answer(id, request.token, Some(index));
                    }
                    y += 40.;
                }
                if self.button("review-cancel", "Cancel", None, r.x, y, false, disabled)
                    && !disabled
                {
                    services::review::answer(id, request.token, None);
                }
            }
            UiItem::Command(command) => self.local_command(id, command, r),
            _ => (),
        }
        self.mouse = mouse;
        changed
    }
    fn heading(&mut self, title: &str, desc: &str, r: Rect) -> f32 {
        self.option_heading(
            title,
            desc,
            r.x,
            r.y,
            r.w,
            &ts(16., 500, self.c.strong, 20.),
            &ts(14., 400, self.c.subtle, 18.),
        )
    }
    fn local_command(&mut self, id: &str, cmd: &Command, r: Rect) {
        let y = self.heading(&cmd.name, &cmd.description, r);
        let fid = format!("cmd:{id}:{}", cmd.name);
        let reply = format!("out:{fid}");
        let hint = match cmd.shape {
            Shape::Raw => "Arguments",
            Shape::Branches(_) => "subcommand name=value",
            _ => "name=value",
        };
        let w = self.button_w("Run", None);
        self.field(&fid, hint, Rect::new(r.x, y, r.w - w - 8., 40.), None);
        let text = self.text.get(&fid).cloned().unwrap_or_default();
        if self.focus.as_ref() == Some(&fid)
            && !matches!(cmd.shape, Shape::Raw)
            && !self
                .command_hints
                .as_ref()
                .is_some_and(|h| h.field == fid && h.text == text)
        {
            let items = services::suggest(id, cmd, &text);
            self.command_hints = Some(Hints {
                field: fid.clone(),
                text: text.clone(),
                items,
            });
            self.text.remove(&reply);
        }
        if self.button(
            &format!("run:{fid}"),
            "Run",
            None,
            r.right() - w,
            y + 3.,
            true,
            false,
        ) {
            let value = self.text.get(&fid).map_or("", String::as_str);
            let result = match services::run(id, cmd, value) {
                Ok(Outcome::Reply(text)) => text,
                Ok(Outcome::Draft(text)) => format!("Draft: {text}"),
                Err(e) => e,
            };
            self.text.insert(reply.clone(), result);
        }
        if let Some(hints) = self.command_hints.as_ref().filter(|h| {
            h.field == fid
                && h.text == text
                && !h.items.is_empty()
                && !self.text.contains_key(&reply)
        }) {
            let labels = hints.items.iter().map(|(label, _)| label.clone()).collect();
            if let Some(i) = self.dropdown(
                &format!("suggest:{fid}"),
                labels,
                0,
                Rect::new(r.x, y + 48., r.w, 40.),
            ) {
                if let Some((_, next)) = self.command_hints.as_ref().and_then(|h| h.items.get(i)) {
                    self.text.insert(fid.clone(), next.clone());
                    self.focus = Some(fid);
                }
            }
        } else if let Some(output) = self.text.get(&reply) {
            self.p.text_lines(
                output,
                r.x,
                y + 48.,
                r.w,
                &ts(14., 400, self.c.default, 18.),
                2,
            );
        }
    }
    fn edit_value(
        &mut self,
        id: &str,
        initial: &str,
        hint: &str,
        multiline: bool,
        r: Rect,
    ) -> Option<String> {
        let fid = if multiline {
            format!("lines:{id}")
        } else {
            id.to_owned()
        };
        let editing = self.focus.as_ref() == Some(&fid);
        if !editing {
            self.text.insert(fid.clone(), initial.into());
        }
        if multiline {
            if self.hit(r).clicked {
                self.focus = Some(fid.clone());
            }
            if self.focus.as_ref() == Some(&fid) {
                self.focus_rect = Some(r);
            }
            self.p.fill(r, 8., self.c.input);
            self.p.stroke(
                r,
                8.,
                1.,
                if editing {
                    self.c.focus
                } else {
                    self.c.control
                },
            );
            let text = self.text.get(&fid).map_or("", String::as_str);
            let area = Rect::new(r.x + 10., r.y + 10., r.w - 20., r.h - 20.);
            let style = ts(
                15.,
                400,
                if text.is_empty() {
                    self.c.muted
                } else {
                    self.c.strong
                },
                20.,
            );
            let shown = if text.is_empty() { hint } else { text };
            let h = self.p.layout(shown, &style, area.w, true).2;
            self.p.clip(area);
            self.p.text(
                shown,
                area.x,
                area.y - if editing { (h - area.h).max(0.) } else { 0. },
                area.w,
                &style,
                true,
            );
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
        self.p
            .fill(Rect::new(bar.x, bar.y, fill, bar.h), 2.5, self.c.brand);
        self.p.circle(bar.x + fill, bar.y + 2.5, 6., self.c.strong);
        let label = format!("{value:.4}");
        self.p.text(
            label.trim_end_matches('0').trim_end_matches('.'),
            bar.right() + 16.,
            r.y + 8.,
            70.,
            &ts(14., 500, self.c.strong, 20.),
            false,
        );
        let hit = self.hit(Rect::new(r.x, r.y, bar.w + 12., 36.));
        if !hit.clicked && !hit.down {
            return None;
        }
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
                let mut values = current
                    .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
                    .unwrap_or_else(|| default.clone());
                for (i, (k, label)) in choices.iter().enumerate() {
                    let on = values.contains(k);
                    let row = Rect::new(r.x, y + 36. * i as f32, r.w, 34.);
                    let hit = self.hit(row);
                    if hit.hover {
                        self.p.fill(row, 6., self.c.hover);
                    }
                    let check = Rect::new(row.x + 4., row.y + 7., 20., 20.);
                    self.p.stroke(check, 5., 1., self.c.control);
                    if on {
                        self.p.fill(check, 5., self.c.brand);
                        self.icon("check", check.x + 2., check.y + 2., 16., self.c.on_accent);
                    }
                    self.p.text(
                        label,
                        row.x + 34.,
                        row.y + 7.,
                        row.w - 40.,
                        &ts(15., 500, self.c.strong, 20.),
                        false,
                    );
                    if hit.clicked {
                        if on {
                            values.retain(|s| s != k);
                        } else {
                            values.push(k.clone());
                        }
                        return Some(json!(values));
                    }
                }
                None
            }
            Control::Slider { default, scale } => self
                .slider(
                    scale,
                    current.and_then(Value::as_f64).unwrap_or(*default),
                    field,
                )
                .map(|n| json!(n)),
            Control::Colour(s) => {
                let colour = current.and_then(Value::as_str).unwrap_or(s);
                self.p.fill(
                    Rect::new(field.right() - 36., y + 2., 36., 36.),
                    8.,
                    Colour::hex(colour),
                );
                field.w -= 48.;
                self.edit_value(&key, colour, "#rrggbb", false, field)
                    .map(Value::String)
            }
            Control::Number(n) => {
                let initial = current.and_then(Value::as_f64).unwrap_or(*n).to_string();
                self.edit_value(&key, &initial, "Number", false, field)?
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map(|n| json!(n))
            }
            Control::Multiline(s) => {
                field.h = 100.;
                self.edit_value(
                    &key,
                    current.and_then(Value::as_str).unwrap_or(s),
                    "",
                    true,
                    field,
                )
                .map(Value::String)
            }
            Control::Shortcut(s) => {
                let initial = current
                    .and_then(|v| serde_json::from_value::<Shortcut>(v.clone()).ok())
                    .map_or_else(|| chord(s), |s| chord(&s));
                shortcut(&self.edit_value(&key, &initial, "Ctrl+Shift+K", false, field)?)
                    .map(|s| json!(s))
            }
            _ => None,
        }
    }
    fn widget(&mut self, id: &str, widget: &Widget, r: Rect) -> Option<Input> {
        let colour = |rgb: Option<u32>, fallback| {
            rgb.map_or(fallback, |n| Colour::hex(&format!("{:06x}", n & 0xffffff)))
        };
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
                    _ => 24.,
                }
                .min(r.w)
                .min(r.h);
                let glyph = evi_plugin::extensions::ui::Glyph {
                    image: self.image_clock.frame(image, Instant::now())?,
                    argb: None,
                    fallback: None,
                };
                if let Some(mark) = crate::plugins::people::Mark::glyph(&glyph, "") {
                    let _ = super::people::draw_icon(
                        self,
                        &mark,
                        Rect::new(r.x, r.y + (r.h - size) * 0.5, size, size),
                    );
                }
            }
            Widget::Text { value, style, rgb } => {
                let col = if *style == TextStyle::Muted {
                    self.c.subtle
                } else {
                    self.c.strong
                };
                self.p.text(
                    value,
                    r.x,
                    r.y,
                    r.w,
                    &ts(
                        16.,
                        if *style == TextStyle::Heading {
                            600
                        } else {
                            400
                        },
                        colour(*rgb, col),
                        20.,
                    ),
                    true,
                );
            }
            Widget::Badge { text, rgb } => {
                let style = ts(14., 600, self.c.strong, 18.);
                let w = (self.p.measure(text, &style) + 16.).min(r.w);
                self.p.fill(
                    Rect::new(r.x, r.y, w, 26.),
                    6.,
                    colour(*rgb, self.c.emphasis),
                );
                self.p
                    .text(text, r.x + 8., r.y + 4., w - 16., &style, false);
            }
            Widget::Button {
                style,
                label,
                disabled,
                active,
                ..
            } => {
                let hit = if *style == ButtonStyle::Danger && !disabled {
                    self.danger_button(id, label, r.x, r.y)
                } else {
                    self.button(
                        id,
                        label,
                        None,
                        r.x,
                        r.y,
                        *active || *style == ButtonStyle::Primary,
                        *disabled,
                    )
                };
                return hit.then_some(Input::Press);
            }
            Widget::Input {
                value,
                placeholder,
                multiline,
                ..
            } => {
                let next = self.edit_value(id, value, placeholder, *multiline, r);
                if !multiline
                    && self.focus.as_deref() == Some(id)
                    && self.input.chars.contains(&'\r')
                {
                    return Some(Input::Submit(next.unwrap_or_else(|| value.clone())));
                }
                if self.input.chars.is_empty() && !self.released {
                    return None;
                }
                return next.map(Input::Input);
            }
            Widget::Toggle { label, on } | Widget::Checkbox { label, checked: on } => {
                return self
                    .general_switch_row(id, label, "", *on, r.x, r.y, r.w)
                    .1
                    .then_some(Input::Toggled(!on))
            }
            Widget::Divider => self
                .p
                .fill(Rect::new(r.x, r.y + 18., r.w, 1.), 0., self.c.divider),
            Widget::Picker {
                choices, selected, ..
            } => {
                let sel = choices
                    .iter()
                    .position(|(k, _)| selected.as_ref() == Some(k))
                    .unwrap_or(0);
                let index = self.dropdown(
                    id,
                    choices.iter().map(|(_, label)| label.clone()).collect(),
                    sel,
                    r,
                )?;
                return Some(Input::Selected(choices.get(index)?.0.clone()));
            }
            Widget::Progress { value, label } => {
                self.p.text(
                    label,
                    r.x,
                    r.y,
                    r.w,
                    &ts(14., 500, self.c.strong, 20.),
                    false,
                );
                self.p
                    .fill(Rect::new(r.x, r.y + 26., r.w, 6.), 3., self.c.control);
                self.p
                    .fill(Rect::new(r.x, r.y + 26., r.w * value, 6.), 3., self.c.brand);
            }
            Widget::Slider { scale, value, .. } => {
                return self.slider(scale, *value, r).map(Input::Slider)
            }
            Widget::Range { scale, low, high } => {
                if let Some(v) = self.slider(scale, *low, r) {
                    return Some(Input::Range(v.min(*high), *high));
                }
                let v = self.slider(scale, *high, Rect::new(r.x, r.y + 44., r.w, 40.))?;
                return Some(Input::Range(*low, v.max(*low)));
            }
            _ => (),
        }
        None
    }
}
