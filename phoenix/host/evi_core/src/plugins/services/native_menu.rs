//! Resolve the exact action the user saw. Menu captions are presentation,
//! never identifiers. A menu open across a reorder, reload or account switch
//! cannot silently select the new occupant of a row.
use super::*;
use crate::{menus::Entry, plugins::UiItem};
use choices::Grant;
use evi_plugin::{extensions::menus::{Clip, Row}, links};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{atomic::{AtomicU64, Ordering}, Mutex, Weak},
};

const PREFIX: &str = "\u{1e}ext:";
const MAX_OPEN_MENUS: usize = 128;

static MENU_SEQ: AtomicU64 = AtomicU64::new(1);
static OPEN_MENUS: Mutex<VecDeque<Snapshot>> = Mutex::new(VecDeque::new());

#[derive(Debug, PartialEq)]
enum Delivery {
    Legacy(Option<u32>),
    Command(String),
    Copy(String),
    Grant(Grant),
    Setting { tag: u32, key: String, value: Value },
}

struct Snapshot {
    plugin: String,
    owner: Weak<HostCtx>,
    scope: u64,
    menu_rev: u64,
    tag: u32,
    kind: Menu,
    target_id: u64,
    line: String,
    request_token: Option<u64>,
    actions: HashMap<String, Delivery>,
}

fn remember(snapshot: Snapshot) {
    if snapshot.actions.is_empty() { return; }
    if let Ok(mut open) = OPEN_MENUS.lock() {
        while open.len() >= MAX_OPEN_MENUS { open.pop_front(); }
        open.push_back(snapshot);
    }
}

pub(in crate::plugins) fn clear_plugin(id: &str) {
    if let Ok(mut open) = OPEN_MENUS.lock() { open.retain(|s| s.plugin != id); }
}

pub(in crate::plugins) fn clear_all() {
    if let Ok(mut open) = OPEN_MENUS.lock() { open.clear(); }
}

pub(super) fn text_ok(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 128 && review::plain(s) && !s.contains(char::is_control)
}

/// As `text_ok`, with room for a long name in a long sentence
pub(super) fn label_ok(s: &str) -> bool {
    text_ok(s) || s.len() <= 256 && !s.trim().is_empty() && review::plain(s) && !s.contains(char::is_control)
}

fn clip(c: &Clip) -> Option<(&'static str, String)> {
    Some(match c {
        Clip::Id(id) => ("Copy ID", id.to_string()),
        Clip::Timestamp { id, relative } => (
            if *relative { "Copy relative timestamp" } else { "Copy timestamp" },
            links::timestamp(*id, *relative),
        ),
        Clip::Link(d) => (if d.message.is_some() { "Copy message link" } else { "Copy channel link" }, d.link()),
        Clip::Profile(id) => ("Copy profile link", links::profile(*id)),
        Clip::GuildWidget(id) => ("Copy public server widget link", format!("https://discord.com/api/guilds/{id}/widget.png?style=banner1")),
        Clip::Gif(url) if links::gif_share(url) => ("Copy GIF link", url.clone()),
        _ => return None,
    })
}

struct Tree {
    seq: u64,
    blocked: u32,
    plugin: String,
    options: Vec<(UiItem, Value)>,
    commands: HashSet<String>,
    actions: HashMap<String, Delivery>,
    count: usize,
}

impl Tree {
    fn new(plugin: String, blocked: u32) -> Self {
        Self {
            seq: MENU_SEQ.fetch_add(1, Ordering::Relaxed),
            blocked,
            plugin,
            options: Vec::new(),
            commands: HashSet::new(),
            actions: HashMap::new(),
            count: 0,
        }
    }

    fn item(&mut self, label: &str, detail: Option<&str>, action: Option<Delivery>) -> Option<MenuItem> {
        if !label_ok(label) || detail.is_some_and(|s| !label_ok(s)) || self.count >= 192 {
            return None;
        }
        self.count += 1;
        let id = format!("{PREFIX}{:x}:{}", self.seq, self.count);
        let mut item = MenuItem::new(&id, label);
        item.subtext = detail.map(str::to_owned);
        if let Some(a) = action { self.actions.insert(id, a); }
        Some(item)
    }

