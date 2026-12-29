//! What a plugin draws over the chat with.

use std::ffi::c_void;

use evi_plugin::{Colour as PColour, RawCanvas, RawMessage, Rect as PRect, Str, TextStyle as PStyle};

use super::{called, try_snapshot, ChatMessage};
use crate::paint::{self, Colour, Rect};
use crate::ui::{ts, Ui};

fn pr(r: Rect) -> PRect {
    PRect::new(r.x, r.y, r.w, r.h)
}
fn er(r: PRect) -> Rect {
    Rect::new(r.x, r.y, r.w, r.h)
}

/// Lets each plugin draw over the chat
pub fn draw_chat(ui: &mut Ui, messages: &[ChatMessage], clip: Rect, mouse: Option<(f32, f32)>) {
    let Some(g) = try_snapshot() else { return };
    if g.is_empty() {
        return;
    }
    let raw: Vec<RawMessage> = messages
        .iter()
        .map(|m| RawMessage {
            id: Str::new(&m.id),
            row: pr(m.row),
            has_content: m.content.is_some(),
            content: m.content.as_ref().map_or(PRect::default(), |c| pr(c.0)),
            text: m.content.as_ref().map_or(Str::new(""), |c| Str::new(&c.1)),
        })
        .collect();
    let (has, mx, my) = mouse.map_or((false, 0.0, 0.0), |(x, y)| (true, x, y));
    for l in &g {
        let Some((_call, vt)) = l.enter() else { continue };
        let mut cx = CanvasCtx { ui: &mut *ui, plugin: &l.id };
        let canvas = RawCanvas {
            ctx: &mut cx as *mut CanvasCtx as *mut c_void,
            fill: c_fill,
            stroke: c_stroke,
            text: c_text,
            measure: c_measure,
            text_end: c_text_end,
            colour: c_colour,
            ease: c_ease,
            clip: c_clip,
            unclip: c_unclip,
            push_layer: c_push,
            pop_layer: c_pop,
        };
        called(vt, "chat drawing", || unsafe { ((*vt).draw_chat)((*vt).state, &canvas, raw.as_ptr(), raw.len(), pr(clip), has, mx, my) });
    }
}

struct CanvasCtx<'a> {
    ui: &'a mut Ui,
    plugin: &'a str,
}

unsafe fn cx<'a>(c: *mut c_void) -> &'a mut CanvasCtx<'a> {
    &mut *(c as *mut CanvasCtx)
}

fn style(s: &PStyle) -> crate::paint::TextStyle {
    let t = ts(s.size, s.weight.clamp(100, 900) as u16, Colour(s.colour.0), s.line_height);
    if s.mono {
        t.mono()
    } else {
        t
    }
}

unsafe extern "C" fn c_fill(c: *mut c_void, r: PRect, radius: f32, col: PColour) {
    cx(c).ui.p.fill(er(r), radius, Colour(col.0));
}
unsafe extern "C" fn c_stroke(c: *mut c_void, r: PRect, radius: f32, width: f32, col: PColour) {
    cx(c).ui.p.stroke(er(r), radius, width, Colour(col.0));
}
unsafe extern "C" fn c_text(c: *mut c_void, s: Str, x: f32, y: f32, w: f32, st: *const PStyle, wrap: bool) -> f32 {
    cx(c).ui.p.text(s.get(), x, y, w, &style(&*st), wrap).1
}
unsafe extern "C" fn c_measure(c: *mut c_void, s: Str, st: *const PStyle, wrap: f32, ow: *mut f32, oh: *mut f32) {
    let (_, w, h) = cx(c).ui.p.layout(s.get(), &style(&*st), if wrap > 0.0 { wrap } else { 100_000.0 }, wrap > 0.0);
    *ow = w;
    *oh = h;
}
unsafe extern "C" fn c_text_end(c: *mut c_void, s: Str, st: *const PStyle, width: f32, ox: *mut f32, oy: *mut f32) {
    let text = s.get();
    let (layout, _, _) = cx(c).ui.p.layout(text, &style(&*st), width.max(1.0), true);
    let n = text.encode_utf16().count() as u32;
    let (px, _, last) = layout.caret(n.saturating_sub(1), true);
    *ox = if n == 0 { 0.0 } else { px };
    *oy = last.top;
}
unsafe extern "C" fn c_colour(c: *mut c_void, name: Str) -> PColour {
    let k = &cx(c).ui.c;
    let col = match name.get() {
        "strong" => k.strong,
        "muted" => k.muted,
        "subtle" => k.subtle,
        "critical" => k.critical,
        "danger" => k.danger,
        "positive" => k.positive,
        "warning" => k.warning,
        "brand" => k.brand,
        "pane" => k.pane,
        "popout" => k.popout,
        "popout_border" => k.popout_border,
        "hover" => k.hover,
        "divider" => k.divider,
        _ => k.default,
    };
    PColour(col.0)
}
unsafe extern "C" fn c_ease(c: *mut c_void, key: Str, target: f32, secs: f32) -> f32 {
    let x = cx(c);
    let key = format!("plugin:{}:{}", x.plugin, key.get());
    x.ui.ease(&key, target, secs)
}
unsafe extern "C" fn c_clip(c: *mut c_void, r: PRect) {
    cx(c).ui.p.clip(er(r));
}
unsafe extern "C" fn c_unclip(c: *mut c_void) {
    cx(c).ui.p.unclip();
}
unsafe extern "C" fn c_push(c: *mut c_void, b: PRect, opacity: f32, scale: f32, ox: f32, oy: f32) {
    let ui = &mut *cx(c).ui;
    let s = scale;
    ui.p.set_transform(&paint::scaled(s, ox, oy));
    ui.p.push_layer(er(b), opacity.clamp(0.0, 1.0));
}
unsafe extern "C" fn c_pop(c: *mut c_void) {
    let ui = &mut *cx(c).ui;
    ui.p.pop_layer();
    ui.p.set_transform(&paint::IDENTITY);
}
