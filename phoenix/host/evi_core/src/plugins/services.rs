//! Shared services use the same lifetime and callback table as a person's decorations.
use super::{people::send, Loaded, LOADED};
use crate::host::HostCtx;
use evi_plugin::{
    data::Payload,
    extensions::{ui::*, Action, Answer, Call, Error, Event, MenuEvent, Query, Reply, Resource},
    MenuItem, MenuKind, MenuTarget, Str, Vtable,
};
use serde_json::{json, Value};
use std::{num::NonZeroU64, path::Path, sync::Arc};

pub(crate) mod appearance;
pub(crate) mod gestures;
mod panel;
pub(crate) mod review;
pub(crate) mod viewer;
pub(super) use panel::items;
pub(crate) use panel::{flush, header_pressed, input, run, run_local, suggest, valid_arguments};

pub(super) fn supported(resource: &Resource) -> bool {
    match resource {
        Resource::Look(_) => true,
        Resource::Subscribe { event, .. } => {
            event.len() <= 96
                && event
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
        }
        Resource::Menu(m) => {
            matches!(
                m.menu,
                Menu::Message | Menu::User | Menu::Channel | Menu::Guild
            ) && m.placement.is_none()
                && m.children.len() <= 8
                && valid_choice(&m.row)
                && m.children.iter().all(valid_choice)
        }
        Resource::View {
            at: Mount::HeaderActions,
            root,
        } => {
            matches!(&root.widget, Widget::Icon(Image::Named(_) | Image::Svg(_)))
                && panel::supported(root)
        }
        Resource::View {
            at: Mount::SettingsPage,
            root,
        } => panel::supported(root),
        Resource::MessageClick | Resource::DoubleTap(_) => true,
        Resource::Shortcut {
            keys,
            global: false,
        } => gestures::supported(keys),
        Resource::Command(c) => c.icon.is_none(),
        _ => false,
    }
}

/// One launcher per plugin, even if it registers more than one view.
#[derive(PartialEq)]
pub(crate) struct HeaderIcon {
    pub id: String,
    pub image: Image,
    key: NonZeroU64,
}

pub(crate) fn header_icons() -> Option<Vec<HeaderIcon>> {
    let loaded = LOADED.try_read().ok()?;
    let mut icons = Vec::new();
    for plugin in loaded.iter() {
        let state = plugin.ctx.people.try_lock().ok()?;
        for (key, _, resource) in state.registry.entries() {
            if let Resource::View {
                at: Mount::HeaderActions,
                root:
                    Node {
                        widget: Widget::Icon(image),
                        ..
                    },
            } = resource
            {
                icons.push(HeaderIcon {
                    id: plugin.id.clone(),
                    image: image.clone(),
                    key,
                });
                break;
            }
        }
    }
    Some(icons)
}

/// Snapshot the registrations, not plugin pointers. A picker can outlive its DLL.
#[derive(Clone)]
pub(crate) struct LocalCommand {
    pub plugin: String,
    pub command: evi_plugin::extensions::commands::Command,
    key: NonZeroU64,
    owner: std::sync::Weak<HostCtx>,
}
impl PartialEq for LocalCommand {
    fn eq(&self, other: &Self) -> bool {
        self.owner.ptr_eq(&other.owner) && self.key == other.key && self.command == other.command
    }
}

#[cfg(test)]
pub(crate) fn invoke_registered_for_test(
    selected: &LocalCommand,
    text: &str,
) -> Result<evi_plugin::extensions::commands::Outcome, String> {
    panel::invoke(&selected.plugin, &selected.command, text, None, Some(selected))
}

#[cfg(test)]
pub(crate) fn test_command(command: evi_plugin::extensions::commands::Command) -> LocalCommand {
    LocalCommand {
        plugin: "test".into(),
        command,
        key: NonZeroU64::MIN,
        owner: std::sync::Weak::new(),
    }
}

