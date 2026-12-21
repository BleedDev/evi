//! Match on the window thread, resolve a message on the UIA thread. Neither calls into DLLs under the queue lock.
use super::*;
use evi_plugin::extensions::Modifier;
use std::{
    sync::{Mutex, Weak},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy)]
pub(crate) enum Gesture {
    Global(u64),
    Chord(u16, bool, bool, bool),
    Click(i32, i32),
    Double(i32, i32, bool, bool),
}

pub(super) fn vk(key: &str) -> Option<u16> {
    let key = key.to_ascii_uppercase();
    match key.as_bytes() {
        [c] if c.is_ascii_alphanumeric() => Some(*c as u16),
        _ => {
            let number = key.strip_prefix('F')?.parse::<u16>().ok()?;
            (1..=24).contains(&number).then(|| VK_F1.0 + number - 1)
        }
    }
}

pub(super) fn modifiers() -> Result<Value, Error> {
    let main = crate::uia::MAIN
        .lock()
        .map_err(|_| Error::Refused)?
        .ok_or(Error::Refused)?;
    if main == 0 || unsafe { GetForegroundWindow() }.0 as isize != main {
        return Err(Error::Refused);
    }
    // The caller can be on a worker without a Windows input queue.
    let held = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0 as i32) < 0 };
    Ok(json!({"ctrl":held(VK_CONTROL),"alt":held(VK_MENU),"shift":held(VK_SHIFT)}))
}

pub(super) fn supported(keys: &Shortcut) -> bool {
    keys.valid() && vk(&keys.key).is_some()
}

impl Gesture {
    fn matches(self, r: &Resource) -> bool {
        match (self, r) {
            (
                Self::Chord(code, c, a, s),
                Resource::Shortcut {
                    keys,
                    global: false,
                },
            ) => (keys.ctrl, keys.alt, keys.shift) == (c, a, s) && vk(&keys.key) == Some(code),
            (Self::Click(..), Resource::MessageClick) => true,
            (Self::Double(_, _, c, s), Resource::DoubleTap(m)) => matches!(
                (c, s, m),
                (false, false, None)
                    | (true, false, Some(Modifier::Ctrl))
                    | (false, true, Some(Modifier::Shift))
            ),
            _ => false,
        }
    }
}

struct Pending {
    window: isize,
    at: Instant,
    gesture: Gesture,
    targets: Vec<(
        Weak<HostCtx>,
        NonZeroU64,
        Option<crate::plugins::people::Scope>,
    )>,
}
static PENDING: Mutex<Vec<Pending>> = Mutex::new(vec![]);

pub(super) fn global(owner: Weak<HostCtx>, key: NonZeroU64, token: u64) {
    let Ok(mut jobs) = PENDING.try_lock() else {
        return;
    };
    if jobs.len() >= 16 {
        return;
    }
    jobs.push(Pending {
        window: 0,
        at: Instant::now(),
        gesture: Gesture::Global(token),
        targets: vec![(owner, key, None)],
    });
    drop(jobs);
    crate::uia::wake_gestures();
}

pub(super) fn queue(window: isize, gesture: Gesture) -> bool {
    let Ok(plugins) = LOADED.try_read() else {
        return false;
    };
    let mut targets = vec![];
    for l in plugins.iter() {
        let Ok(state) = l.ctx.people.try_lock() else {
            continue;
        };
        if !state.current() { continue; }
        for (key, _, resource) in state.registry.entries() {
            if gesture.matches(resource) {
                targets.push((Arc::downgrade(&l.ctx), key, Some(state.scope)));
            }
        }
    }
    if targets.is_empty() {
        return false;
    }
    let Ok(mut jobs) = PENDING.try_lock() else {
        return false;
    };
    if jobs.len() >= 16 {
        return false;
    }
    jobs.push(Pending {
        window,
        at: Instant::now(),
        gesture,
        targets,
    });
    true
}

