//! Marks every channel of a list of servers read, the way "Mark Folder As Read" does it, and
//! conversations the way Phoenix marks any list of channels.
//!
//! Phoenix has one function for servers (`mark_guilds_read`, what its folder menu starts). It isn't
//! called itself, as it's a task that owns its arguments: Evi makes the same five calls in the same
//! order, for the confirmed account's client. So with the task that takes channels and the message
//! each is read up to: it ends in the same three calls. Their own code is this group's evidence, so a
//! Phoenix that does it another way turns only this off. No drawing code is touched.
//!
//! How many there were is counted just before (unread.rs): Phoenix's own list has every forum and media
//! channel in it, read or not.
use super::quests::{PhxLocation, EVI_LOCATION};
use super::*;
use evi_plugin::extensions::stores::UnreadCounts;
use std::mem::{size_of, transmute, MaybeUninit};

static READY: AtomicBool = AtomicBool::new(false);

/// `(&Client) -> u64`: the moment the reads count from
const NOW_FN: usize = 0x0c53_25f0;
/// `(*mut Marked, &Client, &Servers, &Location)`: marks them read here, and says what was unread. A
/// server this client doesn't have counts as one without channels.
const MARK_FN: usize = 0x0795_efdb;
/// `(&Client, *Vec)`: tells the window; the list is Phoenix's from then on
const NOTIFY_FN: usize = 0x0c61_b500;
/// `(&Client, ptr, len)`: sends `POST /read-states/ack-bulk`, 100 channels at a time
const SEND_FN: usize = 0x0c7c_aa00;
/// `(*Vec)`: frees the list of channels
const DROP_FN: usize = 0x0000_44b0;

/// `(*mut Marked, &Client, &Change, true, &Asked, &Location)`: the same for a list of channels
const MARK_LIST_FN: usize = 0x1209_d2db;

const NOW_CALL: usize = 0x0797_2873;
const MARK_CALL: usize = 0x0797_28b1;
const NOTIFY_CALL: usize = 0x0797_28f1;
const SEND_CALL: usize = 0x0797_2913;
const DROP_CALL: usize = 0x0797_2924;
const MARK_LIST_CALL: usize = 0x1206_5c0f;
#[cfg(test)]
const LIST_NOTIFY_CALL: usize = 0x1206_5c43;
#[cfg(test)]
const LIST_SEND_CALL: usize = 0x1206_5c91;
#[cfg(test)]
const LIST_DROP_CALL: usize = 0x1206_5c9f;

/// A Rust `Vec` as Phoenix lays it out (the evidence shows it for both lists)
#[repr(C)]
pub(super) struct PhxVec {
    cap: usize,
    pub(super) ptr: *mut u8,
    pub(super) len: usize,
}

impl PhxVec {
    const EMPTY: Self = Self { cap: 0, ptr: std::ptr::dangling_mut::<u64>().cast(), len: 0 };
}

#[repr(C)]
struct Marked {
    channels: PhxVec,
    events: PhxVec,
}

#[repr(C)]
struct Servers {
    ids: *const u64,
    len: usize,
    now: *const u64,
}

/// The channels to mark as (channel, message), and what goes with them: servers, and forums' posts
#[repr(C)]
struct Asked {
    channels: *const PhxVec,
    servers: *const u64,
    servers_len: usize,
    posts: *const PhxVec,
}

/// What changes in the cache: that kind of change, and the start and end of each of the three
#[repr(C)]
struct Change {
    kind: u64,
    channels: [*const u8; 2],
    servers: [*const u64; 2],
    posts: [*const u8; 2],
}

const _: () = assert!(size_of::<Marked>() == 48 && size_of::<Servers>() == 24 && size_of::<Asked>() == 32 && size_of::<Change>() == 56);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && super::unread::available()
}

