//! Pin actions live in Phoenix's own user, private-channel and guild-channel context menus.
use super::*;
use evi_plugin::{extensions::menus::Row as MenuRow, links::Destination};

pub(super) fn supported(list: &DmList) -> bool {
    list.sections.len() <= MAX_DM_SECTIONS
        && list.sections.iter().map(|s| s.channels.len()).sum::<usize>() <= MAX_DM_CHANNELS
        && list.sections.iter().all(|s| {
            name_ok(&s.name) && s.id.len() <= 64 && review::plain(&s.id) && s.rgb.is_none_or(|c| c <= 0xffffff) && s.header.as_ref().is_none_or(|h| menu_ok(&h.menu))
        })
}

fn name_ok(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 64 && review::plain(name) && !name.contains(char::is_control)
}

/// Phoenix shows a header's menu as it is: only rows that are one item, each with a key of its own
fn menu_ok(menu: &[MenuRow]) -> bool {
    let mut keys = std::collections::HashSet::new();
    menu.len() <= 16
        && menu.iter().all(|row| match row {
            MenuRow::Separator => true,
            MenuRow::Disabled { label, detail } => [Some(label), detail.as_ref()].into_iter().flatten().all(|s| native_menu::label_ok(s)),
            MenuRow::Command { key, label, detail, .. } => {
                !key.is_empty() && key.len() <= 128 && review::plain(key) && keys.insert(key) && [Some(label), detail.as_ref()].into_iter().flatten().all(|s| native_menu::label_ok(s))
            }
            _ => false,
        })
}

#[derive(Debug, PartialEq)]
struct Row { label: String, action: DmEvent }

fn rows(list: &DmList, channel: u64) -> Vec<Row> {
    let mut out = Vec::new();
    let current = list.sections.iter().position(|g| g.channels.contains(&channel));
    let move_to = |section: Option<&DmSection>, target, after| DmEvent::MoveChannel {
        id: channel, section: section.map(|g| g.id.clone()), target, after,
    };
    let mut add = |label: String, action| out.push(Row { label, action });
    if let Some(i) = current {
        let group = &list.sections[i];
        add(format!("Unpin from {}", group.name), move_to(None, None, false));
        if !(list.collapsed && list.collapsible) {
            let verb = if group.collapsed { "Expand" } else { "Collapse" };
            add(format!("{verb} {} ({})", group.name, group.channels.len()), DmEvent::Toggle(group.id.clone()));
        }
        if !group.recent_first && !group.collapsed {
            let pos = group.channels.iter().position(|&id| id == channel).unwrap();
            if pos > 0 { add("Move pin up".into(), move_to(Some(group), Some(group.channels[pos - 1]), false)); }
            if let Some(&next) = group.channels.get(pos + 1) { add("Move pin down".into(), move_to(Some(group), Some(next), true)); }
        }
        if i > 0 {
            add("Move group to top".into(), DmEvent::MoveSection { id: group.id.clone(), target: list.sections[0].id.clone(), after: false });
        }
        if list.collapsible {
            add(if list.collapsed { "Expand all pins" } else { "Collapse all pins" }.into(), DmEvent::ToggleAll);
        }
    }
    for (i, g) in list.sections.iter().enumerate() {
        if current != Some(i) {
            add(format!("{} {}", if current.is_some() { "Move to" } else { "Pin to" }, g.name), move_to(Some(g), None, true));
        }
    }
    out.truncate(8);
    out
}

pub(super) fn destination(line: &str) -> Option<Destination> {
    let t = MenuTarget::parse(line);
    let channel = t.channel?.parse::<NonZeroU64>().ok()?;
    let guild = match t.kind {
        MenuKind::User if t.guild.is_none() && crate::discord::private_channel(channel.get(), Some(t.user?.parse().ok()?)) => None,
        MenuKind::Channel if t.guild.is_none() && crate::discord::private_channel(channel.get(), None) => None,
        MenuKind::Channel if t.guild.is_some() && crate::discord::guild_of(&channel.to_string()) == t.guild => Some(t.guild?.parse().ok()?),
        _ => return None,
    };
    Some(Destination { channel, guild, message: None })
}

const PREFIX: &str = "\u{1e}pin:";

