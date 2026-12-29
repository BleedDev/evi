//! Host-side extension registration table and decorator render cache.
use evi_plugin::{
    data::Payload,
    extensions::{
        commands::Invocation,
        ui::{Node, Rendered},
        Answer, Call, Capability, Error, Event, Resource,
    },
    Here,
};
use std::{collections::{BTreeMap, HashMap}, mem::discriminant, num::NonZeroU64, sync::Arc};

const MAX_RENDERED: usize = 4096;
const EVICT_BATCH: usize = 1024;

/// More rows than one place shows at once
const MOST_ROWS: usize = 128;

struct Entry {
    tag: u32,
    resource: Resource,
    rev: u64,
    /// The rows Phoenix last drew with it, the latest last. By their number and not by time: GPUI shows a row
    /// again and again without drawing it anew
    drawn: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pending {
    id: NonZeroU64,
    tag: u32,
    item: u64,
    /// Who wrote it, when `item` is a message
    author: Option<u64>,
    global_rev: u64,
    entry_rev: u64,
    item_rev: u64,
}

impl Pending {
    pub(crate) fn event(&self) -> Event {
        match self.author {
            Some(user) => Event::RenderMessage { tag: self.tag, message: self.item, user },
            None => Event::Render { tag: self.tag, id: self.item },
        }
    }
}

/// An answer to `Event::Render`: what rows draw, and the tree over it, shared so rows don't copy it
#[derive(Clone, Default)]
pub(crate) struct Kept { pub row: Rendered, pub popup: Option<Arc<Node>> }

impl From<Rendered> for Kept {
    fn from(mut row: Rendered) -> Self {
        let popup = row.popup.take().map(Arc::new);
        Self { row, popup }
    }
}

pub(crate) enum Render<'a> { Cached(&'a Kept), Request(Pending) }

#[derive(Default)]
pub(crate) struct Registry {
    next_id: u64,
    entries: BTreeMap<NonZeroU64, Entry>,
    global_rev: u64,
    item_rev: HashMap<(NonZeroU64, u64), u64>,
    rendered: HashMap<(NonZeroU64, u64), (u64, Kept)>,
    touch: u64,
}

fn same_kind(a: &Resource, b: &Resource) -> bool {
    a.capability() == b.capability()
        && discriminant(a) == discriminant(b)
        && match (a, b) {
            (Resource::View { at: a, .. }, Resource::View { at: b, .. }) => discriminant(a) == discriminant(b),
            _ => true,
        }
}

impl Registry {
    pub(crate) fn entries(&self) -> impl Iterator<Item = (NonZeroU64, u32, &Resource)> {
        self.entries.iter().map(|(&id, e)| (id, e.tag, &e.resource))
    }

    /// Phoenix draws a row this decorates, whether it gets an icon or not
    pub(crate) fn draws(&mut self, id: NonZeroU64, item: u64) {
        let Some(Entry { drawn, .. }) = self.entries.get_mut(&id) else { return };
        if let Some(i) = drawn.iter().position(|d| *d == item) {
            drawn.remove(i);
        } else if drawn.len() == MOST_ROWS {
            drawn.remove(0);
        }
        drawn.push(item);
    }

    /// Whether a row that may be on the screen is out of date with this. Answers are kept for far more rows,
    /// and Phoenix's whole window is drawn again for it
    pub(crate) fn outdates_a_row(&self, call: &Call) -> bool {
        let Call::Invalidate { id, item } = call else { return false };
        self.entries.get(id).is_some_and(|e| item.map_or(!e.drawn.is_empty(), |item| e.drawn.contains(&item)))
    }

    pub(crate) fn clear_rendered(&mut self) {
        self.rendered.clear();
        self.item_rev.clear();
        self.global_rev = self.global_rev.wrapping_add(1);
    }

    fn command_taken(&self, skip: Option<NonZeroU64>, resource: &Resource) -> bool {
        let Resource::Command(cmd) = resource else { return false };
        self.entries.iter().any(|(&id, e)| {
            Some(id) != skip && matches!(&e.resource, Resource::Command(other) if other.name == cmd.name)
        })
    }

    fn clear_entry_cache(&mut self, id: NonZeroU64) {
        self.rendered.retain(|(k, _), _| *k != id);
        self.item_rev.retain(|(k, _), _| *k != id);
    }

