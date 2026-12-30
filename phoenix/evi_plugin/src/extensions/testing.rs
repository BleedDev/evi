//! An Evi with extensions, in memory, for a plugin's own tests.
use super::{Action, Answer, Call, Capability, Error, Resource};
use crate::{Evi, Here, Host, Sink, Str};
use std::{collections::BTreeMap, ffi::c_void, num::NonZeroU64, sync::{Mutex, MutexGuard}};

/// `Evi::for_tests` with extensions: it keeps the plugin's views and actions, so a test can look at them, and
/// says which chat is open. `Evi::for_tests` refuses them all, as an old Evi does: test what your plugin
/// falls back to with that one.
///
/// It takes whatever is valid by itself. Evi also has rules for each place (`Mount`) and asks the person, so
/// a view that's taken here can still be refused there: keep asking with `Evi::probe`. Queries aren't answered.
///
/// ```
/// use evi_plugin::extensions::{testing::TestEvi, ui::*, Resource};
///
/// let test = TestEvi::new();
/// let icon = Resource::View { at: Mount::HeaderActions, root: Node::icon(1, Image::Named("Clock".into())) };
/// let _handle = test.evi.register(1, icon.clone()).unwrap();
/// assert_eq!(test.registered(), [(1, icon)]);
/// ```
pub struct TestEvi {
    /// What `Plugin::new` gets
    pub evi: Evi,
    state: &'static State,
}

struct State {
    has: unsafe extern "C" fn(*mut c_void, Str) -> bool,
    registry: Mutex<Registry>,
    performed: Mutex<Vec<(u32, Action)>>,
    here: Mutex<Option<Here>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Default for TestEvi {
    fn default() -> Self { Self::new() }
}

impl TestEvi {
    pub fn new() -> Self {
        let mut host = unsafe { Evi::for_tests().host.read() };
        let state: &'static State = Box::leak(Box::new(State { has: host.has, registry: Mutex::default(), performed: Mutex::default(), here: Mutex::default() }));
        host.ctx = std::ptr::from_ref(state).cast_mut().cast();
        host.has = has;
        host.here = here;
        host.extension = Some(exchange);
        let host: &'static Host = Box::leak(Box::new(host));
        Self { evi: Evi { host }, state }
    }

    /// What the plugin has registered now, with its tags, oldest first
    pub fn registered(&self) -> Vec<(u32, Resource)> {
        lock(&self.state.registry).entries.values().cloned().collect()
    }

    /// The actions performed since this was last asked, with their tags. A test then sends the plugin
    /// `Event::Completed` itself.
    pub fn performed(&self) -> Vec<(u32, Action)> {
        std::mem::take(&mut *lock(&self.state.performed))
    }

    /// The chat that's open from now on (`Evi::here`). The plugin hears no `CHANNEL_SELECT` of it.
    pub fn open(&self, chat: Option<Here>) {
        *lock(&self.state.here) = chat;
    }
}

unsafe extern "C" fn has(ctx: *mut c_void, name: Str) -> bool {
    let f = name.get();
    f.starts_with("ext.") || matches!(f, "extensions_v1" | "fields_v1" | "channel_select" | "drafts") || ((*ctx.cast::<State>()).has)(ctx, name)
}

unsafe extern "C" fn here(ctx: *mut c_void, sink: *mut c_void, push: Sink) {
    if let Some(chat) = &*lock(&(*ctx.cast::<State>()).here) {
        for part in [chat.channel.as_str(), chat.guild.as_deref().unwrap_or(""), if chat.dm { "dm" } else { "" }] {
            push(sink, Str::new(part));
        }
    }
}

unsafe extern "C" fn exchange(ctx: *mut c_void, request: Str, sink: *mut c_void, push: Sink) {
    let state = &*ctx.cast::<State>();
    let answer = match serde_json::from_str::<Call>(request.get()) {
        Err(_) => Answer::Error(Error::Protocol),
        Ok(Call::ProbeAction(action)) => action.validate().map_or_else(Answer::Error, |()| Answer::Ok),
        Ok(Call::Perform { tag, action }) => action.validate().map_or_else(Answer::Error, |()| {
            lock(&state.performed).push((tag, action));
            Answer::Ok
        }),
        Ok(call) => lock(&state.registry).apply(call, |_| true),
    };
    push(sink, Str::new(&serde_json::to_string(&answer).expect("an answer is plain data")));
}

#[derive(Default)]
pub(super) struct Registry {
    last: u64,
    pub(super) entries: BTreeMap<NonZeroU64, (u32, Resource)>,
}

impl Registry {
    fn check(&self, id: Option<NonZeroU64>, resource: &Resource) -> Result<(), Error> {
        resource.validate()?;
        if let Resource::Command(cmd) = resource {
            if self.entries.iter().any(|(&k, (_, r))| Some(k) != id && matches!(r, Resource::Command(c) if c.name == cmd.name)) {
                return Err(Error::Taken);
            }
        }
        Ok(())
    }

    pub(super) fn apply(&mut self, call: Call, granted: impl FnOnce(Capability) -> bool) -> Answer {
        if call.capability().is_some_and(|cap| !granted(cap)) {
            return Answer::Error(Error::Refused);
        }
        match call {
            Call::Probe(r) => self.check(None, &r).map_or_else(Answer::Error, |_| Answer::Ok),
            Call::Register { tag, resource } => match self.check(None, &resource) {
                Err(e) => Answer::Error(e),
                Ok(()) => {
                    self.last += 1;
                    let id = NonZeroU64::new(self.last).unwrap();
                    self.entries.insert(id, (tag, resource));
                    Answer::Registered(id)
                }
            },
            Call::Update { id, resource } => {
                if let Err(e) = self.check(Some(id), &resource) { return Answer::Error(e); }
                let Some((_, old)) = self.entries.get_mut(&id) else { return Answer::Error(Error::Missing) };
                if old.capability() != resource.capability() || std::mem::discriminant(old) != std::mem::discriminant(&resource) {
                    return Answer::Error(Error::Refused);
                }
                *old = resource;
                Answer::Ok
            }
            Call::Invalidate { id, .. } => match self.entries.get(&id) {
                Some((_, Resource::Decorator { .. })) => Answer::Ok,
                _ => Answer::Error(Error::Missing),
            },
            Call::Release(id) => if self.entries.remove(&id).is_some() { Answer::Ok } else { Answer::Error(Error::Missing) },
            _ => Answer::Error(Error::Unsupported),
        }
    }
}