    fn snapshot(&mut self, ctx: &HostCtx, scope: u64) -> Option<()> {
        let s = ctx.people.try_lock().ok()?;
        if !s.current() || s.scope.0 != scope { return None; }
        for option in &s.options {
            let (UiItem::Switch { key, .. } | UiItem::Select { key, .. }) = option else { continue };
            self.options.push((option.clone(), s.settings.get(key).cloned().unwrap_or(Value::Null)));
        }
        Some(())
    }

    fn setting(&mut self, tag: u32, key: &str, depth: usize) -> Option<Entry> {
        let mut opts = self.options.iter().filter(|(o, _)| {
            matches!(o, UiItem::Switch { key: k, .. } | UiItem::Select { key: k, .. } if k == key)
        });
        let (option, value) = opts.next()?.clone();
        if opts.next().is_some() || !text_ok(key) { return None; }
        let make = |value| Some(Delivery::Setting { tag, key: key.to_owned(), value });
        match option {
            UiItem::Switch { label, default, .. } => {
                let on = value.as_bool().unwrap_or(default);
                let mut item = self.item(&label, Some(if on { "On" } else { "Off" }), make(json!(!on)))?;
                item.checked = Some(on);
                Some(item.into())
            }
            UiItem::Select { label, default, choices, .. } if depth < 3 && !choices.is_empty() && choices.len() <= 32 => {
                let selected = value.as_str().filter(|v| choices.iter().any(|(k, _)| k == v)).unwrap_or(&default);
                let detail = &choices.iter().find(|(k, _)| k == selected)?.1;
                let item = self.item(&label, Some(detail), None)?;
                let mut children = Vec::new();
                for (v, name) in &choices {
                    let mut child = self.item(name, None, make(json!(v)))?;
                    child.checked = Some(v == selected);
                    children.push(child.into());
                }
                Some(Entry::group(item, children))
            }
            _ => None,
        }
    }

    fn rows(&mut self, rows: &[Row], depth: usize) -> Option<Vec<Entry>> {
        self.render(rows, depth, cfg!(test) || crate::native_ui::navigation::available())
    }

