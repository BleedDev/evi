//! Private Channels (ui/sidebar/dms.rs:744,798,944,951): the DMs in a plugin's order. With `dm_headers`
//! the list also has rows Phoenix knows only by ids Evi made up; they never leave this file and that one.
use super::{dm_headers::{self, Head}, *};
use crate::plugins::services::{self, dms::Owner};
use evi_plugin::extensions::ui::DmList;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

static READY: AtomicBool = AtomicBool::new(false);
const IDS: usize = 0x08a2_5fab;
const KEYS: usize = 0x0159_522b;
const MAX_DMS: usize = 65_536;

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) || cfg!(test) && crate::host::has("fixture_dm_list")
}

#[cfg(not(windows))]
#[path = "linux/sidebar.rs"]
mod linux;
#[cfg(not(windows))]
pub(super) use linux::group;

#[cfg(windows)]
pub(super) fn group() -> Group {
    let mut sites = vec![Site::new(0x015c_16ef, KEYS, sync_keys as *const ())];
    for site in [0x015c_171b, 0x015c_267a, 0x015c_2763, 0x015c_26f5, 0x015c_2a38] {
        sites.push(Site::new(site, IDS, visible_ids as *const ()));
    }
    // Alt+Up and Alt+Down go from one DM to the next
    sites.push(Site::new(0x08a2_91a9, IDS, visible_dms as *const ()));
    Group {
        name: "native_dm_list",
        active: &READY,
        layout: Layout { moves: &[&[0x015a_dc65]], ..Default::default() },
        uses: &[],
        sites,
        hook: None,
        data: &[],
        evidence: &[
            (0x015a_dc5e, &[0x48, 0x8b, 0x8d, 0xd8, 0x16, 0, 0, 0x48, 0x8b, 0x41, 0x58]),
            (0x088d_ef6b, &[0x48, 0x89, 0x7a, 0x20, 0x48, 0x89, 0x4a, 0x28]),
            (0x08a2_6022, &[0x48, 0x8b, 0x48, 0x10, 0x48, 0x8b, 0x41, 0x18, 0x48, 0x8b, 0x51, 0x20]),
            (0x015c_16db, &[0xe8, 0xcb, 0x48, 0x46, 7, 0x90, 0x4c, 0x8d, 4, 0xd0]),
            (0x015c_1924, &[0xe8, 0x82, 0x46, 0x46, 7, 0x90, 0x49, 0x89, 0xc7, 0x48, 0x89, 0xd6]),
            (0x0159_5276, &[0x4a, 0x8b, 4, 0xe7, 0x48, 0x89, 0x6c, 0x24, 0x20]),
            (0x015c_2693, &[0x48, 0x8b, 0x14, 0xf0, 0xb8, 1, 0, 0, 0]),
            (0x015c_277c, &[0x4a, 0x3b, 0x34, 0xe8]),
            (0x015c_2fe9, &[0x48, 0x8b, 0x85, 0xc0, 9, 0, 0, 0x48, 0x8d, 0xd, 0x99, 0xb, 0xcb, 0x12]),
        ],
    }
}

/// A made-up id: Discord's own have the top bit clear for good
pub(super) const MADE_UP: u64 = 1 << 63;
/// Phoenix's own "Direct Messages" title, below the plugin's sections
pub(super) const TITLE: u64 = u64::MAX;

/// The list as it was made last
#[derive(Default)]
pub(super) struct Order {
    /// `layout_generation` then
    pub(super) generation: u64,
    /// The open channel then
    pub(super) open: u64,
    original: Vec<u64>,
    /// What Phoenix gets instead: DMs, and with headers their ids and `TITLE`
    pub(super) rows: Vec<u64>,
    /// `rows` without the made-up ones
    dms: Vec<u64>,
    /// Above `rows`, where Phoenix's title was
    pub(super) first: Option<Rc<Head>>,
    pub(super) heads: HashMap<u64, Rc<Head>>,
    /// DMs that show only while they're open or unread
    pub(super) folded: Vec<u64>,
}

/// A row by its place in Phoenix's list
pub(super) enum Shown {
    Phoenixs,
    Title,
    Head(Rc<Head>),
}

/// The same for a section every time, so the list keeps its place
fn made_up(section: &str) -> u64 {
    let hash = section.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    MADE_UP | hash >> 2
}

