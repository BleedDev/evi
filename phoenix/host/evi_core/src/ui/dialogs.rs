//! Build-independent host modal dialog engine backing:
//! - Legacy `Evi::show()` / `Evi::hide()` (`Host::show`, `Vtable::{dialog, input}` guarded by `covers()`)
//! - Declarative `Resource::View { at: Mount::Dialog { id }, root }` (opened via `Evi::show(id)`)
//! - Command `Outcome::View { title, root }`
//!
//! Rendered inside Evi's existing DirectComposition modal overlay (`ui.rs` + `render.rs`).

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::num::NonZeroU64;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    LazyLock, Mutex,
};

use evi_plugin::extensions::{
    ui::{Align, ButtonStyle, Glyph, Image, Node, Picker, Scale, TextStyle as UiTextStyle, Widget},
    Input as ExtInput,
};
use evi_plugin::{covers, Str, Vtable, LABEL_SEP};
use windows::Foundation::Numerics::Matrix3x2;

use super::{ts, Colour, Rect, Resp, Ui};

const MAX_DIALOG_ID: usize = 64;
const MAX_TITLE_LEN: usize = 256;
const MAX_LEGACY_LINES: usize = 256;
const MAX_LEGACY_LINE_BYTES: usize = 16 * 1024;
const MAX_LEGACY_ITEMS: usize = 128;
const MAX_LEGACY_BUTTONS: usize = 8;
/// Between a `Widget::Card`'s edge and what's in it
const CARD_PAD: f32 = 12.0;

/// One parsed item in a legacy `Plugin::dialog` modal.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum LegacyItem {
    Text(String),
    Switch {
        key: String,
        label: String,
        description: String,
        on: bool,
    },
    Number {
        key: String,
        label: String,
        description: String,
        value: i64,
        min: i64,
        max: i64,
        step: i64,
    },
    TextField {
        key: String,
        label: String,
        description: String,
        value: String,
        placeholder: String,
        max: usize,
        secret: bool,
    },
    Select {
        key: String,
        label: String,
        description: String,
        value: String,
        choices: Vec<(String, String)>,
    },
    Check {
        id: String,
        title: String,
        text: String,
        on: bool,
    },
    Row {
        id: String,
        title: String,
        text: String,
        button: Option<String>,
        danger: bool,
        enabled: bool,
    },
}

/// One footer button in a legacy `Plugin::dialog` modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LegacyButton {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) danger: bool,
    pub(crate) primary: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DialogKind {
    /// Queued by `Evi::show(id)` without re-entering the plugin synchronously;
    /// resolved on the render thread from `Mount::Dialog` or `Vtable::dialog`.
    Pending,
    Legacy {
        items: Vec<LegacyItem>,
        buttons: Vec<LegacyButton>,
    },
    Node {
        root: Node,
        mount: Option<(u64, NonZeroU64)>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DialogState {
    pub(crate) plugin_id: String,
    pub(crate) dialog_id: String,
    pub(crate) title: String,
    pub(crate) kind: DialogKind,
}

static ACTIVE: LazyLock<Mutex<Option<DialogState>>> = LazyLock::new(Default::default);
static GENERATION: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
pub(crate) static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(Default::default);

fn bump_generation() -> u64 {
    GENERATION.fetch_add(1, Ordering::AcqRel) + 1
}

fn valid_dialog_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_DIALOG_ID && !id.chars().any(char::is_control)
}

type StackKey = (String, NonZeroU64, u64, u32);
static SETTINGS_STACKS: LazyLock<Mutex<HashMap<StackKey, Node>>> = LazyLock::new(Default::default);

pub(crate) fn clear_settings_stacks(plugin_id: &str) {
    if let Ok(mut guard) = SETTINGS_STACKS.lock() {
        guard.retain(|(id, ..), _| id != plugin_id);
    }
}

pub(crate) fn put_settings_stack(plugin_id: &str, key: NonZeroU64, scope: u64, node: Node) {
    if let Ok(mut guard) = SETTINGS_STACKS.lock() {
        guard.insert((plugin_id.to_string(), key, scope, node.tag), node);
    }
}

pub(crate) fn settings_stack(plugin_id: &str, key: NonZeroU64, scope: u64, tag: u32) -> Option<Node> {
    SETTINGS_STACKS.lock().ok()?.get(&(plugin_id.to_string(), key, scope, tag)).cloned()
}

fn humanize_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_uppercase()) {
        return trimmed.to_string();
    }
    let parts: Vec<String> = trimmed
        .split(['-', '_', '.'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect();
    if parts.is_empty() {
        trimmed.to_string()
    } else {
        parts.join(" ")
    }
}

fn sanitize_title(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TITLE_LEN)
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        humanize_title(fallback)
    } else {
        humanize_title(trimmed)
    }
}

/// Whether any plugin modal dialog is currently active.
pub(crate) fn is_open() -> bool {
    ACTIVE.lock().is_ok_and(|g| g.is_some())
}

/// Monotonic generation counter bumped whenever the active plugin dialog changes.
pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Snapshot of the currently active plugin dialog, if any.
#[cfg(test)]
pub(crate) fn active() -> Option<DialogState> {
    ACTIVE.lock().ok().and_then(|g| g.clone())
}

/// Host backing for `Evi::show(id)` (`open = true`) and `Evi::hide(id)` (`open = false`).
///
/// Opening queues `DialogKind::Pending` and wakes the renderer rather than calling back into
/// `Vtable::dialog` synchronously, avoiding deadlocks if the plugin holds its own mutex or if
/// `LOADED` is read-locked on the caller thread.
pub(crate) fn show(plugin_id: &str, dialog_id: &str, open: bool) -> bool {
    if plugin_id.is_empty() || !valid_dialog_id(dialog_id) {
        return false;
    }
    let Ok(mut guard) = ACTIVE.lock() else { return false };
    if !open {
        let matched = guard
            .as_ref()
            .is_some_and(|d| d.plugin_id == plugin_id && d.dialog_id == dialog_id);
        if matched {
            *guard = None;
            bump_generation();
            drop(guard);
            crate::render::wake();
        }
        return matched;
    }
    *guard = Some(DialogState {
        plugin_id: plugin_id.to_string(),
        dialog_id: dialog_id.to_string(),
        title: sanitize_title(dialog_id, plugin_id),
        kind: DialogKind::Pending,
    });
    bump_generation();
    drop(guard);
    crate::render::wake();
    true
}