pub(crate) fn local_commands() -> Option<Vec<LocalCommand>> {
    let loaded = LOADED.try_read().ok()?;
    let mut out = Vec::new();
    for l in loaded.iter() {
        let state = l.ctx.people.try_lock().ok()?;
        for (key, _, r) in state.registry.entries() {
            if let Resource::Command(command) = r {
                out.push(LocalCommand {
                    plugin: l.id.clone(),
                    command: command.clone(),
                    key,
                    owner: Arc::downgrade(&l.ctx),
                });
            }
        }
    }
    Some(out)
}

pub(crate) fn exchange(ctx: &Arc<HostCtx>, request: &str) -> String {
    let call = (request.len() <= 64 * 1024)
        .then(|| serde_json::from_str(request).ok())
        .flatten();
    let answer = match call {
        Some(Call::Read(query)) => read(ctx, query).map_or_else(Answer::Error, Answer::Data),
        Some(Call::Perform { tag, action }) => {
            perform(ctx, tag, action).map_or_else(Answer::Error, |_| Answer::Ok)
        }
        Some(mut call) => match appearance::prepare(&mut call) {
            Err(e) => Answer::Error(e),
            Ok(()) => ctx
                .people
                .lock()
                .map_or(Answer::Error(Error::Refused), |mut state| state.apply(call)),
        },
        None => Answer::Error(Error::Protocol),
    };
    serde_json::to_string(&answer).expect("extension answer")
}

fn read(ctx: &HostCtx, query: Query) -> Result<Value, Error> {
    Ok(match query {
        Query::OnlineFriends => json!(crate::discord::friends::online()),
        Query::Version => json!(env!("CARGO_PKG_VERSION")),
        Query::LocalOffset(ms) => {
            json!(offset(ms)
                .ok_or_else(|| Error::Invalid("timestamp outside Windows range".into()))?)
        }
        Query::StorageKeys => json!(files(
            &crate::host::data_dir(&ctx.id).ok_or(Error::Refused)?,
            key
        )?),
        Query::Fonts => json!(appearance::fonts()?),
        Query::Themes => json!(files(&crate::data::dir().join("themes"), |f| f
            .ends_with(".css")
            .then(|| f.to_owned()))?),
        Query::Setting(key) => ctx
            .people
            .lock()
            .map_err(|_| Error::Refused)?
            .settings
            .get(&key)
            .cloned()
            .unwrap_or(Value::Null),
        Query::InlineMarks { user, place } => json!(super::people::icons(ctx, user, place)?),
        Query::DrawnMessage(id) => {
            let id = id.to_string();
            let marks = crate::uia::MARKS.lock().map_err(|_| Error::Refused)?;
            let Some((_, rows, clip)) = marks.as_ref() else {
                return Ok(Value::Null);
            };
            let Some(row) = rows.iter().find(|row| row.id == id) else {
                return Ok(Value::Null);
            };
            let r = row.row;
            let (left, top, right, bottom) = (
                r.left.max(clip.left),
                r.top.max(clip.top),
                r.right.min(clip.right),
                r.bottom.min(clip.bottom),
            );
            if left >= right || top >= bottom {
                Value::Null
            } else {
                json!({"left":left,"top":top,"right":right,"bottom":bottom})
            }
        }
        _ => return Err(Error::Unsupported),
    })
}

fn perform(ctx: &Arc<HostCtx>, tag: u32, action: Action) -> Result<(), Error> {
    match action {
        Action::InsertComposer(_) | Action::Voice(_) => {
            use crate::uia::controls::{request, Control};
            request(ctx, Some(tag), Control::extension(action)?)
        }
        Action::Notify {
            title,
            body,
            sticky,
            picture: None,
        } => crate::notices::plugin(&ctx.id, &title, &body, "info", sticky)
            .then_some(())
            .ok_or(Error::Refused),
        Action::Choose { .. }
        | Action::Copy(_)
        | Action::OpenUrl(_)
        | Action::OpenImage(_)
        | Action::OpenThemesFolder => review::queue(ctx, tag, action),
        Action::Fetch { request, hosts } => crate::host::fetch_extension(ctx, tag, request, hosts),
        Action::SetSetting { key, value } => panel::queue(ctx, tag, key, value),
        _ => Err(Error::Unsupported),
    }
}

