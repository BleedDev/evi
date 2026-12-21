//! 2.0.101989 guild-rail/rail/items.rs and channel-list/{rows,mana_list}.rs.
//! A small native child on an existing item, never a fake channel or a
//! reordered backing store. The guild key also formats rail-guild-tab-{id}.
use super::*;
use crate::{native_rows, plugins::services};
use evi_plugin::links::Destination;
use std::{cell::RefCell, collections::HashMap};

static READY: AtomicBool = AtomicBool::new(false);
const ARENA_ANY: usize = 0x0cff_dc80;
const ROW_BOX: usize = 0x0b52_25a0;
const ROW_KEY: usize = 0x06c5_4879;
pub(super) fn group() -> Group {
    Group {
        name: "native_channel_pins",
        active: &READY,
        sites: vec![
            Site {
                at: 0x026b_35b5,
                target: ARENA_ANY,
                adapter: guild_id as *const (),
            },
            Site {
                at: 0x03d1_cc9f,
                target: ROW_BOX,
                adapter: channel_id as *const (),
            },
            Site {
                at: 0x03c2_251e,
                target: ROW_KEY,
                adapter: retained as *const (),
            },
        ],
        data: &[],
        evidence: &[
            (0x026b_0af7, &[0x49, 0x8b, 0xb8, 0xf8, 0, 0, 0]),
            (0x026b_20e0, &[0x48, 0x89, 0xbd, 0xa8, 0x10, 0, 0]),
            (0x026b_3049, &[0x48, 0x8d, 0x85, 0xa8, 0x10, 0, 0, 0x48, 0x89, 6]),
            (0x026b_3065, &[0x48, 0x8d, 0x15, 0x1f, 0x71, 0xd1, 0x11]),
            (0x026b_359a, &[0x41, 0xb8, 0x88, 0, 0, 0, 0x48, 0x89, 0xf1]),
            (0x026b_35af, &[0x4c, 0x89, 0xf1, 0x48, 0x89, 0xf2]),
            (
                0x03d1_7dcc,
                &[0x48, 0x8b, 0x85, 0x78, 0x12, 0, 0, 0x48, 0x89, 0x85, 0x60, 0x15, 0, 0],
            ),
            (0x03d1_b780, &[0x48, 0x8b, 0x85, 0x60, 0x15, 0, 0, 0xc6, 0x46, 0x10, 0x18]),
            (0x03d1_b79e, &[0x48, 0x89, 0x46, 8, 0xc6, 6, 5]),
            (0x03d1_cc91, &[0x48, 0x8d, 0x8d, 0xd0, 0x0d, 0, 0, 0x48, 0x8d, 0x95, 0xa8, 5, 0, 0]),
            (ROW_BOX + 0x2a, &[0x41, 0xb8, 0x88, 0, 0, 0]),
            (0x03c2_082f, &[0x48, 0x8b, 0x81, 0xd8, 0, 0, 0, 0x48, 0x89, 0x85, 0x60, 5, 0, 0]),
            (0x03c2_24f9, &[0x4c, 0x8b, 0x8d, 0x60, 5, 0, 0]),
            (
                0x03c2_250e,
                &[0x48, 0x8d, 0x15, 0x98, 0x2d, 0xa0, 0x10, 0x41, 0xb8, 3, 0, 0, 0, 0x48, 0x89, 0xc1],
            ),
            (
                0x06c5_4919,
                &[0x48, 0x89, 0x58, 0x70, 0x48, 0x89, 0x78, 0x78, 0x48, 0x89, 0xb0, 0x80, 0, 0, 0],
            ),
        ],
    }
}

pub(crate) fn available() -> bool {
    (READY.load(Ordering::Acquire) && native_rows::owns(evi_plugin::Place::DmList))
        || cfg!(test) && crate::host::has("fixture_channel_pins")
}

#[derive(Default)]
struct Pins {
    generation: u64,
    channels: HashMap<u64, usize>,
    guilds: HashMap<u64, usize>,
}
impl Pins {
    fn from(generation: u64, pins: &[Destination]) -> Self {
        let mut out = Self {
            generation,
            ..Default::default()
        };
        for (priority, pin) in pins.iter().enumerate() {
            let Some(guild) = pin.guild else { continue };
            if pin.message.is_some() {
                continue;
            }
            out.channels.entry(pin.channel.get()).or_insert(priority);
            out.guilds.entry(guild.get()).or_insert(priority);
        }
        out
    }
}
thread_local! {static PINS:RefCell<Pins>=RefCell::default();}
fn rank(id: u64, guild: bool) -> Option<usize> {
    if id == 0 || !READY.load(Ordering::Acquire) || !native_rows::owns(evi_plugin::Place::DmList) {
        return None;
    }
    PINS.try_with(|p| {
        let mut p = p.try_borrow_mut().ok()?;
        let rev = services::layout_generation();
        if rev != p.generation {
            let pins = services::channel_pins()?;
            if rev != services::layout_generation() {
                return None;
            }
            *p = Pins::from(rev, &pins);
        }
        if guild { p.guilds.get(&id) } else { p.channels.get(&id) }.copied()
    })
    .ok()
    .flatten()
}
// These two builders have an unused third argument. Load it from the same
// saved ID as the native element key before entering the Rust prologue.
#[unsafe(naked)]
unsafe extern "C" fn guild_id() {
    std::arch::naked_asm!("mov r8, [rbp+0x10a8]", "lea r9, [rbp+0x1068]", "jmp {}",sym guild)
}
#[unsafe(naked)]
unsafe extern "C" fn channel_id() {
    std::arch::naked_asm!("mov r8, [rbp+0x1560]", "jmp {}",sym channel)
}
type Arena = unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8;
unsafe extern "C" fn guild(out: *mut u8, div: *mut u8, id: u64, info: *const u8) -> *mut u8 {
    let any: Arena = std::mem::transmute(base() + ARENA_ANY);
    let _ = std::panic::catch_unwind(|| {
        if READY.load(Ordering::Acquire) {
            super::labels::guild(id, info);
        }
        if let Some(priority) = rank(id, true) {
            native_rows::pin(div, priority, true);
        }
    });
    any(out, div)
}
unsafe extern "C" fn channel(out: *mut u8, div: *mut u8, id: u64) -> *mut u8 {
    let build: Arena = std::mem::transmute(base() + ROW_BOX);
    let row = build(out, div);
    let _ = std::panic::catch_unwind(|| {
        if let Some(priority) = rank(id, false) {
            native_rows::pin(row, priority, false);
        }
    });
    row
}
unsafe extern "C" fn retained(div: *mut u8, key: *const u8, n: usize, id: u64) -> *mut u8 {
    let tag: unsafe extern "C" fn(*mut u8, *const u8, usize, u64) -> *mut u8 = std::mem::transmute(base() + ROW_KEY);
    let row = tag(div, key, n, id);
    std::panic::catch_unwind(|| {
        if let Some(priority) = rank(id, false) {
            return native_rows::retained_pin(row, priority);
        }
        row
    })
    .unwrap_or(row)
}
#[test]
fn priorities_are_distinct_from_server_or_channel_identity() {
    let dest = |g, c| Destination {
        guild: std::num::NonZeroU64::new(g),
        channel: std::num::NonZeroU64::new(c).unwrap(),
        message: None,
    };
    let p = Pins::from(3, &[dest(1, 2), dest(1, 3), dest(4, 5), dest(0, 6)]);
    assert_eq!(p.guilds, HashMap::from([(1, 0), (4, 2)]));
    assert_eq!(p.channels, HashMap::from([(2, 0), (3, 1), (5, 2)]));
}