    pub(crate) fn apply(&mut self, call: Call, supports: impl Fn(Capability) -> bool) -> Answer {
        let check = |r: &Resource| -> Result<(), Error> {
            if !supports(r.capability()) { return Err(Error::Unsupported); }
            r.validate()
        };
        match call {
            Call::Probe(resource) => check(&resource).map_or_else(Answer::Error, |_| Answer::Ok),
            Call::Register { tag, resource } => {
                if let Err(e) = check(&resource) { return Answer::Error(e); }
                if self.command_taken(None, &resource) { return Answer::Error(Error::Taken); }
                let Some(next) = self.next_id.checked_add(1).and_then(NonZeroU64::new) else {
                    return Answer::Error(Error::Refused);
                };
                self.next_id = next.get();
                self.entries.insert(next, Entry { tag, resource, rev: 0, drawn: Vec::new() });
                Answer::Registered(next)
            }
            Call::Update { id, resource } => {
                if let Err(e) = check(&resource) { return Answer::Error(e); }
                let Some(current) = self.entries.get(&id) else { return Answer::Error(Error::Missing); };
                if !same_kind(&current.resource, &resource) {
                    return Answer::Error(Error::Invalid("different resource kind".into()));
                }
                if self.command_taken(Some(id), &resource) { return Answer::Error(Error::Taken); }
                if let Some(e) = self.entries.get_mut(&id) {
                    e.resource = resource;
                    e.rev = e.rev.wrapping_add(1);
                }
                self.clear_entry_cache(id);
                Answer::Ok
            }
            Call::Invalidate { id, item } => {
                if !supports(Capability::Decorations) { return Answer::Error(Error::Unsupported); }
                let Some(entry) = self.entries.get_mut(&id) else { return Answer::Error(Error::Missing); };
                if !matches!(entry.resource, Resource::Decorator { .. }) {
                    return Answer::Error(Error::Invalid("not a decorator".into()));
                }
                match item {
                    Some(item) => {
                        // Once is enough until it's drawn again
                        entry.drawn.retain(|d| *d != item);
                        self.rendered.remove(&(id, item));
                        if !self.item_rev.contains_key(&(id, item)) && self.item_rev.len() >= MAX_RENDERED {
                            self.item_rev.clear();
                            self.global_rev = self.global_rev.wrapping_add(1);
                        }
                        let rev = self.item_rev.entry((id, item)).or_insert(0);
                        *rev = rev.wrapping_add(1);
                    }
                    None => {
                        entry.rev = entry.rev.wrapping_add(1);
                        entry.drawn.clear();
                        self.clear_entry_cache(id);
                    }
                }
                Answer::Ok
            }
            Call::Release(id) => {
                if self.entries.remove(&id).is_some() {
                    self.clear_entry_cache(id);
                    Answer::Ok
                } else {
                    Answer::Error(Error::Missing)
                }
            }
            _ => Answer::Error(Error::Unsupported),
        }
    }