fn commands(ctx: &HostCtx, line: &str) -> Vec<(MenuItem, Event)> {
    let Some(channel) = destination(line) else { return Vec::new() };
    let Some(account) = crate::discord::confirmed() else { return Vec::new() };
    let Ok(s) = ctx.people.try_lock() else { return Vec::new() };
    if !s.current() || s.current_user != Some(account) { return Vec::new(); }
    let rev = layout_generation();
    for (key, tag, resource) in s.registry.entries() {
        let id = |n: usize| format!("{PREFIX}{}:{key}:{rev}:{}:{n}", s.scope.0, channel.channel);
        match resource {
            // A plugin with headers of its own has its own rows for a DM's menu too
            Resource::DmList(list) if channel.guild.is_none() && list.sections.iter().any(|s| s.header.is_some()) => return Vec::new(),
            Resource::DmList(list) if channel.guild.is_none() && !list.sections.is_empty() => {
                return rows(list, channel.channel.get()).into_iter().enumerate()
                    .map(|(n, row)| (MenuItem::new(&id(n), &row.label), Event::Dms { tag, event: row.action }))
                    .collect();
            }
            Resource::ChannelPins(pins) if channel.guild.is_some() => {
                let index = pins.iter().position(|p| *p == channel);
                let mut actions = Vec::new();
                if index != Some(0) {
                    let label = if index.is_some() { "Move pin to top" } else { "Pin channel" };
                    actions.push((MenuItem::new(&id(0), label), Event::ChannelPin { tag, channel, pinned: true }));
                }
                if index.is_some() {
                    actions.push((MenuItem::new(&id(1), "Unpin channel"), Event::ChannelPin { tag, channel, pinned: false }));
                }
                return actions;
            }
            _ => {}
        }
    }
    Vec::new()
}

pub(super) fn menu(ctx: &HostCtx, line: &str) -> Vec<MenuItem> {
    commands(ctx, line).into_iter().map(|(item, _)| item).collect()
}

/// Who has the DM list's sections now, and which of its registrations they are
#[derive(Clone)]
pub(crate) struct Owner {
    pub(crate) plugin: String,
    scope: u64,
    key: NonZeroU64,
}

impl Owner {
    pub(crate) fn new(plugin: String, scope: u64, key: NonZeroU64) -> Self {
        Self { plugin, scope, key }
    }
    fn item(&self, section: &str, chosen: &str) -> String {
        format!("{HEADER}{}:{}:{}:{section}{chosen}", self.scope, self.key, section.len())
    }
    /// A section's header was clicked
    pub(crate) fn toggle(&self, section: &str) {
        let (plugin, item) = (self.plugin.clone(), self.item(section, ""));
        let _ = std::thread::Builder::new().name("evi press".into()).spawn(move || crate::plugins::menu_pressed(&plugin, &item, ""));
    }
}

const HEADER: &str = "\u{1e}dms:";

/// A header's menu as items for Phoenix: what's chosen comes back as `clicked`
pub(crate) fn header_menu(owner: &Owner, section: &str, menu: &[MenuRow]) -> Vec<crate::menus::Entry> {
    use crate::menus::Entry;
    let made = |label: &str, detail: &Option<String>, key: &str| {
        let mut item = MenuItem::new(&owner.item(section, key), label);
        item.subtext = detail.clone();
        item
    };
    menu.iter()
        .filter_map(|row| {
            Some(match row {
                MenuRow::Separator => Entry::separator(),
                MenuRow::Disabled { label, detail } => MenuItem { disabled: true, ..made(label, detail, "") }.into(),
                MenuRow::Command { key, label, detail, danger, checked } => {
                    let mut item = made(label, detail, key);
                    (item.danger, item.checked) = (*danger, *checked);
                    item.into()
                }
                _ => return None,
            })
        })
        .collect()
}

/// The event of a header's item, if the header is still there and still has that in its menu
fn header_event(s: &super::super::people::People, item: &str) -> Option<Event> {
    let mut parts = item.strip_prefix(HEADER)?.splitn(4, ':');
    let scope: u64 = parts.next()?.parse().ok()?;
    let key: NonZeroU64 = parts.next()?.parse().ok()?;
    let len: usize = parts.next()?.parse().ok()?;
    let rest = parts.next()?;
    let (id, chosen) = rest.split_at_checked(len)?;
    if !s.current() || s.scope.0 != scope {
        return None;
    }
    let (tag, section) = s.registry.entries().find_map(|(k, tag, r)| match r {
        Resource::DmList(list) if k == key => Some((tag, list.sections.iter().find(|s| s.id == id)?)),
        _ => None,
    })?;
    let event = if chosen.is_empty() {
        DmEvent::Toggle(id.into())
    } else {
        section.header.as_ref()?.menu.iter().find(|r| matches!(r, MenuRow::Command { key, .. } if key == chosen))?;
        DmEvent::Chosen { section: id.into(), key: chosen.into() }
    };
    Some(Event::Dms { tag, event })
}