    fn render(&mut self, rows: &[Row], depth: usize, navigation: bool) -> Option<Vec<Entry>> {
        if depth > 3 || rows.is_empty() || rows.len() > 64 { return None; }
        let mut result = Vec::new();
        for row in rows {
            let entry = match row {
                Row::Group { label, detail, children } => {
                    let item = self.item(label, detail.as_deref(), None)?;
                    let children = self.render(children, depth + 1, navigation)?;
                    if children.is_empty() { continue; }
                    Entry::group(item, children)
                }
                Row::Separator => Entry::separator(),
                Row::Disabled { label, detail } => MenuItem { disabled: true, ..self.item(label, detail.as_deref(), None)? }.into(),
                Row::Command { key, label, detail, checked, danger } => {
                    if key.is_empty() || key.len() > 512 || !review::plain(key) || !self.commands.insert(key.clone()) {
                        return None;
                    }
                    let mut item = self.item(label, detail.as_deref(), Some(Delivery::Command(key.clone())))?;
                    item.checked = *checked;
                    item.danger = *danger;
                    item.into()
                }
                Row::Copy(value) => {
                    let (label, text) = clip(value)?;
                    let detail = if text.len() <= 80 { Some(text.as_str()) } else { text.split('/').nth(2) };
                    self.item(label, detail, Some(Delivery::Copy(text.clone())))?.into()
                }
                Row::WindowsShortcut { tag } => {
                    if depth >= 3 || !text_ok(&self.plugin) { continue; }
                    let detail = format!("{} · Until disabled or account changes", self.plugin);
                    let mut keys = Vec::new();
                    for (vk, k) in choices::free(self.blocked) {
                        let leaf = self.item(
                            &format!("Allow Ctrl+Shift+{} globally", k.key),
                            Some(&detail),
                            Some(Delivery::Grant(Grant::Key(*tag, vk))),
                        )?;
                        keys.push(leaf.into());
                    }
                    if keys.is_empty() { continue; }
                    Entry::group(self.item("Set Windows shortcut", Some("Also works outside Phoenix"), None)?, keys)
                }
                Row::ImportSound { tag, name } => {
                    if !sounds::supported(name) || !text_ok(&self.plugin) { continue; }
                    let detail = format!("{} · 16-bit PCM, up to 2 seconds", self.plugin);
                    self.item("Choose WAV for this session…", Some(&detail), Some(Delivery::Grant(Grant::Wave(*tag, name.clone()))))?.into()
                }
                Row::Setting { tag, key } => match self.setting(*tag, key, depth) {
                    Some(option) => option,
                    None => continue,
                },
                Row::AlertSettings => {
                    if depth >= 3 { continue; }
                    let mut flags = Vec::new();
                    for (label, checked, grant) in choices::flags() {
                        let mut leaf = self.item(label, Some(if checked { "On" } else { "Off" }), Some(Delivery::Grant(grant)))?;
                        leaf.checked = Some(checked);
                        flags.push(leaf.into());
                    }
                    if flags.is_empty() { continue; }
                    Entry::group(self.item("All plugin alerts", None, None)?, flags)
                }
                Row::Jump(d) => {
                    if !navigation { continue; }
                    let label = if d.message.is_some() { "Jump to message" } else { "Go to channel" };
                    let mut entry = Entry::from(self.item(label, Some(&d.channel.to_string()), None)?);
                    entry.destination = Some(*d);
                    entry
                }
                _ => continue,
            };
            result.push(entry);
        }
        Some(result)
    }
}

/// Where Phoenix has no submenus: a submenu's first rows in the menu itself, with its name under them.
/// Not what only works with submenus (`choices::enabled`).
fn plain(rows: Vec<Entry>, tree: &Tree, name: &str) -> Vec<Entry> {
    let works = |r: &Entry| tree.actions.get(&r.id).is_some_and(|a| !matches!(a, Delivery::Grant(_)));
    let mut rows: Vec<_> = rows.into_iter().filter(works).take(8).collect();
    for row in &mut rows {
        row.item.subtext.get_or_insert_with(|| name.into());
    }
    rows
}

fn build(l: &Loaded, blocked: u32, scope: u64, tag: u32, m: &MenuEntry, id: u64, line: &str) -> Option<(Vec<Entry>, Tree)> {
    let mut choices = &m.children;
    let reply;
    if m.conditional {
        let (_call, vt) = l.enter()?;
        if matches!(menu_event(vt, tag, &m.menu, id, MenuEvent::Visible, line), Reply::Hidden | Reply::Cancel) {
            return None;
        }
        reply = menu_event(vt, tag, &m.menu, id, MenuEvent::Children, line);
        match &reply {
            Reply::Hidden | Reply::Cancel => return None,
            Reply::MenuTree(rows) => {
                let mut tree = Tree::new(l.id.clone(), blocked);
                tree.snapshot(&l.ctx, scope)?;
                let group = tree.item(&m.row.label, None, None)?;
                let children = tree.rows(rows, 0)?;
                if children.is_empty() { return None; }
                if !cfg!(test) && !crate::native_ui::menu::available() {
                    return Some((plain(children, &tree, &m.row.label), tree));
                }
                return Some((vec![Entry::group(group, children)], tree));
            }
            Reply::MenuRows(rows) => {
                let mut tree = Tree::new(l.id.clone(), blocked);
                tree.snapshot(&l.ctx, scope)?;
                let mut entries = tree.rows(rows, 0)?;
                if !cfg!(test) && !crate::native_ui::menu::available() {
                    entries = entries.into_iter().flat_map(|e| if e.children.is_empty() { vec![e] } else { plain(e.children, &tree, &e.item.label) }).collect();
                    entries.retain(|e| tree.actions.contains_key(&e.id));
                }
                entries.truncate(8);
                return Some((entries, tree));
            }
            Reply::Children(c) if c.is_empty() => return None,
            Reply::Children(c) => choices = c,
            _ => {}
        }
    }
    let mut tree = Tree::new(l.id.clone(), u32::MAX);
    let single = choices.is_empty();
    let rows = if single { std::slice::from_ref(&m.row) } else { choices.as_slice() };
    let mut out = Vec::new();
    for (i, c) in rows.iter().take(8).enumerate() {
        if !valid_choice(c) { continue; }
        let mut item = tree.item(&c.label, (!single).then_some(&m.row.label), Some(Delivery::Legacy((!single).then_some(i as u32))))?;
        item.danger = m.row.danger || c.danger;
        out.push(item.into());
    }
    Some((out, tree))
}

