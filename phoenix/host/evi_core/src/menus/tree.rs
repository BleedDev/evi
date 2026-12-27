//! Each native menu owns an immutable binding. The outer Rc and its drop glue match Phoenix,
//! while the boxed binding and strings stay in this DLL. No plugin fn pointer outlives registration.
use super::*;
use crate::gpui_abi::{self, DynVt, OwnedRc};
use std::{panic::catch_unwind, sync::OnceLock};

pub(super) fn ready(m: &Make, size: usize) -> bool {
    native::available() && size == native::ITEM && m.row_size == native::ROW && m.row_at == 0x20
}

/// Tries Phoenix's way of freeing an item on two of Evi's own, one of them with a submenu. Until it
/// has freed both, plugins only get plain items
#[cfg(target_os = "linux")]
pub(super) unsafe fn prepare(img: &Image, m: &Make, size: usize) {
    static FREED: AtomicUsize = AtomicUsize::new(0);
    struct Tried;
    impl Drop for Tried {
        fn drop(&mut self) {
            FREED.fetch_add(1, Ordering::Relaxed);
        }
    }
    let try_it = || {
        if size != native::ITEM || m.row_size != native::ROW || m.row_at != 0x20 {
            return Err(format!("items have {size:#x} bytes"));
        }
        if !places::opens_submenus(img) {
            return Err("submenus aren't opened as Evi's are made for".into());
        }
        let drop = std::mem::transmute::<usize, native::DropFn>(places::find_drop(img, size)?);
        static TABLE: OnceLock<DynVt> = OnceLock::new();
        let never = drop_noop as *const () as usize;
        let table = TABLE.get_or_init(|| gpui_abi::make_vtable::<Tried>(never, never)) as *const DynVt as usize;
        for branch in [false, true] {
            let owner = OwnedRc::new(Tried).ok_or("Phoenix's allocator isn't known")?;
            let mut item = make(m, size, "evi-calib-l", "evi-calib-i", Some("evi-calib-s"), false, None, false, owner.as_ptr() as usize, table);
            finish(&mut item, branch);
            let _ = owner.into_raw();
            drop(item.as_mut_ptr().cast());
        }
        match FREED.load(Ordering::Relaxed) {
            2 => Ok(drop),
            n => Err(format!("Phoenix freed {n} of Evi's 2")),
        }
    };
    match try_it() {
        Ok(drop) => {
            native::frees_with(drop);
            log(&format!("menus: items and submenus of Evi's own are freed by Phoenix at {:#x}", drop as usize - img.base));
        }
        Err(e) => log(&format!("menus: plugins' submenus are off on this Phoenix: {e}")),
    }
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
    /// Phoenix's id for the row. An open menu is rebuilt over and over and Phoenix finds the
    /// selected row, its submenu and its action by id, so it has to be the same in every build:
    /// with a new one the selection jumps to the menu's first item and the row can't be used.
    row: String,
    plugin: String,
    target: String,
    entry: Entry,
    account: u64,
    revision: u64,
}

fn current_binding() -> Option<(u64, u64)> {
    let revision = crate::discord::revision();
    if revision % 2 != 0 {
        return None;
    }
    let account = crate::discord::confirmed()?;
    (crate::discord::revision() == revision).then_some((account, revision))
}

fn binding_matches(account: u64, revision: u64) -> bool {
    account != 0
        && revision % 2 == 0
        && crate::discord::confirmed() == Some(account)
        && crate::discord::revision() == revision
}

// Handler 1 is Fn(&mut Window, &mut App) (paths +0x681247f / +0x8c8766c -> +0xa0ebe56):
// no mutable workspace borrow, so validated destinations can open synchronously.
unsafe extern "C" fn press(data: *const *const Binding, _window: usize, app: usize) {
    let _ = catch_unwind(|| {
        if data.is_null() || (*data).is_null() {
            return;
        }
        let binding = &**data;
        if binding.entry.disabled || !binding.entry.children.is_empty() || !binding_matches(binding.account, binding.revision) {
            return;
        }
        if let Some(dest) = binding.entry.destination {
            crate::native_ui::navigation::open(app, dest);
            return;
        }
        let job = binding.clone();
        let _ = std::thread::Builder::new().name("Phoenix menu".into()).spawn(move || {
            if binding_matches(job.account, job.revision) {
                crate::plugins::menu_pressed(&job.plugin, &job.entry.id, &job.target);
            }
        });
    });
}

