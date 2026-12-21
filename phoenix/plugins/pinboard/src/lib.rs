//! Private local layout. Phoenix owns row identity, selection and navigation.
use evi_plugin::{
    extensions::{
        menus::{Clip, Row},
        ui::*,
        Event, Handle, MenuEvent, Query, Reply, Resource,
    },
    links::Destination,
    Evi, Opt, Plugin,
};
use std::{num::NonZeroU64, sync::Mutex};
const DMS: u32 = 2;
const SERVERS: u32 = 3;
const LOCAL: u32 = 5;
const JUMP: u32 = 6;
const GUILD: u32 = 7;
const LIMIT: usize = 24;
const GROUPS: [(&str, &str); 3] = [("top", "Pinned"), ("people", "People"), ("later", "Later")];
type Pins = (DmList, Vec<Destination>);

pub struct Pinboard {
    evi: Evi,
    dms: Option<Handle>,
    servers: Option<Handle>,
    _actions: Vec<Handle>,
    current: Mutex<Option<(NonZeroU64, Pins)>>,
}
fn groups() -> DmList {
    DmList {
        collapsible: true,
        collapsed: false,
        sections: GROUPS
            .iter()
            .map(|(id, name)| DmSection {
                id: (*id).into(),
                name: (*name).into(),
                channels: vec![],
                collapsed: false,
                recent_first: false,
                rgb: None,
            })
            .collect(),
    }
}
fn valid((list, servers): &Pins) -> bool {
    list.valid()
        && list.sections.len() == GROUPS.len()
        && list.sections.iter().all(|s| GROUPS.iter().any(|g| g.0 == s.id))
        && list.sections.iter().map(|s| s.channels.len()).sum::<usize>() <= LIMIT
        && servers.len() <= LIMIT
        && Resource::ChannelPins(servers.clone()).validate().is_ok()
}
fn pin((list, servers): &mut Pins, dest: Destination) -> bool {
    if dest.guild.is_some() {
        servers.retain(|d| *d != dest);
        if servers.len() >= LIMIT {
            return false;
        }
        servers.insert(0, dest);
        true
    } else {
        let id = dest.channel.get();
        if list.sections.iter().any(|s| s.channels.contains(&id)) {
            return true;
        }
        if list.sections.iter().map(|s| s.channels.len()).sum::<usize>() >= LIMIT {
            return false;
        }
        list.collapsed = false;
        let first = &mut list.sections[0];
        first.collapsed = false;
        first.channels.insert(0, id);
        true
    }
}
fn change(pins: &mut Pins, event: &DmEvent) -> bool {
    if !pins.0.apply(event) {
        return false;
    }
    if let DmEvent::MoveChannel {
        section: Some(section), ..
    } = event
    {
        pins.0.collapsed = false;
        if let Some(group) = pins.0.sections.iter_mut().find(|g| g.id == *section) {
            group.collapsed = false;
        }
    }
    valid(pins)
}
fn shortcuts(evi: Evi, servers: &[Destination], guild: Option<u64>) -> Vec<Row> {
    servers
        .iter()
        .enumerate()
        .filter(|(_, p)| guild.is_none() || p.guild.map(NonZeroU64::get) == guild)
        .map(|(i, p)| {
            let command = |op: &str, label: &str| Row::command(format!("{op}-{}", p.channel), label);
            let mut choices = vec![Row::Jump(*p), Row::Copy(Clip::Link(*p))];
            if i > 1 {
                choices.push(command("first", "Move to top"));
            }
            if i > 0 {
                choices.push(command("up", "Move up"));
            }
            if i + 1 < servers.len() {
                choices.push(command("down", "Move down"));
            }
            choices.push(command("remove", "Unpin channel").danger());
            let ordinal = format!("Pin {} of {}", i + 1, servers.len());
            let detail = if let Some(name) = p.server_title(evi) {
                format!("{name} · {ordinal}")
            } else {
                ordinal
            };
            Row::group(p.title(evi), choices).detail(detail)
        })
        .collect()
}
fn reorder(servers: &mut Vec<Destination>, key: &str, guild: Option<u64>) -> bool {
    let Some((op, id)) = key.split_once('-') else { return false };
    let Some(id) = id.parse::<NonZeroU64>().ok() else { return false };
    let Some(i) = servers
        .iter()
        .position(|p| p.channel == id && (guild.is_none() || p.guild.map(NonZeroU64::get) == guild))
    else {
        return false;
    };
    match op {
        "first" if i > 1 => servers[..=i].rotate_right(1),
        "up" if i > 0 => servers.swap(i, i - 1),
        "down" if i + 1 < servers.len() => servers.swap(i, i + 1),
        "remove" => {
            servers.remove(i);
        }
        _ => return false,
    }
    true
}
impl Pinboard {
    fn publish(&self, pins: &Pins) -> Result<(), &'static str> {
        if let Some(handle) = &self.dms {
            let mut list = pins.0.clone();
            let recent = self.evi.query::<bool>(Query::Setting("recent".into())).unwrap_or(false);
            for section in &mut list.sections {
                let Some((i, (_, fallback))) = GROUPS.iter().enumerate().find(|(_, g)| g.0 == section.id) else {
                    return Err("Unknown pin group.");
                };
                let name = self.evi.query::<String>(Query::Setting(section.id.clone())).ok();
                section.name = name
                    .filter(|n| {
                        !n.trim().is_empty() && n.chars().count() <= 20 && n.chars().all(|c| c.is_alphanumeric() || " -_".contains(c))
                    })
                    .unwrap_or_else(|| fallback.to_string());
                section.rgb = Some([0x8995ff, 0x52d4b2, 0xf0b464][i]);
                section.recent_first = recent;
            }
            handle
                .update(Resource::DmList(list))
                .map_err(|_| "Phoenix DM layout unavailable.")?;
        }
        if let Some(handle) = &self.servers {
            handle
                .update(Resource::ChannelPins(pins.1.clone()))
                .map_err(|_| "Phoenix channel pins unavailable.")?;
        }
        Ok(())
    }
    fn act(&self, event: Event) -> Result<Reply, &'static str> {
        if let Event::Menu {
            tag: tag @ (GUILD | JUMP),
            event: MenuEvent::Children,
            id,
            ..
        } = event
        {
            let Ok(state) = self.current.try_lock() else {
                return Ok(Reply::Hidden);
            };
            let Some((user, (_, servers))) = state.as_ref() else {
                return Ok(Reply::Hidden);
            };
            if self.evi.me().and_then(|s| s.parse().ok()) != Some(*user) {
                return Ok(Reply::Hidden);
            }
            let mut rows = shortcuts(self.evi, servers, (tag == GUILD).then_some(id));
            if tag == JUMP && self.dms.is_some() {
                rows.push(Row::setting(8, "recent"));
            }
            return Ok(if rows.is_empty() { Reply::Hidden } else { Reply::MenuTree(rows) });
        }
        if !matches!(
            event,
            Event::AccountChanged(_)
                | Event::Shortcut { tag: LOCAL }
                | Event::Dms { tag: DMS, .. }
                | Event::ChannelPin { tag: SERVERS, .. }
                | Event::MenuCommand { tag: GUILD | JUMP, .. }
        ) {
            return Ok(Reply::Pass);
        }
        let mut state = self.current.lock().map_err(|_| "Cannot access pins.")?;
        if let Event::AccountChanged(id) = event {
            *state = None;
            // Publish an empty layout even if the new account's data is corrupt.
            self.publish(&(groups(), vec![]))?;
            let Some(user) = NonZeroU64::new(id) else { return Ok(Reply::Pass) };
            let pins = self
                .evi
                .load_json::<Pins>(&format!("pins-{user}"))
                .map_err(|_| "Cannot read saved pins.")?
                .unwrap_or_else(|| (groups(), vec![]));
            if !valid(&pins) {
                return Err("Invalid saved pins. Original data retained.");
            }
            self.publish(&pins)?;
            *state = Some((user, pins));
            return Ok(Reply::Pass);
        }
        let (account, prior) = state.as_mut().ok_or("Wait for the active account.")?;
        let same = || self.evi.me().and_then(|s| s.parse::<NonZeroU64>().ok()) == Some(*account);
        if !same() {
            return Err("Account changed.");
        }
        let mut pins = prior.clone();
        let changed = match event {
            Event::Shortcut { tag: LOCAL } => {
                let dest = self
                    .evi
                    .here()
                    .as_ref()
                    .and_then(Destination::current)
                    .ok_or("Select a channel or DM first.")?;
                if dest.guild.is_some() {
                    if self.servers.is_none() {
                        return Ok(Reply::Pass);
                    }
                    if pins.1.contains(&dest) {
                        pins.1.retain(|p| *p != dest);
                        true
                    } else {
                        pin(&mut pins, dest)
                    }
                } else {
                    if self.dms.is_none() {
                        return Ok(Reply::Pass);
                    }
                    if pins.0.sections.iter().any(|s| s.channels.contains(&dest.channel.get())) {
                        change(
                            &mut pins,
                            &DmEvent::MoveChannel {
                                id: dest.channel.get(),
                                section: None,
                                target: None,
                                after: false,
                            },
                        )
                    } else {
                        pin(&mut pins, dest)
                    }
                }
            }
            Event::Dms { tag: DMS, event } => change(&mut pins, &event),
            Event::MenuCommand {
                tag: tag @ (GUILD | JUMP),
                id,
                command,
                ..
            } => reorder(&mut pins.1, &command, (tag == GUILD).then_some(id)),
            Event::ChannelPin {
                tag: SERVERS,
                channel,
                pinned,
            } if channel.guild.is_some() && channel.message.is_none() => {
                if pinned {
                    pin(&mut pins, channel)
                } else {
                    pins.1.retain(|p| *p != channel);
                    true
                }
            }
            _ => return Ok(Reply::Pass),
        };
        if !changed || !valid(&pins) {
            return Err("No change. Each list holds 24 pins.");
        }
        if !same() || !self.evi.save_json(&format!("pins-{account}"), &pins).unwrap_or(false) {
            return Err("Unable to save pins.");
        }
        *prior = pins;
        self.publish(prior)?;
        Ok(Reply::Handled)
    }
}
impl Plugin for Pinboard {
    fn new(evi: Evi) -> Self {
        let dms = evi.register(DMS, Resource::DmList(groups())).ok();
        let servers = evi.register(SERVERS, Resource::ChannelPins(vec![])).ok();
        let mut actions = vec![];
        for (tag, menu, label, enabled) in [
            (JUMP, Menu::Attach, "Pinboard", dms.is_some() || servers.is_some()),
            (GUILD, Menu::Guild, "Pinned channels", servers.is_some()),
        ] {
            if enabled {
                if let Ok(h) = evi.register(tag, Resource::Menu(MenuEntry::dynamic(menu, label))) {
                    actions.push(h);
                }
            }
        }
        if dms.is_some() || servers.is_some() {
            if let Ok(h) = evi.register(LOCAL, Resource::local_shortcut("F7")) {
                actions.push(h);
            }
        }
        Self {
            evi,
            dms,
            servers,
            _actions: actions,
            current: Mutex::default(),
        }
    }
    fn options(&self) -> Vec<Opt> {
        let mut out: Vec<_> = GROUPS
            .iter()
            .map(|(key, name)| Opt::text(key, name, "DM group name, up to 20 letters, numbers, spaces, - or _.", name, name))
            .collect();
        out.push(Opt::switch(
            "recent",
            "Recent first",
            "Use Phoenix's activity order inside each pinned group.",
            false,
        ));
        out
    }
    fn settings(&self, _: &str) {
        if let Ok(state) = self.current.lock() {
            if let Some((_, pins)) = state.as_ref() {
                if let Err(reason) = self.publish(pins) {
                    self.evi.log(reason);
                }
            }
        }
    }
    fn extension(&self, event: Event) -> Reply {
        self.act(event).unwrap_or_else(|reason| {
            self.evi.log(reason);
            Reply::Handled
        })
    }
}
evi_plugin::export!(Pinboard);

