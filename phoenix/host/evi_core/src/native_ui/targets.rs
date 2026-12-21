//! chat/context_menu.rs and nav/menus/group_dm.rs. Identify the actual
//! generated action type before reading its captured, numeric target. Unknown
//! layouts and inconsistent actions do not identify a conversation.
use super::*;
static READY: AtomicBool = AtomicBool::new(false);
pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}

pub(super) fn group() -> Group {
    const DATA: &[Check] = &[
        (0x1441_eb38, b"EDIT_GDM"),
        (0x1441_eb4b, b"LEAVE_GROUP_DM"),
        (0x1492_2db9, b"reply"),
        (0x1492_2dcb, b"copy-text"),
        (0x1492_2e4d, b"copy-link"),
        (0x1440_40c8, &8u64.to_le_bytes()),
        (0x1440_40f8, &8u64.to_le_bytes()),
        (0x1495_2c08, &0x78u64.to_le_bytes()),
        (0x1495_3568, &0x50u64.to_le_bytes()),
        (0x1495_3238, &0x48u64.to_le_bytes()),
        (0x1495_32c8, &0x48u64.to_le_bytes()),
        (0x1495_33e8, &0x48u64.to_le_bytes()),
        (0x1495_3448, &0x48u64.to_le_bytes()),
        (0x1495_35f8, &0x48u64.to_le_bytes()),
    ];
    Group {
        name: "native_menu_targets",
        active: &READY,
        sites: vec![],
        data: DATA,
        evidence: &[
            (0x02b8c92f, &[0x48, 0x89, 0xd7]),
            (
                0x02b8d08c,
                &[
                    0x48, 0x89, 0x7c, 0x24, 0x20, 0x48, 0x8d, 0x8d, 0x70, 0xc, 0, 0, 0x48, 0x8d, 0x95, 0x50, 0xa, 0, 0, 0x45, 0x31, 0xc0,
                    0xe8, 8, 0x80, 0xe3, 0xff,
                ],
            ),
            (
                0x02b8d453,
                &[
                    0x48, 0x89, 0x7c, 0x24, 0x20, 0x48, 0x8d, 0x8d, 0x70, 0xc, 0, 0, 0x48, 0x8d, 0x95, 0x50, 0xa, 0, 0, 0x45, 0x31, 0xc0,
                    0xe8, 0xe2, 0x7c, 0xe3, 0xff,
                ],
            ),
            (0x029c50e0, &[0x48, 0x89, 0xf9, 0xe8, 0x8c, 0xbe, 0x78, 0xfd]),
            (
                0x029c50ff,
                &[
                    0x48, 0xc7, 0x46, 8, 0, 0, 0, 0, 0x48, 0x89, 0x7e, 0x10, 0x48, 0x8d, 5, 0xae, 0xef, 0xa3, 0x11, 0x48, 0x89, 0x46, 0x18,
                    0x48, 0xc7, 6, 2, 0, 0, 0,
                ],
            ),
            (
                0x029c51a0,
                &[
                    0x48, 0xc7, 0x46, 8, 0, 0, 0, 0, 0x48, 0x89, 0x7e, 0x10, 0x48, 0x8d, 5, 0x3d, 0xef, 0xa3, 0x11, 0x48, 0x89, 0x46, 0x18,
                    0x48, 0xc7, 6, 2, 0, 0, 0,
                ],
            ),
            (
                0x00150f95,
                &[0xb9, 1, 0, 0, 0, 0x48, 0x89, 8, 0x48, 0x89, 0x48, 8, 0x48, 0x89, 0x70, 0x10],
            ),
            (
                0x060f0b62,
                &[
                    0x48, 0x8b, 0x87, 0x98, 0, 0, 0, 0x48, 0x89, 0x85, 0xc0, 0xf, 0, 0, 0x48, 0x8b, 0x87, 0x90, 0, 0, 0, 0x48, 0x89, 0x85,
                    0xc0, 0x10, 0, 0,
                ],
            ),
            (0x060f1244, &[0x4c, 0x8d, 0x9d, 0xc0, 0x10, 0, 0]),
            (0x060f128c, &[0x4d, 0x89, 0x5c, 0x24, 0x10]),
            (0x060f12b8, &[0x48, 0x8d, 0x95, 0xc0, 0xf, 0, 0, 0x49, 0x89, 0x54, 0x24, 0x40]),
            (0x06241f26, &[0x49, 0x8b, 0x55, 8, 0x4d, 0x8b, 0x75, 0x10, 0x4d, 0x8b, 6]),
            (0x06241f71, &[0x49, 0x8b, 0x45, 0x40]),
            (0x06241fff, &[0x49, 0x8b, 0xe, 0x49, 0x89, 0x49, 0x58, 0x49, 0x89, 0x41, 0x60]),
            (
                0x06242023,
                &[0x48, 0x8d, 0x8d, 0x20, 4, 0, 0, 0x48, 0x8d, 0x55, 0xc8, 0xe8, 0x17, 0xa1, 0xf, 0],
            ),
            (
                0x0633c19b,
                &[
                    0x48, 0x8b, 0x8d, 0xa8, 1, 0, 0, 0xe8, 0x33, 0x90, 0x14, 0, 0x90, 0x48, 0x89, 0x85, 0x98, 1, 0, 0, 0x48, 0x8d, 5, 0x4a,
                    0x6a, 0x61, 0xe, 0x48, 0x89, 0x85, 0xa0, 1, 0, 0, 0x48, 0xc7, 0x85, 0x90, 1, 0,
                ],
            ),
            (
                0x0633c1eb,
                &[
                    0xf, 0x10, 0x85, 0x90, 1, 0, 0, 0xf, 0x11, 6, 0x48, 0x8b, 0x85, 0xa0, 1, 0, 0, 0x48, 0x89, 0x46, 0x10, 0x48, 0xc7,
                    0x46, 0x18, 1, 0, 0, 0,
                ],
            ),
            (
                0x06485208,
                &[
                    0xb9, 0xf, 0, 0, 0, 0xf3, 0x48, 0xa5, 0xe8, 0x1b, 0xca, 0xb7, 0xf9, 0xb9, 0x88, 0, 0, 0, 0xba, 8, 0, 0, 0, 0xe8,
                ],
            ),
            (0x06242417, &[0x49, 0x8b, 0x5d, 0, 0x49, 0x8b, 0x45, 0x40, 0x4c, 0x8b, 0x30]),
            (0x062424eb, &[0x49, 0x8b, 0x5d, 0, 0x49, 0x8b, 0x45, 0x40, 0x4c, 0x8b, 0x30]),
            (
                0x05f01c24,
                &[
                    0x48, 0x89, 0x7d, 0x30, 0xc6, 0x45, 0x6f, 0, 0x48, 0x89, 0x5c, 0x24, 0x20, 0x48, 0x89, 0xf1, 0x48, 0x8b, 0x55, 0x60,
                    0x45, 0x31, 0xc0, 0xe8,
                ],
            ),
            (
                0x0633e200,
                &[
                    0x48, 0x8d, 5, 0x29, 0x50, 0x61, 0xe, 0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0,
                ],
            ),
            (
                0x0633e494,
                &[
                    0x48, 0x8d, 5, 0x25, 0x4e, 0x61, 0xe, 0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0,
                ],
            ),
            (
                0x0633e9bc,
                &[
                    0x48, 0x8d, 5, 0x1d, 0x4a, 0x61, 0xe, 0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0,
                ],
            ),
            (
                0x0633eb74,
                &[
                    0x48, 0x8d, 5, 0xc5, 0x48, 0x61, 0xe, 0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0,
                ],
            ),
            (
                0x0633f330,
                &[
                    0x48, 0x8d, 5, 0xb9, 0x42, 0x61, 0xe, 0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0,
                ],
            ),
            (0x063c87fa, &[0x4c, 0x8d, 0x41, 0x40, 0xe8, 0x5b, 0x63, 0xa8, 0xff]),
            (0x063c85ea, &[0x4c, 0x8d, 0x41, 0x40, 0xe8, 0xdd, 0x55, 0xa8, 0xff]),
            (
                0x06242323,
                &[
                    0x49, 0x8b, 0x5d, 0, 0x49, 0x8b, 0x45, 0x10, 0x49, 0x8b, 0x4d, 0x40, 0x4c, 0x8b, 0x30, 0x4c, 0x8b, 0x21,
                ],
            ),
            (
                0x05f023a9,
                &[
                    0x48, 0x89, 0x7d, 0x30, 0x48, 0x89, 0x45, 0x38, 0xc6, 0x45, 0x6f, 0, 0x48, 0x89, 0x5c, 0x24, 0x20, 0x48, 0x89, 0xf1,
                    0x48, 0x8b, 0x55, 0x60, 0x45, 0x31, 0xc0, 0xe8, 0x73, 0xcc, 0x43, 0,
                ],
            ),
            (
                0x0633f09c,
                &[
                    0x48, 0x8d, 5, 0xbd, 0x44, 0x61, 0xe, 0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0,
                ],
            ),
        ],
    }
}