impl Order {
    /// `keep` says which of a folded section's DMs still show; None where there can't be headers: then every
    /// DM does
    fn from(ids: &[u64], owner: &Owner, list: &DmList, keep: Option<&dyn Fn(&[u64]) -> HashSet<u64>>) -> Self {
        if ids.is_empty() || ids.len() > MAX_DMS || !list.valid() {
            return Self::default();
        }
        let mut available: HashSet<_> = ids.iter().copied().collect();
        if available.len() != ids.len() || available.contains(&0) || ids.iter().any(|id| id & MADE_UP != 0) {
            return Self::default();
        }
        let sections: Vec<_> = list
            .sections
            .iter()
            .map(|section| {
                let mut dms: Vec<_> = section.channels.iter().copied().filter(|id| available.remove(id)).collect();
                if section.recent_first {
                    let inside: HashSet<_> = dms.iter().copied().collect();
                    dms = ids.iter().copied().filter(|id| inside.contains(id)).collect();
                }
                (section, dms, section.collapsed || list.collapsible && list.collapsed)
            })
            .filter(|(section, dms, _)| !dms.is_empty() || section.header.is_some())
            .collect();
        let mut result = Self::default();
        let made: HashSet<_> = sections.iter().map(|(s, ..)| made_up(&s.id)).collect();
        match keep.filter(|_| made.len() == sections.len()) {
            None => result.rows.extend(sections.iter().flat_map(|(_, dms, _)| dms)),
            Some(keep) => {
                result.folded = sections.iter().filter(|(_, _, folded)| *folded).flat_map(|(_, dms, _)| dms).copied().collect();
                let still = if result.folded.is_empty() { HashSet::new() } else { keep(&result.folded) };
                for (section, dms, folded) in sections {
                    let id = made_up(&section.id);
                    let head = Rc::new(Head::new(id, owner, section, dms.len(), folded));
                    result.heads.insert(id, head.clone());
                    if result.first.is_none() {
                        result.first = Some(head);
                    } else {
                        result.rows.push(id);
                    }
                    result.rows.extend(dms.into_iter().filter(|id| !folded || still.contains(id)));
                }
                if result.first.is_some() {
                    result.rows.push(TITLE);
                }
            }
        }
        if result.rows.is_empty() {
            return Self::default();
        }
        result.rows.extend(ids.iter().copied().filter(|id| available.contains(id)));
        result.dms = result.rows.iter().copied().filter(|id| id & MADE_UP == 0).collect();
        result.original.extend_from_slice(ids);
        result
    }

    fn is_for(&self, ids: &[u64]) -> bool {
        !self.rows.is_empty() && self.original == ids
    }

    /// What the row at `ix` is, with `top` rows above the DMs: Phoenix's title is the last of those
    pub(super) fn at(&self, ix: usize, top: usize) -> Shown {
        let Some(first) = &self.first else { return Shown::Phoenixs };
        if ix + 1 == top {
            return Shown::Head(first.clone());
        }
        match ix.checked_sub(top).and_then(|n| self.rows.get(n)) {
            Some(&TITLE) => Shown::Title,
            Some(id) if id & MADE_UP != 0 => self.heads.get(id).map_or(Shown::Phoenixs, |h| Shown::Head(h.clone())),
            _ => Shown::Phoenixs,
        }
    }
}

/// Two-slot ring keeps the prior `Vec<u64>` alive across a re-entrant `sync_keys`.
#[derive(Default)]
struct Ring {
    current: Order,
    previous: Order,
    /// The sections as they were last, for while a plugin is busy, and whose they are
    list: Option<(u64, Owner, DmList)>,
}
thread_local! {
    static ORDER: RefCell<Ring> = RefCell::default();
}

/// With the list as it was made last; None while it's being made
pub(super) fn with<R>(f: impl FnOnce(&Order) -> R) -> Option<R> {
    ORDER.try_with(|o| Some(f(&o.try_borrow().ok()?.current))).ok().flatten()
}

/// The sections now. While a plugin is busy, those from before, and the list is made once more soon.
fn sections() -> Option<(Owner, DmList)> {
    let account = crate::discord::confirmed()?;
    ORDER
        .try_with(|o| {
            let mut ring = o.try_borrow_mut().ok()?;
            match services::sidebar() {
                Some(now) => ring.list = now.map(|(owner, list)| (account, owner, list)),
                None => dm_headers::again(),
            }
            ring.list.as_ref().filter(|(of, ..)| *of == account).map(|(_, owner, list)| (owner.clone(), list.clone()))
        })
        .ok()
        .flatten()
}

