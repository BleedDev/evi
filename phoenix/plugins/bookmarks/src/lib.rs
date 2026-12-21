//! Per-account bookmarks in the message and channel actions menus.
use evi_plugin::{
    extensions::{
        menus::{Clip, Row},
        ui::{Menu, MenuEntry},
        Event, Handle, MenuEvent, Reply, Resource,
    },
    links::{created_utc, Destination},
    Evi, Notice, Plugin, Tone,
};
use std::{num::NonZeroU64, sync::Mutex};

const MENU: u32 = 2;
const SAVED: u32 = 3;
const SHORTCUT: u32 = 4;
const LIMIT: usize = 24;
type List = (NonZeroU64, Vec<Destination>);

pub struct Bookmarks {
    evi: Evi,
    _actions: Vec<Handle>,
    list: Mutex<Option<List>>,
}
fn rows(evi: Evi, links: &[Destination], channel: Option<Destination>) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(d) = channel.filter(|d| !links.contains(d) && links.len() < LIMIT) {
        rows.push(Row::command(format!("save-{}", d.channel), "Bookmark this conversation"));
    }
    for d in links {
        let mut choices = vec![Row::Jump(*d), Row::Copy(Clip::Link(*d))];
        if let Some(id) = d.message {
            choices.extend(Row::timestamps(id));
        }
        choices.push(Row::command(format!("remove-{}", d.link()), "Remove bookmark").danger());
        let detail = d.message.map_or_else(|| "Conversation".to_owned(), created_utc);
        let detail = if let Some(name) = d.server_title(evi) {
            format!("{name} · {detail}")
        } else {
            detail
        };
        rows.push(Row::group(d.title(evi), choices).detail(detail));
    }
    rows
}
impl Bookmarks {
    fn act(&self, event: Event) -> Result<Reply, &'static str> {
        if let Event::Shortcut { tag: SHORTCUT } = event {
            return Ok(Reply::OpenChannelActions);
        }
        if let Event::AccountChanged(id) = event {
            *self.list.lock().unwrap() = None;
            let Some(account) = NonZeroU64::new(id) else {
                return Ok(Reply::Pass);
            };
            let links = self
                .evi
                .load_json::<Vec<Destination>>(&format!("links-{account}"))
                .map_err(|_| "Saved bookmarks are unreadable. Nothing was overwritten.")?
                .unwrap_or_default();
            if links.len() > LIMIT || links.iter().enumerate().any(|(i, d)| links[..i].contains(d)) {
                return Err("Invalid bookmark list. Original data retained.");
            }
            *self.list.lock().unwrap() = Some((account, links));
            return Ok(Reply::Pass);
        }
        if !matches!(event, Event::Menu { tag: MENU | SAVED, .. } | Event::MenuCommand { tag: SAVED, .. }) {
            return Ok(Reply::Pass);
        }
        let mut state = if matches!(
            event,
            Event::Menu {
                event: MenuEvent::Children | MenuEvent::Visible,
                ..
            }
        ) {
            let Ok(s) = self.list.try_lock() else { return Ok(Reply::Hidden) };
            s
        } else {
            self.list.lock().unwrap()
        };
        let Some((account, links)) = state.as_mut() else {
            return Ok(Reply::Hidden);
        };
        let valid = || self.evi.me().and_then(|s| s.parse::<NonZeroU64>().ok()) == Some(*account);
        if !valid() {
            return Ok(Reply::Hidden);
        }
        let current = |id| {
            self.evi
                .here()
                .as_ref()
                .and_then(Destination::current)
                .filter(|d| d.channel.get() == id)
        };
        let mut next = links.clone();
        let add = match event {
            Event::Menu {
                tag: SAVED,
                event: MenuEvent::Children,
                id,
                ..
            } => {
                let items = rows(self.evi, links, current(id));
                return Ok(if items.is_empty() { Reply::Hidden } else { Reply::MenuTree(items) });
            }
            Event::Menu {
                tag: MENU,
                event: MenuEvent::Pressed(None),
                id,
                message: Some(m),
                ..
            } => Some(
                self.evi
                    .here()
                    .and_then(|h| Destination::selected(&h, id, &m))
                    .ok_or("Reopen this message in its conversation.")?,
            ),
            Event::MenuCommand {
                tag: SAVED, command, id, ..
            } if command == format!("save-{id}") => Some(current(id).ok_or("Channel changed.")?),
            Event::MenuCommand { tag: SAVED, command, .. } => {
                next.retain(|d| command != format!("remove-{}", d.link()));
                if next.len() == links.len() {
                    return Ok(Reply::Pass);
                }
                None
            }
            _ => return Ok(Reply::Pass),
        };
        if let Some(d) = add {
            next.retain(|p| *p != d);
            if next.len() >= LIMIT {
                return Err("Remove a bookmark before saving another.");
            }
            next.insert(0, d);
        }
        if !valid() || !self.evi.save_json(&format!("links-{account}"), &next).unwrap_or(false) {
            return Err("Unable to save bookmarks.");
        }
        *links = next;
        Ok(Reply::Handled)
    }
}
impl Plugin for Bookmarks {
    fn new(evi: Evi) -> Self {
        let actions = [
            (MENU, Resource::Menu(MenuEntry::new(Menu::Message, "Bookmark message"))),
            (SAVED, Resource::Menu(MenuEntry::dynamic(Menu::Attach, "Bookmarks"))),
            (SHORTCUT, Resource::local_shortcut("F8")),
        ]
        .into_iter()
        .filter_map(|(tag, r)| evi.register(tag, r).ok())
        .collect();
        Self {
            evi,
            _actions: actions,
            list: Mutex::default(),
        }
    }
    fn extension(&self, event: Event) -> Reply {
        self.act(event).unwrap_or_else(|message| {
            self.evi.notice(Notice::toast(message, Tone::Failure));
            Reply::Handled
        })
    }
}
evi_plugin::export!(Bookmarks);

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::serde_json::json;
    #[test]
    fn stale_menu_cannot_bookmark_another_channel() {
        let here = evi_plugin::Here {
            channel: "12".into(),
            guild: Some("31".into()),
            dm: false,
        };
        assert!(Destination::selected(&here, 44, &json!({"channel_id":"13"})).is_none());
        assert!(Destination::selected(&here, 44, &json!({"channel_id":"12","guild_id":"30"})).is_none());
        assert!(Destination::selected(&here, 44, &json!({"channel_id":"12","id":"99"})).is_none());
        let dest = Destination::selected(&here, 44, &json!({"channel_id":"12"})).unwrap();
        assert_eq!(dest.link(), "https://discord.com/channels/31/12/44");
        let full = rows(Evi::for_tests(), &[dest; LIMIT], None);
        assert_eq!(full.len(), LIMIT);
        assert!(evi_plugin::serde_json::to_vec(&full).unwrap().len() < 60_000);
    }
}
