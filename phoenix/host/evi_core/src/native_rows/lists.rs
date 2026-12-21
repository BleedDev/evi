//! Friends and DM name boxes are arena-owned GPUI Divs; keep every child in the same arena.
use super::*;
use crate::{gpui_abi, native_ui::base};
use std::mem::{transmute, MaybeUninit};

pub(super) const FRIEND_SITE: usize = 0x02a8_70f9;
pub(super) const DM_SITE: usize = 0x11de_ac85;
pub(super) const FRIEND_TAG: usize = 0x0cf3_ea70;
pub(super) const DM_TAG: usize = 0x0b1e_4ec0;
pub(super) const NEW: usize = 0x0cfd_50a0;
pub(super) const STYLE: usize = 0x0cfe_9580;
pub(super) const INTO_ANY: usize = 0x0cff_dc80;
pub(super) const PUSH: usize = 0x0cf3_5b10;

const PIN_RECTS: [(u8, u8, u8, u8); 4] = [(4, 2, 8, 2), (5, 4, 6, 5), (3, 9, 10, 2), (7, 11, 2, 4)];

#[repr(C, align(8))]
struct Div([MaybeUninit<u8>; 0x88]);
const _: () = assert!(std::mem::size_of::<Div>() == 0x88);

type Tag = unsafe extern "C" fn(*mut u8, *mut u8, *mut u8) -> *mut u8;
type New = unsafe extern "C" fn(*mut Div) -> *mut Div;
type Style = unsafe extern "C" fn(*mut Div) -> *mut u8;
type Any = unsafe extern "C" fn(*mut u8, *mut Div) -> *mut u8;
type Push = unsafe extern "C" fn(*mut u8, *mut u8);

struct Arena {
    new: New,
    style: Style,
    any: Any,
    push: Push,
}

impl Arena {
    unsafe fn at(img_base: usize) -> Self {
        Self {
            new: transmute::<usize, New>(img_base + NEW),
            style: transmute::<usize, Style>(img_base + STYLE),
            any: transmute::<usize, Any>(img_base + INTO_ANY),
            push: transmute::<usize, Push>(img_base + PUSH),
        }
    }
    unsafe fn child(&self, parent: *mut u8, div: &mut Div) {
        let mut element = MaybeUninit::<[u64; 4]>::uninit();
        let child = (self.any)(element.as_mut_ptr().cast(), div);
        (self.push)(parent, child);
    }
    unsafe fn cell(&self, w: f32, h: f32) -> Div {
        let mut div = Div([MaybeUninit::uninit(); 0x88]);
        (self.new)(&mut div);
        let s = (self.style)(&mut div);
        px(s, 0x1e8, w);
        px(s, 0x1f0, h);
        div
    }
    unsafe fn positioned_box(&self, parent: *mut u8, x: f32, y: f32, w: f32, h: f32, radius: f32, color: [f32; 4]) {
        let mut part = self.cell(w, h);
        let style = (self.style)(&mut part);
        *style.add(0x275) = 1;
        px(style, 0x1c8, y);
        px(style, 0x1e0, x);
        for edge in 0..4 {
            px(style, 0x110 + 8 * edge, radius);
        }
        style.add(0x250).cast::<u32>().write(1);
        style.add(0x254).cast::<[f32; 4]>().write(color);
        self.child(parent, &mut part);
    }
    unsafe fn glyph(&self, parent: *mut u8, tiles: &[tiles::Tile]) {
        if tiles.is_empty() {
            return;
        }
        let mut slot = self.cell(16.0, 16.0);
        let s = (self.style)(&mut slot);
        px(s, 0x1f8, 16.0);
        px(s, 0x230, 3.0);
        for t in tiles {
            self.positioned_box((&mut slot as *mut Div).cast(), t.x.into(), t.y.into(), t.w.into(), t.h.into(), f32::from(t.w.min(t.h)) / 2.0, t.color);
        }
        self.child(parent, &mut slot);
    }
    unsafe fn pin_glyph(&self, parent: *mut u8, rgb: u32) {
        let color = rgb_color(rgb);
        let tiles = PIN_RECTS.map(|(x, y, w, h)| tiles::Tile { x, y, w, h, color });
        self.glyph(parent, &tiles);
    }
}

fn rgb_color(rgb: u32) -> [f32; 4] {
    let [_, r, g, b] = rgb.to_be_bytes();
    gpui_abi::rgb_to_hsla([r, g, b, 255])
}

unsafe fn px(style: *mut u8, at: usize, value: f32) {
    style.add(at).cast::<[u32; 2]>().write([0, value.to_bits()]);
}

/// Absolute guild marker leaves the rail item's measured size and hit area unchanged.
pub(crate) unsafe fn pin(parent: *mut u8, priority: usize, guild: bool) {
    if parent.is_null() || !READY.load(Ordering::Acquire) {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let (arena, rgb) = (Arena::at(base()), pin_color(priority));
        if guild {
            arena.positioned_box(parent, 3.0, 1.0, 8.0, 8.0, 4.0, rgb_color(rgb));
        } else {
            arena.pin_glyph(parent, rgb);
        }
    });
}

unsafe fn name(out: *mut u8, row: *mut u8, tag: *mut u8, key: u64, dm: bool) -> *mut u8 {
    let img_base = base();
    let original: Tag = transmute(img_base + if dm { DM_TAG } else { FRIEND_TAG });
    let result = original(out, row, tag);
    if READY.load(Ordering::Acquire) && !result.is_null() && key != 0 {
        let _ = std::panic::catch_unwind(|| {
            let arena = Arena::at(img_base);
            if dm {
                if let Some(rgb) = crate::native_ui::sidebar::color(key) {
                    arena.pin_glyph(result, rgb);
                }
            }
            let (user, place) = if dm {
                let Some(user) = crate::discord::dm_user(key) else { return };
                (user, Place::DmList)
            } else {
                (key, Place::FriendsList)
            };
            for (_, art) in marks(user, place) {
                arena.glyph(result, art.tiles());
            }
        });
    }
    result
}

pub(super) unsafe extern "C" fn friend(out: *mut u8, row: *mut u8, tag: *mut u8) -> *mut u8 {
    // Output at frame + 0x27c0; friend ID is still live at +0x3988.
    let user = if out.is_null() { 0 } else { out.wrapping_add(0x3988 - 0x27c0).cast::<u64>().read_unaligned() };
    name(out, row, tag, user, false)
}

pub(super) unsafe extern "C" fn dm(out: *mut u8, row: *mut u8, tag: *mut u8, channel: u64) -> *mut u8 {
    name(out, row, tag, channel, true)
}
