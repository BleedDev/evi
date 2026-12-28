//! Phoenix menu rows for privileged, narrowly scoped actions. The host
//! supplies the label, the exact chord or file type and the operation.
use super::*;
use evi_plugin::extensions::menus::Row;
use std::sync::{atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering}, Mutex, Weak};
use std::time::{Duration, Instant};

static SEQ: AtomicU64 = AtomicU64::new(1);
static PENDING: AtomicBool = AtomicBool::new(false);
static ALERTS: AtomicU8 = AtomicU8::new(SHOW_ALERTS);
static WRITE: Mutex<Vec<(Weak<HostCtx>, Ticket, u8, u8)>> = Mutex::new(Vec::new());

const FLAGS: [(&str, &str, bool); 3] = [
    ("phoenixPluginAlerts", "Show plugin alerts", true),
    ("phoenixPluginSticky", "Keep persistent alerts", true),
    ("phoenixPluginChime", "Play plugin chimes", false),
];
const SHOW_ALERTS: u8 = 1;
const CAN_EDIT: u8 = 1 << 7;

pub(crate) fn alerts_on() -> bool { ALERTS.load(Ordering::Acquire) & SHOW_ALERTS != 0 }

pub(super) fn enabled() -> bool { cfg!(test) || crate::native_ui::menu::available() }

#[derive(Clone)]
pub(crate) struct Pending { at: Instant, pub(super) tag: u32, pub(super) token: u64, pub(super) row: Row }
impl Pending {
    pub(super) fn live(&self) -> bool { self.at.elapsed() < Duration::from_secs(90) }
}

pub(super) fn queue(ctx: &HostCtx, tag: u32, action: Action) -> Result<(), Error> {
    if !enabled() { return Err(Error::Unsupported); }
    let row = match action {
        Action::RecordShortcut => Row::WindowsShortcut { tag },
        Action::ImportSound(name) if sounds::supported(&name) => Row::ImportSound { tag, name },
        _ => return Err(Error::Unsupported),
    };
    let state = ctx.people.lock().map_err(|_| Error::Refused)?;
    if !state.current() || state.current_user.is_none() || !native_menu::text_ok(&ctx.id) {
        return Err(Error::Refused);
    }
    let mut request = crate::lock(&ctx.choices);
    if request.is_some() { return Err(Error::Refused); }
    *request = Some(Pending { at: Instant::now(), tag, token: SEQ.fetch_add(1, Ordering::Relaxed), row });
    PENDING.store(true, Ordering::Release);
    Ok(())
}