unsafe extern "C" fn sync_keys(keys: *mut u8, first: *const u64, end: *const u64) {
    let append: unsafe extern "C" fn(*mut u8, *const u64, *const u64) = std::mem::transmute(at(KEYS));
    let making = dm_headers::making();
    // Whatever comes of it, this was the list as it is now: it isn't made again and again for the same
    let nothing = || Some(Order { generation: services::layout_generation(), open: making.as_ref().map_or(0, |m| m.open), ..Default::default() });
    let order = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let n = (end as usize).wrapping_sub(first as usize);
        if !READY.load(Ordering::Acquire) || n % 8 != 0 || n > MAX_DMS * 8 || n == 0 || first.is_null() || !first.is_aligned() {
            return nothing();
        }
        let ids = std::slice::from_raw_parts(first, n / 8);
        // Phoenix only keeps the rows it has: they have to stay what they are
        if making.as_ref().is_some_and(|m| !m.changed) && with(|o| o.is_for(ids)) == Some(true) {
            return None;
        }
        // Before anything is read: what changes meanwhile is a change after this
        let generation = services::layout_generation();
        let keep = making.as_ref().map(|m| |dms: &[u64]| m.keep(dms));
        let mut order = match sections() {
            Some((owner, list)) => Order::from(ids, &owner, &list, keep.as_ref().map(|k| k as _)),
            None => Order::default(),
        };
        order.generation = generation;
        order.open = making.as_ref().map_or(0, |m| m.open);
        let _ = with(|before| dm_headers::made(before, &order));
        Some(order)
    }))
    .unwrap_or_else(|_| nothing());
    let _ = ORDER.try_with(|o| {
        if let (Some(order), Ok(mut ring)) = (order, o.try_borrow_mut()) {
            ring.previous = std::mem::replace(&mut ring.current, order);
        }
    });
    let mut len = 0;
    let rows = shown(first, (end as usize).wrapping_sub(first as usize) / 8, &mut len, |o| &o.rows);
    append(keys, rows, rows.wrapping_add(len));
}

/// `IDS` in the Phoenix that's running, for `visible_ids`
static IDS_AT: AtomicUsize = AtomicUsize::new(0);

/// Before any call goes to `visible_ids` or `visible_dms`
pub(super) fn ready_ids() {
    IDS_AT.store(at(IDS), Ordering::Release);
}

#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn visible_ids() {
    std::arch::naked_asm!(
        "sub rsp, 40",
        "call [rip + {ids}]",
        "mov rcx, rax",
        "lea r8, [rsp + 32]",
        "call {filter}",
        "mov rdx, [rsp + 32]",
        "add rsp, 40",
        "ret",
        ids = sym IDS_AT,
        filter = sym visible,
    )
}

/// Phoenix's function gives a slice back in rax and rdx, as this does
#[cfg(not(windows))]
#[unsafe(naked)]
unsafe extern "C" fn visible_ids() {
    std::arch::naked_asm!(
        "sub rsp, 24",
        "call [rip + {ids}]",
        "mov rdi, rax",
        "mov rsi, rdx",
        "lea rdx, [rsp + 8]",
        "call {filter}",
        "mov rdx, [rsp + 8]",
        "add rsp, 24",
        "ret",
        ids = sym IDS_AT,
        filter = sym visible,
    )
}

#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn visible_dms() {
    std::arch::naked_asm!(
        "sub rsp, 40",
        "call [rip + {ids}]",
        "mov rcx, rax",
        "lea r8, [rsp + 32]",
        "call {filter}",
        "mov rdx, [rsp + 32]",
        "add rsp, 40",
        "ret",
        ids = sym IDS_AT,
        filter = sym only_dms,
    )
}

unsafe extern "C" fn visible(first: *const u64, n: usize, len: *mut usize) -> *const u64 {
    shown(first, n, len, |o| &o.rows)
}

#[cfg(windows)]
unsafe extern "C" fn only_dms(first: *const u64, n: usize, len: *mut usize) -> *const u64 {
    shown(first, n, len, |o| &o.dms)
}

