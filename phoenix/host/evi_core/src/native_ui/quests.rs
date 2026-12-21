//! Native Phoenix 2.0.101989 Quest operations & live in-memory `Quests` store reader.
//!
//! Pure `.text` verification group (0 patched sites) gated on `native_quests` + `native_history_ops`:
//! - `refresh_quests()`: sync `&Client` force-refresh (`0x10bdcf22`, `GET /quests/@me`)
//! - `video_progress(quest_id, timestamp_secs)`: sync spawner (`0x112f26b9`, `POST /quests/{id}/video-progress`)
//! - `heartbeat(quest_id)`: sync `&Client` heartbeat (`0x10c03630`, `POST /quests/{id}/heartbeat`)
//! - `read_live_quests()`: non-blocking `CacheLock::try_read` snapshot of `Cache + 0x3120`
use super::*;
use crate::gpui_abi::PhxString;
use evi_plugin::extensions::stores::QuestSummary;
use std::mem::transmute;

static READY: AtomicBool = AtomicBool::new(false);

// Verified against Phoenix 2.0.101989 (BUILD = 0x12b9_0a00_ca39_6af2).
const REFRESH_QUESTS_FN: usize = 0x10bd_cf22;
const QUEST_HEARTBEAT_FN: usize = 0x10c0_3630;
const VIDEO_PROGRESS_FN: usize = 0x112f_26b9;
const QUESTS_GET_FN: usize = 0x10fd_09e0;

// Verified `Cache` + `Quests` + `Quest` (`0x428` bytes) offsets.
const CACHE_QUESTS_OFF: usize = 0x3120;
const QUESTS_VEC_PTR_OFF: usize = 0x18;
const QUESTS_VEC_LEN_OFF: usize = 0x20;
const QUEST_STRIDE: usize = 0x428;
const QUEST_STATUS_TAG_OFF: usize = 0x000;
const QUEST_ENROLLED_AT_OFF: usize = 0x028;
const QUEST_COMPLETED_AT_OFF: usize = 0x040;
const QUEST_CLAIMED_AT_OFF: usize = 0x058;
const QUEST_EXPIRES_AT_OFF: usize = 0x0c8;
const QUEST_ID_OFF: usize = 0x418;

const VIDEO_STUB_LEN: usize = 34;
const VIDEO_STUB_CLIENT_IDX: usize = 31; // 31 * 8 = 0xf8
const VIDEO_STUB_QUEST_ID_IDX: usize = 32; // 32 * 8 = 0x100
const VIDEO_STUB_GUARD_IDX: usize = 33; // 33 * 8 = 0x108

const MAX_LIVE_QUESTS: usize = 256;

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && super::history_ops::available()
}

pub(super) fn group() -> Group {
    Group {
        name: "native_quests",
        active: &READY,
        sites: vec![],
        hook: None,
        data: &[],
        evidence: &[
            // `ops_quests` force-refresh (`extern "C" fn(&Client)`)
            (
                REFRESH_QUESTS_FN,
                &[
                    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x15, 0xb6,
                    0xc7, 0x9d, 0x0f, 0xe8, 0xd1, 0x50, 0xfa, 0xff, 0x48, 0x89, 0xc7,
                ],
            ),
            // `ops_quests::quests::heartbeat` sync wrapper (`extern "C" fn(&Client, quest_id: u64)`)
            (
                QUEST_HEARTBEAT_FN,
                &[
                    0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x60, 0x48, 0x8d, 0x6c,
                    0x24, 0x60, 0x48, 0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff, 0x48,
                ],
            ),
            // `ops_quests::quests::video` progress spawner (`extern "C" fn(*const VideoStub, ts_sec: f64)`)
            (
                VIDEO_PROGRESS_FN,
                &[
                    0x48, 0x81, 0xec, 0xd8, 0x00, 0x00, 0x00, 0x48, 0x83, 0xb9, 0x08, 0x01, 0x00,
                    0x00, 0x00, 0x75, 0x51, 0x48, 0x8b, 0x81, 0xf8, 0x00, 0x00, 0x00,
                ],
            ),
            // `Quests::get` layout anchor (`+0x20 len`, `+0x18 ptr`, stride `0x428`, id `+0x418`)
            (
                QUESTS_GET_FN,
                &[
                    0x4c, 0x8b, 0x41, 0x20, 0x4d, 0x85, 0xc0, 0x74, 0x2f, 0x48, 0x8b, 0x41, 0x18,
                    0x49, 0x69, 0xc8, 0x28, 0x04, 0x00, 0x00,
                ],
            ),
        ],
    }
}