const EDIT: usize = 0x1440_40c0;
const LEAVE: usize = 0x1440_40f0;
const REACTIONS: usize = 0x1495_2c00;
const REPORT: usize = 0x1495_3560;
const SINGLE: [usize; 5] = [0x1495_3230, 0x1495_32c0, 0x1495_33e0, 0x1495_3440, 0x1495_35f0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Group(u64),
    Message(Option<u64>, u64),
}

// A submenu builder occupies the first three words. The normal action
// handler starts one word later. Rc counts precede the closure by 16 bytes.
unsafe fn capture(row: *const u8, image: usize) -> Option<Target> {
    let read = |at| row.add(at).cast::<usize>().read_unaligned();
    let (rc, vt, submenu) = match read(0) {
        1 => (read(8), read(16), true),
        2 if read(8) == 0 => (read(16), read(24), false),
        _ => return None,
    };
    let vt = vt.checked_sub(image)?;
    let (offset, pair) = match vt {
        EDIT | LEAVE if !submenu => (0, false),
        REACTIONS if submenu => (0x58, true),
        REPORT if !submenu => (0x40, true),
        v if !submenu && SINGLE.contains(&v) => (0x40, false),
        _ => return None,
    };
    if rc % 8 != 0 || !crate::frame::readable(rc, 16 + offset + if pair { 16 } else { 8 }) {
        return None;
    }
    let data = (rc as *const u8).add(16 + offset).cast::<u64>();
    let id = data.read_unaligned();
    if id == 0 {
        return None;
    }
    if matches!(vt, EDIT | LEAVE) {
        return Some(Target::Group(id));
    }
    if pair {
        Some(Target::Message(Some(id), data.add(1).read_unaligned()))
    } else {
        Some(Target::Message(None, id))
    }
}

