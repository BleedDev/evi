//! One explicitly approved Windows hotkey per plugin instance. Windows sends
//! only that chord. Never install an input hook or run a DLL on the pump.
use super::*;
use crate::plugins::people::{People, Scope};
use std::{sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Weak}, time::{Duration, Instant}};
use windows::Win32::{Foundation::{LPARAM, WPARAM}, System::Threading::GetCurrentThreadId, UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*}};

pub(crate) fn chord(code: u16) -> Option<Shortcut> {
    if !(VK_F1.0..=VK_F24.0).contains(&code) || code == VK_F12.0 { return None; }
    Some(Shortcut { key: format!("F{}", code - VK_F1.0 + 1), ctrl: true, shift: true, alt: false })
}

pub(super) fn code(keys: &Shortcut) -> Option<u16> {
    let vk = gestures::vk(&keys.key)?;
    (chord(vk).as_ref() == Some(keys)).then_some(vk)
}

pub(super) fn supported(keys: &Shortcut) -> bool { code(keys).is_some() }

pub(crate) struct Binding {
    thread: u32,
    pub(super) key: NonZeroU64,
    pub(super) token: u64,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe {
            let mut posted = false;
            for _ in 0..4 {
                if PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)).is_ok() {
                    posted = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if posted {
                if let Some(worker) = self.pump.take() { let _ = worker.join(); }
            }
        }
    }
}

fn bind(owner: Weak<HostCtx>, key: NonZeroU64, token: u64, vk: u16) -> Result<Binding, Error> {
    let (ready, rx) = mpsc::sync_channel(0);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let pump = std::thread::Builder::new().name("Evi shortcut".into()).spawn(move || unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        if RegisterHotKey(None, 1, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, vk.into()).is_err() {
            let _ = ready.send(Err(Error::Taken));
            return;
        }
        if ready.send(Ok(GetCurrentThreadId())).is_ok() {
            while !worker_stop.load(Ordering::Acquire) && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                if msg.message == WM_HOTKEY && msg.wParam.0 == 1 { gestures::global(owner.clone(), key, token); }
            }
        }
        let _ = UnregisterHotKey(None, 1);
    }).map_err(|_| Error::Refused)?;
    let thread = rx.recv_timeout(Duration::from_secs(2)).map_err(|_| Error::Refused)??;
    Ok(Binding { key, token, thread, stop, pump: Some(pump) })
}

#[derive(Default)]
pub(crate) struct Hotkeys {
    pub(super) approval: Option<(Shortcut, u64, Instant)>,
    pub(crate) active: Option<Binding>,
}

impl Hotkeys {
    pub(crate) fn take_release(&mut self, id: NonZeroU64) -> Option<Binding> { self.active.take_if(|b| b.key == id) }
}

/// A shortcut you allowed, registered but not asked of Windows yet
pub(super) struct Approved { key: NonZeroU64, token: u64, vk: u16, scope: Scope }

/// With `people` held, so what takes time is left for `finish`
pub(super) fn apply(ctx: &HostCtx, state: &mut People, call: Call) -> (Answer, Option<Approved>) {
    let error = |e| (Answer::Error(e), None);
    let keys = match &call {
        Call::Register { resource: Resource::Shortcut { keys, global: true }, .. } => keys,
        Call::Update { resource: Resource::Shortcut { global: true, .. }, .. } => return error(Error::Unsupported),
        _ => return (state.apply(call), None),
    };
    let Some(vk) = code(keys) else { return error(Error::Unsupported) };
    if !state.current() { return error(Error::Refused); }
    let approval = {
        let mut held = crate::lock(&ctx.hotkeys);
        if held.active.is_some() { return error(Error::Refused); }
        held.approval.take()
    };
    let Some((approved, token, at)) = approval else { return error(Error::Refused) };
    if approved != *keys || at.elapsed() > Duration::from_secs(5) { return error(Error::Refused); }
    match state.apply(call) {
        Answer::Registered(key) => (Answer::Registered(key), Some(Approved { key, token, vk, scope: state.scope })),
        answer => (answer, None),
    }
}

/// Whether a key Windows gave is still wanted: the plugin runs (`alive`), for the account shown
/// (`current`) and the one that allowed it (`scope`), still has the shortcut, and got no other meanwhile
fn wanted(alive: bool, current: bool, state: &People, scope: Scope, key: NonZeroU64, held: &Hotkeys) -> bool {
    alive && current && state.scope == scope && state.registry.entries().any(|(id, _, _)| id == key) && held.active.is_none()
}

