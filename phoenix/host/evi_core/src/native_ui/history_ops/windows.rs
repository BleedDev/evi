//! Where Phoenix's clients and what uses them are in 2.0.101989, and Evi's places among its calls.
use super::super::*;
use super::*;

// Verified against Phoenix 2.0.101989 (BUILD = 0x12b9_0a00_ca39_6af2).
const ENSURE_SITE_1: usize = 0x05f9_63e1;
/// The chat list's layout: the chat on screen
const ENSURE_SITE_2: usize = 0x0615_4270;
/// The user panel's render, taking the client of the account it shows
const PANEL_SITE: usize = 0x08d5_602f;
const QUEST_BAR_SITE: usize = 0x10bd_2c08;
const REFRESH_QUESTS_SITE: usize = 0x1130_65fb;
const ENSURE_WINDOW_FN: usize = 0x0c8d_f570;
const QUEST_BAR_STATE_FN: usize = 0x10c0_2713;
const REFRESH_QUESTS_FN: usize = 0x10bd_cf22;
const PANEL_FN: usize = 0x08b9_7934;
const PRELOAD_CHANNEL_FN: usize = 0x0c8e_2330;
const FETCH_CHANNEL_MESSAGES_FN: usize = 0x0c8d_ee70;
const UNLOCK_SHARED_SLOW_FN: usize = 0x13f4_cace;

// `ArcInner<ClientInner>` and `CacheLock<Cache>` fields: the instructions that use them say where
// they are (`offset`).
const CLIENT_CACHE_LOCK: usize = 0x0c84_5b92;
pub(super) const CLIENT_MIN_READABLE: usize = 0x2100;
pub(super) const CACHE_LOCK_INNER_OFF: usize = 0x10;
const CACHE_SELF_TAG: usize = 0x0c84_5bb1;
const CACHE_SELF_ID: usize = 0x0c84_5bbe;
const CACHE_BARRIER: usize = 0x0d35_acc7;

