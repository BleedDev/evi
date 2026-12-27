//! Build-independent host modal dialog engine backing:
//! - Legacy `Evi::show()` / `Evi::hide()` (`Host::show`, `Vtable::{dialog, input}` guarded by `covers()`)
//! - Declarative `Resource::View { at: Mount::Dialog { id }, root }` (opened via `Evi::show(id)`)
//! - Command `Outcome::View { title, root }`
//!
//! Rendered inside Evi's existing DirectComposition modal overlay (`ui.rs` + `render.rs`).

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::num::NonZeroU64;
use std::time::Instant;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    LazyLock, Mutex,
};

use evi_plugin::extensions::{
    ui::{ButtonStyle, Glyph, Image, Mount, Node, Scale, TextStyle as UiTextStyle, Widget},
    Input as ExtInput,
};
use evi_plugin::{covers, Str, Vtable, LABEL_SEP};
use windows::Foundation::Numerics::Matrix3x2;

use super::{ts, Colour, Rect, Ui};

const MAX_DIALOG_ID: usize = 64;
const MAX_TITLE_LEN: usize = 256;
const MAX_LEGACY_LINES: usize = 256;
const MAX_LEGACY_LINE_BYTES: usize = 16 * 1024;
const MAX_LEGACY_ITEMS: usize = 128;
const MAX_LEGACY_BUTTONS: usize = 8;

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

fn sanitize_title(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TITLE_LEN)
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Whether any plugin modal dialog is currently active.
pub(crate) fn is_open() -> bool {
    super::plugin_windows::any() || ACTIVE.lock().is_ok_and(|g| g.is_some())
}

/// Before each frame: a view with a design of its own goes to `plugin_windows.rs`, any other dialog takes the
/// place of what's open there. False when its plugin was too busy to say which: ask again.
pub(super) fn hand_over() -> bool {
    let (asked, before) = {
        let Ok(guard) = ACTIVE.lock() else { return true };
        let Some(state) = guard.as_ref() else { return true };
        (matches!(state.kind, DialogKind::Pending).then(|| (state.plugin_id.clone(), state.dialog_id.clone())), generation())
    };
    let view = match asked {
        Some((plugin, id)) => match crate::plugins::services::window_mount(&plugin, &id) {
            Some(mount) => mount.map(|m| (m, plugin, id)),
            None => return false,
        },
        None => None,
    };
    let Some(((at, scope, key, root), plugin, id)) = view else {
        super::plugin_windows::close_all();
        return true;
    };
    let Ok(mut guard) = ACTIVE.lock() else { return true };
    if generation() == before {
        *guard = None;
        bump_generation();
        drop(guard);
        // A card gets here when its plugin was too busy to be asked in `show`
        match at {
            Mount::Card { corner, ms, .. } => super::corners::show(&plugin, &id, scope, key, root, corner, ms),
            _ => super::plugin_windows::adopt(&plugin, &id, matches!(at, Mount::Popout { .. }), scope, key, root),
        }
    }
    true
}

/// A card isn't a dialog and leaves the open one alone
fn show_card(plugin: &str, id: &str) -> bool {
    let Some((Mount::Card { corner, ms, .. }, scope, key, root)) = crate::plugins::services::window_mount(plugin, id).flatten() else { return false };
    super::corners::show(plugin, id, scope, key, root, corner, ms);
    true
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
    if !open && super::plugin_windows::hide(plugin_id, dialog_id) {
        crate::render::wake();
        return true;
    }
    if open && show_card(plugin_id, dialog_id) {
        return true;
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
    if super::plugin_windows::update(plugin_id, scope, key, &root) {
        crate::render::wake();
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
    if super::plugin_windows::release(plugin_id, key) {
        crate::render::wake();
    }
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
    super::plugin_windows::close_all();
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
            crate::plugins::dialog_input(&state.plugin_id, &state.dialog_id, "", "", false);
        }
        crate::render::wake();
    }
}

