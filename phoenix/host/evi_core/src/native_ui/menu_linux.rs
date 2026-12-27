//! Handing menu items over to Phoenix, and taking back those it didn't get (Linux; Windows: menu.rs).
//! On once menus.rs has found what frees an item, and seen it free one of Evi's own.

use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) use crate::phoenix::memory::allocate;

/// The sizes Evi's items are made for: an item's, and its row's in it
pub(crate) const ITEM: usize = 0x220;
pub(crate) const ROW: usize = 0x1f0;

pub(crate) type DropFn = unsafe extern "C" fn(*mut u8);
static DROP: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn frees_with(drop: DropFn) {
    DROP.store(drop as usize, Ordering::Release);
}

pub(crate) fn available() -> bool {
    DROP.load(Ordering::Acquire) != 0 && crate::phoenix::memory::available()
}

/// Frees what `n` items hold, not where they are
pub(crate) unsafe fn drop_items(items: *mut u8, n: usize) {
    let f = DROP.load(Ordering::Acquire);
    if f != 0 {
        let drop = std::mem::transmute::<usize, DropFn>(f);
        (0..n).for_each(|k| drop(items.add(k * ITEM)));
    }
}