pub(in crate::native_ui) fn group() -> Group {
    Group {
        name: "native_history_ops",
        active: &READY,
        layout: Layout { moves: &[&[CLIENT_CACHE_LOCK], &[CACHE_SELF_TAG], &[CACHE_SELF_ID], &[CACHE_BARRIER]], ..Default::default() },
        uses: &[PRELOAD_CHANNEL_FN, UNLOCK_SHARED_SLOW_FN],
        sites: vec![
            Site::new(ENSURE_SITE_1, ENSURE_WINDOW_FN, detour_ensure as *const ()),
            Site::new(ENSURE_SITE_2, ENSURE_WINDOW_FN, detour_chat as *const ()),
            // The user panel's render: first thing, it takes the client of the account it shows
            Site::new(PANEL_SITE, PANEL_FN, detour_panel as *const ()),
            // Not needed: early post-login `&Client` capture sites so `with_pinned_client` works before any text channel opens.
            Site::optional(QUEST_BAR_SITE, QUEST_BAR_STATE_FN, detour_quest_bar_state as *const ()),
            Site::optional(REFRESH_QUESTS_SITE, REFRESH_QUESTS_FN, detour_refresh_quests as *const ()),
        ],
        hook: None,
        data: &[],
        evidence: &[
            // Call site 1 context around `call ops::history::ensure_window`
            (0x05f9_63d2, &[0xe8, 0xb9, 0x5b, 0x43, 0x04, 0x90, 0x49, 0x8b, 0x16, 0x45, 0x8a, 0x07, 0x48, 0x89, 0xc1]),
            (0x05f9_63e6, &[0x90, 0x89, 0xc3]),
            // Call site 2 context around `call ops::history::ensure_window`
            (0x0615_4260, &[0x48, 0x8d, 0x8d, 0xc8, 0x04, 0x00, 0x00, 0x48, 0x89, 0x01, 0x48, 0x89, 0xf2, 0x45, 0x89, 0xe0]),
            (0x0615_4275, &[0x90, 0x89, 0xc3]),
            // User panel render: `client.clone()` into a local, then the call with `rcx = &Client`
            (0x08d5_6010, &[0x90, 0x48, 0x8b, 0x00, 0xf0, 0x48, 0xff, 0x00, 0x0f, 0x8e, 0x2e, 0x57, 0x00, 0x00, 0x48, 0x8d, 0x8d, 0xc8, 0x36, 0x00, 0x00, 0x48, 0x89, 0x01]),
            (PANEL_FN, &[0x55, 0x56, 0x48, 0x81, 0xec, 0xe8, 0x04, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85, 0x60, 0x04, 0x00, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0xe8]),
            // `ops::history::ensure_window(&Client, channel_id: u64, flag: u8) -> u8`
            (ENSURE_WINDOW_FN, &[0x48, 0x83, 0xec, 0x38, 0x48, 0x89, 0x54, 0x24, 0x30, 0x44, 0x88, 0x44, 0x24, 0x2f, 0x4c, 0x8d, 0x0d, 0x23, 0x62, 0x66, 0x0b, 0x48, 0x8d, 0x54, 0x24, 0x30]),
            // `ops::history::preload_channel(&Client, channel_id: u64, guild_hint_tag: u64, guild_hint_id: u64) -> u8`
            (PRELOAD_CHANNEL_FN, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x00, 0x02, 0x00, 0x00, 0x48, 0x8d, 0xac]),
            (0x0c8e_2354, &[0x48, 0x89, 0xce, 0x48, 0x89, 0x95, 0x70, 0x01, 0x00, 0x00, 0x4c, 0x89, 0x85, 0xe0, 0x00, 0x00, 0x00, 0x4c, 0x89, 0x8d, 0xe8, 0x00, 0x00, 0x00]),
            // `ops::history::fetch_channel_messages` prologue
            (FETCH_CHANNEL_MESSAGES_FN, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xb8, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80]),
            // `state_access::self_user_id` (+0x7e8 CacheLock ptr, +0x3880 tag != 2, +0x38a8 user_id)
            (0x0c84_5b8f, &[0x48, 0x8b, 0x02, 0x48, 0x8b, 0x90, 0xe8, 0x07, 0x00, 0x00, 0x48, 0x83, 0xc2, 0x10]),
            (0x0c84_5bb1, &[0x4c, 0x8b, 0xb9, 0x80, 0x38, 0x00, 0x00, 0x49, 0x83, 0xff, 0x02, 0x74, 0x07, 0x4c, 0x8b, 0xb1, 0xa8, 0x38, 0x00, 0x00]),
            // `CacheLock::read` CAS + `+0xbd90` barrier check
            (0x0d35_acc0, &[0xf0, 0x48, 0x0f, 0xb1, 0x0e, 0x75, 0x3f, 0x48, 0x83, 0xbe, 0x90, 0xbd, 0x00, 0x00, 0x00, 0x74, 0x4c]),
            // `parking_lot::RawRwLock::unlock_shared_slow`
            (UNLOCK_SHARED_SLOW_FN, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x48]),
        ],
    }
}

/// How wide what says whether it's known whose cache it is is read
pub(super) type Tag = u64;

pub(super) fn cache() -> usize {
    offset(CLIENT_CACHE_LOCK, 0x7e8) as usize
}
pub(super) fn barrier() -> usize {
    offset(CACHE_BARRIER, 0xbd90) as usize
}
pub(super) fn tag() -> usize {
    offset(CACHE_SELF_TAG, 0x3880) as usize
}
pub(super) fn id() -> usize {
    offset(CACHE_SELF_ID, 0x38a8) as usize
}

pub(super) fn unlock_slow() -> usize {
    at(UNLOCK_SHARED_SLOW_FN)
}
pub(super) fn ensure_window() -> usize {
    at(ENSURE_WINDOW_FN)
}
pub(super) fn panel() -> usize {
    at(PANEL_FN)
}
pub(super) fn preload_channel() -> usize {
    at(PRELOAD_CHANNEL_FN)
}

type QuestBarStateFn = unsafe extern "C" fn(*const *const u8) -> u8;
type RefreshQuestsFn = unsafe extern "C" fn(*const *const u8);

unsafe extern "C" fn detour_quest_bar_state(client: *const *const u8) -> u8 {
    observe_client_slot(client);
    let orig: QuestBarStateFn = transmute(at(QUEST_BAR_STATE_FN));
    orig(client)
}

unsafe extern "C" fn detour_refresh_quests(client: *const *const u8) {
    observe_client_slot(client);
    let orig: RefreshQuestsFn = transmute(at(REFRESH_QUESTS_FN));
    orig(client);
}