pub(super) fn group() -> Group {
    Group {
        name: "native_read_all",
        active: &READY,
        layout: Layout {
            leads: &[(NOW_CALL, NOW_FN), (MARK_CALL, MARK_FN), (NOTIFY_CALL, NOTIFY_FN), (SEND_CALL, SEND_FN), (DROP_CALL, DROP_FN), (MARK_LIST_CALL, MARK_LIST_FN)],
            ..Default::default()
        },
        uses: &[NOW_FN, MARK_FN, NOTIFY_FN, SEND_FN, DROP_FN, MARK_LIST_FN],
        sites: vec![],
        hook: None,
        data: &[],
        evidence: &[
            // `mark_guilds_read`: `now(&client)`
            (0x0797_286c, &[0x48, 0x8b, 0x88, 0xf0, 0x00, 0x00, 0x00, 0xe8, 0x78, 0xfd, 0xbb, 0x04]),
            // `mark(&mut out, &client, &{ids, len, &now}, location)`
            (0x0797_2879, &[
                0x48, 0x8d, 0x8d, 0xb8, 0x00, 0x00, 0x00, 0x48, 0x89, 0x01, 0x48, 0x8b, 0x85, 0x10, 0x01, 0x00, 0x00,
                0x48, 0x8b, 0x90, 0xf0, 0x00, 0x00, 0x00, 0x0f, 0x10, 0x80, 0xe0, 0x00, 0x00, 0x00,
                0x4c, 0x8d, 0x85, 0xe0, 0x00, 0x00, 0x00, 0x41, 0x0f, 0x11, 0x00, 0x49, 0x89, 0x48, 0x10,
                0x4c, 0x8d, 0x0d, 0x8a, 0x44, 0x79, 0x0f, 0x48, 0x89, 0xe9, 0xe8, 0x25, 0xc7, 0xfe, 0xff,
            ]),
            // Both lists out of it (channels at +0, events at +0x18), then `notify(&client, &events)`
            (0x0797_28b7, &[
                0x48, 0x8b, 0x45, 0x10, 0x48, 0x89, 0x85, 0xd0, 0x00, 0x00, 0x00, 0x0f, 0x10, 0x45, 0x00,
                0x0f, 0x29, 0x85, 0xc0, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x45, 0x28, 0x48, 0x8d, 0x95, 0xe0, 0x00, 0x00, 0x00,
                0x48, 0x89, 0x42, 0x10, 0x0f, 0x10, 0x45, 0x18, 0x0f, 0x29, 0x02,
                0x48, 0x8b, 0x85, 0x10, 0x01, 0x00, 0x00, 0x48, 0x8b, 0x88, 0xf0, 0x00, 0x00, 0x00, 0xe8, 0x0a, 0x8c, 0xca, 0x04,
            ]),
            // `send(&client, channels.ptr, channels.len)`
            (0x0797_28f7, &[
                0x48, 0x8b, 0x85, 0x10, 0x01, 0x00, 0x00, 0x48, 0x8b, 0x88, 0xf0, 0x00, 0x00, 0x00,
                0x48, 0x8b, 0x95, 0xc8, 0x00, 0x00, 0x00, 0x4c, 0x8b, 0x85, 0xd0, 0x00, 0x00, 0x00, 0xe8, 0xe8, 0x80, 0xe5, 0x04,
            ]),
            // `drop(channels)`, its length kept: how many there were
            (0x0797_2919, &[0x48, 0x8d, 0x8d, 0xc0, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x71, 0x10, 0xe8, 0x87, 0x1b, 0x69, 0xf8]),
            // Only that it takes the client: what it reads in there is its own, and moves between builds
            (NOW_FN, &[0x48, 0x8b, 0x01]),
            (MARK_FN, &[
                0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x60, 0x01, 0x00, 0x00,
                0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85, 0xd8, 0x00, 0x00, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x4d, 0x89, 0xc7,
            ]),
            (NOTIFY_FN, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xb0, 0x01, 0x00, 0x00]),
            (SEND_FN, &[
                0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x58, 0x01, 0x00, 0x00,
                0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85, 0xd0, 0x00, 0x00, 0x00, 0xfe, 0xff, 0xff, 0xff,
                0x4c, 0x89, 0xc7, 0x48, 0x89, 0xd3, 0x48, 0x89, 0xce,
            ]),
            (DROP_FN, &[0x55, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff]),
            // The task that takes channels: the change, what goes with it, `mark(&mut out, &client, &change,
            // true, &asked, location)`, and both lists out of it as above
            (0x1206_5b81, &[
                0x4c, 0x8b, 0xb5, 0x80, 0, 0, 0, 0x49, 0x8b, 0x46, 0x60, 0x49, 0x8b, 0x4e, 0x68, 0x48, 0xc1, 0xe1, 4, 0x48, 1, 0xc1, 0x4d, 0x8b, 0x8e, 0x88, 0, 0,
                0, 0x4d, 0x8b, 0x96, 0x90, 0, 0, 0, 0x4b, 0x8d, 0x14, 0xd1, 0x4c, 0x8b, 0x5d, 0x50, 0x4c, 0x8b, 0x45, 0x58, 0x4f, 0x8d, 4, 0x40, 0x4b, 0x8d, 0x3c, 0xc3,
                0x4c, 0x8d, 0x45, 0xb8, 0x49, 0xc7, 0, 1, 0, 0, 0, 0x49, 0x89, 0x40, 8, 0x49, 0x89, 0x48, 0x10, 0x4d, 0x89, 0x48, 0x18, 0x49, 0x89, 0x50, 0x20, 0x4d,
                0x89, 0x58, 0x28, 0x49, 0x89, 0x78, 0x30, 0x49, 0x8b, 0x56, 0x70, 0x48, 0x8d, 0x45, 0xf0, 0x48, 0x8b, 0x4d, 0x78, 0x48, 0x89, 8, 0x4c, 0x89, 0x48, 8, 0x4c, 0x89,
                0x50, 0x10, 0x48, 0x89, 0x70, 0x18, 0x48, 0x8d, 0x0d, 0xb2, 0xef, 0x48, 8, 0x48, 0x89, 0x4c, 0x24, 0x28, 0x48, 0x89, 0x44, 0x24, 0x20, 0x48, 0x8d, 0x4d, 0x18, 0x41,
                0xb1, 1, 0xe8, 0xc7, 0x76, 3, 0, 0x90, 0x48, 0x8b, 0x45, 0x28, 0x48, 0x89, 0x45, 0x70, 0x0f, 0x10, 0x45, 0x18, 0x0f, 0x29, 0x45, 0x60, 0x48, 0x8b, 0x45, 0x40,
                0x48, 0x8d, 0x55, 0xf0, 0x48, 0x89, 0x42, 0x10, 0x0f, 0x10, 0x45, 0x30, 0x0f, 0x29, 2, 0x48, 0x8b, 0x85, 0x80, 0, 0, 0, 0x48, 0x8b, 0x48, 0x70,
            ]),
            // `notify(&client, &events)`. (Then it reads a forum when its last post was: not for conversations)
            (0x1206_5c43, &[0xe8, 0xb8, 0x58, 0x5b, 0xfa]),
            // `send(&client, channels.ptr, channels.len)`, `drop(channels)`
            (0x1206_5c7e, &[
                0x48, 0x8b, 0x85, 0x80, 0, 0, 0, 0x48, 0x8b, 0x48, 0x70, 0x48, 0x8b, 0x55, 0x68, 0x4c, 0x8b, 0x45, 0x70, 0xe8, 0x6a, 0x4d, 0x76, 0xfa, 0x90, 0x48, 0x8d, 0x4d,
                0x60, 0x48, 0x8b, 0x71, 0x10, 0xe8, 0x0c, 0xe8, 0xf9, 0xed,
            ]),
            (MARK_LIST_FN, &[
                0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x90, 1, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0, 0x48, 0xc7, 0x85,
                8, 1, 0, 0, 0xfe, 0xff, 0xff, 0xff, 0x44, 0x88, 0xcb, 0x4d, 0x89, 0xc7, 0x48, 0x89, 0xd7, 0x48, 0x89, 0xce, 0x4c, 0x8b, 0xa5, 0x70, 1, 0, 0, 0x4c,
                0x8b, 0x85, 0x78, 1, 0, 0,
            ]),
        ],
    }
}