/// Immediately opens (or replaces) a legacy dialog from pre-fetched `Dialog::lines()`.
#[cfg(test)]
pub(crate) fn open_legacy(plugin_id: &str, dialog_id: &str, lines: &[String]) -> bool {
    if plugin_id.is_empty() || !valid_dialog_id(dialog_id) {
        return false;
    }
    let Some((title, items, buttons)) = parse_legacy(lines) else {
        let _ = show(plugin_id, dialog_id, false);
        return false;
    };
    let Ok(mut guard) = ACTIVE.lock() else { return false };
    *guard = Some(DialogState {
        plugin_id: plugin_id.to_string(),
        dialog_id: dialog_id.to_string(),
        title: sanitize_title(&title, dialog_id),
        kind: DialogKind::Legacy { items, buttons },
    });
    bump_generation();
    drop(guard);
    crate::render::wake();
    true
}

/// Opens a modal dialog backed by a command `Outcome::View { title, root }`.
pub(crate) fn open_view(plugin_id: &str, title: String, root: Node) -> Result<(), String> {
    if plugin_id.is_empty() {
        return Err("missing plugin id".into());
    }
    if title.trim().is_empty() || title.len() > MAX_TITLE_LEN || !crate::plugins::services::review::plain(&title) {
        return Err("invalid dialog title".into());
    }
    root.validate()?;
    let Ok(mut guard) = ACTIVE.lock() else {
        return Err("dialog state unavailable".into());
    };
    *guard = Some(DialogState {
        plugin_id: plugin_id.to_string(),
        dialog_id: String::new(),
        title: title.trim().to_string(),
        kind: DialogKind::Node { root, mount: None },
    });
    bump_generation();
    drop(guard);
    crate::render::wake();
    Ok(())
}

/// Opens a modal dialog backed by a `Resource::View { at: Mount::Dialog { id }, root }`.
#[cfg(test)]
pub(crate) fn open_mount(
    plugin_id: &str,
    dialog_id: &str,
    title: String,
    scope: u64,
    key: NonZeroU64,
    root: Node,
) -> Result<(), String> {
    if plugin_id.is_empty() || !valid_dialog_id(dialog_id) {
        return Err("invalid dialog mount id".into());
    }
    root.validate()?;
    let Ok(mut guard) = ACTIVE.lock() else {
        return Err("dialog state unavailable".into());
    };
    *guard = Some(DialogState {
        plugin_id: plugin_id.to_string(),
        dialog_id: dialog_id.to_string(),
        title: sanitize_title(&title, dialog_id),
        kind: DialogKind::Node {
            root,
            mount: Some((scope, key)),
        },
    });
    bump_generation();
    drop(guard);
    crate::render::wake();
    Ok(())
}

/// Updates an open `Mount::Dialog` in place when the plugin calls `Handle::update`.
pub(crate) fn update_mount(plugin_id: &str, dialog_id: &str, scope: u64, key: NonZeroU64, root: Node) {
    if root.validate().is_err() {
        return;
    }
    let Ok(mut guard) = ACTIVE.lock() else { return };
    if let Some(state) = guard.as_mut() {
        let same_mount = state.plugin_id == plugin_id
            && state.dialog_id == dialog_id
            && matches!(state.kind, DialogKind::Node { mount: Some((_, k)), .. } if k == key);
        if same_mount {
            state.kind = DialogKind::Node {
                root,
                mount: Some((scope, key)),
            };
            bump_generation();
            drop(guard);
            crate::render::wake();
        }
    }
}

/// Auto-closes an open `Mount::Dialog` when its `Handle` is released.
pub(crate) fn release_mount(plugin_id: &str, key: NonZeroU64) {
    let Ok(mut guard) = ACTIVE.lock() else { return };
    let matched = guard.as_ref().is_some_and(|state| {
        state.plugin_id == plugin_id
            && matches!(state.kind, DialogKind::Node { mount: Some((_, k)), .. } if k == key)
    });
    if matched {
        *guard = None;
        bump_generation();
        drop(guard);
        crate::render::wake();
    }
}

/// Closes the active plugin modal from user interaction (Escape, X button, backdrop, or Close).
/// Idempotent: notifies legacy plugins with `item_id == ""` at most once.
pub(crate) fn close_from_ui() {
    let removed = {
        let Ok(mut guard) = ACTIVE.lock() else { return };
        let prev = guard.take();
        if prev.is_some() {
            bump_generation();
        }
        prev
    };
    if let Some(state) = removed {
        if matches!(state.kind, DialogKind::Legacy { .. }) && !state.dialog_id.is_empty() {
            crate::plugins::dialog_input(&state.plugin_id, &state.dialog_id, "", "");
        }
        crate::render::wake();
    }
}

/// Auto-closes any modal owned by `plugin_id` on plugin unload (no callback into unloading DLL).
pub(crate) fn clear_plugin(plugin_id: &str) {
    clear_settings_stacks(plugin_id);
    let Ok(mut guard) = ACTIVE.lock() else { return };
    if guard.as_ref().is_some_and(|d| d.plugin_id == plugin_id) {
        *guard = None;
        bump_generation();
        drop(guard);
        crate::render::wake();
    }
}

/// Auto-closes any active plugin modal on account switch (`services::panel_changed`).
pub(crate) fn clear_all() {
    if let Ok(mut stacks) = SETTINGS_STACKS.lock() {
        stacks.clear();
    }
    let Ok(mut guard) = ACTIVE.lock() else { return };
    if guard.take().is_some() {
        bump_generation();
        drop(guard);
        crate::render::wake();
    }
}

// ---- ABI-2 Vtable helpers (guarded by evi_plugin::covers) ---------------------------------------

#[derive(Default)]
struct DialogLines {
    values: Vec<String>,
    invalid: bool,
}

unsafe extern "C" fn collect_dialog(sink: *mut c_void, line: Str) {
    let out = &mut *sink.cast::<DialogLines>();
    if line.len > MAX_LEGACY_LINE_BYTES || out.values.len() >= MAX_LEGACY_LINES {
        out.invalid = true;
    } else {
        out.values.push(line.get().to_owned());
    }
}

/// Calls `Vtable::dialog` if `vt` covers it. Returns `None` if unsupported, empty, or oversized.
pub(crate) unsafe fn query_vtable(vt: *const Vtable, dialog_id: &str) -> Option<Vec<String>> {
    if vt.is_null() || !covers((*vt).size, offset_of!(Vtable, dialog), size_of::<usize>()) {
        return None;
    }
    let mut out = DialogLines::default();
    ((*vt).dialog)((*vt).state, Str::new(dialog_id), (&mut out as *mut DialogLines).cast(), collect_dialog);
    (!out.invalid && !out.values.is_empty()).then_some(out.values)
}