pub(super) fn clicked(ctx: &HostCtx, vt: *const Vtable, item: &str, line: &str) -> bool {
    if item.starts_with(HEADER) {
        let event = ctx.people.lock().ok().and_then(|s| header_event(&s, item));
        if let Some(event) = event {
            unsafe { send(vt, &event) };
        }
        return true;
    }
    if !item.starts_with(PREFIX) { return false; }
    if let Some((_, event)) = commands(ctx, line).into_iter().find(|(i, _)| i.id == item) {
        unsafe { send(vt, &event) };
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_group_actions_round_trip() {
        let section = |name: &str, channels| DmSection {
            name: name.into(), id: name.into(), channels, ..Default::default()
        };
        let mut list = DmList { sections: vec![section("Pinned", vec![10, 20]), section("Later", vec![])], collapsible: true, collapsed: false };
        assert!(supported(&list));
        let change = |list: &mut DmList, label: &str| {
            let row = rows(list, 20).into_iter().find(|r| r.label == label).unwrap();
            assert!(list.apply(&row.action));
        };
        change(&mut list, "Move pin up");
        assert_eq!(list.sections[0].channels, [20, 10]);
        change(&mut list, "Move to Later");
        assert_eq!(list.sections[1].channels, [20]);
        change(&mut list, "Move group to top");
        change(&mut list, "Collapse all pins");
        assert!(list.collapsed);
        change(&mut list, "Expand all pins");
        change(&mut list, "Unpin from Later");
        assert!(list.sections[0].channels.is_empty());
        change(&mut list, "Pin to Pinned");
        list.sections[1].recent_first = true;
        assert!(supported(&list) && !rows(&list, 20).iter().any(|r| r.label == "Move pin up"));
    }

    fn command(key: &str, label: &str) -> MenuRow { MenuRow::command(key, label) }

    fn with_menu(menu: Vec<MenuRow>) -> DmList {
        let header = Some(evi_plugin::extensions::ui::DmHeader { count: true, menu });
        DmList { sections: vec![DmSection { id: "a:1".into(), name: "Games".into(), channels: vec![10], header, ..Default::default() }], ..Default::default() }
    }

    #[test]
    fn a_header_menu_is_single_rows_with_their_own_keys() {
        let ok = |menu| supported(&with_menu(menu));
        assert!(ok(vec![]));
        assert!(ok(vec![command("up", "Move Up"), MenuRow::Separator, MenuRow::Disabled { label: "Move Down".into(), detail: None }]));
        assert!(!ok(vec![command("up", "Move Up"), command("up", "Move Down")]));
        assert!(!ok(vec![command("", "Move Up")]));
        assert!(!ok(vec![command("up", "")]));
        assert!(!ok(vec![MenuRow::group("more", vec![command("up", "Move Up")])]));
        assert!(!ok((0..17).map(|n| command(&n.to_string(), "x")).collect()));
        let named = |name: &str| {
            let mut list = with_menu(vec![]);
            list.sections[0].name = name.into();
            supported(&list)
        };
        assert!(named(&"\u{e9}".repeat(64)) && !named(&"x".repeat(65)) && !named(" ") && !named("a\nb"));
        let many = |sections, channels: u64| {
            let mut list = with_menu(vec![]);
            list.sections[0].channels = (1..=channels).collect();
            list.sections.resize(sections, DmSection { id: "b".into(), name: "b".into(), ..Default::default() });
            supported(&list)
        };
        assert!(many(MAX_DM_SECTIONS, MAX_DM_CHANNELS as u64) && !many(MAX_DM_SECTIONS + 1, 1) && !many(1, MAX_DM_CHANNELS as u64 + 1));
    }

    #[test]
    fn a_header_item_comes_back_as_its_event() {
        let ctx = HostCtx::new("dm-header-test");
        let mut s = ctx.people.lock().unwrap();
        (s.current_user, s.revision) = (crate::discord::confirmed(), crate::discord::revision());
        let list = with_menu(vec![command("up:1", "Move Up"), MenuRow::Separator, MenuRow::Disabled { label: "Move Down".into(), detail: None }]);
        let Answer::Registered(key) = s.registry.apply(Call::Register { tag: 7, resource: Resource::DmList(list.clone()) }, |_| true) else { panic!() };
        let owner = Owner::new("dm-header-test".into(), s.scope.0, key);
        let items = header_menu(&owner, "a:1", &list.sections[0].header.as_ref().unwrap().menu);
        assert_eq!(items.iter().map(|e| (e.separator, e.disabled)).collect::<Vec<_>>(), [(false, false), (true, false), (false, true)]);
        let event = |item: &str| header_event(&s, item);
        assert_eq!(event(&items[0].id), Some(Event::Dms { tag: 7, event: DmEvent::Chosen { section: "a:1".into(), key: "up:1".into() } }));
        assert_eq!(event(&owner.item("a:1", "")), Some(Event::Dms { tag: 7, event: DmEvent::Toggle("a:1".into()) }));
        // Gone from the menu, another header, another registration, another load of the plugin
        assert_eq!(event(&owner.item("a:1", "delete")), None);
        assert_eq!(event(&owner.item("b", "up:1")), None);
        assert_eq!(event(&Owner::new(String::new(), s.scope.0, key.checked_add(1).unwrap()).item("a:1", "")), None);
        assert_eq!(event(&Owner::new(String::new(), s.scope.0 + 1, key).item("a:1", "")), None);
        assert_eq!(event("\u{1e}dms:1:1:9999:a"), None);
    }
}