pub(crate) unsafe fn observe(hwnd: HWND, msg: u32, key: usize, param: isize) {
    if !matches!(
        msg,
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK
    ) || GetForegroundWindow() != hwnd
    {
        return;
    }
    let down = |key: VIRTUAL_KEY| GetKeyState(key.0 as i32) < 0;
    let (ctrl, alt, shift) = (down(VK_CONTROL), down(VK_MENU), down(VK_SHIFT));
    let (x, y) = (param as i16 as i32, (param >> 16) as i16 as i32);
    let gesture = match msg {
        WM_LBUTTONDOWN => Gesture::Click(x, y),
        WM_LBUTTONDBLCLK if !alt => Gesture::Double(x, y, ctrl, shift),
        // AltGr is Ctrl+Alt on Windows. Leave it for typing.
        WM_KEYDOWN | WM_SYSKEYDOWN
            if (ctrl || alt) && !down(VK_RMENU) && param & (1 << 30) == 0 =>
        {
            Gesture::Chord(key as u16, ctrl, alt, shift)
        }
        _ => return,
    };
    if queue(hwnd.0 as isize, gesture) {
        crate::uia::wake_gestures();
    }
}

pub(crate) fn dispatch(window: Option<isize>, mut at: impl FnMut(i32, i32) -> Option<(u64, u64)>) -> bool {
    let mut open_actions=false;
    let Ok(mut jobs) = PENDING.lock().map(|mut q| std::mem::take(&mut *q)) else {
        return false;
    };
    for job in jobs.drain(..) {
        let stale = || job.at.elapsed() > Duration::from_millis(250);
        if (!matches!(job.gesture, Gesture::Global(_)) && Some(job.window) != window) || stale() {
            continue;
        }
        let message = match job.gesture {
            Gesture::Global(_) | Gesture::Chord(..) => Value::Null,
            Gesture::Click(x, y) | Gesture::Double(x, y, ..) => {
                let Some((channel, id)) = at(x, y) else {
                    continue;
                };
                if stale() {
                    continue;
                }
                json!({"channel_id":channel.to_string(),"id":id.to_string()})
            }
        };
        let Ok(plugins) = LOADED.try_read() else {
            continue;
        };
        for (ctx, key, scope) in job.targets {
            let Some(l) = plugins.iter().find(|l| std::ptr::eq(ctx.as_ptr(), &*l.ctx)) else {
                continue;
            };
            let tag = {
                let Ok(state) = l.ctx.people.lock() else {
                    continue;
                };
                if scope.is_some_and(|s| s != state.scope) {
                    continue;
                }
                let found = state.registry.entries().find_map(|(id, tag, r)| {
                    let valid = match job.gesture {
                        Gesture::Global(token) => state
                            .hotkeys
                            .active
                            .as_ref()
                            .is_some_and(|b| b.key == id && b.token == token),
                        _ => job.gesture.matches(r),
                    };
                    (key == id && valid && state.current()).then_some(tag)
                });
                found
            };
            let Some(tag) = tag else { continue };
            let event = match job.gesture {
                Gesture::Global(_) | Gesture::Chord(..) => Event::Shortcut { tag },
                Gesture::Click(..) => Event::MessageClick {
                    tag,
                    message: message.clone(),
                },
                Gesture::Double(..) => Event::DoubleTap {
                    tag,
                    message: message.clone(),
                },
            };
            let reply = unsafe { send(l.vt, &event) };
            if matches!(job.gesture,Gesture::Chord(..)) && reply==Reply::OpenChannelActions && !stale(){
                open_actions|=l.ctx.people.try_lock().is_ok_and(|s| s.current() && Some(s.scope)==scope && s.current_user.is_some());

            }
        }
    }
    open_actions
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_modifiers_only() {
        let keys = Shortcut {
            ctrl: true,
            alt: false,
            shift: true,
            key: "k".into(),
        };
        let r = Resource::Shortcut {
            keys: keys.clone(),
            global: false,
        };
        assert!(Gesture::Chord(75, true, false, true).matches(&r));
        assert!(!Gesture::Chord(75, true, false, false).matches(&r));
        assert!(!Gesture::Chord(75, true, false, true)
            .matches(&Resource::Shortcut { keys, global: true }));
        assert!(
            Gesture::Double(0, 0, true, false).matches(&Resource::DoubleTap(Some(Modifier::Ctrl)))
        );
        assert!(!Gesture::Double(0, 0, false, true).matches(&Resource::DoubleTap(None)));
        assert_eq!(vk("F24"), Some(VK_F24.0));
        for key in ["F0", "F25", "", "Hello"] {
            assert_eq!(vk(key), None);
        }
    }
}
