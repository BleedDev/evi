//! The Friends and DM name boxes are arena-owned GPUI Divs, not the retained
//! tree used by chat. Keep every child in the same arena as the name.
use super::*;
use std::mem::{transmute, MaybeUninit};

pub(super) const FRIEND_SITE: u32 = 0x02a8_70f9;
pub(super) const DM_SITE: u32 = 0x11de_ac85;
const FRIEND_TAG: u32 = 0x0cf3_ea70;
const DM_TAG: u32 = 0x0b1e_4ec0;
const NEW: u32 = 0x0cfd_50a0;
const STYLE: u32 = 0x0cfe_9580;
const INTO_ANY: u32 = 0x0cff_dc80;
const PUSH: u32 = 0x0cf3_5b10;

pub(super) const LAYOUT: &[(u32, &[u8], &str)] = &[
    (
        0x02a7_aa8a,
        &[0x49, 0x8b, 0x46, 0x70, 0x49, 0x8b, 0x56, 0x10],
        "friend user",
    ),
    (
        0x02a7_aac6,
        &[0x48, 0x89, 0x85, 0x88, 0x39, 0, 0],
        "friend user slot",
    ),
    (
        0x02a8_70e4,
        &[
            0x48, 0x8d, 0x8d, 0xc0, 0x27, 0, 0, 0x48, 0x8d, 0x95, 0xb0, 0x1e, 0, 0,
        ],
        "friend name box",
    ),
    (
        FRIEND_SITE,
        &[0xe8, 0x72, 0x79, 0x4b, 0x0a, 0x90],
        "friend tag",
    ),
    (
        FRIEND_TAG,
        &[
            0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30,
        ],
        "friend tag builder",
    ),
    (
        0x015a_dc65,
        &[0x48, 0x8b, 0x41, 0x58, 0x48, 0x89, 0x85, 0x20, 0x17, 0, 0],
        "DM channel",
    ),
    (
        0x015b_22d2,
        &[0x48, 0x8b, 0x95, 0x20, 0x17, 0, 0],
        "DM channel argument",
    ),
    (
        0x015b_231e,
        &[0xe8, 0x2f, 0x83, 0x83, 0x10],
        "DM name builder",
    ),
    (
        0x11de_a686,
        &[0x48, 0x89, 0xd7, 0x48, 0x89, 0xce],
        "DM channel register",
    ),
    (
        0x11de_ac73,
        &[0x48, 0x8d, 0x8d, 0x88, 5, 0, 0, 0x48, 0x8d, 0x55, 0xb0],
        "DM name box",
    ),
    (DM_SITE, &[0xe8, 0x36, 0xa2, 0x3f, 0xf9, 0x90], "DM tag"),
    (
        DM_TAG,
        &[0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xc8, 0, 0, 0],
        "DM tag builder",
    ),
    (
        NEW,
        &[0x55, 0x56, 0x57, 0x48, 0x81, 0xec, 0x40, 5, 0, 0],
        "arena div",
    ),
    (
        STYLE,
        &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 1, 0x48, 0x85, 0xc0],
        "div style",
    ),
    (
        STYLE + 0x12,
        &[0x48, 0x8b, 0x41, 8, 0x48, 0x8b, 0x80, 0x48, 4, 0, 0],
        "style refinement",
    ),
    (
        0x0cff_ade5,
        &[0xc7, 0x80, 0x10, 1, 0, 0, 2, 0, 0, 0],
        "border widths",
    ),
    (
        0x0cff_aea3,
        &[0xc7, 0x80, 0xe8, 1, 0, 0, 0xfe, 0xff, 0xff, 0xff],
        "arena width",
    ),
    (
        0x0cff_af1a,
        &[0xc7, 0x80, 0x50, 2, 0, 0, 0, 0, 0, 0],
        "border color",
    ),
    (
        0x0cff_af45,
        &[0xc7, 0x80, 0x72, 2, 0, 0, 2, 2, 2, 2],
        "position",
    ),
    (INTO_ANY, &[0xe9, 0x6b, 5, 0xea, 0xff], "arena element"),
    (
        0x0ce9_e1f0,
        &[0x55, 0x56, 0x53, 0x48, 0x81, 0xec, 0x70, 1, 0, 0],
        "arena conversion",
    ),
    (
        PUSH,
        &[0x48, 0x83, 0xc1, 0x40, 0xe9, 0x97, 0x39, 0, 0],
        "arena children",
    ),
];

