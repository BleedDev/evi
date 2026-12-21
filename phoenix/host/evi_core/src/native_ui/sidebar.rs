//! Private Channels, ui/sidebar/dms.rs:744,798,944,951. Only the presentation
//! sites see a permutation. The account model and the bulk-load call at
//! +0x15c1924 still receive exactly Phoenix's own IDs, including folded DMs.
use super::*;
use evi_plugin::extensions::ui::DmList;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

static READY: AtomicBool = AtomicBool::new(false);
pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) || cfg!(test) && crate::host::has("fixture_dm_list")
}
const IDS: usize = 0x08a2_5fab;
const KEYS: usize = 0x0159_522b;
const MAX_DMS: usize = 65_536;
pub(super) fn group() -> Group {
    let mut sites = vec![Site {
        at: 0x015c_16ef,
        target: KEYS,
        adapter: sync_keys as *const (),
    }];
    // Visibility, row lookup, scroll-to-selection, both empty states and
    // the keybind navigation input. All synchronously consume a borrowed slice.
    for at in [0x015c_171b, 0x015c_267a, 0x015c_2763, 0x015c_26f5, 0x015c_2a38, 0x08a2_91a9] {
        sites.push(Site {
            at,
            target: IDS,
            adapter: visible_ids as *const (),
        });
    }
    Group {
        name: "native_dm_list",
        active: &READY,
        sites,
        data: &[],
        evidence: &[
            (0x015a_dc5e, &[0x48, 0x8b, 0x8d, 0xd8, 0x16, 0, 0, 0x48, 0x8b, 0x41, 0x58]),
            (0x088d_ef6b, &[0x48, 0x89, 0x7a, 0x20, 0x48, 0x89, 0x4a, 0x28]),
            (
                0x08a2_6022,
                &[0x48, 0x8b, 0x48, 0x10, 0x48, 0x8b, 0x41, 0x18, 0x48, 0x8b, 0x51, 0x20],
            ),
            (0x015c_16db, &[0xe8, 0xcb, 0x48, 0x46, 7, 0x90, 0x4c, 0x8d, 4, 0xd0]),
            (0x015c_1924, &[0xe8, 0x82, 0x46, 0x46, 7, 0x90, 0x49, 0x89, 0xc7, 0x48, 0x89, 0xd6]),
            (0x0159_5276, &[0x4a, 0x8b, 4, 0xe7, 0x48, 0x89, 0x6c, 0x24, 0x20]),
            (0x015c_2693, &[0x48, 0x8b, 0x14, 0xf0, 0xb8, 1, 0, 0, 0]),
            (0x015c_277c, &[0x4a, 0x3b, 0x34, 0xe8]),
            (
                0x015c_2fe9,
                &[0x48, 0x8b, 0x85, 0xc0, 9, 0, 0, 0x48, 0x8d, 0xd, 0x99, 0xb, 0xcb, 0x12],
            ),
        ],
    }
}

#[derive(Default)]
struct Order {
    generation: u64,
    original: Vec<u64>,
    rows: Vec<u64>,
    labels: HashMap<u64, String>,
    colors: HashMap<u64, u32>,
}
impl Order {
    fn from(ids: &[u64], list: &DmList) -> Self {
        if ids.is_empty() || ids.len() > MAX_DMS || !list.valid() {
            return Self::default();
        }
        let mut available: HashSet<_> = ids.iter().copied().collect();
        if available.len() != ids.len() || available.contains(&0) {
            return Self::default();
        }
        let mut result = Self::default();
        for group in &list.sections {
            let mut pinned: Vec<_> = group.channels.iter().copied().filter(|id| available.remove(id)).collect();
            if pinned.is_empty() {
                continue;
            }
            if group.recent_first {
                let in_group: HashSet<_> = pinned.iter().copied().collect();
                pinned = ids.iter().copied().filter(|id| in_group.contains(id)).collect();
            }
            for &id in &pinned {
                result.colors.insert(id, group.rgb.unwrap_or(0x8995ff));
            }
            // Keep one real channel as the handle for a folded group. No
            // sentinel IDs can escape to navigation, loading or click handlers.
            if group.collapsed || list.collapsible && list.collapsed {
                result.labels.insert(pinned[0], format!("▸ {} ({})", group.name, pinned.len()));
                result.rows.push(pinned[0]);
            } else {
                for &id in &pinned {
                    result.labels.insert(id, format!("◆ {}", group.name));
                }
                result.rows.extend(pinned);
            }
        }
        if result.rows.is_empty() {
            return Self::default();
        }
        result.rows.extend(ids.iter().copied().filter(|id| available.contains(id)));
        result.original.extend_from_slice(ids);
        result
    }
    fn for_source<'a>(&'a self, ids: &'a [u64]) -> &'a [u64] {
        if !self.rows.is_empty() && self.original == ids {
            &self.rows
        } else {
            ids
        }
    }
}
thread_local! {static ORDER:RefCell<Order>=RefCell::default();}