/// Asks Windows for the key, with nothing locked meanwhile. The account may have changed by then, or
/// the plugin stopped: it isn't kept.
pub(super) fn finish(ctx: &Arc<HostCtx>, approved: Approved) -> Answer {
    let Approved { key, token, vk, scope } = approved;
    let bound = bind(Arc::downgrade(ctx), key, token, vk);
    let mut state = crate::lock(&ctx.people);
    let (error, unused) = match bound {
        Err(e) => (e, None),
        Ok(binding) => {
            // Stopping closes the plugin's calls first, then takes the binding with `people` held
            let (alive, current) = (ctx.is_alive(), state.current());
            let mut held = crate::lock(&ctx.hotkeys);
            if wanted(alive, current, &state, scope, key, &held) {
                held.active = Some(binding);
                return Answer::Registered(key);
            }
            (Error::Refused, Some(binding))
        }
    };
    state.apply(Call::Release(key));
    drop(state);
    drop(unused);
    Answer::Error(error)
}

#[test]
fn requires_fresh_exact_user_consent_without_registering_windows_keys() {
    let ctx = HostCtx::new("test");
    let mut state = People::default();
    assert!(chord(VK_F12.0).is_none() && chord(65).is_none());
    let keys = chord(VK_F7.0).unwrap();
    let register = || Call::Register { tag: 1, resource: Resource::Shortcut { global: true, keys: keys.clone() } };
    assert_eq!(apply(&ctx, &mut state, register()).0, Answer::Error(Error::Refused));
    ctx.hotkeys.lock().unwrap().approval = Some((chord(VK_F8.0).unwrap(), 1, Instant::now()));
    assert_eq!(apply(&ctx, &mut state, register()).0, Answer::Error(Error::Refused));
    assert!(ctx.hotkeys.lock().unwrap().approval.is_none() && state.registry.entries().count() == 0);
}

/// Holds no key of Windows' and has no thread: no thread has the id 0, so its drop reaches nobody
#[cfg(test)]
fn unbound(key: NonZeroU64) -> Binding {
    Binding { thread: 0, key, token: 1, stop: Arc::default(), pump: None }
}

#[test]
fn a_key_is_kept_only_while_all_that_allowed_it_holds() {
    let mut state = People::default();
    let resource = Resource::Shortcut { global: true, keys: chord(VK_F7.0).unwrap() };
    let Answer::Registered(key) = state.registry.apply(Call::Register { tag: 1, resource }, |_| true) else { panic!() };
    let (scope, mut held) = (state.scope, Hotkeys::default());
    assert!(wanted(true, true, &state, scope, key, &held));
    assert!(!wanted(false, true, &state, scope, key, &held), "the plugin is stopping");
    assert!(!wanted(true, false, &state, scope, key, &held), "the account is changing");
    assert!(!wanted(true, true, &state, Scope::default(), key, &held), "allowed for the account before");
    held.active = Some(unbound(key));
    assert!(!wanted(true, true, &state, scope, key, &held), "it has a key already");
    held.active = None;
    state.registry.apply(Call::Release(key), |_| true);
    assert!(!wanted(true, true, &state, scope, key, &held), "released meanwhile");
}

/// `choices` and `tiles` aren't covered: only their own modules can fill them
#[test]
fn clearing_leaves_nothing_of_the_account_before() {
    let ctx = HostCtx::new("clear-leaves");
    {
        let mut state = ctx.people.lock().unwrap();
        state.current_user = crate::discord::confirmed();
        state.revision = crate::discord::revision();
    }
    let _confirm = review::confirm(&ctx, "Mute?".into(), "Mute your microphone?".into(), "Mute", false).unwrap();
    *ctx.viewer.lock().unwrap() = Some(viewer::Viewer { token: 1, pixels: None });
    *ctx.sound.lock().unwrap() = sounds::SoundState { data: Some(Arc::new(vec![1])), picker: Some(1) };
    *ctx.hotkeys.lock().unwrap() = Hotkeys { approval: Some((chord(VK_F7.0).unwrap(), 1, Instant::now())), active: Some(unbound(NonZeroU64::MIN)) };
    assert!(ctx.review.lock().unwrap().is_some());

    let released = clear_leaves(&ctx);
    assert!(released.is_some_and(|b| b.key == NonZeroU64::MIN), "handed back, to be dropped with nothing locked");
    assert!(ctx.review.lock().unwrap().is_none() && ctx.viewer.lock().unwrap().is_none());
    let sound = ctx.sound.lock().unwrap();
    assert!(sound.data.is_none() && sound.picker.is_none());
    let hotkeys = ctx.hotkeys.lock().unwrap();
    assert!(hotkeys.approval.is_none() && hotkeys.active.is_none());
}