/// Auto-closes any modal owned by `plugin_id` on plugin unload (no callback into unloading DLL).
pub(crate) fn clear_plugin(plugin_id: &str) {
    super::panels::keep(plugin_id, &[]);
    if super::plugin_windows::clear(Some(plugin_id)) {
        crate::render::wake();
    }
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
    if super::plugin_windows::clear(None) {
        crate::render::wake();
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

fn dispatch_legacy_and_refresh(plugin_id: &str, dialog_id: &str, item_id: &str, value: &str, pressed: bool) {
    let before = generation();
    crate::plugins::dialog_input(plugin_id, dialog_id, item_id, value, pressed);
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

/// The lines of a horizontal stack, as its children's widths: those with a width of their own keep
/// it, the others share what's left of their line
fn lines(own: &[Option<f32>], w: f32, gap: f32) -> Vec<Vec<f32>> {
    const LEAST: f32 = 40.0;
    let taken = |line: &[Option<f32>]| line.iter().map(|c| c.unwrap_or(LEAST)).sum::<f32>() + gap * line.len() as f32;
    let mut lines: Vec<Vec<Option<f32>>> = Vec::new();
    for &child in own {
        match lines.last_mut().filter(|line| taken(line) + child.unwrap_or(LEAST) <= w) {
            Some(line) => line.push(child),
            None => lines.push(vec![child]),
        }
    }
    let widths = |line: Vec<Option<f32>>| {
        let sharing = line.iter().filter(|c| c.is_none()).count();
        let left = w - line.iter().flatten().sum::<f32>() - gap * (line.len() - 1) as f32;
        line.into_iter().map(|c| c.unwrap_or((left / sharing as f32).max(LEAST))).collect()
    };
    lines.into_iter().map(widths).collect()
}

enum PendingAction {
    Close,
    /// `pressed`: one of the dialog's buttons was clicked, which had been there long enough
    LegacyInput { item_id: String, value: String, pressed: bool },
    NodeInput { scope: u64, key: NonZeroU64, node: u32, input: ExtInput, meant: bool },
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
                    action = ev.map(|(item_id, value, pressed)| PendingAction::LegacyInput { item_id, value, pressed });
                }
            }
            DialogKind::Node { root, mount } => {
                let ev = self.draw_node(&state.plugin_id, &state.dialog_id, root, Rect::new(body_x, body_y, inner, content_h));
                if let (None, Some((scope, key)), Some((node, input, meant))) = (&action, *mount, ev) {
                    action = Some(PendingAction::NodeInput { scope, key, node, input, meant });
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
                    let meant = self.settled.is(&bid, Rect::new(bx, fy, bw, 34.0), Instant::now());
                    if clicked && action.is_none() {
                        action = Some(PendingAction::LegacyInput {
                            item_id: btn.id.clone(),
                            value: String::new(),
                            pressed: meant,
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
                            pressed: false,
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
            Some(PendingAction::LegacyInput { item_id, value, pressed }) => {
                dispatch_legacy_and_refresh(&state.plugin_id, &state.dialog_id, &item_id, &value, pressed);
                if !is_open() {
                    self.cleanup_plugin_dialog_state();
                    self.close_dialog();
                    return false;
                }
                true
            }
            Some(PendingAction::NodeInput { scope, key, node, input, meant }) => {
                crate::plugins::services::window_input(&state.plugin_id, scope, key, node, input, meant);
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
                let tw = if let LegacyItem::Row { button, .. } = item { self.beside_button(w, button.as_ref()) } else { tw };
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
    ) -> Option<(String, String, bool)> {
        let label_s = ts(16.0, 500, self.c.strong, 20.0);
        let desc_s = ts(14.0, 400, self.c.subtle, 18.0);
        let tw = (w - 16.0 - 132.0).max(80.0);
        let inside = body.contains(self.press_at.0, self.press_at.1);
        let mut fired: Option<(String, String, bool)> = None;

        for item in items {
            let ih = self.legacy_item_h(item, w);
            match item {
                LegacyItem::Text(text) => {
                    self.p.text(text, x, y, w, &ts(14.0, 400, self.c.default, 18.0), true);
                }
                LegacyItem::Switch { key, label, description, on } => {
                    let (_, clicked) = self.general_switch_row(&format!("pd:{plugin_id}:{dialog_id}:sw:{key}"), label, description, *on, x, y, w);
                    if clicked && inside && fired.is_none() {
                        fired = Some((key.clone(), if *on { "0" } else { "1" }.into(), false));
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
                        fired = Some((key.clone(), (*value - *step).max(*min).to_string(), false));
                    }
                    let vs = ts(16.0, 600, self.c.strong, 20.0);
                    let txt = value.to_string();
                    let tw2 = self.p.measure(&txt, &vs);
                    self.p.text(&txt, bx + bw + (vw - tw2) / 2.0, by + 7.0, vw, &vs, false);
                    if self.button(&format!("pd:{plugin_id}:{dialog_id}:n+:{key}"), "+", None, bx + bw + vw, by, false, *value >= *max)
                        && inside
                        && fired.is_none()
                    {
                        fired = Some((key.clone(), (*value + *step).min(*max).to_string(), false));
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
                        fired = Some((key.clone(), now, false));
                    }
                }
                LegacyItem::Select { key, label, description, value, choices } => {
                    let sel = choices.iter().position(|c| c.0 == *value).unwrap_or(0);
                    let fy = self.option_heading(label, description, x, y, w, &label_s, &desc_s);
                    let labels: Vec<String> = choices.iter().map(|c| c.1.clone()).collect();
                    if let Some(i) = self.dropdown(&format!("pd:{plugin_id}:{dialog_id}:sel:{key}"), labels, sel, Rect::new(x, fy, w, 40.0)) {
                        if let Some(choice) = choices.get(i).filter(|c| c.0 != *value && fired.is_none()) {
                            fired = Some((key.clone(), choice.0.clone(), false));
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
                        fired = Some((id.clone(), if *on { "0" } else { "1" }.into(), false));
                    }
                }
                LegacyItem::Row { id, title, text, button, danger, enabled } => {
                    let tw = self.beside_button(w, button.as_ref());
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
                        let meant = self.settled.is(&bid, Rect::new(bx, by, bw, 34.0), Instant::now());
                        if clicked && *enabled && inside && fired.is_none() {
                            fired = Some((id.clone(), String::new(), meant));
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

    /// Where a horizontal stack's children go, and how tall it is. A button is as wide as its text.
    fn side_by_side(&self, children: &[Node], w: f32, gap: f32) -> (Vec<Rect>, f32) {
        let own = |c: &Node| if let Widget::Button { label, .. } = &c.widget { Some(self.button_w(label, None)) } else { None };
        let (mut places, mut rest, mut bottom) = (Vec::new(), children.iter(), 0.0_f32);
        for line in lines(&children.iter().map(own).collect::<Vec<_>>(), w, gap) {
            let (mut x, y) = (0.0, if places.is_empty() { 0.0 } else { bottom + gap });
            for (cw, child) in line.into_iter().zip(rest.by_ref()) {
                let place = Rect::new(x, y, cw, self.node_height(child, cw));
                bottom = bottom.max(place.bottom());
                x += cw + gap;
                places.push(place);
            }
        }
        (places, bottom)
    }

    /// How wide a widget without a style is by itself, None for one that takes what there is
    pub(super) fn own_w(&self, widget: &Widget) -> Option<f32> {
        match widget {
            Widget::Button { label, .. } => Some(self.button_w(label, None)),
            Widget::Badge { text, .. } => Some(self.p.measure(text, &ts(13.0, 600, self.c.strong, 18.0)).ceil() + 16.0),
            Widget::Image { width, .. } => Some((*width).clamp(16, 160) as f32),
            Widget::Icon(_) => Some(24.0),
            _ => None,
        }
    }

    pub(super) fn node_height(&self, node: &Node, w: f32) -> f32 {
        match &node.widget {
            Widget::Stack { horizontal: false, gap, .. } => {
                let g = f32::from(*gap).min(48.0);
                let sum: f32 = node.children.iter().map(|c| self.node_height(c, w)).sum();
                sum + g * node.children.len().saturating_sub(1) as f32
            }
            Widget::Stack { horizontal: true, gap, .. } => self.side_by_side(&node.children, w, f32::from(*gap).min(48.0)).1,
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

    /// `true` with an input when the button had been there long enough for a click to be meant for it
    pub(super) fn draw_node(&mut self, plugin_id: &str, dialog_id: &str, node: &Node, r: Rect) -> Option<(u32, ExtInput, bool)> {
        let mut out: Option<(u32, ExtInput, bool)> = None;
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
                let (places, _) = self.side_by_side(&node.children, r.w, f32::from(*gap).min(48.0));
                for (child, at) in node.children.iter().zip(places) {
                    let ev = self.draw_node(plugin_id, dialog_id, child, Rect::new(r.x + at.x, r.y + at.y, at.w, at.h));
                    if out.is_none() {
                        out = ev;
                    }
                }
            }
            _ => {
                let fid = format!("pd:{plugin_id}:{dialog_id}:n:{}", node.tag);
                let meant = self.settled.is(&fid, r, Instant::now());
                if let Some(input) = self.draw_dialog_widget(plugin_id, &fid, &node.widget, r) {
                    out = Some((node.tag, input, meant));
                }
            }
        }
        out
    }

    fn draw_dialog_widget(&mut self, plugin_id: &str, id: &str, widget: &Widget, r: Rect) -> Option<ExtInput> {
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
                if let Image::Url(url) = image {
                    self.picture(plugin_id, url, widget, r);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::HostCtx;
    use evi_plugin::{Button, Dialog, Evi, Item, Opt, Plugin, Row};

    fn bare() -> Ui {
        let painter = unsafe {
            let (device, _) = crate::comp::new_device().unwrap();
            crate::paint::Painter::new(&crate::scan::Image::current().unwrap(), &windows::core::Interface::cast(&device).unwrap()).unwrap()
        };
        let data = crate::data::Data { settings: serde_json::json!({}), plugins: vec![], themes: vec![], error: None, read_only: true };
        Ui::with_data(painter, Default::default(), data)
    }

    #[test]
    fn the_click_that_opens_a_dialog_isnt_one_on_it() {
        let mut ui = bare();
        let gear = Rect::new(0.0, 0.0, 32.0, 32.0);
        (ui.mouse, ui.press_at, ui.released) = (Some((8.0, 8.0)), (8.0, 8.0), true);
        assert!(ui.hit(gear).clicked);
        ui.open_dialog(crate::ui::Dialog::Settings("a".into()));
        assert!(!ui.hit(gear).clicked);
        assert_eq!(ui.next_frame(), Some(std::time::Duration::ZERO), "drawn again at once");
    }

    #[test]
    fn buttons_side_by_side_are_as_wide_as_their_text() {
        assert_eq!(lines(&[None, None], 408.0, 8.0), [[200.0, 200.0]]);
        assert_eq!(lines(&[Some(40.0), Some(70.0), None], 400.0, 8.0), [[40.0, 70.0, 274.0]]);
        assert_eq!(lines(&[Some(250.0), None, Some(200.0)], 488.0, 8.0), [vec![250.0, 230.0], vec![200.0]], "what doesn't fit goes under them");
        assert_eq!(lines(&[Some(600.0), Some(80.0)], 488.0, 8.0), [[600.0], [80.0]]);
        assert!(lines(&[], 488.0, 8.0).is_empty());

        let ui = bare();
        let button = |label: &str| Node::new(1, Widget::Button { style: ButtonStyle::Secondary, label: label.into(), icon: None, disabled: false, active: false, active_rgb: None });
        let labels = ["Copy", "Open where it was sent", "Everything they said there", "Close"];
        let (places, h) = ui.side_by_side(&labels.map(button), 488.0, 8.0);
        for (i, (a, label)) in places.iter().zip(labels).enumerate() {
            assert!(a.w == ui.button_w(label, None) && a.right() <= 488.0 && a.bottom() <= h);
            assert!(places[..i].iter().all(|b| b.right() + 8.0 <= a.x || b.bottom() + 8.0 <= a.y));
        }

        let long = labels[2].to_string();
        assert!(ui.beside_button(488.0, Some(&long)) + 16.0 + ui.button_w(&long, None) <= 488.0);
        assert_eq!(ui.beside_button(488.0, Some(&"Run".into())), 340.0);
    }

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
}