/// Triggers Phoenix's native `GET /quests/@me` refresh on the confirmed account's pinned `Client`.
pub(crate) fn refresh_quests() -> bool {
    if cfg!(test) || !available() {
        return false;
    }
    super::history_ops::with_pinned_client(|img_base, client| unsafe {
        let refresh: unsafe extern "C" fn(*const *const u8) = transmute(img_base + REFRESH_QUESTS_FN);
        refresh(client);
        true
    })
    .unwrap_or(false)
}

/// Reports video playback progress (`POST /quests/{id}/video-progress`) for an enrolled quest.
pub(crate) fn video_progress(quest_id: u64, timestamp_secs: f64) -> bool {
    if cfg!(test)
        || !available()
        || quest_id == 0
        || !timestamp_secs.is_finite()
        || !(0.0..=86_400.0).contains(&timestamp_secs)
    {
        return false;
    }
    super::history_ops::with_pinned_client(|img_base, client| unsafe {
        let arc_inner = client.read() as usize;
        let mut stub = [0u64; VIDEO_STUB_LEN];
        stub[VIDEO_STUB_CLIENT_IDX] = arc_inner as u64;
        stub[VIDEO_STUB_QUEST_ID_IDX] = quest_id;
        stub[VIDEO_STUB_GUARD_IDX] = 0;
        let report: unsafe extern "C" fn(*const u64, f64) = transmute(img_base + VIDEO_PROGRESS_FN);
        report(stub.as_ptr(), timestamp_secs);
        true
    })
    .unwrap_or(false)
}

/// Triggers Phoenix's native `POST /quests/{id}/heartbeat` wrapper for an enrolled quest.
pub(crate) fn heartbeat(quest_id: u64) -> bool {
    if cfg!(test) || !available() || quest_id == 0 {
        return false;
    }
    super::history_ops::with_pinned_client(|img_base, client| unsafe {
        let beat: unsafe extern "C" fn(*const *const u8, u64) =
            transmute(img_base + QUEST_HEARTBEAT_FN);
        beat(client, quest_id);
        true
    })
    .unwrap_or(false)
}

unsafe fn read_phx_string(addr: usize) -> Option<String> {
    if !crate::frame::readable(addr, std::mem::size_of::<PhxString>()) {
        return None;
    }
    let s = std::ptr::read_unaligned(addr as *const PhxString);
    s.as_str(1, 128).map(str::to_owned)
}

unsafe fn read_opt_phx_string(addr: usize) -> Option<String> {
    if !crate::frame::readable(addr, std::mem::size_of::<PhxString>()) {
        return None;
    }
    let s = std::ptr::read_unaligned(addr as *const PhxString);
    if s.cap == usize::MAX {
        return None;
    }
    s.as_str(1, 128).map(str::to_owned)
}

unsafe fn parse_quest_entry(quest_addr: usize) -> Option<QuestSummary> {
    let id = std::ptr::read_unaligned((quest_addr + QUEST_ID_OFF) as *const u64);
    if id == 0 {
        return None;
    }
    let has_status = std::ptr::read_unaligned((quest_addr + QUEST_STATUS_TAG_OFF) as *const u32) != 2;
    let enrolled_at = has_status.then(|| read_opt_phx_string(quest_addr + QUEST_ENROLLED_AT_OFF)).flatten();
    let completed_at = has_status.then(|| read_opt_phx_string(quest_addr + QUEST_COMPLETED_AT_OFF)).flatten();
    let claimed_at = has_status.then(|| read_opt_phx_string(quest_addr + QUEST_CLAIMED_AT_OFF)).flatten();
    let expires_at = read_phx_string(quest_addr + QUEST_EXPIRES_AT_OFF);
    Some(QuestSummary {
        id: id.to_string(),
        enrolled_at,
        completed_at,
        claimed_at,
        expires_at,
        ..Default::default()
    })
}

unsafe fn read_quests_locked(lock_ptr: usize) -> Option<Vec<QuestSummary>> {
    let quests_base = lock_ptr.checked_add(CACHE_QUESTS_OFF)?;
    if !crate::frame::readable(quests_base, QUESTS_VEC_LEN_OFF + 8) {
        return None;
    }
    let ptr = ((quests_base + QUESTS_VEC_PTR_OFF) as *const usize).read();
    let len = ((quests_base + QUESTS_VEC_LEN_OFF) as *const usize).read();
    if len == 0 {
        return Some(Vec::new());
    }
    let count = len.min(MAX_LIVE_QUESTS);
    let total_bytes = count.checked_mul(QUEST_STRIDE)?;
    if ptr == 0 || ptr % 8 != 0 || !crate::frame::readable(ptr, total_bytes) {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        if let Some(q) = parse_quest_entry(ptr + i * QUEST_STRIDE) {
            out.push(q);
        }
    }
    Some(out)
}

