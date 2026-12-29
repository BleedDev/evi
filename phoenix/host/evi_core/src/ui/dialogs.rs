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
    ui::{Align, ButtonStyle, Glyph, Image, Mount, Node, Picker, Scale, TextStyle as UiTextStyle, Widget},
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

/// A name for a dialog that has none of its own, from its id: "export-messages" is "Export Messages"
fn humanize_title(raw: &str) -> String {
    let trimmed = raw.trim();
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

/// The plugin's own title as it wrote it, else one from `fallback`, an id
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
        trimmed.to_string()
    }
}

/// The title of a dialog whose plugin gives it none
fn title_from_id(dialog_id: &str, plugin_id: &str) -> String {
    sanitize_title("", if dialog_id.trim().is_empty() { plugin_id } else { dialog_id })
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

/// The plugin whose dialog is open or about to be
pub(super) fn shown_by() -> Option<String> {
    ACTIVE.lock().ok()?.as_ref().map(|d| d.plugin_id.clone())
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
        title: title_from_id(dialog_id, plugin_id),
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
                title: title_from_id(&pending.dialog_id, &pending.plugin_id),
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

        // Not its title, which can change while someone types in it
        let key = (state.plugin_id.clone(), state.dialog_id.clone());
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

        self.body_scrollbar(body, scroll, max_scroll);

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

    fn text_w(&self, value: &str, style: UiTextStyle) -> f32 {
        self.p.measure(value, &self.node_text_style(style, None)).ceil() + 1.0
    }

    /// How high `draw_text_node` draws it
    pub(super) fn text_node_h(&self, value: &str, style: UiTextStyle, w: f32) -> f32 {
        let st = self.node_text_style(style, None);
        if style == UiTextStyle::Title { st.line } else { self.p.layout(value, &st, w, true).2.max(18.0) }
    }

    pub(super) fn draw_text_node(&self, value: &str, style: UiTextStyle, rgb: Option<u32>, r: Rect) {
        self.p.text(value, r.x, r.y, r.w, &self.node_text_style(style, rgb), style != UiTextStyle::Title);
    }

    fn dialog_button_w(&self, style: ButtonStyle, label: &str, icon: Option<&Image>) -> f32 {
        if style == ButtonStyle::Icon && label.is_empty() {
            return 32.0;
        }
        let text_w = self.p.measure(label, &ts(14.0, 500, self.c.strong, 18.0)).ceil();
        let icon_w = if button_mark(icon, Colour([1.0; 4])).is_some() { BUTTON_ICON } else { 0.0 };
        (2.0 * button_pad(style) + text_w + icon_w).max(32.0)
    }

    /// The rows a picker's choices take in `w`, and how wide each choice is
    fn picker_rows(&self, style: Picker, choices: &[(String, String)], w: f32) -> (Vec<f32>, Vec<Vec<usize>>) {
        let (size, pad, w) = match style {
            Picker::Tabs => (14.0, 20.0, w),
            _ => (13.0, 24.0, w - 2.0 * SEGMENTED_PAD),
        };
        let w = w.max(24.0);
        // As wide as in bold, which the selected one is: choosing one doesn't move the others
        let style = ts(size, 600, self.c.strong, 18.0);
        let widths: Vec<f32> = choices.iter().map(|(_, label)| (self.p.measure(label, &style).ceil() + pad).min(w)).collect();
        let rows = pack_rows(&widths, 4.0, w);
        (widths, rows)
    }

    pub(super) fn picker_height(&self, style: Picker, choices: &[(String, String)], w: f32) -> f32 {
        match style {
            Picker::Radio => (choices.len() as f32 * 32.0 - 4.0).max(0.0),
            Picker::Segmented => {
                let rows = self.picker_rows(style, choices, w).1.len().max(1) as f32;
                2.0 * SEGMENTED_PAD + rows * 34.0 - 4.0
            }
            Picker::Tabs => self.picker_rows(style, choices, w).1.len().max(1) as f32 * 34.0,
            _ => 40.0,
        }
    }

    /// The least a widget takes of a row, and whether it also takes a share of what's left there
    fn width_in_row(&self, node: &Node, max_w: f32) -> (f32, bool) {
        let (w, grows) = match &node.widget {
            Widget::Picker { style: Picker::Radio, .. } => (max_w, true),
            Widget::Picker { style: style @ (Picker::Segmented | Picker::Tabs), choices, .. } => {
                let widths = self.picker_rows(*style, choices, max_w).0;
                let around = if *style == Picker::Segmented { 2.0 * SEGMENTED_PAD } else { 0.0 };
                (widths.iter().sum::<f32>() + 4.0 * widths.len().saturating_sub(1) as f32 + around, false)
            }
            Widget::Text { value, style, .. } => {
                let natural = self.text_w(value, *style);
                if natural <= max_w * 0.55 && !value.contains('\n') { (natural, false) } else { (120.0, true) }
            }
            Widget::Toggle { label, .. } | Widget::Checkbox { label, .. } => {
                // What `switch_row_h` leaves the label
                let natural = self.p.measure(label, &ts(16.0, 500, self.c.strong, 20.0)).ceil() + 1.0 + 16.0 + super::SWITCH_W;
                if natural <= max_w * 0.6 { (natural, false) } else { (160.0, true) }
            }
            // Buttons under each other are as wide as the widest of them
            Widget::Stack { horizontal: false, .. }
                if !node.children.is_empty() && node.children.iter().all(|c| matches!(c.widget, Widget::Button { .. })) =>
            {
                (node.children.iter().map(|c| self.width_in_row(c, max_w).0).fold(0.0, f32::max), false)
            }
            Widget::Picker { .. } | Widget::Input { .. } | Widget::Stack { .. } => (140.0, true),
            widget => self.own_w(widget).map_or((120.0, true), |w| (w, false)),
        };
        (w.min(max_w), grows)
    }

    /// Where a horizontal stack's children go, and how tall it is. What doesn't fit goes under the others.
    fn hstack_layout(&self, children: &[Node], gap: f32, max_w: f32, align: Align) -> (Vec<Rect>, f32) {
        let max_w = max_w.max(0.0);
        let items: Vec<(f32, bool)> = children.iter().map(|c| self.width_in_row(c, max_w)).collect();
        let mut places = Vec::with_capacity(children.len());
        let mut bottom = 0.0_f32;
        for row in pack_rows(&items.iter().map(|i| i.0).collect::<Vec<_>>(), gap, max_w) {
            let y = if places.is_empty() { 0.0 } else { bottom + gap };
            let row = row[0]..row[0] + row.len();
            let widths = share_row(&items[row.clone()], gap, max_w);
            let heights: Vec<f32> = children[row].iter().zip(&widths).map(|(c, &w)| self.node_height(c, w)).collect();
            let row_h = heights.iter().copied().fold(0.0_f32, f32::max);
            let mut x = 0.0_f32;
            for (w, h) in widths.into_iter().zip(heights) {
                let (down, h) = match align {
                    Align::Center => ((row_h - h) * 0.5, h),
                    Align::End => (row_h - h, h),
                    Align::Stretch => (0.0, row_h),
                    _ => (0.0, h),
                };
                places.push(Rect::new(x, y + down, w, h));
                x += w + gap;
            }
            bottom = y + row_h;
        }
        (places, bottom)
    }

    /// How wide a widget without a style is by itself, None for one that takes what there is
    pub(super) fn own_w(&self, widget: &Widget) -> Option<f32> {
        match widget {
            Widget::Button { style, label, icon, .. } => Some(self.dialog_button_w(*style, label, icon.as_ref())),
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
            Widget::Stack { horizontal: true, gap, align, .. } => {
                let g = f32::from(*gap).min(48.0);
                self.hstack_layout(&node.children, g, w, *align).1
            }
            Widget::Card { gap } => {
                let inner = (w - 2.0 * CARD_PAD).max(0.0);
                let sum: f32 = node.children.iter().map(|c| self.node_height(c, inner)).sum();
                sum + f32::from(*gap).min(48.0) * node.children.len().saturating_sub(1) as f32 + 2.0 * CARD_PAD
            }
            Widget::Text { value, style, .. } => self.text_node_h(value, *style, w),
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

    /// Where a vertical stack's child goes in its line `r`: one with a width of its own as the stack says,
    /// the others fill it anyway
    fn across(&self, child: &Node, align: Align, r: Rect) -> Rect {
        let part = match align {
            Align::Center => 0.5,
            Align::End => 1.0,
            _ => return r,
        };
        let own = match &child.widget {
            Widget::Text { value, style, .. } if !value.contains('\n') => self.text_w(value, *style),
            _ => match self.width_in_row(child, r.w) {
                (w, false) => w,
                _ => r.w,
            },
        }
        .min(r.w);
        Rect::new(r.x + (r.w - own) * part, r.y, own, r.h)
    }

    /// `true` with an input when the button had been there long enough for a click to be meant for it
    pub(super) fn draw_node(&mut self, plugin_id: &str, dialog_id: &str, node: &Node, r: Rect) -> Option<(u32, ExtInput, bool)> {
        let mut out: Option<(u32, ExtInput, bool)> = None;
        match &node.widget {
            Widget::Stack { horizontal: false, gap, align, .. } => {
                let g = f32::from(*gap).min(48.0);
                let mut y = r.y;
                for child in &node.children {
                    let h = self.node_height(child, r.w);
                    let place = self.across(child, *align, Rect::new(r.x, y, r.w, h));
                    let ev = self.draw_node(plugin_id, dialog_id, child, place);
                    if out.is_none() {
                        out = ev;
                    }
                    y += h + g;
                }
            }
            Widget::Stack { horizontal: true, gap, align, .. } => {
                let g = f32::from(*gap).min(48.0);
                let (layout, _) = self.hstack_layout(&node.children, g, r.w, *align);
                for (child, rel) in node.children.iter().zip(layout) {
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
                let w = (r.w - 2.0 * CARD_PAD).max(0.0);
                for child in &node.children {
                    let h = self.node_height(child, w);
                    let ev = self.draw_node(plugin_id, dialog_id, child, Rect::new(r.x + CARD_PAD, y, w, h));
                    out = out.or(ev);
                    y += h + f32::from(*gap).min(48.0);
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

    #[allow(clippy::too_many_arguments)]
    pub(super) fn dialog_button(&mut self, id: &str, label: &str, icon: Option<&Image>, style: ButtonStyle, r: Rect, active: bool, disabled: bool) -> bool {
        let bw = self.dialog_button_w(style, label, icon).min(r.w);
        let bh = if style == ButtonStyle::Icon && label.is_empty() { 32.0 } else { 34.0 };
        let br = Rect::new(r.x, r.y + (r.h - bh).max(0.0) * 0.5, bw, bh);
        let resp = if disabled { Resp::default() } else { self.hit(br) };
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let press = self.ease(&format!("{id}:p"), resp.down as u8 as f32, 0.2);
        let s = 0.03 * press * 0.5;
        let dr = br.inset(br.w * s, br.h * s);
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
                        if resp.hover { self.c.strong } else { self.c.interactive },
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
                        if resp.hover { self.c.interactive_hover } else { self.c.interactive },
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
        let mut tx = br.x + if label.is_empty() { (bw - 16.0) * 0.5 } else { button_pad(style) };
        if let Some(mark) = button_mark(icon, fg.alpha(alpha)) {
            let _ = super::people::draw_icon(self, &mark, Rect::new(tx, br.y + (bh - 16.0) * 0.5, 16.0, 16.0));
            tx += BUTTON_ICON;
        }
        self.p.text(label, tx, br.y + (bh - 18.0) * 0.5, (br.right() - 8.0 - tx).max(0.0), &ts(14.0, 500, fg.alpha(alpha), 18.0), false);
        self.p.unclip();
        resp.clicked
    }

    pub(super) fn draw_picker(&mut self, id: &str, style: Picker, choices: &[(String, String)], selected: Option<&String>, r: Rect) -> Option<String> {
        let sel = choices.iter().position(|(k, _)| selected == Some(k));
        match style {
            Picker::Segmented => {
                let (widths, rows) = self.picker_rows(style, choices, r.w);
                self.p.fill(r, 8.0, self.c.input);
                self.p.stroke(r, 8.0, 1.0, self.c.control);
                let mut picked = None;
                let mut ry = r.y + SEGMENTED_PAD;
                for row in rows {
                    let mut rx = r.x + SEGMENTED_PAD;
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
                let (widths, rows) = self.picker_rows(style, choices, r.w);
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
                self.draw_text_node(value, *style, *rgb, r);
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

/// Around the choices of `Picker::Segmented`
const SEGMENTED_PAD: f32 = 3.0;
/// What a button's icon takes, with the space after it
const BUTTON_ICON: f32 = 20.0;

/// Between a button's edge and what's in it
fn button_pad(style: ButtonStyle) -> f32 {
    match style {
        ButtonStyle::Icon => 8.0,
        ButtonStyle::Ghost => 10.0,
        ButtonStyle::Pill => 12.0,
        _ => 13.0,
    }
}

/// A button's icon: one of the SDK's by name (`panel::supported`), None for a name Evi doesn't have
fn button_mark(icon: Option<&Image>, colour: Colour) -> Option<crate::plugins::people::Mark> {
    let image = icon.filter(|i| matches!(i, Image::Named(_)))?.clone();
    let [r, g, b, a] = colour.0.map(|v| (v * 255.0).round() as u8);
    crate::plugins::people::Mark::glyph(&Glyph { image, argb: Some(u32::from_be_bytes([a, r, g, b])), fallback: None }, "")
}

/// Which of `widths` go in each row of `max_w`, in order. One that's too wide has a row of its own.
fn pack_rows(widths: &[f32], gap: f32, max_w: f32) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut taken = 0.0_f32;
    for (i, &w) in widths.iter().enumerate() {
        match rows.last_mut().filter(|_| taken + gap + w <= max_w + 0.01) {
            Some(row) => {
                row.push(i);
                taken += gap + w;
            }
            None => {
                rows.push(vec![i]);
                taken = w;
            }
        }
    }
    rows
}

/// The widths of one row's children, (least, grows), which with their gaps are never wider than `w`: those
/// that grow become equally wide as far as their least widths allow
fn share_row(items: &[(f32, bool)], gap: f32, w: f32) -> Vec<f32> {
    let room = (w - gap * items.len().saturating_sub(1) as f32).max(0.0);
    let mut widths: Vec<f32> = items.iter().map(|i| i.0).collect();
    let least: f32 = widths.iter().sum();
    if least > room {
        widths.iter_mut().for_each(|w| *w *= room / least);
        return widths;
    }
    let mut left = room - items.iter().filter(|i| !i.1).map(|i| i.0).sum::<f32>();
    let mut growing: Vec<usize> = (0..items.len()).filter(|&i| items[i].1).collect();
    while !growing.is_empty() {
        let share = left / growing.len() as f32;
        // One that needs more than its share keeps what it needs, and the others share the rest
        let Some(at) = growing.iter().position(|&i| items[i].0 > share) else {
            growing.iter().for_each(|&i| widths[i] = share);
            break;
        };
        left -= items[growing.remove(at)].0;
    }
    widths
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
        let ui = bare();
        let button = |label: &str| Node::new(1, Widget::Button { style: ButtonStyle::Secondary, label: label.into(), icon: None, disabled: false, active: false, active_rgb: None });
        let labels = ["Copy", "Open where it was sent", "Everything they said there", "Close"];
        let (places, h) = ui.hstack_layout(&labels.map(button), 8.0, 488.0, Align::Center);
        for (i, (a, label)) in places.iter().zip(labels).enumerate() {
            assert!(a.w == ui.dialog_button_w(ButtonStyle::Secondary, label, None) && a.right() <= 488.0 && a.bottom() <= h);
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

    const WINDOW: Rect = Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 };

    /// Draws one frame with the mouse there; `click` lets go of it there
    fn frame<R>(canvas: &crate::preview::Canvas, ui: &mut Ui, mouse: Option<(f32, f32)>, click: bool, draw: impl FnOnce(&mut Ui) -> R) -> R {
        unsafe { ui.painter().begin_surface(&canvas.surface, 96.0).unwrap() };
        (ui.view, ui.window_rect) = (WINDOW, WINDOW);
        (ui.mouse, ui.press_at, ui.released) = (mouse, mouse.unwrap_or_default(), click);
        let out = draw(ui);
        unsafe { ui.painter().end().unwrap() };
        out
    }

    fn choices(labels: &[&str]) -> Vec<(String, String)> {
        labels.iter().map(|l| (l.to_lowercase(), l.to_string())).collect()
    }

    fn picker(style: Picker, labels: &[&str]) -> Widget {
        Widget::Picker { style, choices: choices(labels), selected: None }
    }

    #[test]
    fn a_plugins_title_stays_as_it_wrote_it() {
        for title in ["readme.md", "my-notes", "snake_case", "Export Messages"] {
            assert_eq!(sanitize_title(title, "some-id"), title);
        }
        assert_eq!(sanitize_title("  readme.md\n", "some-id"), "readme.md");
        assert_eq!(sanitize_title("", "export-messages"), "Export Messages");
        assert_eq!(sanitize_title(" \u{7} ", "catch_up_bar"), "Catch Up Bar");
        assert_eq!(title_from_id("questify", "p"), "Questify");
        assert_eq!(title_from_id("  ", "my-plugin"), "My Plugin");
        assert_eq!((humanize_title("myDialog"), humanize_title("--")), ("myDialog".into(), "--".into()));
    }

    #[test]
    fn a_dialogs_new_title_keeps_its_focus_and_scroll() {
        let Some((canvas, mut ui)) = (unsafe { crate::ui::window_tests::bare() }) else { return eprintln!("no graphics here") };
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_all();
        let mut root = Node::new(1, Widget::Stack { horizontal: false, gap: 8, align: Align::Start, wrap: false });
        root.children.push(Node::new(2, Widget::Input { value: "a".into(), placeholder: String::new(), search: false, multiline: false }));
        root.children.extend((3..60).map(|n| Node::text(n, "A line")));
        let open = |id: &str, title: &str| open_mount("p", id, title.into(), 1, NonZeroU64::MIN, root.clone()).unwrap();
        let draw = |ui: &mut Ui| assert!(frame(&canvas, ui, None, false, |ui| ui.plugin_dialog(WINDOW, 1.0)));
        open("d", "One");
        draw(&mut ui);
        ui.focus = Some("pd:p:d:n:2".into());
        ui.anim.insert("dialog:scroll".into(), 40.0);
        open("d", "Two");
        draw(&mut ui);
        assert_eq!((ui.focus.as_deref(), ui.anim["dialog:scroll"]), (Some("pd:p:d:n:2"), 40.0));
        open("other", "Two");
        draw(&mut ui);
        assert_eq!((ui.focus.as_deref(), ui.anim["dialog:scroll"]), (None, 0.0), "another dialog");
        clear_all();
    }

    #[test]
    fn pack_rows_wraps_what_does_not_fit() {
        assert_eq!(pack_rows(&[140.0, 160.0, 150.0, 120.0], 8.0, 360.0), [[0, 1], [2, 3]]);
        assert_eq!(pack_rows(&[400.0, 100.0], 8.0, 300.0), [[0], [1]]);
        assert!(pack_rows(&[], 8.0, 300.0).is_empty());
    }

    #[test]
    fn a_row_is_never_wider_than_its_place() {
        let total = |items: &[(f32, bool)], gap: f32, w: f32| {
            let widths = share_row(items, gap, w);
            assert!(widths.iter().all(|w| *w >= 0.0));
            widths.iter().sum::<f32>() + gap * items.len().saturating_sub(1) as f32
        };
        let three = [(200.0, false), (160.0, true), (120.0, true)];
        for (gap, w) in [(16.0, 488.0), (8.0, 488.0), (4.0, 488.0), (0.0, 488.0), (16.0, 700.0), (48.0, 90.0), (16.0, 0.0)] {
            assert!(total(&three, gap, w) <= w.max(2.0 * gap) + 0.01, "{gap} in {w}");
        }
        assert_eq!(share_row(&[(0.0, true), (0.0, true)], 8.0, 408.0), [200.0, 200.0]);
        assert_eq!(share_row(&three, 4.0, 488.0), [200.0, 160.0, 120.0]);
        assert_eq!(share_row(&three, 0.0, 500.0), [200.0, 160.0, 140.0], "one that needs more than its share");
        assert_eq!(share_row(&[(40.0, false), (70.0, false)], 8.0, 400.0), [40.0, 70.0]);
        assert!(share_row(&[], 8.0, 400.0).is_empty());

        let ui = bare();
        let input = Widget::Input { value: String::new(), placeholder: String::new(), search: false, multiline: false };
        let long = "Something long enough to share its row with the others instead of keeping its own width";
        let row = [
            Node::new(1, Widget::Image { image: Image::Named("Clock".into()), width: 160, height: 40 }),
            Node::new(2, Widget::Toggle { label: long.into(), on: false }),
            Node::text(3, long),
            Node::new(4, input),
            Node::new(5, picker(Picker::Segmented, &["Day", "Week", "Month"])),
            Node::new(6, picker(Picker::Radio, &["Day", "Week"])),
        ];
        for n in 1..=row.len() {
            for w in [0.0, 10.0, 100.0, 300.0, 488.0, 1000.0] {
                for gap in [0.0, 16.0, 48.0] {
                    let (places, h) = ui.hstack_layout(&row[..n], gap, w, Align::Center);
                    assert_eq!(places.len(), n);
                    assert!(places.iter().all(|p| p.right() <= w + 0.05 && p.bottom() <= h + 0.05), "{n} in {w}: {places:?}");
                }
            }
        }
    }

    #[test]
    fn a_card_is_as_high_as_what_is_in_it_and_its_padding() {
        let ui = bare();
        let text = |tag, style| Node::new(tag, Widget::Text { value: "Some text".into(), style, rgb: None });
        let mut card = Node::new(0, Widget::Card { gap: 6 });
        assert_eq!(ui.node_height(&card, 400.0), 24.0);
        card.children = vec![text(1, UiTextStyle::Title), text(2, UiTextStyle::Caption), Node::new(3, picker(Picker::Select, &["A"]))];
        let children: f32 = card.children.iter().map(|c| ui.node_height(c, 376.0)).sum();
        assert_eq!(children, 20.0 + 18.0 + 40.0);
        assert_eq!(ui.node_height(&card, 400.0), children + 2.0 * 6.0 + 24.0);
    }

    #[test]
    fn a_stack_puts_what_has_a_width_where_it_says() {
        let ui = bare();
        let line = Rect::new(10.0, 0.0, 400.0, 34.0);
        let icon = Node::new(1, Widget::Icon(Image::Named("Clock".into())));
        let at = |align| ui.across(&icon, align, line);
        assert_eq!((at(Align::Start), at(Align::Center).x, at(Align::End).right()), (line, 10.0 + 188.0, 410.0));
        assert_eq!(ui.across(&Node::new(1, picker(Picker::Select, &["A"])), Align::End, line), line);
    }

    #[test]
    fn pickers_are_as_high_as_their_rows() {
        let ui = bare();
        let labels = ["Every message", "Only mentions", "Nothing at all"];
        let height = |style, w| ui.node_height(&Node::new(1, picker(style, &labels)), w);
        assert_eq!((height(Picker::Select, 488.0), height(Picker::Select, 60.0)), (40.0, 40.0));
        assert_eq!((height(Picker::Radio, 488.0), height(Picker::Radio, 60.0)), (92.0, 92.0));
        assert_eq!((height(Picker::Segmented, 1000.0), height(Picker::Segmented, 60.0)), (36.0, 104.0), "one under the other");
        assert_eq!((height(Picker::Tabs, 1000.0), height(Picker::Tabs, 60.0)), (34.0, 102.0));
    }

    #[test]
    fn a_click_on_a_choice_picks_it() {
        let Some((canvas, mut ui)) = (unsafe { crate::ui::window_tests::bare() }) else { return eprintln!("no graphics here") };
        let options = choices(&["Day", "Week", "Month"]);
        for style in [Picker::Segmented, Picker::Tabs, Picker::Radio] {
            // Side by side, and under each other
            for w in [488.0, 40.0] {
                let r = Rect::new(20.0, 20.0, w, ui.picker_height(style, &options, w));
                let second = match style {
                    Picker::Radio => (r.x + 14.0, r.y + 32.0 + 14.0),
                    _ if w == 40.0 => (r.x + 10.0, r.y + 34.0 + 15.0),
                    _ => (r.x + SEGMENTED_PAD + ui.picker_rows(style, &options, w).0[0] + 12.0, r.y + 15.0),
                };
                for selected in [None, Some("day".to_string())] {
                    let mut at = |mouse, click| frame(&canvas, &mut ui, mouse, click, |ui| ui.draw_picker("p", style, &options, selected.as_ref(), r));
                    assert_eq!((at(None, false), at(Some(second), false)), (None, None), "{style:?}: nobody clicked");
                    assert_eq!(at(Some(second), true).as_deref(), Some("week"), "{style:?} in {w}");
                    assert_eq!(at(Some((r.right() + 5.0, r.bottom() + 5.0)), true), None);
                }
            }
        }

        let r = Rect::new(20.0, 20.0, 200.0, 40.0);
        let mut at = |mouse, click| frame(&canvas, &mut ui, mouse, click, |ui| (ui.draw_picker("s", Picker::Select, &options, None, r), ui.menu.is_some()));
        assert_eq!(at(None, false), (None, false));
        assert_eq!(at(Some((30.0, 30.0)), true), (None, true), "a click opens its list");
        ui.menu = None;
        ui.menu_pick = Some(("s".into(), 2));
        assert_eq!(frame(&canvas, &mut ui, None, false, |ui| ui.draw_picker("s", Picker::Select, &options, None, r)).as_deref(), Some("month"));
    }

    #[test]
    fn a_button_has_room_for_an_icon_it_can_draw() {
        let Some((canvas, mut ui)) = (unsafe { crate::ui::window_tests::bare() }) else { return eprintln!("no graphics here") };
        let named = |name: &str| Some(Image::Named(name.into()));
        for style in [ButtonStyle::Primary, ButtonStyle::Secondary, ButtonStyle::Ghost, ButtonStyle::Pill, ButtonStyle::Icon, ButtonStyle::Danger] {
            let w = |icon: Option<Image>| ui.dialog_button_w(style, "Remind me", icon.as_ref());
            assert_eq!(w(named("Clock")), w(None) + BUTTON_ICON);
            assert_eq!(w(named("NoSuchIcon")), w(None), "no gap for one Evi doesn't have");
            assert_eq!(w(Some(Image::Svg("<svg/>".into()))), w(None));
        }
        let mut inked = |icon: Option<Image>| {
            let r = Rect::new(20.0, 20.0, 100.0, 34.0);
            frame(&canvas, &mut ui, None, false, |ui| ui.dialog_button("b", "", icon.as_ref(), ButtonStyle::Icon, r, false, false));
            unsafe { canvas.pixels() }.unwrap().iter().any(|&b| b != 0)
        };
        assert!(inked(named("Clock")) && !inked(None));
    }
}