#[test]
fn moving_then_repinning_preserves_dm_group_and_never_uses_server_ids() {
    let mut pins = (groups(), vec![]);
    let dm = Destination {
        guild: None,
        channel: NonZeroU64::new(1).unwrap(),
        message: None,
    };
    assert!(pin(&mut pins, dm));
    assert!(pins.0.apply(&DmEvent::MoveChannel {
        id: 1,
        section: Some("later".into()),
        target: None,
        after: true
    }));
    assert!(pin(&mut pins, dm));
    assert_eq!(pins.0.sections[2].channels, [1]);
    for id in 1..=LIMIT as u64 {
        assert!(pin(
            &mut pins,
            Destination {
                guild: NonZeroU64::new(id),
                channel: NonZeroU64::new(id + 100).unwrap(),
                message: None
            }
        ));
    }
    assert!(valid(&pins));
    Resource::ChannelPins(pins.1.clone()).validate().unwrap();
    assert!(pins.0.sections[0].channels.is_empty());
}

#[test]
fn shortcuts_reorder_by_channel_and_check_the_guild() {
    let mut s: Vec<_> = (1..=3)
        .map(|n| Destination {
            guild: NonZeroU64::new(10 + n),
            channel: NonZeroU64::new(n).unwrap(),
            message: None,
        })
        .collect();
    assert!(!reorder(&mut s, "first-3", Some(12)));
    assert!(reorder(&mut s, "first-3", Some(13)));
    assert!(reorder(&mut s, "down-3", None));
    assert!(reorder(&mut s, "up-2", None));
    assert_eq!(s[2].channel.get(), 3);
    assert!(reorder(&mut s, "remove-2", None));
    assert!(!reorder(&mut s, "remove-2", None));
    assert_eq!(shortcuts(Evi::for_tests(), &s, Some(11)).len(), 1);
}