fn resolve(rows: impl Iterator<Item = Target>, current: Option<u64>) -> Option<Target> {
    let mut result = None;
    for row in rows {
        let next = match row {
            Target::Message(channel, msg) => {
                let selected = current?;
                if selected == 0 || msg == 0 || selected == msg || channel.is_some_and(|c| c != selected) {
                    return None;
                }
                Target::Message(Some(selected), msg)
            }
            Target::Group(id) if id != 0 => row,
            _ => return None,
        };
        if result.is_some_and(|prev| prev != next) {
            return None;
        }
        result = Some(next);
    }
    result
}

pub(crate) unsafe fn identify(items: *const u8, n: usize, size: usize) -> Option<evi_plugin::MenuTarget> {
    use evi_plugin::{MenuKind, MenuTarget};
    if !available() || size != super::menu::ITEM || items.is_null() || !(1..200).contains(&n) {
        return None;
    }
    let image = base();
    let mut rows = (0..n).filter_map(|i| capture(items.add(i * size), image)).peekable();
    let current = match rows.peek()? {
        Target::Message(..) => Some(crate::discord::id(&crate::uia::here()?.0)?),
        Target::Group(_) => None,
    };
    let mut target = MenuTarget::default();
    match resolve(rows, current)? {
        Target::Group(id) => {
            if crate::discord::known_guild(id).is_some() {
                return None;
            }
            target.kind = MenuKind::Channel;
            target.channel = Some(id.to_string());
        }
        Target::Message(Some(channel), msg) => {
            target.kind = MenuKind::Message;
            target.channel = Some(channel.to_string());
            target.message = Some(msg.to_string());
            target.guild = crate::discord::known_guild(channel).map(|id| id.to_string());
        }
        _ => return None,
    }
    Some(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_known_handler_supplies_the_id() {
        let mut rc = [0u64; 18];
        rc[0] = 1;
        rc[1] = 1;
        rc[2] = 42;
        rc[10] = 14;
        rc[11] = 22;
        rc[13] = 14;
        rc[14] = 22;
        let read = |item: &[usize; 4]| unsafe { capture(item.as_ptr().cast(), 0) };
        let p = rc.as_ptr() as usize;
        assert_eq!(read(&[2, 0, p, EDIT]), Some(Target::Group(42)));
        assert_eq!(read(&[2, 0, p, LEAVE]), Some(Target::Group(42)));
        assert_eq!(read(&[2, 0, p, REPORT]), Some(Target::Message(Some(14), 22)));
        assert_eq!(read(&[1, p, REACTIONS, 0]), Some(Target::Message(Some(14), 22)));
        assert_eq!(read(&[2, 0, p, SINGLE[0]]), Some(Target::Message(None, 14)));
        for r in [
            [2, 0, p, 123],
            [2, 0, p, REACTIONS],
            [1, p, EDIT, 0],
            [2, 1, p, EDIT],
            [2, 0, 0, EDIT],
        ] {
            assert_eq!(read(&r), None);
        }
    }
    #[test]
    fn channel_and_target_must_agree() {
        use Target::*;
        let m = Message(Some(20), 32);
        assert_eq!(resolve([m, Message(None, 32)].into_iter(), Some(20)), Some(m));
        assert_eq!(resolve([m].into_iter(), Some(11)), None);
        assert_eq!(resolve([m].into_iter(), None), None);
        assert_eq!(resolve([Group(5), Group(5)].into_iter(), None), Some(Group(5)));
        for rows in [
            [Group(5), Group(6)],
            [Group(5), m],
            [m, Message(None, 33)],
            [m, Message(Some(20), 0)],
        ] {
            assert_eq!(resolve(rows.into_iter(), Some(20)), None);
        }
    }
}
