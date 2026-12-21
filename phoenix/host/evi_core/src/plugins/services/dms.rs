//! Pin actions live in Phoenix's own user, private-channel and guild-channel
//! context menus. The DLL owns persistence. No navigation or account model is
//! rewritten, and only validated channel IDs can reach a plugin callback.
use super::*;
use evi_plugin::links::Destination;

pub(super) fn supported(list: &DmList) -> bool {
    list.sections.len() <= 16
        && list.sections.iter().map(|s| s.channels.len()).sum::<usize>() <= 64
        && list.sections.iter().all(|s| {
            native_menu::text_ok(&s.name) && s.name.chars().count() <= 64 && s.id.len() <= 64 && s.rgb.is_none_or(|c| c <= 0xffffff)
        })
}

#[derive(Debug, PartialEq)]
struct Row {
    label: String,
    action: DmEvent,
}
fn rows(list: &DmList, channel: u64) -> Vec<Row> {
    let mut out = Vec::new();
    let current = list.sections.iter().position(|g| g.channels.contains(&channel));
    let move_to = |section: Option<&DmSection>, target, after| DmEvent::MoveChannel {
        id: channel,
        section: section.map(|g| g.id.clone()),
        target,
        after,
    };
    let mut add = |label: String, action| out.push(Row { label, action });
    if let Some(i) = current {
        let group = &list.sections[i];
        add(format!("Unpin from {}", group.name), move_to(None, None, false));
        if !(list.collapsed && list.collapsible) {
            let verb = if group.collapsed { "Expand" } else { "Collapse" };
            add(
                format!("{verb} {} ({})", group.name, group.channels.len()),
                DmEvent::Toggle(group.id.clone()),
            );
        }
        if !group.recent_first && !group.collapsed {
            let pos = group.channels.iter().position(|&id| id == channel).unwrap();
            if pos > 0 {
                add("Move pin up".into(), move_to(Some(group), Some(group.channels[pos - 1]), false));
            }
            if let Some(&next) = group.channels.get(pos + 1) {
                add("Move pin down".into(), move_to(Some(group), Some(next), true));
            }
        }
        if i > 0 {
            add(
                "Move group to top".into(),
                DmEvent::MoveSection {
                    id: group.id.clone(),
                    target: list.sections[0].id.clone(),
                    after: false,
                },
            );
        }
        if list.collapsible {
            add(
                if list.collapsed { "Expand all pins" } else { "Collapse all pins" }.into(),
                DmEvent::ToggleAll,
            );
        }
    }
    for (i, g) in list.sections.iter().enumerate() {
        if current != Some(i) {
            let verb = if current.is_some() { "Move to" } else { "Pin to" };
            add(format!("{verb} {}", g.name), move_to(Some(g), None, true));
        }
    }
    out.truncate(8);
    out
}

fn destination(line: &str) -> Option<Destination> {
    let t = MenuTarget::parse(line);
    let channel = t.channel?.parse::<NonZeroU64>().ok()?;
    let guild = match t.kind {
        MenuKind::User if t.guild.is_none() && crate::discord::private_channel(channel.get(), Some(t.user?.parse().ok()?)) => None,
        MenuKind::Channel if t.guild.is_none() && crate::discord::private_channel(channel.get(), None) => None,
        MenuKind::Channel if t.guild.is_some() && crate::discord::guild_of(&channel.to_string()) == t.guild => Some(t.guild?.parse().ok()?),
        _ => return None,
    };
    Some(Destination {
        channel,
        guild,
        message: None,
    })
}

/// `scope` is unique across DLL instances. Invalidate open menu entries with
/// every layout edit, including a reorder that keeps the same registration key.
const PREFIX: &str = "\u{1e}pin:";
fn commands(ctx: &HostCtx, line: &str) -> Vec<(MenuItem, Event)> {
    let Some(channel) = destination(line) else { return vec![] };
    let Some(account) = crate::discord::confirmed() else {
        return vec![];
    };
    let Ok(s) = ctx.people.try_lock() else { return vec![] };
    if !s.current() || s.current_user != Some(account) {
        return vec![];
    }
    let rev = layout_generation();
    for (key, tag, resource) in s.registry.entries() {
        let id = |n: usize| format!("{PREFIX}{}:{key}:{rev}:{}:{n}", s.scope.0, channel.channel);
        match resource {
            Resource::DmList(list) if channel.guild.is_none() && !list.sections.is_empty() => {
                return rows(list, channel.channel.get())
                    .into_iter()
                    .enumerate()
                    .map(|(n, row)| (MenuItem::new(&id(n), &row.label), Event::Dms { tag, event: row.action }))
                    .collect();
            }
            Resource::ChannelPins(pins) if channel.guild.is_some() => {
                let index = pins.iter().position(|p| *p == channel);
                let mut actions = vec![];
                if index != Some(0) {
                    actions.push((
                        MenuItem::new(&id(0), if index.is_some() { "Move pin to top" } else { "Pin channel" }),
                        Event::ChannelPin {
                            tag,
                            channel,
                            pinned: true,
                        },
                    ));
                }
                if index.is_some() {
                    actions.push((
                        MenuItem::new(&id(1), "Unpin channel"),
                        Event::ChannelPin {
                            tag,
                            channel,
                            pinned: false,
                        },
                    ));
                }
                return actions;
            }
            _ => {}
        }
    }
    vec![]
}
pub(super) fn menu(ctx: &HostCtx, line: &str) -> Vec<MenuItem> {
    commands(ctx, line).into_iter().map(|(item, _)| item).collect()
}
pub(super) fn clicked(ctx: &HostCtx, vt: *const Vtable, item: &str, line: &str) -> bool {
    if !item.starts_with(PREFIX) {
        return false;
    }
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
            name: name.into(),
            id: name.into(),
            channels,
            rgb: None,
            collapsed: false,
            recent_first: false,
        };
        let mut list = DmList {
            sections: vec![section("Pinned", vec![10, 20]), section("Later", vec![])],
            collapsible: true,
            collapsed: false,
        };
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
        assert!(supported(&list));
        assert!(!rows(&list, 20).iter().any(|r| r.label == "Move pin up"));
    }
}