/// Phoenix's own ids, or what Evi made of them. Not another order until the list is made again, whatever
/// plugins did since: Phoenix has its rows' heights and places by this one.
unsafe fn shown(first: *const u64, n: usize, len: *mut usize, which: impl Fn(&Order) -> &Vec<u64>) -> *const u64 {
    len.write(n);
    if !READY.load(Ordering::Acquire) || n == 0 || n > MAX_DMS || first.is_null() || !first.is_aligned() {
        return first;
    }
    let ids = std::slice::from_raw_parts(first, n);
    match with(|o| o.is_for(ids).then(|| (which(o).as_ptr(), which(o).len()))).flatten() {
        Some((at, n)) => {
            len.write(n);
            at
        }
        None => first,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use evi_plugin::extensions::ui::{DmHeader, DmSection};

    const IDS: [u64; 6] = [1, 2, 3, 4, 5, 6];

    pub(crate) fn owner() -> Owner {
        Owner::new("test".into(), 1, std::num::NonZeroU64::MIN)
    }

    fn layout() -> DmList {
        let section = |id: &str, channels: Vec<u64>| DmSection { id: id.into(), name: id.into(), channels, ..Default::default() };
        DmList { sections: vec![section("Now", vec![4, 2, 42]), section("Later", vec![5, 3])], ..Default::default() }
    }

    fn plain(ids: &[u64], list: &DmList) -> Order {
        Order::from(ids, &owner(), list, None)
    }

    pub(crate) fn headed(ids: &[u64], list: &DmList, still: &[u64]) -> Order {
        Order::from(ids, &owner(), list, Some(&|asked: &[u64]| asked.iter().copied().filter(|id| still.contains(id)).collect()))
    }

    #[test]
    fn only_real_ids_exact_row_order_and_source_change() {
        let list = layout();
        let o = plain(&IDS, &list);
        assert_eq!((&o.rows, &o.dms), (&vec![4, 2, 5, 3, 1, 6], &vec![4, 2, 5, 3, 1, 6]));
        assert!(o.is_for(&IDS) && !o.is_for(&[6, 2, 3, 4, 5, 1]));
        for odd in [&[1, 2, 2][..], &[7, 8], &[4, MADE_UP | 2], &[]] {
            assert!(plain(odd, &list).rows.is_empty(), "{odd:?}");
        }
    }

    #[test]
    fn without_headers_nothing_is_ever_hidden() {
        let mut list = layout();
        list.sections[1].recent_first = true;
        list.sections[0].collapsed = true;
        assert_eq!(plain(&IDS, &list).rows, [4, 2, 3, 5, 1, 6]);
    }

    #[test]
    fn headers_stand_above_their_dms_and_phoenixs_title_below_them_all() {
        let o = headed(&IDS, &layout(), &[]);
        let later = made_up("Later");
        assert_eq!(o.rows, [4, 2, later, 5, 3, TITLE, 1, 6]);
        assert_eq!(o.dms, [4, 2, 5, 3, 1, 6]);
        // Three rows of Phoenix's above the DMs, the last its title
        let name = |ix| match o.at(ix, 3) {
            Shown::Head(h) => h.name.to_string(),
            Shown::Title => "title".into(),
            Shown::Phoenixs => "".into(),
        };
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 99].map(name), ["", "", "Now", "", "", "Later", "", "", "title", "", "", ""]);
    }

    #[test]
    fn a_folded_section_shows_what_is_open_or_unread() {
        let mut list = layout();
        list.sections[0].collapsed = true;
        let o = headed(&IDS, &list, &[2, 5]);
        assert_eq!(o.rows, [2, made_up("Later"), 5, 3, TITLE, 1, 6]);
        assert_eq!(o.folded, [4, 2]);
        let first = o.first.unwrap();
        assert_eq!((first.folded, first.count), (true, Some(2)), "how many it has, not how many show");
        // An older plugin folds them all together
        (list.collapsible, list.collapsed) = (true, true);
        assert_eq!(headed(&IDS, &list, &[]).rows, [made_up("Later"), TITLE, 1, 6]);
    }

    #[test]
    fn an_empty_section_shows_when_it_has_a_header() {
        let mut list = layout();
        list.sections[0].channels = vec![42];
        assert_eq!(headed(&IDS, &list, &[]).first.unwrap().name.as_ref(), "Later");
        list.sections[0].header = Some(DmHeader { count: true, menu: vec![] });
        let o = headed(&IDS, &list, &[]);
        assert_eq!((o.first.as_ref().unwrap().name.as_ref(), o.rows), ("Now", vec![made_up("Later"), 5, 3, TITLE, 1, 2, 4, 6]));
        // Every DM can be in one
        let all = DmList { sections: vec![DmSection { channels: IDS.to_vec(), ..list.sections[0].clone() }], ..Default::default() };
        assert_eq!(headed(&IDS, &all, &[]).rows, [1, 2, 3, 4, 5, 6, TITLE]);
    }

    #[test]
    fn made_up_ids_stay_the_same_and_apart() {
        let ids: HashSet<u64> = (0..2000).map(|n| made_up(&format!("cat{n}"))).collect();
        assert_eq!(ids.len(), 2000);
        assert!(ids.iter().all(|id| id & MADE_UP != 0 && *id != TITLE));
        assert_eq!(made_up("cat7"), made_up("cat7"));
    }
}
