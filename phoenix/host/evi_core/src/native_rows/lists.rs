//! Arena-owned GPUI Div and Img helpers shared by Friends/DM lists and the native channel toolbar.
use super::*;
use crate::{gpui_abi, native_ui::at};
use std::mem::{transmute, MaybeUninit};

#[cfg(windows)]
pub(super) const FRIEND_SITE: usize = 0x02a8_70f9;
#[cfg(windows)]
pub(super) const DM_SITE: usize = 0x11de_ac85;
pub(super) const FRIEND_TAG: usize = 0x0cf3_ea70;
pub(super) const DM_TAG: usize = 0x0b1e_4ec0;
pub(crate) const NEW: usize = 0x0cfd_50a0;
pub(crate) const STYLE: usize = 0x0cfe_9580;
pub(crate) const INTO_ANY: usize = 0x0cff_dc80;
pub(crate) const PUSH: usize = 0x0cf3_5b10;
#[cfg(windows)]
pub(crate) const SHARED_STR_NEW: usize = 0x0dce_5663;
pub(crate) const IMG_NEW: usize = 0x0dcb_37a0;
pub(crate) const IMG_SIZE_FULL: usize = 0x0b52_4090;
pub(crate) const IMG_INTO_ANY: usize = 0x0d26_0f52;
/// Where one function of Phoenix's calls the three of them, one after the other, for one image
#[cfg(windows)]
pub(super) const IMG_NEW_CALL: usize = 0x0aa1_096f;
#[cfg(windows)]
pub(super) const IMG_SIZE_FULL_CALL: usize = 0x0aa1_0998;
#[cfg(windows)]
pub(super) const IMG_INTO_ANY_CALL: usize = 0x0aa1_09a9;

#[repr(C, align(8))]
pub(crate) struct Div([MaybeUninit<u8>; 0x88]);
const _: () = assert!(std::mem::size_of::<Div>() == 0x88);

#[repr(C, align(8))]
struct ImageSource {
    tag: u64,
    uri: [MaybeUninit<u8>; 24],
}
const _: () = assert!(std::mem::size_of::<ImageSource>() == 0x20);

#[repr(C, align(8))]
struct Img([MaybeUninit<u8>; 0x568]);
const _: () = assert!(std::mem::size_of::<Img>() == 0x568);

type Tag = unsafe extern "C" fn(*mut u8, *mut u8, *mut u8) -> *mut u8;
type New = unsafe extern "C" fn(*mut Div) -> *mut Div;
type Style = unsafe extern "C" fn(*mut Div) -> *mut u8;
type AnyDiv = unsafe extern "C" fn(*mut u8, *mut Div) -> *mut u8;
type Push = unsafe extern "C" fn(*mut u8, *mut u8);
type SharedStrNew = unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8;
type ImgNew = unsafe extern "C" fn(*mut Img, *const ImageSource) -> *mut Img;
type ImgSizeFull = unsafe extern "C" fn(*mut Img, *const Img) -> *mut Img;
type ImgIntoAny = unsafe extern "C" fn(*mut u8, *mut Img) -> *mut u8;

/// As Phoenix's, by Evi (phoenix/memory.rs)
#[cfg(not(windows))]
unsafe extern "C" fn shared_str(out: *mut u8, text: *const u8, len: usize) -> *mut u8 {
    gpui_abi::memory::smol(out, std::str::from_utf8_unchecked(std::slice::from_raw_parts(text, len)));
    out
}

pub(crate) struct Arena {
    new: New,
    style: Style,
    any_div: AnyDiv,
    push: Push,
    shared_str: SharedStrNew,
    img_new: ImgNew,
    img_size_full: ImgSizeFull,
    img_any: ImgIntoAny,
}

impl Arena {
    pub(crate) unsafe fn get() -> Self {
        Self {
            new: transmute::<usize, New>(at(NEW)),
            style: transmute::<usize, Style>(at(STYLE)),
            any_div: transmute::<usize, AnyDiv>(at(INTO_ANY)),
            push: transmute::<usize, Push>(at(PUSH)),
            #[cfg(windows)]
            shared_str: transmute::<usize, SharedStrNew>(at(SHARED_STR_NEW)),
            #[cfg(not(windows))]
            shared_str,
            img_new: transmute::<usize, ImgNew>(at(IMG_NEW)),
            img_size_full: transmute::<usize, ImgSizeFull>(at(IMG_SIZE_FULL)),
            img_any: transmute::<usize, ImgIntoAny>(at(IMG_INTO_ANY)),
        }
    }

    pub(crate) unsafe fn style_mut(&self, div: &mut Div) -> *mut u8 {
        (self.style)(div)
    }

    unsafe fn append(&self, parent: *mut u8, child: *mut u8) {
        // Windows' takes the parent and finds its list itself; elsewhere it's given the list
        (self.push)(if cfg!(windows) { parent } else { parent.add(0x40) }, child);
    }

    pub(crate) unsafe fn child(&self, parent: *mut u8, div: &mut Div) {
        let mut element = MaybeUninit::<[u64; 4]>::uninit();
        let child = (self.any_div)(element.as_mut_ptr().cast(), div);
        self.append(parent, child);
    }

