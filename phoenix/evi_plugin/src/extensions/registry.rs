//! Host-side registration state for one plugin. Pass the host’s grants to `apply`.
//! Keep the registry alive through `Vtable::stop`. Never hold its lock across a plugin callback.
use super::{
    commands::{Command, Kind},
    ui::Rendered,
    Answer, Call, Capability, Error, Event, Here, Invocation, Resource,
};
use crate::data::Payload;
use std::{collections::BTreeMap, num::NonZeroU64};

#[derive(Default)]
pub struct Registry {
    last: u64,
    revision: u64,
    rendered: BTreeMap<(NonZeroU64, u64), Rendered>,
    entries: BTreeMap<NonZeroU64, (u32, Resource)>,
}

impl Registry {
    pub fn entries(&self) -> impl Iterator<Item = (NonZeroU64, u32, &Resource)> {
        self.entries
            .iter()
            .map(|(id, (tag, resource))| (*id, *tag, resource))
    }
    fn check(&self, id: Option<NonZeroU64>, resource: &Resource) -> Result<(), Error> {
        resource.validate()?;
        if let Resource::Command(command) = resource {
            if self.entries().any(|(key, _, other)| {
                Some(key) != id && matches!(other,Resource::Command(c) if c.name==command.name)
            }) {
                return Err(Error::Taken);
            }
        }
        Ok(())
    }
    /// Register, replace or release a resource. Reads and actions belong to the host.
    /// The host checks any finer permissions, e.g. the list of allowed events, before calling this.
    pub fn apply(&mut self, call: Call, granted: impl FnOnce(Capability) -> bool) -> Answer {
        if call.capability().is_some_and(|cap| !granted(cap)) {
            return Answer::Error(Error::Refused);
        }
        self.change(call)
    }
    fn change(&mut self, call: Call) -> Answer {
        match call {
            Call::Probe(resource) => self
                .check(None, &resource)
                .map_or_else(Answer::Error, |_| Answer::Ok),
            Call::Register { tag, resource } => {
                if let Err(e) = self.check(None, &resource) {
                    return Answer::Error(e);
                }
                let Some(id) = self.last.checked_add(1).and_then(NonZeroU64::new) else {
                    return Answer::Error(Error::Refused);
                };
                self.last = id.get();
                self.entries.insert(id, (tag, resource));
                Answer::Registered(id)
            }
            Call::Update { id, resource } => {
                if let Err(e) = self.check(Some(id), &resource) {
                    return Answer::Error(e);
                }
                let Some((_, old)) = self.entries.get_mut(&id) else {
                    return Answer::Error(Error::Missing);
                };
                if old.capability() != resource.capability()
                    || std::mem::discriminant(old) != std::mem::discriminant(&resource)
                {
                    return Answer::Error(Error::Refused);
                }
                *old = resource;
                self.evict(id, None);
                Answer::Ok
            }
            Call::Invalidate { id, item } => match self.entries.get(&id) {
                Some((_, Resource::Decorator { .. })) => {
                    self.evict(id, item);
                    Answer::Ok
                }
                _ => Answer::Error(Error::Missing),
            },
            Call::Release(id) => {
                if self.entries.remove(&id).is_some() {
                    self.evict(id, None);
                    Answer::Ok
                } else {
                    Answer::Error(Error::Missing)
                }
            }
            _ => Answer::Error(Error::Unsupported),
        }
    }
    fn command(&self, name: &str) -> Result<(u32, &Command), Error> {
        self.entries()
            .find_map(|(_, tag, r)| match r {
                Resource::Command(c) if c.name == name => Some((tag, c)),
                _ => None,
            })
            .ok_or(Error::Missing)
    }
    pub fn invoke(&self, name: &str, call: Invocation, here: Option<Here>) -> Result<Event, Error> {
        let (tag, cmd) = self.command(name)?;
        if !cmd.accepts(&call) {
            return Err(Error::Invalid(format!("arguments do not match /{name}")));
        }
        Ok(Event::Run { tag, call, here })
    }
    pub fn subscriptions<'a>(&'a self, payload: &'a Payload) -> impl Iterator<Item = u32> + 'a {
        self.entries().filter_map(move |(_, tag, r)| match r {
            Resource::Subscribe { event, filter }
                if *event == payload.event && filter.matches(payload) =>
            {
                Some(tag)
            }
            _ => None,
        })
    }
}

/// The host can drop its registry lock while the plugin answers this request.
#[derive(Debug)]
pub struct Pending {
    key: (NonZeroU64, u64),
    revision: u64,
    tag: u32,
}
impl Pending {
    pub fn event(&self) -> Event {
        Event::Render {
            tag: self.tag,
            id: self.key.1,
        }
    }
}

pub enum Render<'a> {
    Cached(&'a Rendered),
    Request(Pending),
}

impl Registry {
    pub fn suggest(
        &self,
        name: &str,
        call: Invocation,
        parameter: &str,
        typed: String,
        here: Option<Here>,
    ) -> Result<Event, Error> {
        let (tag, cmd) = self.command(name)?;
        let options = cmd.parameters(&call.path).ok_or(Error::Missing)?;
        if call.raw.is_some()
            || !options.iter().any(|p| {
                p.name == parameter
                    && matches!(
                        p.kind,
                        Kind::Text {
                            autocomplete: true,
                            ..
                        }
                    )
            })
        {
            return Err(Error::Invalid(format!("no autocomplete for {parameter}")));
        }
        Ok(Event::Suggest {
            tag,
            call,
            parameter: parameter.into(),
            typed,
            here,
        })
    }
    fn evict(&mut self, id: NonZeroU64, item: Option<u64>) {
        // A plugin can invalidate a row from inside its own render callback.
        self.revision = self.revision.wrapping_add(1);
        if let Some(item) = item {
            self.rendered.remove(&(id, item));
        } else {
            self.rendered.retain(|(owner, _), _| *owner != id);
        }
    }
    /// Settings or the active account changed. Discard outstanding answers too.
    pub fn clear_rendered(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.rendered.clear();
    }
    pub fn render(&self, id: NonZeroU64, item: u64) -> Result<Render<'_>, Error> {
        let Some((tag, Resource::Decorator { .. })) = self.entries.get(&id) else {
            return Err(Error::Missing);
        };
        let key = (id, item);
        Ok(match self.rendered.get(&key) {
            Some(value) => Render::Cached(value),
            None => Render::Request(Pending {
                key,
                revision: self.revision,
                tag: *tag,
            }),
        })
    }
    pub fn remember(&mut self, pending: Pending, value: Rendered) -> bool {
        if self.revision != pending.revision || !self.entries.contains_key(&pending.key.0) {
            return false;
        }
        // A long scroll should not keep the entire chat alive. Evicted rows can be rendered again.
        if self.rendered.len() >= 4096 {
            self.rendered.clear();
        }
        self.rendered.insert(pending.key, value);
        true
    }
}
