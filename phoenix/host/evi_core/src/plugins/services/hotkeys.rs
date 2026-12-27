//! One explicitly approved Windows hotkey per plugin instance. Windows sends
//! only that chord. Never install an input hook or run a DLL on the pump.
use super::*;
use crate::plugins::people::People;
use std::{sync::{Arc, Weak}, time::{Duration, Instant}};

pub(crate) fn chord(code: u16) -> Option<Shortcut> {
    if !(gestures::F1..=gestures::F1 + 23).contains(&code) || code == gestures::F1 + 11 { return None; }
    Some(Shortcut { key: format!("F{}", code - gestures::F1 + 1), ctrl: true, shift: true, alt: false })
}

pub(super) fn code(keys: &Shortcut) -> Option<u16> {
    let vk = gestures::vk(&keys.key)?;
    (chord(vk).as_ref() == Some(keys)).then_some(vk)
}

pub(super) fn supported(keys: &Shortcut) -> bool { code(keys).is_some() }

pub(crate) struct Binding {
    pub(super) key: NonZeroU64,
    pub(super) token: u64,
    /// Registered for as long as this is kept
    _hotkey: crate::sys::Hotkey,
}

fn bind(owner: Weak<HostCtx>, key: NonZeroU64, token: u64, vk: u16) -> Result<Binding, Error> {
    let hotkey = crate::sys::Hotkey::register(vk, move || gestures::global(owner.clone(), key, token))?;
    Ok(Binding { key, token, _hotkey: hotkey })
}

#[derive(Default)]
pub(crate) struct Hotkeys {
    pub(super) approval: Option<(Shortcut, u64, Instant)>,
    pub(crate) active: Option<Binding>,
}

impl Hotkeys {
    pub(crate) fn take_release(&mut self, id: NonZeroU64) -> Option<Binding> { self.active.take_if(|b| b.key == id) }
    pub(crate) fn release(&mut self, id: NonZeroU64) { let _ = self.take_release(id); }
}

pub(super) fn apply(ctx: &Arc<HostCtx>, state: &mut People, call: Call) -> Answer {
    let keys = match &call {
        Call::Register { resource: Resource::Shortcut { keys, global: true }, .. } => keys,
        Call::Update { resource: Resource::Shortcut { global: true, .. }, .. } => return Answer::Error(Error::Unsupported),
        _ => return state.apply(call),
    };
    let Some(vk) = code(keys) else { return Answer::Error(Error::Unsupported) };
    if !state.current() || state.hotkeys.active.is_some() { return Answer::Error(Error::Refused); }
    let Some((approved, token, at)) = state.hotkeys.approval.take() else { return Answer::Error(Error::Refused) };
    if approved != *keys || at.elapsed() > Duration::from_secs(5) { return Answer::Error(Error::Refused); }
    let answer = state.apply(call);
    if let Answer::Registered(key) = answer {
        match bind(Arc::downgrade(ctx), key, token, vk) {
            Ok(binding) => state.hotkeys.active = Some(binding),
            Err(e) => {
                state.apply(Call::Release(key));
                return Answer::Error(e);
            }
        }
    }
    answer
}

#[test]
fn requires_fresh_exact_user_consent_without_registering_windows_keys() {
    let _alone = crate::discord::fixture_alone();
    let ctx = HostCtx::new("test");
    let mut state = People::default();
    assert!(chord(gestures::F1 + 11).is_none() && chord(65).is_none());
    let keys = chord(gestures::F1 + 6).unwrap();
    let register = || Call::Register { tag: 1, resource: Resource::Shortcut { global: true, keys: keys.clone() } };
    assert_eq!(apply(&ctx, &mut state, register()), Answer::Error(Error::Refused));
    state.hotkeys.approval = Some((chord(gestures::F1 + 7).unwrap(), 1, Instant::now()));
    assert_eq!(apply(&ctx, &mut state, register()), Answer::Error(Error::Refused));
    assert!(state.hotkeys.approval.is_none() && state.registry.entries().count() == 0);
}