pub(super) fn flush(data: &mut crate::data::Data) {
    let flags = |data: &crate::data::Data| {
        let mut bits = if !data.read_only { CAN_EDIT } else { 0 };
        for (i, &(key, _, default)) in FLAGS.iter().enumerate() { bits |= (data.flag(key, default) as u8) << i; }
        bits
    };
    let writes = WRITE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
    for (owner, ticket, old, index) in writes {
        if let Some(ctx) = owner.upgrade().filter(|c| ticket.valid(c) && c.is_alive()) {
            if old == flags(data) && old & CAN_EDIT != 0 && usize::from(index) < FLAGS.len() {
                data.save_key(FLAGS[index as usize].0, json!(old & (1 << index) == 0));
                if data.error.is_some() {
                    crate::notices::plugin(&ctx.id, "Could not save notification settings", "", "info", false);
                }
            }
        }
    }
    ALERTS.store(flags(data), Ordering::Release);
    if !PENDING.load(Ordering::Acquire) { return; }
    let Some(plugins) = try_snapshot() else { return };
    PENDING.store(false, Ordering::Release);
    for l in &plugins {
        let Ok(state) = l.ctx.people.try_lock() else {
            PENDING.store(true, Ordering::Release);
            continue;
        };
        let current = state.current();
        drop(state);
        let Some(mut request) = crate::try_lock(&l.ctx.choices) else {
            PENDING.store(true, Ordering::Release);
            continue;
        };
        let expired = request.take_if(|p| !p.live());
        if request.is_some() { PENDING.store(true, Ordering::Release); }
        drop(request);
        if !current { continue; }
        if let Some(p) = expired {
            let Some((_call, vt)) = l.enter() else { continue };
            unsafe { send(vt, &Event::Completed { tag: p.tag, result: Err(Error::Refused) }) };
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Grant { Key(u32, u16), Wave(u32, String), Toggle(u8, u8), Cancel(u32) }
impl Grant {
    fn tag(&self) -> Option<u32> {
        match self { Self::Key(t, _) | Self::Wave(t, _) | Self::Cancel(t) => Some(*t), _ => None }
    }
}

pub(in crate::plugins) fn taken(plugins: &[Arc<Loaded>]) -> u32 {
    let mut mask = 0;
    for l in plugins {
        let Ok(s) = l.ctx.people.try_lock() else { continue };
        for (_, _, r) in s.registry.entries() {
            if let Resource::Shortcut { keys, .. } = r {
                if let Some(vk) = hotkeys::code(keys) { mask |= 1u32 << (vk - 0x70); }
            }
        }
    }
    mask
}

pub(super) fn free(mask: u32) -> impl Iterator<Item = (u16, Shortcut)> {
    (0x70..=0x87).filter(move |n| mask & (1u32 << (n - 0x70)) == 0).filter_map(|n| Some((n, hotkeys::chord(n)?)))
}

pub(super) fn flags() -> impl Iterator<Item = (&'static str, bool, Grant)> {
    let status = ALERTS.load(Ordering::Acquire);
    FLAGS.into_iter().enumerate().filter(move |_| status & CAN_EDIT != 0)
        .map(move |(i, (_, title, _))| (title, status & (1 << i) != 0, Grant::Toggle(status, i as u8)))
}

fn foreground() -> bool {
    if cfg!(test) { return false; }
    let Some(hwnd) = crate::pages::MAIN.lock().ok().and_then(|w| *w) else { return false };
    hwnd != 0 && unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as isize == hwnd
}

pub(super) fn activate(l: &Loaded, scope: u64, request: Option<u64>, grant: Grant, mask: u32) {
    let Ok(state) = l.ctx.people.lock() else { return };
    if !state.current() || state.current_user.is_none() || state.scope.0 != scope || !foreground() { return; }
    if let Some(token) = request {
        if crate::lock(&l.ctx.choices).take_if(|r| r.token == token && r.live() && Some(r.tag) == grant.tag()).is_none() { return; }
    }
    let ticket = Ticket(state.scope);
    let token = SEQ.fetch_add(1, Ordering::Relaxed);
    let (tag, result) = match grant {
        Grant::Key(tag, key) => {
            let mut held = crate::lock(&l.ctx.hotkeys);
            let result = match free(mask).find(|(vk, _)| *vk == key) {
                Some((_, keys)) if held.active.is_none() => {
                    held.approval = Some((keys.clone(), token, Instant::now()));
                    Ok(json!(keys))
                }
                _ => Err(Error::Refused),
            };
            drop(held);
            drop(state);
            (tag, result)
        }
        Grant::Wave(tag, name) => {
            if !sounds::supported(&name) || crate::lock(&l.ctx.sound).picker.is_some() {
                drop(state);
                (tag, Err(Error::Refused))
            } else {
                drop(state);
                match sounds::import(&l.ctx, tag, token, ticket) { Ok(()) => return, Err(e) => (tag, Err(e)) }
            }
        }
        Grant::Toggle(old, index) => {
            if old & CAN_EDIT == 0 || old != ALERTS.load(Ordering::Acquire) || index as usize >= FLAGS.len() { return; }
            drop(state);
            if let Ok(mut write) = WRITE.lock() {
                if write.len() < 16 { write.push((Arc::downgrade(&l.ctx), ticket, old, index)); }
            }
            crate::render::wake();
            return;
        }
        Grant::Cancel(tag) => { drop(state); (tag, Err(Error::Refused)) }
    };
    let Some((_call, vt)) = l.enter() else { return };
    if ticket.valid(&l.ctx) { unsafe { send(vt, &Event::Completed { tag, result }) }; }
}

#[test]
fn reserved_keys_never_appear_in_the_menu() {
    let list: Vec<_> = free(1 << 8).map(|(_, k)| k.key).collect();
    assert_eq!(list.len(), 22);
    assert!(!list.contains(&"F9".to_owned()) && !list.contains(&"F12".to_owned()));
    assert!(free(u32::MAX).next().is_none());
}
