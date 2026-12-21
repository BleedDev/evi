//! Resolve the exact action the user saw. Menu captions are presentation,
//! never identifiers. A menu open across a reorder, reload or account switch
//! cannot silently select the new occupant of a row.
use super::*;
use crate::{menus::Entry, plugins::UiItem};
use choices::Grant;
use evi_plugin::{
    extensions::menus::{Clip, Row},
    links::{self, Destination},
};
use std::{
    collections::{hash_map::DefaultHasher, HashMap, HashSet},
    hash::{Hash, Hasher},
};

const PREFIX: &str = "\u{1e}ext:";
#[derive(Debug, PartialEq, Hash)]
enum Delivery {
    Legacy(Option<u32>),
    Command(String),
    Copy(String),
    Jump(Destination),
    Grant(Grant),
    Setting { tag: u32, key: String, value: Value },
}

pub(super) fn text_ok(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 128 && review::plain(s) && !s.contains(char::is_control)
}
fn clip(c: &Clip) -> Option<(&'static str, String)> {
    Some(match c {
        Clip::Id(id) => ("Copy ID", id.to_string()),
        Clip::Timestamp { id, relative } => (
            if *relative { "Copy relative timestamp" } else { "Copy timestamp" },
            links::timestamp(*id, *relative),
        ),
        Clip::Link(d) => (
            if d.message.is_some() {
                "Copy message link"
            } else {
                "Copy channel link"
            },
            d.link(),
        ),
        Clip::Profile(id) => ("Copy profile link", links::profile(*id)),
        Clip::GuildWidget(id) => (
            "Copy public server widget link",
            format!("https://discord.com/api/guilds/{id}/widget.png?style=banner1"),
        ),
        Clip::Gif(url) if links::gif_share(url) => ("Copy GIF link", url.clone()),
        _ => return None,
    })
}
struct Tree {
    prefix: String,
    blocked: u32,
    plugin: String,
    options: Vec<(UiItem, Value)>,
    commands: HashSet<String>,
    actions: HashMap<String, Delivery>,
    count: usize,
}
impl Tree {
    fn new(scope: u64, key: NonZeroU64, line: &str, entry: &MenuEntry, content: &impl serde::Serialize) -> Option<Self> {
        let mut hash = DefaultHasher::new();
        line.hash(&mut hash);
        serde_json::to_vec(&(entry, content)).ok()?.hash(&mut hash);
        Some(Self {
            blocked: u32::MAX,
            plugin: String::new(),
            options: vec![],
            prefix: format!("{PREFIX}{scope}:{key}:{:x}", hash.finish()),
            commands: HashSet::new(),
            actions: HashMap::new(),
            count: 0,
        })
    }
    fn item(&mut self, label: &str, detail: Option<&str>, action: Option<Delivery>) -> Option<MenuItem> {
        if !text_ok(label) || detail.is_some_and(|s| !text_ok(s)) || self.count >= 192 {
            return None;
        }
        self.count += 1;
        // Availability can change without changing the plugin's JSON. Include
        // the actual grant so a stale leaf can never authorize a different key.
        let mut id = format!("{}:{}", self.prefix, self.count);
        if let Some(delivery) = &action {
            let mut hash = DefaultHasher::new();
            delivery.hash(&mut hash);
            id.push_str(&format!(":{:x}", hash.finish()));
        }
        let mut item = MenuItem::new(&id, label);
        item.subtext = detail.map(str::to_owned);
        if let Some(a) = action {
            self.actions.insert(id, a);
        }
        Some(item)
    }
    fn snapshot(&mut self, ctx: &HostCtx, scope: u64) -> Option<()> {
        let s = ctx.people.try_lock().ok()?;
        if !s.current() || s.scope.0 != scope {
            return None;
        }
        for option in &s.options {
            let key = match option {
                UiItem::Switch { key, .. } | UiItem::Select { key, .. } => key,
                _ => continue,
            };
            let value = s.settings.get(key).cloned().unwrap_or(Value::Null);
            self.options.push((option.clone(), value));
        }
        Some(())
    }
    fn setting(&mut self, tag: u32, key: &str, depth: usize) -> Option<Entry> {
        let mut options = self
            .options
            .iter()
            .filter(|(option, _)| matches!(option,UiItem::Switch{key:k,..}|UiItem::Select{key:k,..} if k==key));
        let (option, value) = options.next()?.clone();
        if options.next().is_some() || !text_ok(key) {
            return None;
        }
        let make = |value| {
            Some(Delivery::Setting {
                tag,
                key: key.to_owned(),
                value,
            })
        };
        match option {
            UiItem::Switch { label, default, .. } => {
                let on = value.as_bool().unwrap_or(default);
                let mut item = self.item(&label, Some(if on { "On" } else { "Off" }), make(json!(!on)))?;
                item.checked = Some(on);
                Some(item.into())
            }
            UiItem::Select {
                label, default, choices, ..
            } if depth < 3 && !choices.is_empty() && choices.len() <= 32 => {
                let selected = value.as_str().filter(|v| choices.iter().any(|(k, _)| k == v)).unwrap_or(&default);
                let detail = &choices.iter().find(|(k, _)| k == selected)?.1;
                let item = self.item(&label, Some(detail), None)?;
                let mut children = vec![];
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
        if depth > 3 || rows.is_empty() || rows.len() > 32 {
            return None;
        }
        let mut result = Vec::new();
        for row in rows {
            let entry = match row {
                Row::Group { label, detail, children } => {
                    let item = self.item(label, detail.as_deref(), None)?;
                    let children = self.render(children, depth + 1, navigation)?;
                    if children.is_empty() {
                        continue;
                    }
                    Entry::group(item, children)
                }
                Row::Command {
                    key,
                    label,
                    detail,
                    checked,
                    danger,
                } => {
                    if key.len() > 512 || key.is_empty() || !review::plain(key) || !self.commands.insert(key.clone()) {
                        return None;
                    }
                    let mut item = self.item(label, detail.as_deref(), Some(Delivery::Command(key.clone())))?;
                    item.checked = *checked;
                    item.danger = *danger;
                    item.into()
                }
                Row::Copy(value) => {
                    let (label, text) = clip(value)?;
                    let detail = if text.len() <= 80 {
                        Some(text.as_str())
                    } else {
                        text.split('/').nth(2)
                    };
                    self.item(label, detail, Some(Delivery::Copy(text.clone())))?.into()
                }
                Row::WindowsShortcut { tag } => {
                    if depth >= 3 || !text_ok(&self.plugin) {
                        continue;
                    }
                    let mut keys = vec![];
                    let detail = format!("{} · Until disabled or account changes", self.plugin);
                    for (vk, k) in choices::free(self.blocked) {
                        let leaf = self.item(
                            &format!("Allow Ctrl+Shift+{} globally", k.key),
                            Some(&detail),
                            Some(Delivery::Grant(Grant::Key(*tag, vk))),
                        )?;
                        keys.push(leaf.into());
                    }
                    if keys.is_empty() {
                        continue;
                    }
                    Entry::group(self.item("Set Windows shortcut", Some("Also works outside Phoenix"), None)?, keys)
                }
                Row::ImportSound { tag, name } => {
                    if !sounds::supported(name) || !text_ok(&self.plugin) {
                        continue;
                    }
                    let detail = format!("{} · 16-bit PCM, up to 2 seconds", self.plugin);
                    self.item(
                        "Choose WAV for this session…",
                        Some(&detail),
                        Some(Delivery::Grant(Grant::Wave(*tag, name.clone()))),
                    )?
                    .into()
                }
                Row::Setting { tag, key } => {
                    let Some(option) = self.setting(*tag, key, depth) else {
                        continue;
                    };
                    option
                }
                Row::AlertSettings => {
                    if depth >= 3 {
                        continue;
                    }
                    let mut flags = vec![];
                    for (label, checked, grant) in choices::flags() {
                        let mut leaf = self.item(label, Some(if checked { "On" } else { "Off" }), Some(Delivery::Grant(grant)))?;
                        leaf.checked = Some(checked);
                        flags.push(leaf.into());
                    }
                    if flags.is_empty() {
                        continue;
                    }
                    Entry::group(self.item("All plugin alerts", None, None)?, flags)
                }
                Row::Jump(d) => {
                    if !navigation {
                        continue;
                    }
                    let mut entry = Entry::from(self.item(
                        if d.message.is_some() { "Jump to message" } else { "Go to channel" },
                        Some(&d.channel.to_string()),
                        Some(Delivery::Jump(*d)),
                    )?);
                    entry.navigation = true;
                    entry
                }
            };
            result.push(entry);
        }
        Some(result)
    }
}

fn build(
    l: &Loaded,
    blocked: u32,
    scope: u64,
    key: NonZeroU64,
    tag: u32,
    m: &MenuEntry,
    id: u64,
    line: &str,
) -> Option<(Vec<Entry>, Tree)> {
    let vt = l.vt;
    let mut choices = &m.children;
    let reply;
    if m.conditional {
        if matches!(
            menu_event(vt, tag, &m.menu, id, MenuEvent::Visible, line),
            Reply::Hidden | Reply::Cancel
        ) {
            return None;
        }
        reply = menu_event(vt, tag, &m.menu, id, MenuEvent::Children, line);
        match &reply {
            Reply::Hidden | Reply::Cancel => return None,
            Reply::MenuTree(rows) => {
                if !cfg!(test) && !crate::native_ui::menu::available() {
                    return None;
                }
                let mut tree = Tree::new(scope, key, line, m, rows)?;
                tree.plugin = l.id.clone();
                tree.blocked = blocked;
                tree.snapshot(&l.ctx, scope)?;
                let group = tree.item(&m.row.label, None, None)?;
                let children = tree.rows(rows, 0)?;
                if children.is_empty() {
                    return None;
                }
                return Some((vec![Entry::group(group, children)], tree));
            }
            Reply::Children(c) if c.is_empty() => return None,
            Reply::Children(c) => choices = c,
            _ => {}
        }
    }
    let mut tree = Tree::new(scope, key, line, m, choices)?;
    let single = choices.is_empty();
    let rows = if single { std::slice::from_ref(&m.row) } else { choices.as_slice() };
    let mut out = vec![];
    for (i, c) in rows.iter().take(8).enumerate() {
        if !valid_choice(c) {
            continue;
        }
        let mut item = tree.item(
            &c.label,
            (!single).then_some(&m.row.label),
            Some(Delivery::Legacy((!single).then_some(i as u32))),
        )?;
        item.danger = m.row.danger || c.danger;
        out.push(item.into());
    }
    Some((out, tree))
}

fn registrations(ctx: &HostCtx, kind: &Menu) -> Option<(u64, Vec<(NonZeroU64, u32, MenuEntry)>)> {
    let s = ctx.people.try_lock().ok()?;
    if !s.current() {
        return None;
    }
    let mut entries = s
        .registry
        .entries()
        .filter_map(|(key, tag, r)| match r {
            Resource::Menu(m) if &m.menu == kind => Some((key, tag, m.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    entries.sort_by_key(|(key, _, m)| (std::cmp::Reverse(m.priority), *key));
    Some((s.scope.0, entries))
}

// The reserved key is outside the monotonic range of actual registrations.
fn pending(l: &Loaded, scope: u64, line: &str, blocked: u32) -> Option<(Entry, Tree, u64)> {
    if target(line)?.0 != Menu::Attach || !choices::enabled() {
        return None;
    }
    let req = {
        let s = l.ctx.people.try_lock().ok()?;
        if !s.current() || s.scope.0 != scope {
            return None;
        }
        s.request.clone().filter(|r| r.live())?
    };
    let m = MenuEntry::new(Menu::Attach, format!("Request from {}", l.id));
    let mut tree = Tree::new(scope, NonZeroU64::MAX, line, &m, &(req.token, &req.row))?;
    tree.plugin = l.id.clone();
    tree.blocked = blocked;
    let mut children = tree.rows(&[req.row], 0)?;
    children.push(
        tree.item("Decline request", None, Some(Delivery::Grant(Grant::Cancel(req.tag))))?
            .into(),
    );
    let group = tree.item(&m.row.label, None, None)?;
    Some((Entry::group(group, children), tree, req.token))
}

pub(in crate::plugins) fn menu(l: &Loaded, blocked: u32, line: &str) -> Vec<Entry> {
    let ctx = &l.ctx;
    let Some((kind, id)) = target(line) else { return vec![] };
    let Some((scope, matches)) = registrations(ctx, &kind) else {
        return vec![];
    };
    let mut items: Vec<Entry> = dms::menu(ctx, line).into_iter().map(Entry::from).collect();
    if items.len() > 1 && (cfg!(test) || crate::native_ui::menu::available()) {
        items = vec![Entry::group(MenuItem::new("pins", "Manage pins"), items)];
    }
    if let Some((entry, _, _)) = pending(l, scope, line, blocked) {
        items.push(entry);
    }
    for (key, tag, m) in matches {
        if items.len() >= 8 {
            break;
        }
        if let Some((rows, _)) = build(l, blocked, scope, key, tag, &m, id, line) {
            items.extend(rows.into_iter().take(8 - items.len()));
        }
    }
    items
}

fn resolve(l: &Loaded, blocked: u32, item: &str, line: &str) -> Option<(u64, u32, Menu, u64, Delivery)> {
    let ctx = &l.ctx;
    let (kind, id) = target(line)?;
    let (scope, matches) = registrations(ctx, &kind)?;
    let parts = item.strip_prefix(PREFIX)?.split_once(':')?;
    if parts.0.parse::<u64>().ok() != Some(scope) {
        return None;
    }
    let key = parts.1.split_once(':')?.0.parse::<NonZeroU64>().ok()?;
    let (_, tag, m) = matches.iter().find(|x| x.0 == key)?;
    let (_, mut tree) = build(l, blocked, scope, key, *tag, m, id, line)?;
    let action = tree.actions.remove(item)?;
    // No registry lock crosses a DLL call. Reject a resource changed inside it.
    let (now, entries) = registrations(ctx, &kind)?;
    (now == scope && entries.iter().any(|(k, t, r)| (*k, *t, r) == (key, *tag, m))).then_some((scope, *tag, kind, id, action))
}
// Re-resolve on Phoenix's thread, then drop both the DLL lease and all
// locks before calling into GPUI. No app reference ever reaches a plugin.
pub(crate) fn navigation(plugin: &str, item: &str, line: &str) -> Option<Destination> {
    let plugins = LOADED.try_read().ok()?;
    let l = plugins.iter().find(|l| l.id == plugin)?;
    let (_, _, _, _, Delivery::Jump(d)) = resolve(l, choices::taken(&plugins), item, line)? else {
        return None;
    };
    Some(d)
}
pub(in crate::plugins) fn clicked(l: &Loaded, blocked: u32, item: &str, line: &str) -> bool {
    let (ctx, vt) = (&l.ctx, l.vt);
    if dms::clicked(ctx, vt, item, line) {
        return true;
    }
    if !item.starts_with(PREFIX) {
        return false;
    }
    if let Some(scope) = item
        .strip_prefix(PREFIX)
        .and_then(|s| s.split_once(':'))
        .and_then(|(s, _)| s.parse().ok())
    {
        if let Some((_, mut tree, token)) = pending(l, scope, line, blocked) {
            if let Some(Delivery::Grant(grant)) = tree.actions.remove(item) {
                choices::activate(l, scope, Some(token), grant, blocked);
                return true;
            }
        }
    }
    let Some((scope, tag, kind, id, action)) = resolve(l, blocked, item, line) else {
        return true;
    };
    match action {
        Delivery::Legacy(index) => menu_event(vt, tag, &kind, id, MenuEvent::Pressed(index), line),
        Delivery::Command(command) => unsafe {
            send(
                vt,
                &Event::MenuCommand {
                    tag,
                    target: kind.clone(),
                    id,
                    command,
                    message: (kind == Menu::Message).then(|| message_ids(id, line)),
                },
            )
        },
        Delivery::Copy(text) => {
            if !copy(&text) {
                crate::notices::plugin(&ctx.id, "Clipboard unavailable", "", "info", false);
            }
            return true;
        }
        Delivery::Grant(grant) => {
            choices::activate(l, scope, None, grant, blocked);
            return true;
        }
        Delivery::Setting { tag, key, value } => {
            if let Err(e) = panel::queue(ctx, tag, key, value) {
                unsafe { send(vt, &Event::Completed { tag, result: Err(e) }) };
            }
            return true;
        }
        Delivery::Jump(_) => return true, // needs a synchronous App borrow
    };
    true
}

// Only Clip values, never arbitrary text supplied by the plugin. Allocate
// and validate before emptying the clipboard. Phoenix remains its owner.
fn copy(text: &str) -> bool {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        },
        UI::WindowsAndMessaging::GetForegroundWindow,
    };
    if cfg!(test) || crate::discord::confirmed().is_none() {
        return false;
    }
    let utf16: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || crate::uia::MAIN.lock().ok().and_then(|w| *w) != Some(hwnd.0 as isize) {
            return false;
        }
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, utf16.len() * 2) else {
            return false;
        };
        let p = GlobalLock(h).cast::<u16>();
        let mut ok = false;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), p, utf16.len());
            let _ = GlobalUnlock(h);
            if OpenClipboard(hwnd).is_ok() {
                ok = EmptyClipboard().is_ok() && SetClipboardData(13, HANDLE(h.0)).is_ok();
                let _ = CloseClipboard();
            }
        }
        if !ok {
            let _ = GlobalFree(h);
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_navigation_prunes_only_affected_branches() {
        let m = MenuEntry::dynamic(Menu::Attach, "Saved");
        let d = Destination {
            channel: NonZeroU64::MIN,
            guild: None,
            message: None,
        };
        let r = vec![
            Row::group("jump only", vec![Row::Jump(d)]),
            Row::group("mixed", vec![Row::Jump(d), Row::Copy(Clip::Link(d))]),
        ];
        let mut t = Tree::new(1, NonZeroU64::MIN, "attach", &m, &r).unwrap();
        let rows = t.render(&r, 0, false).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].children[0].label, "Copy channel link");
        assert_eq!(t.actions.len(), 1);
    }
    #[test]
    fn identity_changes_across_reorders_and_accounts() {
        let m = MenuEntry::dynamic(Menu::Attach, "Saved");
        let a = Row::command("one", "Same title");
        let b = Row::command("two", "Same title");
        let render = |scope, rows: Vec<Row>| {
            let mut t = Tree::new(scope, NonZeroU64::MIN, "attach", &m, &rows).unwrap();
            t.rows(&rows, 0)
        };
        let r = render(1, vec![a.clone(), b.clone()]).unwrap();
        assert_ne!(r[0].id, r[1].id);
        assert_ne!(r[0].id, render(1, vec![b.clone(), a.clone()]).unwrap()[0].id);
        assert_ne!(r[0].id, render(2, vec![a.clone(), b]).unwrap()[0].id);
        assert!(render(1, vec![a.clone(), a]).is_none());
        assert!(render(1, vec![Row::command("k", "\u{202e}Copy")]).is_none());
        assert!(render(1, vec![Row::Copy(Clip::Gif("https://example.invalid/secret.gif".into()))]).is_none());
    }
}