/// Calls `Vtable::input` if `vt` covers it. Returns `false` for older ABI-2 plugins without `input`.
pub(crate) unsafe fn send_vtable_input(vt: *const Vtable, dialog_id: &str, item_id: &str, value: &str) -> bool {
    if vt.is_null() || !covers((*vt).size, offset_of!(Vtable, input), size_of::<usize>()) {
        return false;
    }
    ((*vt).input)((*vt).state, Str::new(dialog_id), Str::new(item_id), Str::new(value));
    true
}

// ---- Legacy Dialog::lines() parser --------------------------------------------------------------

/// Parses `evi_plugin::Dialog::lines()` into `(title, items, buttons)`.
/// Empty input returns `None` (which closes the dialog per `Vtable::dialog` semantics).
pub(crate) fn parse_legacy(lines: &[String]) -> Option<(String, Vec<LegacyItem>, Vec<LegacyButton>)> {
    if lines.is_empty() {
        return None;
    }
    let mut title = String::new();
    let mut saw_header = false;
    let mut items = Vec::new();
    let mut buttons = Vec::new();
    for line in lines {
        let f: Vec<&str> = line.split(LABEL_SEP).collect();
        let s = |i: usize| f.get(i).map_or(String::new(), |v| (*v).to_string());
        let n = |i: usize| f.get(i).and_then(|v| v.parse::<i64>().ok());
        match f.first().copied() {
            Some("dialog") if !saw_header => {
                title = s(1);
                saw_header = true;
            }
            Some("text") if items.len() < MAX_LEGACY_ITEMS => {
                items.push(LegacyItem::Text(s(1)));
            }
            Some("opt") if items.len() < MAX_LEGACY_ITEMS => {
                let key = s(1);
                if key.is_empty() {
                    continue;
                }
                match f.get(2).copied() {
                    Some("switch") => items.push(LegacyItem::Switch {
                        key,
                        label: s(3),
                        description: s(4),
                        on: s(5) == "1",
                    }),
                    Some("number") => {
                        let (Some(value), Some(min), Some(max)) = (n(5), n(6), n(7)) else { continue };
                        if min <= max {
                            items.push(LegacyItem::Number {
                                key,
                                label: s(3),
                                description: s(4),
                                value: value.clamp(min, max),
                                min,
                                max,
                                step: n(8).unwrap_or(1).max(1),
                            });
                        }
                    }
                    Some("text") => items.push(LegacyItem::TextField {
                        key,
                        label: s(3),
                        description: s(4),
                        value: s(5),
                        placeholder: s(6),
                        max: f.get(7).and_then(|v| v.parse::<usize>().ok()).unwrap_or(2000).clamp(1, 100_000),
                        secret: s(8) == "1",
                    }),
                    Some("select") => {
                        let choices: Vec<(String, String)> = f
                            .get(6..)
                            .unwrap_or(&[])
                            .chunks_exact(2)
                            .take(64)
                            .map(|c| (c[0].to_string(), c[1].to_string()))
                            .collect();
                        if !choices.is_empty() {
                            items.push(LegacyItem::Select {
                                key,
                                label: s(3),
                                description: s(4),
                                value: s(5),
                                choices,
                            });
                        }
                    }
                    _ => {}
                }
            }
            Some("check") if items.len() < MAX_LEGACY_ITEMS => {
                let id = s(1);
                if !id.is_empty() {
                    items.push(LegacyItem::Check {
                        id,
                        title: s(2),
                        text: s(3),
                        on: s(4) == "1",
                    });
                }
            }
            Some("row") if items.len() < MAX_LEGACY_ITEMS => {
                let button = s(4);
                items.push(LegacyItem::Row {
                    id: s(1),
                    title: s(2),
                    text: s(3),
                    button: (!button.is_empty()).then_some(button),
                    danger: s(5) == "1",
                    enabled: s(6) != "0",
                });
            }
            Some("button") if buttons.len() < MAX_LEGACY_BUTTONS => {
                let id = s(1);
                let label = s(2);
                if !id.is_empty() && !label.trim().is_empty() {
                    buttons.push(LegacyButton {
                        id,
                        label,
                        danger: s(3) == "1",
                        primary: s(4) == "1",
                    });
                }
            }
            _ => {}
        }
    }
    if !saw_header && items.is_empty() && buttons.is_empty() {
        return None;
    }
    Some((title, items, buttons))
}

// ---- Pending resolution & legacy refresh --------------------------------------------------------

fn resolve_pending(pending: &DialogState, expected_gen: u64) -> Option<DialogState> {
    let resolved = if let Some((scope, key, root)) =
        crate::plugins::services::dialog_mount(&pending.plugin_id, &pending.dialog_id)
    {
        if root.validate().is_err() {
            None
        } else {
            Some(DialogState {
                plugin_id: pending.plugin_id.clone(),
                dialog_id: pending.dialog_id.clone(),
                title: sanitize_title(&pending.dialog_id, &pending.plugin_id),
                kind: DialogKind::Node {
                    root,
                    mount: Some((scope, key)),
                },
            })
        }
    } else if let Some(lines) = crate::plugins::dialog_query(&pending.plugin_id, &pending.dialog_id) {
        parse_legacy(&lines).map(|(title, items, buttons)| DialogState {
            plugin_id: pending.plugin_id.clone(),
            dialog_id: pending.dialog_id.clone(),
            title: sanitize_title(&title, &pending.dialog_id),
            kind: DialogKind::Legacy { items, buttons },
        })
    } else {
        None
    };

    let Ok(mut guard) = ACTIVE.lock() else { return None };
    if generation() != expected_gen {
        return guard.clone();
    }
    match resolved {
        Some(next) => {
            *guard = Some(next.clone());
            bump_generation();
            Some(next)
        }
        None => {
            *guard = None;
            bump_generation();
            None
        }
    }
}

fn dispatch_legacy_and_refresh(plugin_id: &str, dialog_id: &str, item_id: &str, value: &str) {
    let before = generation();
    crate::plugins::dialog_input(plugin_id, dialog_id, item_id, value);
    // If the plugin called Evi::hide or Evi::show synchronously inside input(), respect that.
    if generation() != before {
        return;
    }
    let refreshed = crate::plugins::dialog_query(plugin_id, dialog_id).and_then(|lines| parse_legacy(&lines));
    let Ok(mut guard) = ACTIVE.lock() else { return };
    if generation() != before {
        return;
    }
    match refreshed {
        Some((title, items, buttons)) => {
            *guard = Some(DialogState {
                plugin_id: plugin_id.to_string(),
                dialog_id: dialog_id.to_string(),
                title: sanitize_title(&title, dialog_id),
                kind: DialogKind::Legacy { items, buttons },
            });
            bump_generation();
        }
        None => {
            *guard = None;
            bump_generation();
        }
    }
    drop(guard);
    crate::render::wake();
}