fn registrations(ctx: &HostCtx, kind: &Menu) -> Option<(u64, Vec<(NonZeroU64, u32, MenuEntry)>)> {
    let s = ctx.people.try_lock().ok()?;
    if !s.current() { return None; }
    let mut entries: Vec<_> = s.registry.entries().filter_map(|(k, t, r)| match r {
        Resource::Menu(m) if &m.menu == kind => Some((k, t, m.clone())),
        _ => None,
    }).collect();
    entries.sort_by_key(|(k, _, m)| (std::cmp::Reverse(m.priority), *k));
    Some((s.scope.0, entries))
}

fn pending(l: &Loaded, scope: u64, line: &str, blocked: u32) -> Option<(Entry, Tree, u32, u64)> {
    if target(line)?.0 != Menu::Attach || !choices::enabled() { return None; }
    let req = {
        let s = l.ctx.people.try_lock().ok()?;
        if !s.current() || s.scope.0 != scope { return None; }
        let request = crate::try_lock(&l.ctx.choices)?.clone();
        request.filter(|r| r.live())?
    };
    let mut tree = Tree::new(l.id.clone(), blocked);
    let mut children = tree.rows(&[req.row], 0)?;
    children.push(tree.item("Decline request", None, Some(Delivery::Grant(Grant::Cancel(req.tag))))?.into());
    let group = tree.item(&format!("Request from {}", l.id), None, None)?;
    Some((Entry::group(group, children), tree, req.tag, req.token))
}

fn current_menu_rev(ctx: &HostCtx, scope: u64) -> Option<u64> {
    let s = ctx.people.try_lock().ok()?;
    (s.current() && s.scope.0 == scope).then_some(s.menu_rev)
}

pub(in crate::plugins) fn menu(l: &Loaded, blocked: u32, line: &str) -> Vec<Entry> {
    let ctx = &l.ctx;
    let Some((kind, id)) = target(line) else { return Vec::new() };
    let Some((scope, matches)) = registrations(ctx, &kind) else { return Vec::new() };
    let mut items: Vec<Entry> = dms::menu(ctx, line).into_iter().map(Entry::from).collect();
    if items.len() > 1 && (cfg!(test) || crate::native_ui::menu::available()) {
        items = vec![Entry::group(MenuItem::new("pins", "Manage pins"), items)];
    }
    let save = |tag, request_token, actions| {
        let menu_rev = current_menu_rev(ctx, scope)?;
        remember(Snapshot {
            plugin: l.id.clone(), owner: Arc::downgrade(ctx), scope, menu_rev, tag,
            kind: kind.clone(), target_id: id, line: line.to_owned(), request_token, actions,
        });
        Some(())
    };
    if let Some((entry, tree, tag, token)) = pending(l, scope, line, blocked) {
        if save(tag, Some(token), tree.actions).is_some() { items.push(entry); }
    }
    for (_, tag, m) in matches {
        if items.len() >= 8 { break; }
        if let Some((rows, tree)) = build(l, blocked, scope, tag, &m, id, line) {
            if save(tag, None, tree.actions).is_none() { break; }
            items.extend(rows.into_iter().take(8 - items.len()));
        }
    }
    items
}