pub(crate) fn complete(ctx: &HostCtx, tag: u32, result: Result<Value, Error>) {
    let Ok(g) = LOADED.read() else { return };
    // A new instance with the same plugin id didn't ask for this answer.
    if let Some(l) = g.iter().find(|l| std::ptr::eq(ctx, &*l.ctx)) {
        unsafe { send(l.vt, &Event::Completed { tag, result }) };
    }
}

fn files(dir: &Path, decode: impl Fn(&str) -> Option<String>) -> Result<Vec<String>, Error> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(Error::Failed("can't list files".into())),
    };
    let mut names = Vec::new();
    for entry in entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
    {
        if let Some(name) = entry.file_name().to_str().and_then(&decode) {
            if names.len() >= 8192 {
                return Err(Error::Failed("too many keys".into()));
            }
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn key(s: &str) -> Option<String> {
    if !(2..=128).contains(&s.len())
        || !s.len().is_multiple_of(2)
        || !s
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return None;
    }
    let bytes = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn offset(ms: u64) -> Option<i64> {
    use windows::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{
            FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx,
        },
    };
    let ticks = ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?;
    let mut file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&file, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
        SystemTimeToFileTime(&local, &mut file).ok()?;
    }
    let here = ((file.dwHighDateTime as i64) << 32) | file.dwLowDateTime as i64;
    Some(here.checked_sub(i64::try_from(ticks).ok()?)? / 600_000_000)
}

pub(super) fn configure(ctx: &HostCtx, vt: *const Vtable, json: &str) {
    let settings = serde_json::from_str::<Value>(json).unwrap_or(Value::Null);
    let previous = {
        let Ok(mut state) = ctx.people.lock() else {
            return;
        };
        state.clear_cache();
        std::mem::replace(&mut state.settings, settings.clone())
    };
    unsafe { ((*vt).settings)((*vt).state, Str::new(json)) };
    // First delivery is a snapshot, not a change to every single setting.
    if let (Some(old), Some(new)) = (previous.as_object(), settings.as_object()) {
        for key in old
            .keys()
            .chain(new.keys().filter(|k| !old.contains_key(*k)))
        {
            if old.get(key) != new.get(key) {
                unsafe {
                    send(
                        vt,
                        &Event::Setting {
                            key: key.clone(),
                            value: new.get(key).cloned().unwrap_or(Value::Null),
                        },
                    )
                };
            }
        }
    }
}

pub(super) fn account(l: &Loaded, current: Option<u64>) {
    let Some(id) = current else { return };
    {
        let Ok(mut state) = l.ctx.people.lock() else {
            return;
        };
        if state.changing_account || state.current_user == Some(id) {
            return;
        }
        if state.current_user.is_some() {
            state.review = None;
            state.viewer = None;
        }
        state.changing_account = true;
        state.clear_cache();
    }
    unsafe { send(l.vt, &Event::AccountChanged(id)) };
    if let Ok(mut state) = l.ctx.people.lock() {
        state.current_user = Some(id);
        state.changing_account = false;
    }
}

pub(super) fn listens(ctx: &HostCtx, name: &str) -> bool {
    ctx.people.lock().is_ok_and(|s| {
        s.registry
            .entries()
            .any(|(_, _, r)| matches!(r,Resource::Subscribe{event,..} if event==name))
    })
}

pub(super) fn deliver(ctx: &HostCtx, vt: *const Vtable, name: &str, bytes: &[u8]) {
    if !listens(ctx, name) {
        return;
    }
    let Some(payload) = Payload::parse(bytes).filter(|p| p.event == name) else {
        return;
    };
    let tags = {
        let Ok(s) = ctx.people.lock() else { return };
        s.registry.subscriptions(&payload).collect::<Vec<_>>()
    };
    for tag in tags {
        unsafe {
            send(
                vt,
                &Event::Gateway {
                    tag,
                    payload: payload.clone(),
                },
            )
        };
    }
}