// ---- Immediate-mode rendering using Evi's Ui / Painter primitives -------------------------------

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

        let key = (state.plugin_id.clone(), state.dialog_id.clone(), state.title.clone());
        if self.plugin_dialog_key.as_ref() != Some(&key) {
            self.plugin_dialog_key = Some(key);
            self.anim.insert("dialog:scroll".into(), 0.0);
            self.focus = None;
            self.menu = None;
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
        unsafe {
            self.p.set_transform(&Matrix3x2 {
                M11: s,
                M12: 0.0,
                M21: 0.0,
                M22: s,
                M31: cx - s * cx,
                M32: cy - s * cy,
            });
            self.p.ctx.PushLayer(
                &windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
                    contentBounds: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
                        left: x - 1.0,
                        top: y - 1.0,
                        right: x + w + 1.0,
                        bottom: y + h + 1.0,
                    },
                    opacity: t,
                    maskTransform: Matrix3x2::identity(),
                    ..Default::default()
                },
                None,
            );
        }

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
        if self.menu.is_none() && self.menu_mouse.is_none() && self.mouse.is_some_and(|(mx, my)| body.contains(mx, my)) {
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

        if max_scroll > 0.5 {
            let track = Rect::new(body.right() - 8.0, body.y + 4.0, 4.0, (body.h - 8.0).max(8.0));
            let visible_ratio = (body_h / (content_h + 24.0)).clamp(0.0, 1.0);
            let thumb_h = (track.h * visible_ratio).max(28.0).min(track.h);
            let thumb_y = track.y + (track.h - thumb_h) * (scroll / max_scroll);
            self.p.fill(Rect::new(track.x, thumb_y, track.w, thumb_h), 2.0, self.c.thumb);
        }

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

        unsafe {
            self.p.ctx.PopLayer();
            self.p.set_transform(&Matrix3x2::identity());
        }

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
        self.anim.retain(|k, _| !k.starts_with("pd:") && k != "dialog:scroll");
        self.plugin_dialog_key = None;
        self.focus = None;
        self.menu = None;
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
            UiTextStyle::Muted | UiTextStyle::Label | UiTextStyle::Caption => self.c.subtle,
            _ => self.c.strong,
        };
        let col = rgb.map_or(base_col, |n| Colour::hex(&format!("{:06x}", n & 0xffffff)));
        match style {
            UiTextStyle::Heading => ts(18.0, 600, col, 22.0),
            UiTextStyle::Label => ts(12.0, 600, col, 16.0),
            UiTextStyle::Title => ts(15.0, 600, col, 20.0),
            UiTextStyle::Caption => ts(13.0, 400, col, 18.0),
            UiTextStyle::Code | UiTextStyle::HighlightedCode => ts(13.0, 400, col, 18.0).mono(),
            UiTextStyle::Muted => ts(14.0, 400, col, 18.0),
            _ => ts(14.0, 400, col, 20.0),
        }
    }

    fn dialog_button_w(&self, style: ButtonStyle, label: &str, icon: Option<&Image>) -> f32 {
        let has_icon = matches!(icon, Some(Image::Named(_)));
        let text_w = if label.is_empty() {
            0.0
        } else {
            self.p.measure(label, &ts(14.0, 500, self.c.strong, 18.0)).ceil()
        };
        match style {
            ButtonStyle::Icon => {
                if label.is_empty() {
                    32.0
                } else {
                    (16.0 + text_w + if has_icon { 20.0 } else { 0.0 }).max(32.0)
                }
            }
            ButtonStyle::Pill => 24.0 + text_w + if has_icon { 20.0 } else { 0.0 },
            ButtonStyle::Ghost => 20.0 + text_w + if has_icon { 20.0 } else { 0.0 },
            _ => 26.0 + text_w + if has_icon { 22.0 } else { 0.0 },
        }
    }

    fn picker_choice_widths(&self, style: Picker, choices: &[(String, String)], max_w: f32) -> Vec<f32> {
        let ts_choice = match style {
            Picker::Tabs => ts(14.0, 500, self.c.strong, 18.0),
            _ => ts(13.0, 500, self.c.strong, 18.0),
        };
        let pad = match style {
            Picker::Tabs => 20.0,
            Picker::Segmented => 24.0,
            _ => 16.0,
        };
        choices
            .iter()
            .map(|(_, label)| (self.p.measure(label, &ts_choice).ceil() + pad).min(max_w.max(24.0)))
            .collect()
    }

    fn picker_height(&self, style: Picker, choices: &[(String, String)], w: f32) -> f32 {
        match style {
            Picker::Select => 40.0,
            Picker::Radio => {
                if choices.is_empty() {
                    0.0
                } else {
                    choices.len() as f32 * 28.0 + (choices.len() - 1) as f32 * 4.0
                }
            }
            Picker::Segmented => {
                let inner_w = (w - 6.0).max(24.0);
                let widths = self.picker_choice_widths(style, choices, inner_w);
                let rows = pack_rows(&widths.iter().map(|&cw| (cw, false)).collect::<Vec<_>>(), 4.0, inner_w);
                6.0 + rows.len().max(1) as f32 * 30.0 + rows.len().saturating_sub(1) as f32 * 4.0
            }
            Picker::Tabs => {
                let widths = self.picker_choice_widths(style, choices, w.max(24.0));
                let rows = pack_rows(&widths.iter().map(|&cw| (cw, false)).collect::<Vec<_>>(), 4.0, w.max(24.0));
                rows.len().max(1) as f32 * 34.0
            }
            _ => 40.0,
        }
    }

    fn widget_intrinsic_w(&self, node: &Node, max_w: f32) -> (f32, bool) {
        let max_w = max_w.max(24.0);
        match &node.widget {
            Widget::Button { style, label, icon, .. } => {
                (self.dialog_button_w(*style, label, icon.as_ref()).min(max_w), false)
            }
            Widget::Badge { text, .. } => {
                let st = ts(13.0, 600, self.c.strong, 18.0);
                ((self.p.measure(text, &st).ceil() + 16.0).min(max_w), false)
            }
            Widget::Icon(_) => (28.0_f32.min(max_w), false),
            Widget::Image { width, .. } => (((*width).clamp(16, 160) as f32).min(max_w), false),
            Widget::Picker { style, choices, .. } => match style {
                Picker::Select => (140.0_f32.min(max_w), true),
                Picker::Radio => (max_w, true),
                Picker::Segmented => {
                    let widths = self.picker_choice_widths(*style, choices, max_w);
                    let total = widths.iter().sum::<f32>() + 4.0 * widths.len().saturating_sub(1) as f32 + 6.0;
                    (total.min(max_w), false)
                }
                Picker::Tabs => {
                    let widths = self.picker_choice_widths(*style, choices, max_w);
                    let total = widths.iter().sum::<f32>() + 4.0 * widths.len().saturating_sub(1) as f32;
                    (total.min(max_w), false)
                }
                _ => (140.0_f32.min(max_w), true),
            },
            Widget::Text { value, style, rgb } => {
                let st = self.node_text_style(*style, *rgb);
                let natural = self.p.measure(value, &st).ceil();
                if natural <= max_w * 0.55 && !value.contains('\n') {
                    (natural.max(12.0), false)
                } else {
                    (max_w.min(120.0), true)
                }
            }
            Widget::Toggle { label, .. } | Widget::Checkbox { label, .. } => {
                let natural = self.p.measure(label, &ts(16.0, 500, self.c.strong, 20.0)).ceil() + 56.0;
                if natural <= max_w * 0.6 {
                    (natural, false)
                } else {
                    (max_w.min(160.0), true)
                }
            }
            Widget::Input { .. } => (140.0_f32.min(max_w), true),
            // Buttons under each other are as wide as the widest of them
            Widget::Stack { horizontal: false, .. }
                if !node.children.is_empty() && node.children.iter().all(|c| matches!(c.widget, Widget::Button { .. })) =>
            {
                (node.children.iter().map(|c| self.widget_intrinsic_w(c, max_w).0).fold(0.0, f32::max), false)
            }
            Widget::Stack { .. } => (max_w.min(140.0), true),
            _ => (max_w.min(120.0), true),
        }
    }

    fn hstack_layout(&self, children: &[Node], gap: f32, max_w: f32, align: Align) -> (Vec<(usize, Rect)>, f32) {
        if children.is_empty() {
            return (Vec::new(), 0.0);
        }
        let max_w = max_w.max(24.0);
        let items: Vec<(f32, bool)> = children.iter().map(|c| self.widget_intrinsic_w(c, max_w)).collect();
        let rows = pack_rows(&items, gap, max_w);
        let mut rects = Vec::with_capacity(children.len());
        let mut y = 0.0_f32;
        for (ri, row) in rows.iter().enumerate() {
            let total_gaps = gap * row.len().saturating_sub(1) as f32;
            let fixed_sum: f32 = row.iter().filter(|&&i| !items[i].1).map(|&i| items[i].0).sum();
            let flex_count = row.iter().filter(|&&i| items[i].1).count();
            let flex_w = if flex_count > 0 {
                ((max_w - fixed_sum - total_gaps) / flex_count as f32).max(40.0)
            } else {
                0.0
            };
            let widths: Vec<f32> = row
                .iter()
                .map(|&i| if items[i].1 { flex_w.max(items[i].0).min(max_w) } else { items[i].0.min(max_w) })
                .collect();
            let heights: Vec<f32> = row
                .iter()
                .zip(&widths)
                .map(|(&i, &cw)| self.node_height(&children[i], cw))
                .collect();
            let row_h = heights.iter().copied().fold(0.0_f32, f32::max);
            let mut x = 0.0_f32;
            for ((&i, &cw), &ch) in row.iter().zip(&widths).zip(&heights) {
                let cy = match align {
                    Align::Center => y + (row_h - ch) * 0.5,
                    Align::End => y + (row_h - ch),
                    _ => y,
                };
                let final_h = if align == Align::Stretch { row_h } else { ch };
                rects.push((i, Rect::new(x, cy, cw, final_h)));
                x += cw + gap;
            }
            y += row_h;
            if ri + 1 < rows.len() {
                y += gap;
            }
        }
        (rects, y)
    }

    pub(super) fn node_height(&self, node: &Node, w: f32) -> f32 {
        match &node.widget {
            Widget::Stack { horizontal: false, gap, .. } => {
                let g = f32::from(*gap).min(48.0);
                let sum: f32 = node.children.iter().map(|c| self.node_height(c, w)).sum();
                sum + g * node.children.len().saturating_sub(1) as f32
            }
            Widget::Stack { horizontal: true, gap, align, .. } => {
                let g = f32::from(*gap).min(48.0);
                self.hstack_layout(&node.children, g, w, *align).1
            }
            Widget::Card { gap } => {
                let sum: f32 = node.children.iter().map(|c| self.node_height(c, w - 2.0 * CARD_PAD)).sum();
                sum + f32::from(*gap).min(48.0) * node.children.len().saturating_sub(1) as f32 + 2.0 * CARD_PAD
            }
            Widget::Text { style: UiTextStyle::Title, .. } => 20.0,
            Widget::Text { value, style, rgb } => {
                let st = self.node_text_style(*style, *rgb);
                self.p.layout(value, &st, w, true).2.max(18.0)
            }
            Widget::Toggle { label, .. } | Widget::Checkbox { label, .. } => self.switch_row_h(label, "", w).max(32.0),
            Widget::Input { multiline: true, .. } => 100.0,
            Widget::Input { multiline: false, .. } => 40.0,
            Widget::Picker { style, choices, .. } => self.picker_height(*style, choices, w),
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

    pub(super) fn draw_node(&mut self, plugin_id: &str, dialog_id: &str, node: &Node, r: Rect) -> Option<(u32, ExtInput)> {
        let mut out: Option<(u32, ExtInput)> = None;
        match &node.widget {
            Widget::Stack { horizontal: false, gap, align, .. } => {
                let g = f32::from(*gap).min(48.0);
                let mut y = r.y;
                for child in &node.children {
                    let h = self.node_height(child, r.w);
                    // What has a width of its own goes where the stack says; the rest fills it anyway
                    let free = match (align, self.widget_intrinsic_w(child, r.w)) {
                        (Align::End, (w, false)) => r.w - w,
                        (Align::Center, (w, false)) => (r.w - w) * 0.5,
                        _ => 0.0,
                    }
                    .max(0.0);
                    let ev = self.draw_node(plugin_id, dialog_id, child, Rect::new(r.x + free, y, r.w - free, h));
                    if out.is_none() {
                        out = ev;
                    }
                    y += h + g;
                }
            }
            Widget::Stack { horizontal: true, gap, align, .. } => {
                let g = f32::from(*gap).min(48.0);
                let (layout, _) = self.hstack_layout(&node.children, g, r.w, *align);
                for (idx, rel) in layout {
                    let child = &node.children[idx];
                    let cr = Rect::new(r.x + rel.x, r.y + rel.y, rel.w, rel.h);
                    let ev = self.draw_node(plugin_id, dialog_id, child, cr);
                    if out.is_none() {
                        out = ev;
                    }
                }
            }
            Widget::Card { gap } => {
                self.p.fill(r, 8.0, self.c.hover);
                let mut y = r.y + CARD_PAD;
                for child in &node.children {
                    let w = r.w - 2.0 * CARD_PAD;
                    let h = self.node_height(child, w);
                    let ev = self.draw_node(plugin_id, dialog_id, child, Rect::new(r.x + CARD_PAD, y, w, h));
                    out = out.or(ev);
                    y += h + f32::from(*gap).min(48.0);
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

    #[allow(clippy::too_many_arguments)]
    fn dialog_button(
        &mut self,
        id: &str,
        label: &str,
        icon: Option<&Image>,
        style: ButtonStyle,
        r: Rect,
        active: bool,
        disabled: bool,
    ) -> bool {
        let natural = self.dialog_button_w(style, label, icon);
        let bw = natural.min(r.w).max(24.0);
        let bh = match style {
            ButtonStyle::Icon if label.is_empty() => 32.0_f32,
            _ => 34.0_f32,
        }
        .min(r.h.max(24.0));
        let br = Rect::new(r.x, r.y + (r.h - bh).max(0.0) * 0.5, bw, bh);
        let resp = if disabled { Resp::default() } else { self.hit(br) };
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let press = self.ease(&format!("{id}:p"), resp.down as u8 as f32, 0.2);
        let s = 1.0 - 0.03 * press;
        let dr = Rect::new(
            br.x + br.w * (1.0 - s) * 0.5,
            br.y + br.h * (1.0 - s) * 0.5,
            br.w * s,
            br.h * s,
        );
        let alpha = if disabled { 0.5 } else { 1.0 };
        let radius = match style {
            ButtonStyle::Pill => bh * 0.5,
            _ => 8.0,
        };
        let (bg, border, fg) = match style {
            ButtonStyle::Danger => (
                Some(self.c.danger.mix(Colour([0.0, 0.0, 0.0, 1.0]), 1.0 - 0.12 * hover)),
                None,
                Colour::hex("#ffffff"),
            ),
            ButtonStyle::Primary => (
                Some(self.c.brand.mix(Colour([1.0, 1.0, 1.0, 1.0]), 1.0 - 0.08 * hover)),
                None,
                self.c.on_accent,
            ),
            ButtonStyle::Ghost => {
                if active {
                    (Some(self.c.brand.alpha(0.18 + 0.08 * hover)), None, self.c.brand)
                } else {
                    (
                        (hover > 0.01).then_some(self.c.hover.alpha(hover)),
                        None,
                        self.c.strong.mix(self.c.interactive, hover),
                    )
                }
            }
            ButtonStyle::Icon => {
                if active {
                    (Some(self.c.brand.alpha(0.22 + 0.08 * hover)), None, self.c.brand)
                } else {
                    (
                        (hover > 0.01).then_some(self.c.hover.alpha(hover)),
                        None,
                        self.c.interactive_hover.mix(self.c.interactive, hover),
                    )
                }
            }
            ButtonStyle::Pill => {
                if active {
                    (Some(self.c.brand), None, self.c.on_accent)
                } else {
                    (
                        Some(self.c.emphasis.mix(self.c.hover, hover)),
                        Some(self.c.control),
                        self.c.strong,
                    )
                }
            }
            _ => {
                if active {
                    (Some(self.c.brand), None, self.c.on_accent)
                } else {
                    (
                        Some(self.c.hover.mix(self.c.emphasis, hover)),
                        Some(self.c.control),
                        self.c.strong,
                    )
                }
            }
        };
        if let Some(bg) = bg {
            self.p.fill(dr, radius, bg.alpha(alpha));
        }
        if let Some(border) = border {
            self.p.stroke(dr, radius, 1.0, border.alpha(alpha));
        }
        self.p.clip(br);
        let pad_x = match style {
            ButtonStyle::Icon if label.is_empty() => (bw - 16.0) * 0.5,
            ButtonStyle::Icon => 8.0,
            ButtonStyle::Ghost => 10.0,
            ButtonStyle::Pill => 12.0,
            _ => 13.0,
        };
        let mut tx = br.x + pad_x;
        if let Some(Image::Named(name)) = icon {
            self.icon(name, tx, br.y + (bh - 16.0) * 0.5, 16.0, fg.alpha(alpha));
            tx += 20.0;
        }
        if !label.is_empty() {
            let max_tw = (br.right() - 8.0 - tx).max(0.0);
            let ty = br.y + (bh - 18.0) * 0.5;
            self.p.text(label, tx, ty, max_tw, &ts(14.0, 500, fg.alpha(alpha), 18.0), false);
        }
        self.p.unclip();
        if disabled {
            self.hand = self.hand && !self.mouse.is_some_and(|(mx, my)| br.contains(mx, my));
        }
        resp.clicked
    }

    fn draw_picker(&mut self, id: &str, style: Picker, choices: &[(String, String)], selected: Option<&String>, r: Rect) -> Option<String> {
        let sel = choices.iter().position(|(k, _)| selected == Some(k));
        match style {
            Picker::Select => {
                let idx = self.dropdown(id, choices.iter().map(|(_, label)| label.clone()).collect(), sel.unwrap_or(0), r)?;
                Some(choices.get(idx)?.0.clone())
            }
            Picker::Segmented => {
                let inner_w = (r.w - 6.0).max(24.0);
                let widths = self.picker_choice_widths(style, choices, inner_w);
                let rows = pack_rows(&widths.iter().map(|&cw| (cw, false)).collect::<Vec<_>>(), 4.0, inner_w);
                self.p.fill(r, 8.0, self.c.input);
                self.p.stroke(r, 8.0, 1.0, self.c.control);
                let mut picked = None;
                let mut ry = r.y + 3.0;
                for row in rows {
                    let mut rx = r.x + 3.0;
                    for i in row {
                        let cw = widths[i];
                        let sr = Rect::new(rx, ry, cw, 30.0);
                        let active = sel == Some(i);
                        let resp = self.hit(sr);
                        if active {
                            self.p.fill(sr, 6.0, self.c.brand);
                        } else if resp.hover {
                            self.p.fill(sr, 6.0, self.c.hover);
                        }
                        let fg = if active { self.c.on_accent } else if resp.hover { self.c.strong } else { self.c.default };
                        let st = ts(13.0, if active { 600 } else { 500 }, fg, 18.0);
                        let tw = self.p.measure(&choices[i].1, &st).min(cw - 8.0);
                        self.p.clip(sr);
                        self.p.text(&choices[i].1, sr.x + (sr.w - tw) * 0.5, sr.y + 6.0, tw, &st, false);
                        self.p.unclip();
                        if resp.clicked && picked.is_none() {
                            picked = Some(choices[i].0.clone());
                        }
                        rx += cw + 4.0;
                    }
                    ry += 34.0;
                }
                picked
            }
            Picker::Tabs => {
                let widths = self.picker_choice_widths(style, choices, r.w.max(24.0));
                let rows = pack_rows(&widths.iter().map(|&cw| (cw, false)).collect::<Vec<_>>(), 4.0, r.w.max(24.0));
                let mut picked = None;
                let mut ry = r.y;
                for row in rows {
                    self.p.fill(Rect::new(r.x, ry + 33.0, r.w, 1.0), 0.0, self.c.divider);
                    let mut rx = r.x;
                    for i in row {
                        let cw = widths[i];
                        let tr = Rect::new(rx, ry, cw, 34.0);
                        let active = sel == Some(i);
                        let resp = self.hit(tr);
                        let fg = if active { self.c.strong } else if resp.hover { self.c.interactive_hover } else { self.c.subtle };
                        let st = ts(14.0, if active { 600 } else { 500 }, fg, 18.0);
                        let tw = self.p.measure(&choices[i].1, &st).min(cw - 8.0);
                        self.p.clip(tr);
                        self.p.text(&choices[i].1, tr.x + (tr.w - tw) * 0.5, tr.y + 7.0, tw, &st, false);
                        self.p.unclip();
                        if active {
                            self.p.fill(Rect::new(tr.x + 4.0, tr.bottom() - 2.0, (tr.w - 8.0).max(8.0), 2.0), 1.0, self.c.brand);
                        }
                        if resp.clicked && picked.is_none() {
                            picked = Some(choices[i].0.clone());
                        }
                        rx += cw + 4.0;
                    }
                    ry += 34.0;
                }
                picked
            }
            Picker::Radio => {
                let mut picked = None;
                let mut ry = r.y;
                for (i, (key, label)) in choices.iter().enumerate() {
                    let rr = Rect::new(r.x, ry, r.w, 28.0);
                    let active = sel == Some(i);
                    let resp = self.hit(rr);
                    if resp.hover {
                        self.p.fill(rr, 6.0, self.c.hover);
                    }
                    let (cx, cy) = (rr.x + 12.0, rr.y + 14.0);
                    let ring = Rect::new(cx - 8.0, cy - 8.0, 16.0, 16.0);
                    self.p.stroke(ring, 8.0, 1.5, if active { self.c.brand } else { self.c.control });
                    if active {
                        self.p.circle(cx, cy, 4.0, self.c.brand);
                    }
                    let fg = if active || resp.hover { self.c.strong } else { self.c.default };
                    self.p.text(label, rr.x + 28.0, rr.y + 5.0, (rr.w - 34.0).max(0.0), &ts(14.0, if active { 500 } else { 400 }, fg, 18.0), false);
                    if resp.clicked && picked.is_none() {
                        picked = Some(key.clone());
                    }
                    ry += 32.0;
                }
                picked
            }
            _ => {
                let idx = self.dropdown(id, choices.iter().map(|(_, label)| label.clone()).collect(), sel.unwrap_or(0), r)?;
                Some(choices.get(idx)?.0.clone())
            }
        }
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
                    let _ = super::people::draw_icon(self, &mark, Rect::new(r.x, r.y + (r.h - size) * 0.5, size, size));
                }
            }
            Widget::Text { value, style, rgb } => {
                let st = self.node_text_style(*style, *rgb);
                self.p.text(value, r.x, r.y, r.w, &st, *style != UiTextStyle::Title);
            }
            Widget::Badge { text, rgb } => {
                let style = ts(13.0, 600, self.c.strong, 18.0);
                let w = (self.p.measure(text, &style) + 16.0).min(r.w);
                self.p.fill(Rect::new(r.x, r.y, w, 26.0), 6.0, colour(*rgb, self.c.emphasis));
                self.p.text(text, r.x + 8.0, r.y + 4.0, (w - 16.0).max(0.0), &style, false);
            }
            Widget::Button { style, label, icon, disabled, active, .. } => {
                return self
                    .dialog_button(id, label, icon.as_ref(), *style, r, *active, *disabled)
                    .then_some(ExtInput::Press);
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
            Widget::Picker { style, choices, selected } => {
                return self
                    .draw_picker(id, *style, choices, selected.as_ref(), r)
                    .map(ExtInput::Selected);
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

fn pack_rows(items: &[(f32, bool)], gap: f32, max_w: f32) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut cur_w = 0.0_f32;
    for (i, &(w, _)) in items.iter().enumerate() {
        let needed = if cur.is_empty() { w } else { cur_w + gap + w };
        if !cur.is_empty() && needed > max_w + 0.01 {
            rows.push(std::mem::take(&mut cur));
            cur_w = w;
            cur.push(i);
        } else {
            cur_w = needed;
            cur.push(i);
        }
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::HostCtx;
    use evi_plugin::{Button, Dialog, Evi, Item, Opt, Plugin, Row};

    #[test]
    fn parse_legacy_roundtrips_all_dialog_items() {
        let dlg = Dialog::new("Filter Messages")
            .item(Item::text("Choose what to export."))
            .item(Opt::switch("inc_bots", "Include bots", "Keep bot messages", true))
            .item(Opt::number("limit", "Max rows", "Upper bound", 250, 10, 500, 10))
            .item(Opt::text("query", "Search", "Substring", "hello", "Type...").max(120).secret())
            .item(Opt::select("fmt", "Format", "Output type", "json", &[("json", "JSON"), ("txt", "Text")]))
            .item(Item::check("c1", "General", "#general", true))
            .item(Row::action("clear", "Reset", "Clear filters", "Reset"))
            .button(Button::new("cancel", "Cancel"))
            .button(Button::new("apply", "Apply").primary())
            .button(Button::new("nuke", "Delete").danger());

        let (title, items, buttons) = parse_legacy(&dlg.lines()).unwrap();
        assert_eq!(title, "Filter Messages");
        assert_eq!(items.len(), 7);
        assert_eq!(items[0], LegacyItem::Text("Choose what to export.".into()));
        assert_eq!(
            items[1],
            LegacyItem::Switch {
                key: "inc_bots".into(),
                label: "Include bots".into(),
                description: "Keep bot messages".into(),
                on: true,
            }
        );
        assert_eq!(
            items[2],
            LegacyItem::Number {
                key: "limit".into(),
                label: "Max rows".into(),
                description: "Upper bound".into(),
                value: 250,
                min: 10,
                max: 500,
                step: 10,
            }
        );
        assert_eq!(
            items[3],
            LegacyItem::TextField {
                key: "query".into(),
                label: "Search".into(),
                description: "Substring".into(),
                value: "hello".into(),
                placeholder: "Type...".into(),
                max: 120,
                secret: true,
            }
        );
        assert_eq!(
            items[4],
            LegacyItem::Select {
                key: "fmt".into(),
                label: "Format".into(),
                description: "Output type".into(),
                value: "json".into(),
                choices: vec![("json".into(), "JSON".into()), ("txt".into(), "Text".into())],
            }
        );
        assert_eq!(
            items[5],
            LegacyItem::Check {
                id: "c1".into(),
                title: "General".into(),
                text: "#general".into(),
                on: true,
            }
        );
        assert_eq!(
            items[6],
            LegacyItem::Row {
                id: "clear".into(),
                title: "Reset".into(),
                text: "Clear filters".into(),
                button: Some("Reset".into()),
                danger: false,
                enabled: true,
            }
        );
        assert_eq!(
            buttons,
            vec![
                LegacyButton { id: "cancel".into(), label: "Cancel".into(), danger: false, primary: false },
                LegacyButton { id: "apply".into(), label: "Apply".into(), danger: false, primary: true },
                LegacyButton { id: "nuke".into(), label: "Delete".into(), danger: true, primary: false },
            ]
        );
        assert!(parse_legacy(&[]).is_none());
    }

    #[test]
    fn show_hide_mount_view_and_cleanup_lifecycle() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_all();
        assert!(!is_open());

        // Invalid ids refused.
        assert!(!show("", "dlg", true));
        assert!(!show("p1", "", true));
        assert!(!show("p1", "bad\nid", true));
        assert!(!is_open());

        // Show queues pending dialog; hide closes only matching (plugin, dialog).
        assert!(show("p1", "settings", true));
        assert!(is_open());
        assert!(!show("p2", "settings", false));
        assert!(!show("p1", "other", false));
        assert!(is_open());
        assert!(show("p1", "settings", false));
        assert!(!is_open());

        // Outcome::View validation and open.
        assert!(open_view("p1", "   ".into(), Node::text(1, "hi")).is_err());
        assert!(open_view("p1", "bad\x07title".into(), Node::text(1, "hi")).is_err());
        open_view("p1", "Summary".into(), Node::text(1, "All good")).unwrap();
        assert_eq!(active().unwrap().title, "Summary");
        clear_plugin("p2");
        assert!(is_open());
        clear_plugin("p1");
        assert!(!is_open());

        // Mount::Dialog open, update, release, and account-switch clear_all.
        let key = NonZeroU64::new(7).unwrap();
        open_mount("p1", "picker", "Pick".into(), 1, key, Node::text(1, "v1")).unwrap();
        update_mount("p1", "picker", 1, key, Node::text(1, "v2"));
        assert_eq!(
            active().unwrap().kind,
            DialogKind::Node {
                root: Node::text(1, "v2"),
                mount: Some((1, key)),
            }
        );
        release_mount("p1", NonZeroU64::new(99).unwrap());
        assert!(is_open());
        release_mount("p1", key);
        assert!(!is_open());

        // open_legacy + clear_all.
        let dlg = Dialog::new("Legacy").item(Item::text("Body"));
        assert!(open_legacy("p1", "legacy", &dlg.lines()));
        assert!(is_open());
        clear_all();
        assert!(!is_open());
    }

    #[test]
    fn vtable_dialog_and_input_respect_abi_covers() {
        static EVENTS: LazyLock<Mutex<Vec<(String, String, String)>>> = LazyLock::new(Default::default);
        struct DialogPlugin;
        impl Plugin for DialogPlugin {
            fn new(_: Evi) -> Self {
                Self
            }
            fn dialog(&self, id: &str) -> Option<Dialog> {
                (id == "demo").then(|| Dialog::new("Demo").item(Item::text("Hello")).button(Button::new("ok", "OK").primary()))
            }
            fn input(&self, dialog: &str, id: &str, value: &str) {
                EVENTS.lock().unwrap().push((dialog.into(), id.into(), value.into()));
            }
        }

        EVENTS.lock().unwrap().clear();
        let ctx = HostCtx::new("dialog-test");
        let host = crate::host::table(&ctx);
        unsafe {
            let mut vt = Box::from_raw(evi_plugin::__export::<DialogPlugin>(&*host).cast_mut());
            let lines = query_vtable(&*vt, "demo").expect("dialog lines");
            let (title, items, buttons) = parse_legacy(&lines).unwrap();
            assert_eq!(title, "Demo");
            assert_eq!(items.len(), 1);
            assert_eq!(buttons.len(), 1);
            assert!(query_vtable(&*vt, "missing").is_none());

            assert!(send_vtable_input(&*vt, "demo", "ok", ""));
            assert!(send_vtable_input(&*vt, "demo", "q", "abc"));
            assert!(send_vtable_input(&*vt, "demo", "", ""));
            assert_eq!(
                *EVENTS.lock().unwrap(),
                vec![
                    ("demo".into(), "ok".into(), "".into()),
                    ("demo".into(), "q".into(), "abc".into()),
                    ("demo".into(), "".into(), "".into()),
                ]
            );

            // Older ABI-2 plugin whose Vtable ends before `input` and `dialog`.
            vt.size = offset_of!(Vtable, input) as u32;
            assert!(query_vtable(&*vt, "demo").is_some());
            assert!(!send_vtable_input(&*vt, "demo", "ok", ""));

            vt.size = offset_of!(Vtable, dialog) as u32;
            assert!(query_vtable(&*vt, "demo").is_none());
            assert!(!send_vtable_input(&*vt, "demo", "ok", ""));

            (vt.stop)(vt.state);
        }
    }

    #[test]
    fn humanize_title_formats_slugs_and_preserves_display_titles() {
        assert_eq!(humanize_title("questify"), "Questify");
        assert_eq!(humanize_title("export-messages"), "Export Messages");
        assert_eq!(humanize_title("catch_up_bar"), "Catch Up Bar");
        assert_eq!(humanize_title("Export Messages"), "Export Messages");
        assert_eq!(humanize_title("Summary"), "Summary");
        assert_eq!(sanitize_title("", "export-messages"), "Export Messages");
    }

    #[test]
    fn pack_rows_wraps_overflowing_controls_instead_of_squishing() {
        let items = vec![(140.0, false), (160.0, false), (150.0, false), (120.0, false)];
        let rows = pack_rows(&items, 8.0, 360.0);
        assert_eq!(rows, vec![vec![0, 1], vec![2, 3]]);

        let single_wide = vec![(400.0, false), (100.0, false)];
        assert_eq!(pack_rows(&single_wide, 8.0, 300.0), vec![vec![0], vec![1]]);
    }
}