pub(in crate::plugins) fn clicked(l: &Loaded, blocked: u32, item: &str, line: &str) -> bool {
    let ctx = &l.ctx;
    let Some((_call, vt)) = l.enter() else { return true };
    if dms::clicked(ctx, vt, item, line) { return true; }
    if !item.starts_with(PREFIX) { return false; }
    let (scope, menu_rev) = {
        let Ok(s) = ctx.people.try_lock() else { return true };
        if !s.current() { return true; }
        (s.scope.0, s.menu_rev)
    };
    let resolved = OPEN_MENUS.lock().ok().and_then(|mut open| {
        let pos = open.iter().rposition(|s| {
            s.line == line && s.scope == scope && s.menu_rev == menu_rev
                && s.owner.ptr_eq(&Arc::downgrade(ctx)) && s.actions.contains_key(item)
        })?;
        let action = open[pos].actions.remove(item)?;
        let s = &open[pos];
        let out = (s.scope, s.tag, s.kind.clone(), s.target_id, s.request_token, action);
        if open[pos].actions.is_empty() { open.remove(pos); }
        Some(out)
    });
    let Some((scope, tag, kind, id, request_token, action)) = resolved else { return true };
    match action {
        Delivery::Legacy(index) => { menu_event(vt, tag, &kind, id, MenuEvent::Pressed(index), line); }
        Delivery::Command(command) => unsafe {
            send(vt, &Event::MenuCommand {
                tag, target: kind.clone(), id, command,
                message: (kind == Menu::Message).then(|| message_ids(id, line)),
            });
        },
        Delivery::Copy(text) => if !write_clipboard(&text, true) {
            crate::notices::plugin(&ctx.id, "Clipboard unavailable", "", "info", false);
        },
        Delivery::Grant(grant) => choices::activate(l, scope, request_token, grant, blocked),
        Delivery::Setting { tag, key, value } => if let Err(e) = panel::queue(ctx, tag, key, value) {
            unsafe { send(vt, &Event::Completed { tag, result: Err(e) }) };
        },
    }
    true
}

