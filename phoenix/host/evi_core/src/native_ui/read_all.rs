//! Marks every channel of a list of servers read, the way "Mark Folder As Read" does it.
//!
//! Phoenix has one function for that (`mark_guilds_read`, what its folder menu starts). It isn't
//! called itself, as it's a task that owns its arguments: Evi makes the same five calls in the same
//! order, for the confirmed account's client. Its own code is this group's evidence, so a Phoenix
//! that does it another way turns only this off. No drawing code is touched.
use super::quests::{PhxLocation, EVI_LOCATION};
use super::*;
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

const NOW_CALL: usize = 0x0797_2873;
const MARK_CALL: usize = 0x0797_28b1;
const NOTIFY_CALL: usize = 0x0797_28f1;
const SEND_CALL: usize = 0x0797_2913;
const DROP_CALL: usize = 0x0797_2924;

/// A Rust `Vec` as Phoenix lays it out (the evidence shows it for both lists)
#[repr(C)]
struct PhxVec {
    cap: usize,
    ptr: *mut u8,
    len: usize,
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

const _: () = assert!(size_of::<Marked>() == 48 && size_of::<Servers>() == 24);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && super::history_ops::available()
}

pub(super) fn group() -> Group {
    Group {
        name: "native_read_all",
        active: &READY,
        layout: Layout {
            leads: &[(NOW_CALL, NOW_FN), (MARK_CALL, MARK_FN), (NOTIFY_CALL, NOTIFY_FN), (SEND_CALL, SEND_FN), (DROP_CALL, DROP_FN)],
            ..Default::default()
        },
        uses: &[NOW_FN, MARK_FN, NOTIFY_FN, SEND_FN, DROP_FN],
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
        ],
    }
}

/// Marks everything in `servers` read for the account Phoenix shows. How many channels were unread.
pub(crate) fn mark_servers(servers: &[u64]) -> Result<usize, &'static str> {
    if cfg!(test) || !available() {
        return Err("marking everything read is unavailable");
    }
    if servers.is_empty() {
        return Ok(0);
    }
    super::history_ops::with_pinned_client(|client| unsafe {
        let now: unsafe extern "C" fn(*const *const u8) -> u64 = transmute(at(NOW_FN));
        let mark: unsafe extern "C" fn(*mut Marked, *const *const u8, *const Servers, *const PhxLocation) = transmute(at(MARK_FN));
        let notify: unsafe extern "C" fn(*const *const u8, *mut PhxVec) = transmute(at(NOTIFY_FN));
        let send: unsafe extern "C" fn(*const *const u8, *const u8, usize) = transmute(at(SEND_FN));
        let free: unsafe extern "C" fn(*mut PhxVec) = transmute(at(DROP_FN));

        let now = now(client);
        let asked = Servers { ids: servers.as_ptr(), len: servers.len(), now: &now };
        let mut out = MaybeUninit::<Marked>::uninit();
        mark(out.as_mut_ptr(), client, &asked, &EVI_LOCATION);
        let mut out = out.assume_init();
        notify(client, &mut out.events);
        send(client, out.channels.ptr, out.channels.len);
        let marked = out.channels.len;
        free(&mut out.channels);
        marked
    })
    .ok_or("no active Phoenix client observed for confirmed account")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_function_is_the_one_phoenix_calls() {
        let g = group();
        assert!(g.sites.is_empty() && g.hook.is_none());
        // Each call is in the evidence, and in BUILD leads where Evi says
        for &(call, to) in g.layout.leads {
            let (from, bytes) = g.evidence.iter().find(|(a, b)| (*a..a + b.len()).contains(&call)).expect("in the evidence");
            let i = code::instructions(*from as u32, bytes).into_iter().find(|i| i.ip() as usize == call).expect("an instruction");
            assert_eq!(code::leads_to(&i), Some(to as u32), "{call:#x}");
            assert!(g.uses.contains(&to));
        }
        assert!(!available());
        assert!(mark_servers(&[1]).is_err());
    }
}