// Phoenix moves these values, including their uninitialized padding. No Rust
// references to a row, its children or its style may escape the builder.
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
    unsafe fn at(base: usize) -> Self {
        Self {
            new: transmute::<usize, New>(base + NEW as usize),
            style: transmute::<usize, Style>(base + STYLE as usize),
            any: transmute::<usize, Any>(base + INTO_ANY as usize),
            push: transmute::<usize, Push>(base + PUSH as usize),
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
    unsafe fn glyph(&self, parent: *mut u8, tiles: &[tiles::Tile]) {
        if tiles.is_empty() {
            return;
        }
        let mut slot = self.cell(16., 16.);
        let s = (self.style)(&mut slot);
        px(s, 0x1f8, 16.);
        px(s, 0x230, 3.);
        for tile in tiles {
            let mut part = self.cell(tile.w.into(), tile.h.into());
            let style = (self.style)(&mut part);
            *style.add(0x275) = 1;
            px(style, 0x1c8, tile.y.into());
            px(style, 0x1e0, tile.x.into());
            for edge in 0..4 {
                px(style, 0x110 + 8 * edge, f32::from(tile.w.min(tile.h)) / 2.);
            }
            style.add(0x250).cast::<u32>().write(1);
            style.add(0x254).cast::<[f32; 4]>().write(tile.color);
            self.child((&mut slot as *mut Div).cast(), &mut part);
        }
        self.child(parent, &mut slot);
    }
}
unsafe fn px(style: *mut u8, at: usize, value: f32) {
    style.add(at).cast::<[u32; 2]>().write([0, value.to_bits()]);
}

/// Absolute guild marker leaves the rail item's measured size and hit area unchanged.
pub(crate) unsafe fn pin(parent:*mut u8,priority:usize,guild:bool){
    if parent.is_null() || !READY.load(Ordering::Acquire) { return; }
    let arena=Arena::at(BASE.load(Ordering::Acquire));
    let [_,r,g,b]=pin_color(priority).to_be_bytes();
    let color=tiles::hsla([r,g,b,255]);
    if guild {
        let mut dot=arena.cell(8.,8.);
        let style=(arena.style)(&mut dot);
        *style.add(0x275)=1;
        px(style,0x1c8,1.);
        px(style,0x1e0,3.);
        for edge in 0..4 {px(style,0x110+8*edge,4.);}
        style.add(0x250).cast::<u32>().write(1);
        style.add(0x254).cast::<[f32;4]>().write(color);
        arena.child(parent,&mut dot);
    } else {
        let pin=[(4,2,8,2),(5,4,6,5),(3,9,10,2),(7,11,2,4)].map(|(x,y,w,h)|tiles::Tile{x,y,w,h,color});
        arena.glyph(parent,&pin);
    }
}

unsafe fn name(out: *mut u8, row: *mut u8, tag: *mut u8, key: u64, dm: bool) -> *mut u8 {
    let base = BASE.load(Ordering::Acquire);
    let original: Tag = transmute(base + if dm { DM_TAG } else { FRIEND_TAG } as usize);
    let result = original(out, row, tag);
    if READY.load(Ordering::Acquire) && !result.is_null() {
        let _ = std::panic::catch_unwind(|| {
            let arena = Arena::at(base);
            if dm {
                if let Some(rgb) = crate::native_ui::sidebar::color(key) {
                    let [_,r,g,b]=rgb.to_be_bytes();
                    let color=tiles::hsla([r,g,b,255]);
                    let pin=[(4,2,8,2),(5,4,6,5),(3,9,10,2),(7,11,2,4)].map(|(x,y,w,h)|tiles::Tile{x,y,w,h,color});
                    arena.glyph(result,&pin);
                }
            }
            let (user, place) = if dm {
                let Some(user) = crate::discord::dm_user(key) else {
                    return;
                };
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
    // The output starts at frame + 0x27c0. The ID used for friend-row-item
    // and friend-row-extras is still live at +0x3988 when the tag is added.
    let user = out
        .wrapping_add(0x3988 - 0x27c0)
        .cast::<u64>()
        .read_unaligned();
    name(out, row, tag, user, false)
}
pub(super) unsafe extern "C" fn dm(
    out: *mut u8,
    row: *mut u8,
    tag: *mut u8,
    channel: u64,
) -> *mut u8 {
    name(out, row, tag, channel, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_sites_call_the_expected_builders() {
        for (site, builder) in [(DM_SITE, DM_TAG), (FRIEND_SITE, FRIEND_TAG)] {
            let (_, bytes, _) = LAYOUT.iter().find(|(rva, ..)| *rva == site).unwrap();
            assert_eq!(bytes[0], 0xe8);
            let distance = i32::from_le_bytes(bytes[1..5].try_into().unwrap());
            assert_eq!((site + 5).checked_add_signed(distance), Some(builder));
        }
    }
}