fn target(line: &str) -> Option<(Menu, u64)> {
    let t = MenuTarget::parse(line);
    let (kind, id) = match t.kind {
        MenuKind::User => (Menu::User, t.user),
        MenuKind::Message => (Menu::Message, t.message),
        MenuKind::Guild => (Menu::Guild, t.guild),
        MenuKind::Channel => (Menu::Channel, t.channel),
        _ => return None,
    };
    Some((kind, id?.parse::<NonZeroU64>().ok()?.get()))
}
fn valid_choice(choice: &Choice) -> bool {
    choice.icon.is_none()
        && !choice.label.trim().is_empty()
        && choice.label.len() <= 128
        && !choice.label.contains(char::is_control)
}
fn menu_event(vt: *const Vtable, tag: u32, target: &Menu, id: u64, event: MenuEvent) -> Reply {
    unsafe {
        send(
            vt,
            &Event::Menu {
                tag,
                target: target.clone(),
                id,
                event,
                message: None,
            },
        )
    }
}
fn choices(vt: *const Vtable, tag: u32, m: &MenuEntry, id: u64) -> Option<Vec<Choice>> {
    if m.conditional {
        if matches!(
            menu_event(vt, tag, &m.menu, id, MenuEvent::Visible),
            Reply::Hidden | Reply::Cancel
        ) {
            return None;
        }
        if let Reply::Children(rows) = menu_event(vt, tag, &m.menu, id, MenuEvent::Children) {
            return (!rows.is_empty()).then_some(rows);
        }
    }
    Some(m.children.clone())
}

const PREFIX: &str = "\u{1e}ext:";
pub(super) fn menu(ctx: &HostCtx, vt: *const Vtable, line: &str) -> Vec<MenuItem> {
    let Some((kind, id)) = target(line) else {
        return vec![];
    };
    let mut matches = {
        let Ok(s) = ctx.people.lock() else {
            return vec![];
        };
        s.registry
            .entries()
            .filter_map(|(key, tag, r)| match r {
                Resource::Menu(m) if m.menu == kind => Some((key, tag, m.clone())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    matches.sort_by_key(|(_, _, m)| std::cmp::Reverse(m.priority));
    let mut items = vec![];
    for (key, tag, m) in matches {
        if items.len() >= 8 {
            break;
        }
        let Some(children) = choices(vt, tag, &m, id) else {
            continue;
        };
        let single = children.is_empty();
        let rows = if single {
            std::slice::from_ref(&m.row)
        } else {
            children.as_slice()
        };
        for (index, choice) in rows.iter().take(8 - items.len()).enumerate() {
            if !valid_choice(choice) {
                continue;
            }
            let number = if single { 0 } else { index + 1 };
            let mut item = MenuItem::new(&format!("{PREFIX}{key}:{number}"), &choice.label);
            if !single {
                item.subtext = Some(m.row.label.clone());
            }
            item.danger = m.row.danger || choice.danger;
            items.push(item);
        }
    }
    items
}

pub(super) fn clicked(ctx: &HostCtx, vt: *const Vtable, item: &str, line: &str) -> bool {
    let Some(raw) = item.strip_prefix(PREFIX) else {
        return false;
    };
    let Some((kind, id)) = target(line) else {
        return true;
    };
    let Some((key, index)) = raw.split_once(':') else {
        return true;
    };
    let (Ok(key), Ok(index)) = (key.parse::<NonZeroU64>(), index.parse::<u32>()) else {
        return true;
    };
    let tag = {
        let Ok(s) = ctx.people.lock() else {
            return true;
        };
        let result = s.registry.entries().find_map(|(k, tag, r)| {
            (key == k && matches!(r,Resource::Menu(m) if m.menu==kind)).then_some(tag)
        });
        result
    };
    if let Some(tag) = tag.filter(|_| index <= 8) {
        menu_event(vt, tag, &kind, id, MenuEvent::Pressed(index.checked_sub(1)));
    }
    true
}

#[cfg(test)]
mod tests;
