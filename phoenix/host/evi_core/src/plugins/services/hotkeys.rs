//! One explicitly approved Windows hotkey per plugin instance. Windows sends
//! only that chord. Never install an input hook or run a DLL on the pump.
use super::*;
use crate::plugins::people::People;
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
    let ctx = HostCtx::new("test");
    let mut state = People::default();
    assert!(chord(VK_F12.0).is_none() && chord(65).is_none());
    let keys = chord(VK_F7.0).unwrap();
    let register = || Call::Register { tag: 1, resource: Resource::Shortcut { global: true, keys: keys.clone() } };
    assert_eq!(apply(&ctx, &mut state, register()), Answer::Error(Error::Refused));
    state.hotkeys.approval = Some((chord(VK_F8.0).unwrap(), 1, Instant::now()));
    assert_eq!(apply(&ctx, &mut state, register()), Answer::Error(Error::Refused));
    assert!(state.hotkeys.approval.is_none() && state.registry.entries().count() == 0);
}
