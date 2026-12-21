//! The only GIFs visible here are public picker results. No library lookup,
//! thumbnails, file paths or access to the account's favorite collections.
use super::*;
use evi_plugin::{extensions::Gif, links::gif_share};
use std::time::{Duration, Instant};
const EXPIRES: Duration = Duration::from_secs(60);
#[derive(Default)]
pub(in crate::plugins) struct Tiles {
    requested: Option<Instant>,
    saved: Vec<(Gif, Instant)>,
}
impl Tiles {
    fn update(&mut self, gif: &Gif, favorite: bool, at: Instant) {
        self.saved
            .retain(|(g, then)| at.duration_since(*then) < EXPIRES && (g.url != gif.url || favorite));
        if !favorite {
            return;
        }
        if let Some(s) = self.saved.iter_mut().find(|(g, _)| g.url == gif.url) {
            *s = (gif.clone(), at);
            return;
        }
        if self.saved.len() >= 64 {
            self.saved.remove(0);
        }
        self.saved.push((gif.clone(), at));
    }
    fn recent(&mut self, now: Instant) -> Vec<Gif> {
        self.requested = Some(now);
        self.saved.retain(|(_, at)| now.duration_since(*at) < EXPIRES);
        self.saved.iter().map(|(g, _)| g.clone()).collect()
    }
}
fn active(state: &crate::plugins::people::People) -> bool {
    state.current() && state.current_user.is_some()
}
fn listens(r: &Resource) -> bool {
    matches!(r,Resource::Menu(m) if m.menu==Menu::Gif)
}
// Never inspect a tile or allocate a URL unless someone can receive it.
pub(crate) fn observe_with(favorite: bool, mut read: impl FnMut() -> Option<Gif>) {
    let Ok(loaded) = LOADED.try_read() else { return };
    let mut tile = None;
    let now = Instant::now();
    for l in loaded.iter() {
        let Ok(mut state) = l.ctx.people.try_lock() else { continue };
        let wants = state.tiles.requested.is_some_and(|t| t.elapsed() < EXPIRES) || state.registry.entries().any(|(_, _, r)| listens(r));
        if !active(&state) || !wants {
            continue;
        }
        let Some(gif) = tile.get_or_insert_with(&mut read) else {
            return;
        };
        state.tiles.update(gif, favorite, now);
    }
}
pub(super) fn favorites(ctx: &HostCtx) -> Result<Vec<Gif>, Error> {
    let mut s = ctx.people.try_lock().map_err(|_| Error::Refused)?;
    if !active(&s) {
        return Err(Error::Refused);
    }
    Ok(s.tiles.recent(Instant::now()))
}
/// Host-owned. A menu can outlive the DLL, the registration, or the account.
#[derive(Clone)]
pub(crate) struct Pick {
    plugin: String,
    scope: u64,
    key: NonZeroU64,
    tag: u32,
    menu: MenuEntry,
    gif: Gif,
}
impl Pick {
    pub(crate) fn label(&self) -> &str {
        &self.menu.row.label
    }
    pub(crate) fn dispatch(self) {
        let Ok(loaded) = LOADED.read() else { return };
        let Some(l) = loaded.iter().find(|l| l.id == self.plugin) else {
            return;
        };
        {
            let Ok(s) = l.ctx.people.lock() else { return };
            if s.scope.0 != self.scope
                || !active(&s)
                || !s
                    .registry
                    .entries()
                    .any(|(key, tag, r)| tag == self.tag && key == self.key && matches!(r,Resource::Menu(m) if *m==self.menu))
            {
                return;
            }
        }
        unsafe {
            send(
                l.vt,
                &Event::Gif {
                    tag: self.tag,
                    gif: self.gif,
                },
            );
        }
    }
}
pub(crate) fn menu(url: &str) -> Vec<Pick> {
    if !gif_share(url) {
        return vec![];
    }
    let Ok(loaded) = LOADED.try_read() else {
        return vec![];
    };
    let mut rows = Vec::new();
    for l in loaded.iter() {
        let Ok(s) = l.ctx.people.try_lock() else { continue };
        if !active(&s) {
            continue;
        }
        for (key, tag, r) in s.registry.entries() {
            let Resource::Menu(m) = r else { continue };
            if m.menu != Menu::Gif {
                continue;
            }
            let gif = s
                .tiles
                .saved
                .iter()
                .find(|(g, t)| g.url == url && t.elapsed() < EXPIRES)
                .map_or_else(
                    || Gif {
                        url: url.into(),
                        src: None,
                        width: 0,
                        height: 0,
                    },
                    |(g, _)| g.clone(),
                );
            rows.push(Pick {
                plugin: l.id.clone(),
                scope: s.scope.0,
                key,
                tag,
                menu: m.clone(),
                gif,
            });
        }
    }
    rows.sort_by_key(|p| (std::cmp::Reverse(p.menu.priority), p.key));
    rows.truncate(8);
    rows
}
#[test]
fn favorites_deduplicate_forget_and_expire() {
    let mut tiles = Tiles::default();
    let now = Instant::now();
    let gif = Gif {
        url: "https://tenor.com/view/example-123".into(),
        src: None,
        width: 150,
        height: 160,
    };
    tiles.update(&gif, true, now);
    tiles.update(&gif, true, now);
    assert_eq!(tiles.recent(now), [gif.clone()]);
    tiles.update(&gif, false, now);
    assert!(tiles.recent(now).is_empty());
    tiles.update(&gif, true, now);
    assert!(tiles.recent(now + EXPIRES).is_empty());
}