/// Marks everything in `servers` read, and these conversations, for the account Phoenix shows. What was
/// unread.
pub(crate) fn mark(servers: &[u64], dms: &[u64]) -> Result<UnreadCounts, &'static str> {
    if cfg!(test) || !available() {
        return Err("marking everything read is unavailable");
    }
    super::history_ops::with_pinned_client(|client| unsafe {
        let before = super::unread::count(client, servers, dms).ok_or("Phoenix was busy")?;
        // (All forums are in Phoenix's list: with nothing unread it would send them for nothing)
        if before.channels > 0 {
            mark_servers(client, servers);
        }
        if before.dms > 0 {
            mark_channels(client, dms)?;
        }
        Ok(before)
    })
    .ok_or("no active Phoenix client observed for confirmed account")?
}

unsafe fn mark_servers(client: *const *const u8, servers: &[u64]) {
    let now: unsafe extern "C" fn(*const *const u8) -> u64 = transmute(at(NOW_FN));
    let mark: unsafe extern "C" fn(*mut Marked, *const *const u8, *const Servers, *const PhxLocation) = transmute(at(MARK_FN));
    let now = now(client);
    let asked = Servers { ids: servers.as_ptr(), len: servers.len(), now: &now };
    let mut out = MaybeUninit::<Marked>::uninit();
    mark(out.as_mut_ptr(), client, &asked, &EVI_LOCATION);
    tell(client, out.assume_init());
}