/// Reads the confirmed account's live in-memory `Quests` store (`Cache + 0x3120`) without blocking.
pub(crate) fn read_live_quests() -> Option<Vec<QuestSummary>> {
    if cfg!(test) || !available() {
        return None;
    }
    super::history_ops::with_pinned_client(|img_base, client| unsafe {
        let arc_inner = client.read() as usize;
        super::history_ops::try_read_cache(img_base, arc_inner, |lock_ptr| {
            read_quests_locked(lock_ptr)
        })
        .flatten()
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_structure_offsets_and_version_gate() {
        let g = group();
        assert_eq!(g.name, "native_quests");
        assert!(g.sites.is_empty());
        assert!(g.hook.is_none());
        assert_eq!(g.evidence.len(), 4);
        assert!(g.verify_text(0, 0, &[]).is_err());
        assert!(g.verify_text(BUILD, 0, &[]).is_err());

        // Exact byte offsets expected by 0x112f26b9.
        assert_eq!(VIDEO_STUB_CLIENT_IDX * std::mem::size_of::<u64>(), 0xf8);
        assert_eq!(VIDEO_STUB_QUEST_ID_IDX * std::mem::size_of::<u64>(), 0x100);
        assert_eq!(VIDEO_STUB_GUARD_IDX * std::mem::size_of::<u64>(), 0x108);

        assert!(!available());
        assert!(!refresh_quests());
        assert!(!video_progress(123, 10.0));
        assert!(!video_progress(0, 10.0));
        assert!(!video_progress(123, -1.0));
        assert!(!video_progress(123, f64::NAN));
        assert!(!heartbeat(123));
        assert!(!heartbeat(0));
        assert!(read_live_quests().is_none());
    }

    #[test]
    fn parse_quest_entry_reads_verified_offsets() {
        let enrolled = "2026-12-01T00:00:00Z";
        let expires = "2026-12-31T23:59:59Z";
        let mut buf = vec![0u8; QUEST_STRIDE];
        let base = buf.as_mut_ptr() as usize;
        unsafe {
            // user_status = Some (tag 0 != 2)
            std::ptr::write_unaligned((base + QUEST_STATUS_TAG_OFF) as *mut u32, 0);
            // enrolled_at = Some(enrolled)
            std::ptr::write_unaligned(
                (base + QUEST_ENROLLED_AT_OFF) as *mut PhxString,
                PhxString { cap: enrolled.len(), ptr: enrolled.as_ptr(), len: enrolled.len() },
            );
            // completed_at = None (niche cap == usize::MAX)
            std::ptr::write_unaligned(
                (base + QUEST_COMPLETED_AT_OFF) as *mut PhxString,
                PhxString { cap: usize::MAX, ptr: std::ptr::null(), len: 0 },
            );
            // claimed_at = None
            std::ptr::write_unaligned(
                (base + QUEST_CLAIMED_AT_OFF) as *mut PhxString,
                PhxString { cap: usize::MAX, ptr: std::ptr::null(), len: 0 },
            );
            // expires_at = expires
            std::ptr::write_unaligned(
                (base + QUEST_EXPIRES_AT_OFF) as *mut PhxString,
                PhxString { cap: expires.len(), ptr: expires.as_ptr(), len: expires.len() },
            );
            // id = 987654321
            std::ptr::write_unaligned((base + QUEST_ID_OFF) as *mut u64, 987_654_321);

            let q = parse_quest_entry(base).expect("parsed quest");
            assert_eq!(q.id, "987654321");
            assert_eq!(q.enrolled_at.as_deref(), Some(enrolled));
            assert_eq!(q.completed_at, None);
            assert_eq!(q.claimed_at, None);
            assert_eq!(q.expires_at.as_deref(), Some(expires));

            // When user_status tag == 2 (None), status timestamps are ignored.
            std::ptr::write_unaligned((base + QUEST_STATUS_TAG_OFF) as *mut u32, 2);
            let unenrolled = parse_quest_entry(base).expect("parsed unenrolled quest");
            assert_eq!(unenrolled.enrolled_at, None);
            assert_eq!(unenrolled.expires_at.as_deref(), Some(expires));
        }
    }
}