unsafe extern "C" fn press_once(data: *mut *mut Binding, window: usize, app: usize) {
    let _ = catch_unwind(|| {
        press(data as *const *const Binding, window, app);
        gpui_abi::drop_boxed(data);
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
        Self { cap: 0, ptr: std::ptr::NonNull::<u64>::dangling().as_ptr().cast(), len: 0 }
    }
}

/// Submenus are synchronous: every child already has a validated identity and label.
unsafe extern "C" fn children(out: *mut Rows, data: *const *const Binding, _app: usize) -> *mut Rows {
    out.write(Rows::empty());
    let _ = catch_unwind(|| {
        if data.is_null() || (*data).is_null() {
            return None;
        }
        let binding = &**data;
        let m = MAKE.get()?;
        if !binding_matches(binding.account, binding.revision) {
            return None;
        }
        let rows = &binding.entry.children;
        if rows.is_empty() || rows.len() > 64 {
            return None;
        }
        let ptr = native::allocate(native::ITEM * rows.len());
        if ptr.is_null() {
            return None;
        }
        (*out).cap = rows.len();
        (*out).ptr = ptr;
        for (k, row) in rows.iter().enumerate() {
            let child = Binding {
                row: child_id(&binding.row, k),
                plugin: binding.plugin.clone(),
                target: binding.target.clone(),
                entry: row.clone(),
                account: binding.account,
                revision: binding.revision,
            };
            let Some(v) = owned(m, child) else { continue };
            std::ptr::copy_nonoverlapping(v.as_ptr().cast::<u8>(), ptr.add((*out).len * native::ITEM), native::ITEM);
            (*out).len += 1;
        }
        Some(())
    });
    out
}

unsafe extern "C" fn children_once(out: *mut Rows, data: *mut *mut Binding, app: usize) -> *mut Rows {
    let out = children(out, data as *const *const Binding, app);
    gpui_abi::drop_boxed(data);
    out
}

fn table(branch: bool) -> usize {
    static BRANCH: OnceLock<DynVt> = OnceLock::new();
    static ACTION: OnceLock<DynVt> = OnceLock::new();
    let vt = if branch { &BRANCH } else { &ACTION };
    vt.get_or_init(|| {
        if branch {
            gpui_abi::make_vtable::<Binding>(children_once as *const () as usize, children as *const () as usize)
        } else {
            gpui_abi::make_vtable::<Binding>(press_once as *const () as usize, press as *const () as usize)
        }
    }) as *const DynVt as usize
}

/// `MenuItem::Submenu`: no-workspace builder (tag 1), None click action (tag 2), then MenuRow.
fn branch_layout(item: &mut [u64]) {
    item.copy_within(4..4 + native::ROW / 8, 6);
    item[0] = 1;
    item[1] = item[2];
    item[2] = item[3];
    item[3] = 2;
    item[4] = 0;
    item[5] = 0;
}

/// What `make` made, for an owned binding: a submenu, or an action whose handler takes no workspace
fn finish(item: &mut [u64], branch: bool) {
    if branch {
        branch_layout(item);
    } else {
        item[1] = 1;
    }
}

unsafe fn owned(m: &Make, binding: Binding) -> Option<Vec<u64>> {
    if binding.entry.separator {
        let mut line = vec![0; native::ITEM / 8];
        line[0] = 4;
        return Some(line);
    }
    let branch = !binding.entry.children.is_empty();
    let owner = OwnedRc::new(binding)?;
    let Binding { entry, row, .. } = owner.data();
    let mut item = make(
        m,
        native::ITEM,
        &entry.label,
        row,
        entry.subtext.as_deref(),
        entry.danger,
        entry.checked.filter(|_| crate::host::has("checks")),
        entry.disabled,
        owner.as_ptr() as usize,
        table(branch),
    );
    finish(&mut item, branch);
    let _ = owner.into_raw();
    Some(item)
}

/// A row's id: its plugin and its place among that plugin's rows, not the item's own id, which
/// names one build of the menu.
fn row_id(plugin: &str, n: usize) -> String {
    format!("evi:{plugin}:{n}")
}

fn child_id(parent: &str, k: usize) -> String {
    format!("{parent}.{k}")
}

/// `n`: the row's place among its plugin's rows
pub(super) unsafe fn build(m: &Make, plugin: String, n: usize, entry: Entry, target: String) -> Option<Vec<u64>> {
    let (account, revision) = current_binding()?;
    owned(m, Binding { row: row_id(&plugin, n), plugin, target, entry, account, revision })
}

/// A menu of Evi's own, for Phoenix to show: (capacity, items, how many), as its `Vec<MenuItem>`
pub(crate) unsafe fn menu(plugin: &str, entries: Vec<Entry>) -> Option<[usize; 3]> {
    let m = MAKE.get().filter(|m| ready(m, ITEM.load(Ordering::Relaxed)))?;
    let items: Vec<_> = entries.into_iter().enumerate().filter_map(|(n, e)| build(m, plugin.to_owned(), n, e, String::new())).collect();
    let ptr = native::allocate(native::ITEM * items.len().max(1));
    if items.is_empty() || ptr.is_null() {
        release(&items);
        return None;
    }
    for (k, item) in items.iter().enumerate() {
        std::ptr::copy_nonoverlapping(item.as_ptr().cast::<u8>(), ptr.add(k * native::ITEM), native::ITEM);
    }
    Some([items.len(), ptr as usize, items.len()])
}

/// Whether Evi can make a menu of its own
pub(crate) fn can_make() -> bool {
    MAKE.get().is_some_and(|m| ready(m, ITEM.load(Ordering::Relaxed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpui_abi::RcOwner;
    use std::mem::size_of;

    #[test]
    fn row_ids_are_the_same_in_every_build() {
        let menu = || {
            let a = row_id("redactor-plus", 0);
            [child_id(&a, 0), child_id(&a, 1), a, row_id("redactor-plus", 1), row_id("message-logger-plus", 0)]
        };
        assert_eq!(menu(), menu());
        let ids = menu();
        assert!(ids.iter().all(|i| i.starts_with("evi:")));
        assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), ids.len());
    }

    #[test]
    fn submenu_owns_the_same_row_and_a_single_builder() {
        assert_eq!(size_of::<RcOwner<Binding>>(), 24);
        assert_eq!(size_of::<Rows>(), 24);
        assert_ne!(table(true), table(false));
        let mut item: Vec<u64> = (0..native::ITEM as u64 / 8).collect();
        let original = item.clone();
        branch_layout(&mut item);
        assert_eq!(item[..6], [1, 2, 3, 2, 0, 0]);
        assert_eq!(item[6..], original[4..4 + native::ROW / 8]);
    }

    /// Stand-ins for Phoenix's functions, that put things where 2.0.102204's do
    #[cfg(target_os = "linux")]
    mod phoenix {
        use super::*;

        pub(super) const LABEL: usize = 0x20 + 0x90;

        unsafe extern "C" fn row_new(out: *mut u8, label: *const u8, tick_box: u8, ticked: u8) -> *mut u8 {
            out.write_bytes(0, native::ROW);
            out.add(0x90).copy_from_nonoverlapping(label, 24);
            out.add(0x1e0).cast::<[u8; 2]>().write([tick_box, ticked]);
            out
        }
        unsafe extern "C" fn with_id(out: *mut u8, item: *mut u8, id: *const u8, len: usize) -> *mut u8 {
            out.copy_from_nonoverlapping(item, native::ITEM);
            crate::phoenix::memory::smol(out.add(0x20 + 0xa8), std::str::from_utf8(std::slice::from_raw_parts(id, len)).unwrap());
            out
        }
        unsafe extern "C" fn with_sub(out: *mut u8, item: *mut u8, text: *const u8) -> *mut u8 {
            out.copy_from_nonoverlapping(item, native::ITEM);
            out.add(0x20 + 0xf0).copy_from_nonoverlapping(text, 24);
            out
        }
        unsafe extern "C" fn tone(out: *mut u8, item: *mut u8, tone: u8) -> *mut u8 {
            out.copy_from_nonoverlapping(item, native::ITEM);
            *out.add(0x20 + 0x1ee) = tone;
            out
        }
        /// Its Rc: an action's is after the kind of its handler, a submenu's after the kind of its builder
        unsafe extern "C" fn free(item: *mut u8) {
            let item = item.cast::<usize>();
            let (rc, vt) = if *item == 2 { (*item.add(2), *item.add(3)) } else { (*item.add(1), *item.add(2)) };
            let rc = rc as *mut usize;
            *rc -= 1;
            assert_eq!(*rc, 0, "one owner");
            std::mem::transmute::<usize, unsafe extern "C" fn(*mut usize)>(*(vt as *const usize))(rc.add(2));
            crate::phoenix::memory::release(rc.cast(), 24, 8);
            FREED.fetch_add(1, Ordering::Relaxed);
        }
        pub(super) static FREED: AtomicUsize = AtomicUsize::new(0);

        pub(super) fn make() -> &'static Make {
            crate::phoenix::memory::for_tests();
            native::frees_with(free);
            ITEM.store(native::ITEM, Ordering::Relaxed);
            let [row_new, with_id, with_sub, tone] = [row_new as *const (), with_id as *const (), with_sub as *const (), tone as *const ()].map(|f| f as usize);
            MAKE.get_or_init(|| Make { row_new, with_id, with_sub, tone, enabled: None, row_at: 0x20, row_size: native::ROW, label: 0x90, id: 0xa8, sub: 0xf0 })
        }
    }

    /// As Phoenix opens a submenu (Linux 2.0.102204, 0x11bb06d1), and frees its items and itself
    #[test]
    #[cfg(target_os = "linux")]
    fn a_submenu_opens_and_is_freed() {
        use evi_plugin::MenuItem;
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        crate::discord::fixture_accounts();
        let m = phoenix::make();
        let long = "A label that's longer than fits in itself";
        let children = vec![MenuItem::new("a", "One").into(), MenuItem::new("b", long).danger().into()];
        unsafe {
            let mut item = build(m, "plugin".into(), 0, Entry::group(MenuItem::new("more", "More"), children), "message".into()).unwrap();
            let [kind, rc, vt, click] = [0, 1, 2, 3].map(|k| item[k] as usize);
            assert_eq!((kind, click), (1, 2));
            let mut out = Rows::empty();
            let open: unsafe extern "C" fn(*mut Rows, usize, usize) -> *mut Rows = std::mem::transmute(*(vt as *const usize).add(5));
            open(&mut out, rc + 16, 0);
            assert_eq!((out.cap, out.len), (2, 2));
            for (k, label) in ["One", long].into_iter().enumerate() {
                let row = out.ptr.add(k * native::ITEM);
                assert_eq!((rd::<u64>(row, 0), rd::<u64>(row, 8)), (2, 1));
                assert_eq!(read_smol(row.add(phoenix::LABEL), 100).as_deref(), Some(label));
                assert_eq!(read_smol(row.add(0x20 + 0xa8), 100), Some(child_id("evi:plugin:0", k)));
                assert_eq!(*row.add(0x20 + 0x1ee), if k == 1 { RED } else { 0 });
            }
            let before = phoenix::FREED.load(Ordering::Relaxed);
            native::drop_items(out.ptr, out.len);
            native::drop_items(item.as_mut_ptr().cast(), 1);
            assert_eq!(phoenix::FREED.load(Ordering::Relaxed) - before, 3);
            crate::phoenix::memory::release(out.ptr, out.cap * native::ITEM, 8);
        }
        // Another account: nothing of the one before opens
        crate::pages::fixture_panel(None, None);
        assert!(unsafe { build(m, "plugin".into(), 0, MenuItem::new("a", "One").into(), "message".into()) }.is_none());
    }
}
