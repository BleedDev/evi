//! Phoenix's clients on Linux, as phoenix/client.rs finds them. Evi is in front of the two functions
//! themselves, not of single calls: who called says whether it was the chat on screen.
use super::*;
use crate::phoenix::client::{self, Client, Fields};
use crate::scan::Image;
use std::sync::OnceLock;

static FOUND: OnceLock<Client> = OnceLock::new();
static ENSURE: OnceLock<Shim> = OnceLock::new();
static PANEL: OnceLock<PanelFn> = OnceLock::new();

/// What's sure to be there of a client (its cache, which is checked again, is within)
pub(super) const CLIENT_MIN_READABLE: usize = 0x800;
pub(super) const CACHE_LOCK_INNER_OFF: usize = client::LOCK;

/// How wide what says whether it's known whose cache it is is read
pub(super) type Tag = u32;

/// (Before they're found nothing asks: as in 2.0.102204, for tests)
fn fields() -> Fields {
    FOUND.get().map_or(Fields { cache: 0x7d8, barrier: 0xbd90, tag: 0x3880, id: 0x38a8 }, |c| c.fields)
}
pub(super) fn cache() -> usize {
    fields().cache
}
pub(super) fn barrier() -> usize {
    fields().barrier
}
pub(super) fn tag() -> usize {
    fields().tag
}
pub(super) fn id() -> usize {
    fields().id
}

// These are only asked for once the hooks are in, so with everything found
pub(super) fn unlock_slow() -> usize {
    FOUND.get().map_or(nothing as *const () as usize, |c| c.unlock)
}
pub(super) fn ensure_window() -> usize {
    FOUND.get().map_or(nothing as *const () as usize, |c| c.ensure_window)
}
pub(super) fn panel() -> usize {
    FOUND.get().map_or(nothing as *const () as usize, |c| c.panel)
}
pub(super) fn preload_channel() -> usize {
    FOUND.get().map_or(nothing as *const () as usize, |c| c.preload)
}
extern "C" fn nothing() -> usize {
    0
}

/// Both or neither is used: which chat is open belongs to an account
pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let found = client::find(img)?;
    img.only_pointer(found.ensure_window)?;
    img.only_pointer(found.panel)?;
    let found = FOUND.get_or_init(|| found);
    crate::hook::install(&ENSURE, img, found.ensure_window, ensure_shim as Shim).map_err(|e| format!("chat {e}"))?;
    crate::hook::install(&PANEL, img, found.panel, detour_panel as PanelFn).map_err(|e| format!("panel {e}"))?;
    READY.store(true, Ordering::Release);
    Ok(())
}

type Shim = unsafe extern "C" fn();

/// Phoenix's call as it is, with where it came from as one more argument
#[unsafe(naked)]
unsafe extern "C" fn ensure_shim() {
    core::arch::naked_asm!("mov rcx, [rsp]", "jmp {}", sym detour_from)
}

unsafe extern "C" fn detour_from(client: *const *const u8, channel_id: u64, flag: u8, from: usize) -> u8 {
    if FOUND.get().is_some_and(|c| (c.chat.0..c.chat.1).contains(&from)) {
        detour_chat(client, channel_id, flag)
    } else {
        detour_ensure(client, channel_id, flag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static CAME: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

    #[inline(never)]
    unsafe extern "C" fn phoenix(client: *const *const u8, channel: u64, flag: u8) -> u8 {
        for (at, v) in CAME.iter().zip([client as u64, channel, flag as u64]) {
            at.store(v, Ordering::SeqCst);
        }
        flag + 1
    }

    #[inline(never)]
    unsafe extern "C" fn phoenix_panel(client: *const *const u8) -> usize {
        std::hint::black_box(client as usize) + 1
    }

    type Ensure = unsafe extern "C" fn(*const *const u8, u64, u8) -> u8;

    type Layout = unsafe extern "C" fn(Ensure, *const *const u8, u64) -> u8;

    /// Phoenix's layout of the chat, and another that asks for the same
    #[inline(never)]
    unsafe extern "C" fn layout(ensure: Ensure, client: *const *const u8, channel: u64) -> u8 {
        std::hint::black_box(ensure(client, channel, 1)) + 10
    }
    #[inline(never)]
    unsafe extern "C" fn other(ensure: Ensure, client: *const *const u8, channel: u64) -> u8 {
        std::hint::black_box(ensure(client, channel, 0)) + 20
    }

    /// Two accounts, each with its client and cache as Phoenix has them: the panel says whose turn it is,
    /// and only the chat's own layout which chat is open
    #[test]
    fn the_chat_and_the_account_come_from_phoenixs_calls() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let fields = fields();
        // (called as Phoenix would: the compiler makes no copies of them for these calls)
        let (layout, other): (Layout, Layout) = std::hint::black_box((layout, other));
        let start = layout as usize;
        // (as far as it can go: the next function here, or a few hundred bytes)
        let after = [other as usize, phoenix as *const () as usize, phoenix_panel as *const () as usize].into_iter().filter(|&f| f > start).min();
        let chat = (start, after.unwrap_or(usize::MAX).min(start + 0x100));
        let found = Client { ensure_window: phoenix as *const () as usize, chat, panel: phoenix_panel as *const () as usize, preload: 0, unlock: nothing as *const () as usize, fields };
        assert!(FOUND.set(found).is_ok());
        let account = |user: u64| {
            let mut cache = vec![0u64; (CACHE_LOCK_INNER_OFF + fields.barrier) / 8 + 1];
            cache[(CACHE_LOCK_INNER_OFF + fields.id) / 8] = user;
            let mut client = vec![0u64; CLIENT_MIN_READABLE / 8];
            client[0] = 3;
            client[fields.cache / 8] = cache.as_ptr() as u64;
            (client, cache)
        };
        let accounts = [account(1042), account(1043)];
        let slots = accounts.each_ref().map(|a| a.0.as_ptr().cast::<u8>());
        let shim: Ensure = unsafe { transmute(ensure_shim as Shim) };
        READY.store(true, Ordering::Release);
        unsafe {
            assert_eq!(detour_panel(&slots[0]), &slots[0] as *const _ as usize + 1);
            assert_eq!(crate::pages::account(), 1042);
            assert_eq!(layout(shim, &slots[0], 501), 12, "the original's answer");
            assert_eq!(CAME.each_ref().map(|c| c.load(Ordering::SeqCst)), [&slots[0] as *const _ as u64, 501, 1]);
            assert_eq!(crate::pages::here().unwrap().0, "501");
            // Something else in Phoenix loads a chat's messages
            std::thread::sleep(Duration::from_millis(10));
            assert_eq!(other(shim, &slots[0], 502), 21);
            assert_eq!(CAME[1].load(Ordering::SeqCst), 502);
            assert_eq!(crate::pages::here().unwrap().0, "501");
            // The other account: its chat isn't open before it's laid out
            detour_panel(&slots[1]);
            assert_eq!(crate::pages::account(), 1043);
            assert!(crate::pages::here().is_none());
            layout(shim, &slots[1], 601);
            assert_eq!(crate::pages::here().unwrap().0, "601");
            detour_panel(&slots[0]);
            assert_eq!(crate::pages::account(), 1042);
        }
        READY.store(false, Ordering::Release);
        for (client, cache) in &accounts {
            assert_eq!((client[0], cache[CACHE_LOCK_INNER_OFF / 8]), (3, 0), "nothing held or locked");
        }
        crate::pages::fixture_panel(None, None);
    }
}