unsafe fn mark_channels(client: *const *const u8, channels: &[u64]) -> Result<(), &'static str> {
    let mark: unsafe extern "C" fn(*mut Marked, *const *const u8, *const Change, bool, *const Asked, *const PhxLocation) = transmute(at(MARK_LIST_FN));
    let unread = super::unread::unread_of(client, channels).ok_or("Phoenix was busy")?;
    let (none, no_posts) = (std::ptr::dangling::<u64>(), PhxVec::EMPTY);
    let start: *const u8 = unread.vec.ptr;
    let change = Change { kind: 1, channels: [start, start.add(16 * unread.vec.len)], servers: [none; 2], posts: [none.cast(); 2] };
    let asked = Asked { channels: &unread.vec, servers: none, servers_len: 0, posts: &no_posts };
    let mut out = MaybeUninit::<Marked>::uninit();
    mark(out.as_mut_ptr(), client, &change, true, &asked, &EVI_LOCATION);
    tell(client, out.assume_init());
    Ok(())
}

/// Phoenix's window, then Discord
unsafe fn tell(client: *const *const u8, mut marked: Marked) {
    let notify: unsafe extern "C" fn(*const *const u8, *mut PhxVec) = transmute(at(NOTIFY_FN));
    let send: unsafe extern "C" fn(*const *const u8, *const u8, usize) = transmute(at(SEND_FN));
    let free: unsafe extern "C" fn(*mut PhxVec) = transmute(at(DROP_FN));
    notify(client, &mut marked.events);
    send(client, marked.channels.ptr, marked.channels.len);
    free(&mut marked.channels);
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Each call that leads somewhere is in the evidence, and in BUILD it leads where Evi says
    pub(in super::super) fn leads_are_calls(g: &Group) {
        assert!(g.sites.is_empty() && g.hook.is_none());
        for &(call, to) in g.layout.leads {
            leads(g, call, to);
            assert!(g.uses.contains(&to));
        }
    }

    fn leads(g: &Group, call: usize, to: usize) {
        let (from, bytes) = g.evidence.iter().find(|(a, b)| (*a..a + b.len()).contains(&call)).expect("in the evidence");
        let i = code::instructions(*from as u32, bytes).into_iter().find(|i| i.ip() as usize == call).expect("an instruction");
        assert_eq!(code::leads_to(&i), Some(to as u32), "{call:#x}");
    }

    #[test]
    fn every_function_is_the_one_phoenix_calls() {
        let g = group();
        leads_are_calls(&g);
        // The other task ends in the same calls
        for (call, to) in [(LIST_NOTIFY_CALL, NOTIFY_FN), (LIST_SEND_CALL, SEND_FN), (LIST_DROP_CALL, DROP_FN)] {
            leads(&g, call, to);
        }
        assert!(!available());
        assert!(mark(&[1], &[2]).is_err());
    }
}
