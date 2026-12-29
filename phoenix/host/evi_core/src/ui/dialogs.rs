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

use evi_plugin::extensions::ui::{Mount, Node};
use evi_plugin::{covers, Str, Vtable, LABEL_SEP};

mod draw;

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
/// `Vtable::dialog` synchronously, avoiding a deadlock if the plugin holds its own mutex.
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
    crate::render::dialog_opened();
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
    crate::render::dialog_opened();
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

#[cfg(test)]
mod tests {
    use super::{draw::*, *};
    use crate::ui::{Rect, Ui};
    use evi_plugin::extensions::ui::{Align, ButtonStyle, Image, Picker, TextStyle as UiTextStyle, Widget};
    use crate::host::HostCtx;
    use evi_plugin::{Button, Dialog, Evi, Item, Opt, Plugin, Row};

    fn bare() -> Ui {
        unsafe { crate::ui::window_tests::bare() }.unwrap().1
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
        let _alone = crate::discord::fixture_alone();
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
    fn frame<R>(canvas: &crate::ui::window_tests::Canvas, ui: &mut Ui, mouse: Option<(f32, f32)>, click: bool, draw: impl FnOnce(&mut Ui) -> R) -> R {
        canvas.begin(ui);
        (ui.view, ui.window_rect) = (WINDOW, WINDOW);
        (ui.mouse, ui.press_at, ui.released) = (mouse, mouse.unwrap_or_default(), click);
        let out = draw(ui);
        canvas.end(ui);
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

    #[cfg(windows)]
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