// Allocate and fill the clipboard buffer before emptying the clipboard, freeing on any error.
pub(crate) fn write_clipboard(text: &str, require_foreground: bool) -> bool {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HWND},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        },
        UI::WindowsAndMessaging::GetForegroundWindow,
    };
    let owner = if require_foreground {
        if cfg!(test) || crate::discord::confirmed().is_none() { return false; }
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() || crate::pages::MAIN.lock().ok().and_then(|w| *w) != Some(hwnd.0 as isize) {
            return false;
        }
        hwnd
    } else {
        HWND(std::ptr::null_mut())
    };
    let utf16: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, utf16.len() * 2) else { return false };
        let p = GlobalLock(h).cast::<u16>();
        let mut ok = false;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), p, utf16.len());
            let _ = GlobalUnlock(h);
            if OpenClipboard(owner).is_ok() {
                ok = EmptyClipboard().is_ok() && SetClipboardData(13, HANDLE(h.0)).is_ok();
                let _ = CloseClipboard();
            }
        }
        if !ok { let _ = GlobalFree(h); }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::links::Destination;

    #[test]
    fn missing_navigation_prunes_only_affected_branches() {
        let d = Destination { channel: NonZeroU64::MIN, guild: None, message: None };
        let r = vec![
            Row::group("jump only", vec![Row::Jump(d)]),
            Row::group("mixed", vec![Row::Jump(d), Row::Copy(Clip::Link(d))]),
        ];
        let mut t = Tree::new(String::new(), u32::MAX);
        let rows = t.render(&r, 0, false).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].children[0].label, "Copy channel link");
        assert_eq!(t.actions.len(), 1);
    }

    #[test]
    fn without_submenus_their_rows_are_in_the_menu() {
        let mut files: Vec<Row> = (0..9).map(|n| Row::command(n.to_string(), format!("{n}.zip"))).collect();
        files[1] = files[1].clone().detail("Clean");
        files.insert(0, Row::group("more", vec![Row::command("x", "x")]));
        files.insert(0, Row::ImportSound { tag: 1, name: "plugin-alert".into() });
        let mut tree = Tree::new("scanner".into(), u32::MAX);
        let all = tree.rows(&files, 0).unwrap();
        assert_eq!(all.len(), 11);
        let rows = plain(all, &tree, "Scan");
        assert!(rows.len() == 8 && rows.iter().all(|r| r.children.is_empty()));
        assert_eq!([0, 1].map(|n| (rows[n].label.as_str(), rows[n].subtext.as_deref())), [("0.zip", Some("Scan")), ("1.zip", Some("Clean"))]);
        assert_eq!(tree.actions[&rows[0].id], Delivery::Command("0".into()));
    }

    #[test]
    fn separators_and_disabled_rows_do_nothing() {
        let up = Row::Disabled { label: "Move Up".into(), detail: None };
        let sub = Row::group("Move to Category", vec![Row::command("1", "Games").checked(true), Row::Separator, Row::command("new", "New Category")]);
        let mut tree = Tree::new(String::new(), u32::MAX);
        let rows = tree.rows(&[sub, up], 0).unwrap();
        let sub = &rows[0].children;
        assert_eq!((sub[0].checked, sub[1].separator, sub[2].label.as_str()), (Some(true), true, "New Category"));
        assert!(rows[1].disabled && !tree.actions.contains_key(&rows[1].id) && !tree.actions.contains_key(&sub[1].id));
        assert_eq!(tree.actions.len(), 2);
    }

    #[test]
    fn identity_changes_across_reorders_and_accounts() {
        let a = Row::command("one", "Same title");
        let b = Row::command("two", "Same title");
        let render = |rows: Vec<Row>| Tree::new(String::new(), u32::MAX).rows(&rows, 0);
        let r = render(vec![a.clone(), b.clone()]).unwrap();
        assert_ne!(r[0].id, r[1].id);
        assert_ne!(r[0].id, render(vec![b.clone(), a.clone()]).unwrap()[0].id);
        assert_ne!(r[0].id, render(vec![a.clone(), b]).unwrap()[0].id);
        assert!(render(vec![a.clone(), a]).is_none());
        assert!(render(vec![Row::command("k", "\u{202e}Copy")]).is_none());
        assert!(render(vec![Row::Copy(Clip::Gif("https://example.invalid/secret.gif".into()))]).is_none());
    }

    #[test]
    fn jump_rows_populate_native_destination_and_clear_evicts() {
        let dest = Destination { channel: NonZeroU64::new(42).unwrap(), guild: NonZeroU64::new(7), message: NonZeroU64::new(99) };
        let mut tree = Tree::new(String::new(), u32::MAX);
        let entries = tree.render(&[Row::Jump(dest)], 0, true).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].destination, Some(dest));
        let mut cmd_tree = Tree::new(String::new(), u32::MAX);
        assert!(cmd_tree.rows(&[Row::command("act", "Act")], 0).is_some());
        let ctx = HostCtx::new("menu-clear-test");
        remember(Snapshot {
            plugin: "menu-clear-test".into(), owner: Arc::downgrade(&ctx), scope: 1, menu_rev: 0, tag: 1,
            kind: Menu::Attach, target_id: 42, line: "attach".into(), request_token: None, actions: cmd_tree.actions,
        });
        assert!(OPEN_MENUS.lock().unwrap().iter().any(|s| s.plugin == "menu-clear-test"));
        clear_plugin("menu-clear-test");
        assert!(!OPEN_MENUS.lock().unwrap().iter().any(|s| s.plugin == "menu-clear-test"));
    }
}