    /// `author`: who wrote it, when `item` is a message
    pub(crate) fn render(&self, id: NonZeroU64, item: u64, author: Option<u64>) -> Result<Render<'_>, Error> {
        let entry = self.entries.get(&id).ok_or(Error::Missing)?;
        if !matches!(entry.resource, Resource::Decorator { .. }) {
            return Err(Error::Invalid("not a decorator".into()));
        }
        if let Some((_, value)) = self.rendered.get(&(id, item)) {
            return Ok(Render::Cached(value));
        }
        Ok(Render::Request(Pending {
            id,
            tag: entry.tag,
            item,
            author,
            global_rev: self.global_rev,
            entry_rev: entry.rev,
            item_rev: self.item_rev.get(&(id, item)).copied().unwrap_or(0),
        }))
    }

    pub(crate) fn remember(&mut self, pending: Pending, value: Kept) -> bool {
        let Some(entry) = self.entries.get(&pending.id) else { return false };
        if self.global_rev != pending.global_rev
            || entry.rev != pending.entry_rev
            || entry.tag != pending.tag
            || !matches!(entry.resource, Resource::Decorator { .. })
            || self.item_rev.get(&(pending.id, pending.item)).copied().unwrap_or(0) != pending.item_rev
        {
            return false;
        }
        let key = (pending.id, pending.item);
        if !self.rendered.contains_key(&key) && self.rendered.len() >= MAX_RENDERED {
            let mut order: Vec<_> = self.rendered.iter().map(|(&k, &(t, _))| (t, k)).collect();
            let drop_count = EVICT_BATCH.min(order.len());
            if drop_count > 0 {
                order.select_nth_unstable_by_key(drop_count - 1, |&(t, _)| t);
                for &(_, k) in &order[..drop_count] { self.rendered.remove(&k); }
            }
        }
        self.touch = self.touch.wrapping_add(1);
        self.rendered.insert(key, (self.touch, value));
        true
    }

    pub(crate) fn subscriptions<'a>(&'a self, payload: &'a Payload) -> impl Iterator<Item = u32> + 'a {
        self.entries.values().filter_map(move |e| match &e.resource {
            Resource::Subscribe { event, filter } if event == &payload.event && filter.matches(payload) => Some(e.tag),
            _ => None,
        })
    }

    fn command(&self, name: &str) -> Result<(u32, &evi_plugin::extensions::commands::Command), Error> {
        self.entries
            .values()
            .find_map(|e| match &e.resource {
                Resource::Command(cmd) if cmd.name == name => Some((e.tag, cmd)),
                _ => None,
            })
            .ok_or(Error::Missing)
    }

    pub(crate) fn invoke(&self, name: &str, call: Invocation, here: Option<Here>) -> Result<Event, Error> {
        let (tag, cmd) = self.command(name)?;
        if !cmd.accepts(&call) { return Err(Error::Invalid("invalid command arguments".into())); }
        Ok(Event::Run { tag, call, here })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::{extensions::ui::Decorate, Place, Slot};

    fn decorator(tag: u32, place: Place) -> Call {
        Call::Register {
            tag,
            resource: Resource::Decorator { target: Decorate::Person { place, slot: Slot::AfterName }, priority: 0 },
        }
    }

    #[test]
    fn targeted_invalidation_preserves_other_items_and_decorators() {
        let mut reg = Registry::default();
        let Answer::Registered(a) = reg.apply(decorator(1, Place::DmList), |_| true) else { panic!() };
        let Answer::Registered(b) = reg.apply(decorator(2, Place::FriendsList), |_| true) else { panic!() };
        let Render::Request(a1) = reg.render(a, 10, None).unwrap() else { panic!() };
        let Render::Request(a2) = reg.render(a, 20, None).unwrap() else { panic!() };
        let Render::Request(b1) = reg.render(b, 10, None).unwrap() else { panic!() };
        assert_eq!(reg.apply(Call::Invalidate { id: a, item: Some(10) }, |_| true), Answer::Ok);
        assert!(!reg.remember(a1, Kept::default()));
        assert!(reg.remember(a2, Kept::default()));
        assert!(reg.remember(b1, Kept::default()));
        assert!(matches!(reg.render(a, 20, None).unwrap(), Render::Cached(_)));
        assert!(matches!(reg.render(b, 10, None).unwrap(), Render::Cached(_)));
    }

    #[test]
    fn only_rows_drawn_lately_are_out_of_date() {
        let mut reg = Registry::default();
        let Answer::Registered(a) = reg.apply(decorator(1, Place::DmList), |_| true) else { panic!() };
        let Answer::Registered(b) = reg.apply(decorator(2, Place::MemberList), |_| true) else { panic!() };
        let one = |id, item| Call::Invalidate { id, item: Some(item) };
        let all = |id| Call::Invalidate { id, item: None };
        assert!(!reg.outdates_a_row(&one(a, 1)) && !reg.outdates_a_row(&all(a)));
        reg.draws(a, 1);
        for item in 2..=MOST_ROWS as u64 {
            reg.draws(a, item);
            reg.draws(a, 1);
        }
        for item in 0..1000 {
            reg.draws(b, item);
        }
        assert!(reg.outdates_a_row(&one(a, 1)) && reg.outdates_a_row(&one(a, 2)), "other places' rows don't count");
        assert!(!reg.outdates_a_row(&one(b, 1)) && reg.outdates_a_row(&one(b, 999)), "scrolled away long ago");
        reg.draws(a, 5000);
        assert!(!reg.outdates_a_row(&one(a, 2)) && reg.outdates_a_row(&one(a, 1)), "the one drawn longest ago goes");
        assert_eq!(reg.apply(one(a, 1), |_| true), Answer::Ok);
        assert!(!reg.outdates_a_row(&one(a, 1)), "until it's drawn again");
        reg.draws(a, 1);
        assert!(reg.outdates_a_row(&one(a, 1)));
        assert_eq!(reg.apply(all(a), |_| true), Answer::Ok);
        assert!(!reg.outdates_a_row(&all(a)) && reg.outdates_a_row(&all(b)));
    }

    #[test]
    fn cache_evicts_oldest_entries_without_dropping_entire_cache() {
        let mut reg = Registry::default();
        let Answer::Registered(id) = reg.apply(decorator(1, Place::DmList), |_| true) else { panic!() };
        for item in 1..=(MAX_RENDERED as u64 + 5) {
            let Render::Request(job) = reg.render(id, item, None).unwrap() else { panic!() };
            assert!(reg.remember(job, Kept::default()));
        }
        assert!((MAX_RENDERED - EVICT_BATCH..=MAX_RENDERED).contains(&reg.rendered.len()));
        assert!(matches!(reg.render(id, MAX_RENDERED as u64 + 5, None).unwrap(), Render::Cached(_)));
        assert!(matches!(reg.render(id, 1, None).unwrap(), Render::Request(_)));
    }
}
