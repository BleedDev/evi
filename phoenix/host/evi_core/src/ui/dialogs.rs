//! Build-independent host modal dialog engine backing:
//! - Legacy `Evi::show()` / `Evi::hide()` (`Host::show`, `Vtable::{dialog, input}` guarded by `covers()`)
//! - Declarative `Resource::View { at: Mount::Dialog { id }, root }` (opened via `Evi::show(id)`)
//! - Command `Outcome::View { title, root }`
//!
//! Rendered inside Evi's existing DirectComposition modal overlay (`ui.rs` + `render.rs`).

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::num::NonZeroU64;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    LazyLock, Mutex,
};

use evi_plugin::extensions::ui::Node;
use evi_plugin::{covers, Str, Vtable, LABEL_SEP};

mod draw;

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
}