    pub(crate) unsafe fn any(&self, div: &mut Div) -> [u64; 4] {
        let mut element = [0; 4];
        (self.any_div)(element.as_mut_ptr().cast(), div);
        element
    }

    /// Any element into `parent`, which owns it from then on
    pub(crate) unsafe fn push_any(&self, parent: &mut Div, element: *mut [u64; 4]) {
        (self.push)((parent as *mut Div).cast(), element.cast());
    }

    pub(crate) unsafe fn div(&self) -> Div {
        let mut div = Div([MaybeUninit::uninit(); 0x88]);
        (self.new)(&mut div);
        div
    }

    /// A div whose children stand in a row, centred
    pub(crate) unsafe fn flex(&self) -> Div {
        let mut div = self.div();
        let s = (self.style)(&mut div);
        *s.add(0x277) = 1;
        *s.add(0x279) = 4;
        div
    }

    pub(crate) unsafe fn cell(&self, w: f32, h: f32) -> Div {
        let mut div = Div([MaybeUninit::uninit(); 0x88]);
        (self.new)(&mut div);
        let s = (self.style)(&mut div);
        px(s, 0x1e8, w);
        px(s, 0x1f0, h);
        div
    }

    /// An empty div as wide and high as what it's in, as any element
    pub(crate) unsafe fn filling(&self, out: *mut u8) {
        let mut div = Div([MaybeUninit::uninit(); 0x88]);
        (self.new)(&mut div);
        let s = (self.style)(&mut div);
        for side in [0x1e8, 0x1f0] {
            // (a part of the parent's: all of it)
            s.add(side).cast::<[u32; 2]>().write([2, 1f32.to_bits()]);
        }
        (self.any_div)(out, &mut div);
    }

    /// Build a native GPUI `Img` (`w_full().h_full().object_fit(Contain)`) from a data/file URI
    /// and push it into `parent` as an arena-owned `AnyElement`.
    pub(crate) unsafe fn push_image(&self, parent: *mut u8, uri: &str) {
        let mut src = ImageSource { tag: 0, uri: [MaybeUninit::uninit(); 24] };
        (self.shared_str)(src.uri.as_mut_ptr().cast(), uri.as_ptr(), uri.len());
        let mut img = Img([MaybeUninit::uninit(); 0x568]);
        (self.img_new)(&mut img, &src);
        let mut full = Img([MaybeUninit::uninit(); 0x568]);
        (self.img_size_full)(&mut full, &img);
        let mut element = MaybeUninit::<[u64; 4]>::uninit();
        let child = (self.img_any)(element.as_mut_ptr().cast(), &mut full);
        self.append(parent, child);
    }

    pub(crate) unsafe fn image_box(&self, parent: *mut u8, uri: &str, size: f32, ml: f32) {
        self.tagged_box(parent, uri, size, ml, 0);
    }

    pub(super) unsafe fn tagged_box(&self, parent: *mut u8, uri: &str, size: f32, ml: f32, tag: u32) {
        let mut slot = self.cell(size, size);
        let s = (self.style)(&mut slot);
        px(s, 0x1f8, size);
        if ml != 0.0 {
            px(s, 0x230, ml);
        }
        if tag != 0 {
            fill(s, tips::background(tag));
        }
        self.push_image((&mut slot as *mut Div).cast(), uri);
        self.child(parent, &mut slot);
    }

    /// A box all over `parent`, out of its layout: every inset 0 and no size of its own
    pub(crate) unsafe fn cover_box(&self, parent: *mut u8, colour: [f32; 4]) {
        let mut part = self.div();
        let style = (self.style)(&mut part);
        *style.add(0x275) = 1;
        for edge in 0..4 {
            px(style, 0x1c8 + 8 * edge, 0.0);
        }
        fill(style, colour);
        self.child(parent, &mut part);
    }

    unsafe fn positioned_box(&self, parent: *mut u8, x: f32, y: f32, w: f32, h: f32, radius: f32, color: [f32; 4]) {
        let mut part = self.cell(w, h);
        let style = (self.style)(&mut part);
        *style.add(0x275) = 1;
        px(style, 0x1c8, y);
        px(style, 0x1e0, x);
        for corner in 0..4 {
            px(style, CORNER_RADII + 8 * corner, radius);
        }
        fill(style, color);
        self.child(parent, &mut part);
    }
}

fn rgb_color(rgb: u32) -> [f32; 4] {
    let [_, r, g, b] = rgb.to_be_bytes();
    gpui_abi::rgb_to_hsla([r, g, b, 255])
}

/// Where a style keeps its four corner radii. (The border widths are the four before them.)
pub(crate) const CORNER_RADII: usize = 0x130;

/// A solid background, as GPUI's own setter writes one: solid (0) in sRGB (0), the colour, no gradient.
/// (+0x250 is the border's colour, which shows nothing without a border's width.)
pub(crate) unsafe fn fill(style: *mut u8, colour: [f32; 4]) {
    style.add(0x150).cast::<[u32; 2]>().write([0, 0]);
    style.add(0x158).cast::<[f32; 4]>().write(colour);
    style.add(0x168).write_bytes(0, 0x30);
}