pub(crate) fn color(channel: u64) -> Option<u32> {
    ORDER
        .try_with(|o| {
            let o = o.try_borrow().ok()?;
            if o.generation != crate::plugins::services::layout_generation() || !o.labels.contains_key(&channel) {
                return None;
            }
            o.colors.get(&channel).copied()
        })
        .ok()
        .flatten()
}

pub(crate) fn label(channel: u64) -> Option<String> {
    ORDER
        .try_with(|o| {
            let o = o.try_borrow().ok()?;
            if o.generation != crate::plugins::services::layout_generation() {
                return None;
            }
            o.labels.get(&channel).cloned()
        })
        .ok()
        .flatten()
}

unsafe extern "C" fn sync_keys(keys: *mut u8, first: *const u64, end: *const u64) {
    let append: unsafe extern "C" fn(*mut u8, *const u64, *const u64) = std::mem::transmute(base() + KEYS);
    let order = std::panic::catch_unwind(|| {
        if !READY.load(Ordering::Acquire) {
            return None;
        }
        let n = (end as usize).checked_sub(first as usize)?;
        if n % 8 != 0 || n > MAX_DMS * 8 || n == 0 || first.is_null() || !first.is_aligned() {
            return None;
        }
        let generation = crate::plugins::services::layout_generation();
        let list = crate::plugins::services::sidebar()?;
        let mut order = Order::from(std::slice::from_raw_parts(first, n / 8), &list);
        if generation != crate::plugins::services::layout_generation() {
            return None;
        }
        order.generation = generation;
        Some(order)
    })
    .ok()
    .flatten()
    .unwrap_or_default();
    // The native key collector hashes each u64 into its own Vec. Keep our
    // slice alive across the call, then publish exactly those IDs for drawing.
    if order.rows.is_empty() {
        append(keys, first, end);
    } else {
        let r = order.rows.as_ptr_range();
        append(keys, r.start, r.end);
    }
    let _ = ORDER.try_with(|o| {
        if let Ok(mut slot) = o.try_borrow_mut() {
            *slot = order;
        }
    });
}

// Rust's private slice result comes back in RAX:RDX. Preserve that convention
// explicitly: an extern "C" struct return on Win64 would add an sret pointer.
#[unsafe(naked)]
unsafe extern "C" fn visible_ids() {
    std::arch::naked_asm!(
        "sub rsp, 40",
        "mov rax, [rip + {base}]", "add rax, {ids}", "call rax",
        "mov rcx, rax", "lea r8, [rsp + 32]", "call {filter}",
        "mov rdx, [rsp + 32]", "add rsp, 40", "ret",
        base=sym BASE, ids=const IDS, filter=sym visible,
    )
}
unsafe extern "C" fn visible(first: *const u64, n: usize, len: *mut usize) -> *const u64 {
    len.write(n);
    if !READY.load(Ordering::Acquire) || n == 0 || n > MAX_DMS || first.is_null() || !first.is_aligned() {
        return first;
    }
    // Same UI thread. Only sync_keys replaces the boxes, and none of the
    // checked consumers retains this pointer past the current list operation.
    ORDER
        .try_with(|o| {
            let Ok(o) = o.try_borrow() else { return first };
            if o.rows.is_empty() || o.generation != crate::plugins::services::layout_generation() {
                return first;
            }
            let ids = o.for_source(std::slice::from_raw_parts(first, n));
            len.write(ids.len());
            ids.as_ptr()
        })
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::ui::DmSection;
    fn layout() -> DmList {
        let section = |id: &str, channels: Vec<u64>| DmSection {
            id: id.into(),
            name: id.into(),
            channels,
            collapsed: false,
            recent_first: false,
            rgb: None,
        };
        DmList {
            sections: vec![section("Now", vec![4, 2, 42]), section("Later", vec![5, 3])],
            collapsible: true,
            collapsed: false,
        }
    }
    #[test]
    fn only_real_ids_exact_row_order_and_source_change() {
        let list = layout();
        let source = [1, 2, 3, 4, 5, 6];
        let o = Order::from(&source, &list);
        assert_eq!(o.for_source(&source), [4, 2, 5, 3, 1, 6]);
        let changed = [6, 2, 3, 4, 5, 1];
        assert_eq!(o.for_source(&changed), changed);
        assert_eq!(source, [1, 2, 3, 4, 5, 6]);
        assert!(Order::from(&[1, 2, 2], &list).rows.is_empty());
        assert!(Order::from(&[7, 8], &list).rows.is_empty());
    }
    #[test]
    fn folded_groups_retain_an_openable_row_and_recent_order() {
        let mut list = layout();
        list.sections[1].recent_first = true;
        list.sections[0].collapsed = true;
        let o = Order::from(&[1, 2, 3, 4, 5], &list);
        assert_eq!(o.rows, [4, 3, 5, 1]);
        assert_eq!(o.labels[&4], "▸ Now (2)");
        list.collapsed = true;
        assert_eq!(Order::from(&[1, 2, 3, 4, 5], &list).rows, [4, 3, 1]);
    }
}
