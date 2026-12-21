//! Each native menu owns an immutable binding. The outer Rc and its drop
//! glue match Phoenix, while the boxed binding and strings stay in this DLL.
//! No plugin function pointer outlives its registration.
use super::*;
use evi_plugin::MenuItem;
use std::{mem::size_of, ops::Deref, panic::catch_unwind};

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) item: MenuItem,
    pub(crate) children: Vec<Entry>,
    pub(crate) navigation: bool,
}
impl From<MenuItem> for Entry {
    fn from(item: MenuItem) -> Self {
        Self {
            item,
            children: Vec::new(),
            navigation: false,
        }
    }
}
impl Deref for Entry {
    type Target = MenuItem;
    fn deref(&self) -> &MenuItem {
        &self.item
    }
}
impl Entry {
    pub(crate) fn group(item: MenuItem, children: Vec<Entry>) -> Self {
        Self {
            item,
            children,
            navigation: false,
        }
    }
}

pub(super) fn ready(m: &Make, size: usize) -> bool {
    native::available() && size == native::ITEM && m.row_size == native::ROW && m.row_at == 0x20
}

pub(super) unsafe fn release(more: &[Vec<u64>]) {
    if MAKE.get().is_some_and(|m| ready(m, ITEM.load(Ordering::Relaxed))) {
        for it in more {
            native::drop_items(it.as_ptr().cast_mut().cast(), 1);
        }
    }
}

#[derive(Clone)]
struct Binding {
    plugin: String,
    target: String,
    entry: Entry,
    account: Option<u64>,
}
#[repr(C)]
struct Owner {
    strong: usize,
    weak: usize,
    data: *mut Binding,
}

unsafe extern "C" fn release_binding(data: *mut *mut Binding) {
    drop(Box::from_raw(*data));
}
// Handler 1 is Fn(&mut Window, &mut App). Compare the call paths in
// +0x681247f and +0x8c8766c, both reaching +0xa0ebe56. It has no mutable
// workspace borrow, so it can hand a route back to Phoenix synchronously.
unsafe extern "C" fn press(data: *const *const Binding, _window: usize, app: usize) {
    let _ = catch_unwind(|| {
        let binding = &**data;
        if !binding.entry.children.is_empty() || binding.account != crate::discord::confirmed() {
            return;
        }
        if binding.entry.navigation {
            if let Some(destination) = crate::plugins::services::navigation(&binding.plugin, &binding.entry.id, &binding.target) {
                if binding.account == crate::discord::confirmed() {
                    crate::native_ui::navigation::open(app, destination);
                }
            }
            return;
        }
        let job = binding.clone();
        let _ = std::thread::Builder::new().name("Phoenix menu".into()).spawn(move || {
            if job.account == crate::discord::confirmed() {
                crate::plugins::menu_pressed(&job.plugin, &job.entry.id, &job.target);
            }
        });
    });
}

#[repr(C)]
struct Rows {
    cap: usize,
    ptr: *mut u8,
    len: usize,
}
impl Rows {
    fn empty() -> Self {
        Self {
            cap: 0,
            ptr: std::ptr::NonNull::<u64>::dangling().as_ptr().cast(),
            len: 0,
        }
    }
}
/// The submenu is synchronous. Every child already has a validated identity
/// and label, so hovering it cannot load data or call a plugin.
unsafe extern "C" fn children(out: *mut Rows, data: *const *const Binding, _app: usize) -> *mut Rows {
    out.write(Rows::empty());
    let result = catch_unwind(|| {
        let binding = &**data;
        let m = MAKE.get()?;
        if binding.account != crate::discord::confirmed() {
            return None;
        }
        let rows = &binding.entry.children;
        if rows.is_empty() || rows.len() > 32 {
            return None;
        }
        let ptr = native::allocate(native::ITEM * rows.len());
        if ptr.is_null() {
            return None;
        }
        (*out).cap = rows.len();
        (*out).ptr = ptr;
        for row in rows {
            let Some(v) = owned(
                m,
                Binding {
                    plugin: binding.plugin.clone(),
                    target: binding.target.clone(),
                    entry: row.clone(),
                    account: binding.account,
                },
            ) else {
                continue;
            };
            std::ptr::copy_nonoverlapping(v.as_ptr().cast::<u8>(), ptr.add((*out).len * native::ITEM), native::ITEM);
            (*out).len += 1;
        }
        Some(())
    });
    // A partially constructed Vec still has a correct length and capacity.
    let _ = result;
    out
}

fn table(branch: bool) -> usize {
    static BRANCH: std::sync::OnceLock<DynVt> = std::sync::OnceLock::new();
    static ACTION: std::sync::OnceLock<DynVt> = std::sync::OnceLock::new();
    let vt = if branch { &BRANCH } else { &ACTION };
    vt.get_or_init(|| {
        let call = if branch { children as *const () } else { press as *const () } as usize;
        DynVt([release_binding as *const () as usize, 8, 8, call, call, call])
    }) as *const DynVt as usize
}

/// `MenuItem::Submenu` starts with the no-workspace builder (tag 1),
/// a None for the optional click action (tag 2), then the same MenuRow.
fn branch_layout(item: &mut [u64]) {
    item.copy_within(4..4 + native::ROW / 8, 6);
    item[0] = 1;
    item[1] = item[2];
    item[2] = item[3];
    item[3] = 2;
    item[4] = 0;
    item[5] = 0;
}

unsafe fn owned(m: &Make, binding: Binding) -> Option<Vec<u64>> {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let branch = !binding.entry.children.is_empty();
    let handle = native::allocate(size_of::<Owner>()).cast::<Owner>();
    if handle.is_null() {
        return None;
    }
    let data = Box::into_raw(Box::new(binding));
    handle.write(Owner { strong: 1, weak: 1, data });
    let entry = &(*data).entry;
    let id = format!("evi:{:x}", NEXT.fetch_add(1, Ordering::Relaxed));
    let mut item = make(
        m,
        native::ITEM,
        &entry.label,
        &id,
        entry.subtext.as_deref(),
        entry.danger,
        entry.checked.filter(|_| crate::host::has("checks")),
        handle as usize,
        table(branch),
    );
    if branch {
        branch_layout(&mut item);
    } else {
        item[1] = 1;
    }
    Some(item)
}
pub(super) unsafe fn build(m: &Make, plugin: String, entry: Entry, target: String) -> Option<Vec<u64>> {
    owned(
        m,
        Binding {
            plugin,
            target,
            entry,
            account: crate::discord::confirmed(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn submenu_owns_the_same_row_and_a_single_builder() {
        assert_eq!(size_of::<Owner>(), 24);
        assert_eq!(size_of::<Rows>(), 24);
        assert_ne!(table(true), table(false));
        let mut item: Vec<u64> = (0..native::ITEM as u64 / 8).collect();
        let original = item.clone();
        branch_layout(&mut item);
        assert_eq!(item[..6], [1, 2, 3, 2, 0, 0]);
        assert_eq!(item[6..], original[4..4 + native::ROW / 8]);
    }
}