pub(crate) unsafe fn px(style: *mut u8, at: usize, value: f32) {
    style.add(at).cast::<[u32; 2]>().write([0, value.to_bits()]);
}

/// Absolute guild marker leaves the rail item's measured size and hit area unchanged.
pub(crate) unsafe fn pin(parent: *mut u8, priority: usize, guild: bool) {
    if parent.is_null() || !READY.load(Ordering::Acquire) {
        return;
    }
    let _ = std::panic::catch_unwind(|| crate::cost::ui(crate::cost::Group::Rows, || {
        let arena = Arena::get();
        if guild {
            arena.positioned_box(parent, 3.0, 1.0, 8.0, 8.0, 4.0, rgb_color(pin_color(priority)));
        } else if let Some(url) = pin_url(priority) {
            arena.image_box(parent, &url, 16.0, 3.0);
        }
    }));
}

unsafe fn name(out: *mut u8, row: *mut u8, tag: *mut u8, key: u64, dm: bool) -> *mut u8 {
    let original: Tag = transmute(at(if dm { DM_TAG } else { FRIEND_TAG }));
    let result = original(out, row, tag);
    if READY.load(Ordering::Acquire) && !result.is_null() && key != 0 {
        let _ = std::panic::catch_unwind(|| crate::cost::ui(crate::cost::Group::Rows, || {
            let arena = Arena::get();
            let (user, place) = if dm {
                let Some(user) = crate::discord::dm_user(key) else { return };
                (user, Place::DmList)
            } else {
                (key, Place::FriendsList)
            };
            for icon in marks(user, place) {
                if let Some(url) = icon.picture() {
                    arena.tagged_box(result, url, 16.0, 3.0, icon.tag);
                }
            }
        }));
    }
    result
}

pub(super) unsafe extern "C" fn friend(out: *mut u8, row: *mut u8, tag: *mut u8, user: u64) -> *mut u8 {
    name(out, row, tag, user, false)
}

pub(super) unsafe extern "C" fn dm(out: *mut u8, row: *mut u8, tag: *mut u8, channel: u64) -> *mut u8 {
    name(out, row, tag, channel, true)
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// (whose list, what's put in it)
        static PUT: RefCell<Vec<(usize, u64)>> = const { RefCell::new(Vec::new()) };
        static SHOWN: RefCell<String> = const { RefCell::new(String::new()) };
    }

    // An element here starts with where its style is
    unsafe extern "C" fn new(out: *mut Div) -> *mut Div {
        out.cast::<*mut [u64; 0x100]>().write(Box::leak(Box::new([0; 0x100])));
        out
    }
    unsafe extern "C" fn style(div: *mut Div) -> *mut u8 {
        div.cast::<*mut u8>().read()
    }
    unsafe extern "C" fn any(out: *mut u8, div: *mut Div) -> *mut u8 {
        out.cast::<usize>().write(style(div) as usize);
        out
    }
    unsafe extern "C" fn push(list: *mut u8, child: *mut u8) {
        PUT.with_borrow_mut(|p| p.push((list as usize, child.cast::<u64>().read())));
    }
    unsafe extern "C" fn image(out: *mut Img, source: *const ImageSource) -> *mut Img {
        assert_eq!((*source).tag, 0);
        SHOWN.set(gpui_abi::read_smol((*source).uri.as_ptr().cast(), 100).unwrap());
        out
    }
    unsafe extern "C" fn full(out: *mut Img, _: *const Img) -> *mut Img {
        out
    }
    unsafe extern "C" fn image_any(out: *mut u8, _: *mut Img) -> *mut u8 {
        out.cast::<u64>().write(77);
        out
    }

    #[test]
    fn an_image_goes_in_a_box_in_the_rows_list() {
        let at = [
            (NEW, new as *const () as usize),
            (STYLE, style as *const () as usize),
            (INTO_ANY, any as *const () as usize),
            (PUSH, push as *const () as usize),
            (IMG_NEW, image as *const () as usize),
            (IMG_SIZE_FULL, full as *const () as usize),
            (IMG_INTO_ANY, image_any as *const () as usize),
        ];
        crate::native_ui::stand_in(&at);
        let mut row = [0u8; 0x88];
        let row = row.as_mut_ptr();
        unsafe { Arena::get().image_box(row, "data:a", 16.0, 3.0) };
        let put = PUT.take();
        let [(_, shown), (list, boxed)] = put[..] else { panic!("{put:?}") };
        assert_eq!((shown, list), (77, row as usize + 0x40));
        assert_eq!(SHOWN.take(), "data:a");
        let side = |at: usize| unsafe { (boxed as *const u8).add(at).cast::<[u32; 2]>().read() };
        for at in [0x1e8, 0x1f0, 0x1f8] {
            assert_eq!(side(at), [0, 16f32.to_bits()]);
        }
        assert_eq!(side(0x230), [0, 3f32.to_bits()]);
    }
}
