//! Add a local shortcut directly from the Phoenix expression picker. No
//! automatic downloads, clipboard reads, saved search terms or account API.
use evi_plugin::{
    extensions::{
        menus::{Clip, Row},
        ui::{Menu, MenuEntry},
        Event, Gif, Handle, MenuEvent, Query, Reply, Resource,
    },
    links::gif_share,
    Evi, Notice, Plugin, Tone,
};
use std::{num::NonZeroU64, sync::Mutex};
const PICK: u32 = 1;
const LOCAL: u32 = 2;
const SHELF: u32 = 3;
const LIMIT: usize = 20;
#[derive(Default)]
struct Shelf {
    account: Option<NonZeroU64>,
    urls: Vec<String>,
}
fn name(url: &str) -> String {
    let label = url.rsplit('/').next().unwrap_or(url).trim_end_matches(".gif");
    let mut name = label.replace(['-', '_'], " ");
    if name.len() > 58 {
        name.truncate(55);
        name.push('…');
    }
    if name.trim().is_empty() {
        "GIF".into()
    } else {
        name
    }
}
impl Shelf {
    fn change(&self, url: &str, add: bool) -> Result<Vec<String>, &'static str> {
        if !gif_share(url) {
            return Err("Only direct public Tenor GIFs and share links are supported.");
        }
        let mut next = self.urls.clone();
        next.retain(|s| s != url);
        if add {
            if next.len() >= LIMIT {
                return Err("Remove a GIF before adding another.");
            }
            next.insert(0, url.into());
        }
        Ok(next)
    }
    fn rows(&self, recent: &[Gif]) -> Vec<Row> {
        let mut rows: Vec<_> = self
            .urls
            .iter()
            .map(|url| {
                let mut actions = vec![Row::Copy(Clip::Gif(url.clone()))];
                if self.urls.first() != Some(url) {
                    actions.push(Row::command(format!("save-{url}"), "Move to top"));
                }
                actions.push(Row::command(format!("remove-{url}"), "Remove from shelf").danger());
                Row::group(name(url), actions)
            })
            .collect();
        let favorites: Vec<_> = recent
            .iter()
            .filter(|g| gif_share(&g.url) && !self.urls.contains(&g.url))
            .take(20)
            .map(|g| {
                let mut items = vec![Row::Copy(Clip::Gif(g.url.clone()))];
                if self.urls.len() < LIMIT {
                    items.push(Row::command(format!("save-{}", g.url), "Save to GIF shelf"));
                }
                Row::group(name(&g.url), items)
            })
            .collect();
        if !favorites.is_empty() {
            rows.push(Row::group("Recently shown favorites", favorites));
        }
        rows
    }
}
pub struct Gifs {
    evi: Evi,
    _handles: Vec<Handle>,
    shelf: Mutex<Shelf>,
}
impl Gifs {
    fn act(&self, event: Event) -> Result<Reply, &'static str> {
        if let Event::Shortcut { tag: LOCAL } = event {
            return Ok(Reply::OpenChannelActions);
        }
        if let Event::AccountChanged(user) = event {
            *self.shelf.lock().unwrap() = Shelf::default();
            let Some(account) = NonZeroU64::new(user) else {
                return Ok(Reply::Pass);
            };
            let urls = self
                .evi
                .load_json::<Vec<String>>(&format!("shelf-{account}"))
                .map_err(|_| "Cannot read the GIF shelf.")?
                .unwrap_or_default();
            if urls.len() > LIMIT || urls.iter().enumerate().any(|(i, u)| !gif_share(u) || urls[..i].contains(u)) {
                return Err("Invalid saved GIF list. Nothing was changed.");
            }
            *self.shelf.lock().unwrap() = Shelf {
                account: Some(account),
                urls,
            };
            return Ok(Reply::Pass);
        }
        if !matches!(
            event,
            Event::Gif { tag: PICK, .. }
                | Event::Menu {
                    tag: SHELF,
                    event: MenuEvent::Children,
                    ..
                }
                | Event::MenuCommand { tag: SHELF, .. }
        ) {
            return Ok(Reply::Pass);
        }
        let mut shelf = if matches!(event, Event::Menu { .. }) {
            let Ok(s) = self.shelf.try_lock() else { return Ok(Reply::Hidden) };
            s
        } else {
            self.shelf.lock().unwrap()
        };
        let Some(account) = shelf.account else { return Ok(Reply::Hidden) };
        let valid = || self.evi.me().and_then(|s| s.parse().ok()) == Some(account);
        if !valid() {
            return Ok(Reply::Hidden);
        }
        let next = match event {
            Event::Menu { .. } => {
                let recent = self.evi.query::<Vec<Gif>>(Query::FavoriteGifs).unwrap_or_default();
                let rows = shelf.rows(&recent);
                return Ok(if rows.is_empty() { Reply::Hidden } else { Reply::MenuTree(rows) });
            }
            Event::Gif { gif, .. } => shelf.change(&gif.url, true)?,
            Event::MenuCommand { command, .. } => {
                let Some((op, url)) = command.split_once('-') else {
                    return Ok(Reply::Pass);
                };
                if !matches!(op, "save" | "remove") {
                    return Ok(Reply::Pass);
                }
                shelf.change(url, op == "save")?
            }
            _ => return Ok(Reply::Pass),
        };
        if !valid() || !self.evi.save_json(&format!("shelf-{account}"), &next).unwrap_or(false) {
            return Err("Could not save the GIF shelf.");
        }
        shelf.urls = next;
        Ok(Reply::Handled)
    }
}
impl Plugin for Gifs {
    fn new(evi: Evi) -> Self {
        let handles = [
            (PICK, Resource::Menu(MenuEntry::new(Menu::Gif, "Save to GIF shelf"))),
            (SHELF, Resource::Menu(MenuEntry::dynamic(Menu::Attach, "GIF shelf"))),
            (LOCAL, Resource::local_shortcut("F10")),
        ]
        .into_iter()
        .filter_map(|(tag, r)| evi.register(tag, r).ok())
        .collect();
        Self {
            evi,
            _handles: handles,
            shelf: Mutex::default(),
        }
    }
    fn extension(&self, event: Event) -> Reply {
        self.act(event).unwrap_or_else(|message| {
            self.evi.notice(Notice::toast(message, Tone::Failure));
            Reply::Handled
        })
    }
}
evi_plugin::export!(Gifs);
#[test]
fn public_links_only_and_no_duplicates() {
    let mut shelf = Shelf::default();
    for s in [
        "https://media.tenor.com/a.gif?token=value",
        "https://tenor.com/view/../b-5",
        "https://example.com/file.gif",
        "https://tenor.com/search/gif-123",
    ] {
        assert!(shelf.change(s, true).is_err());
    }
    let link = "https://tenor.com/view/hello-123";
    for _ in 0..2 {
        shelf.urls = shelf.change(link, true).unwrap();
    }
    assert_eq!(shelf.urls, [link]);
    let gif = Gif {
        url: link.to_owned(),
        src: None,
        width: 0,
        height: 0,
    };
    assert_eq!(shelf.rows(&[gif]).len(), 1);
    assert!(shelf.change(link, false).unwrap().is_empty());
}
