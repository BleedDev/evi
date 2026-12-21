//! Phoenix's expression picker uses hosted menu rows (0xe8), separately
//! from workspace menus (0x220). Reuse the same constructors, append and
//! callback ABI as the picker Copy Link item. Keep its original item intact.
use super::*;
use crate::plugins::services::gifs::{self, Pick};
use evi_plugin::{
    extensions::Gif,
    links::{gif_share, public_gif},
};
use std::{
    mem::{align_of, size_of},
    panic::catch_unwind,
    sync::OnceLock,
};
static READY: AtomicBool = AtomicBool::new(false);
const SELECTED: usize = 0x0e34_5508;
const SEARCH: usize = 0x02f8_3f19;
const RESULTS: usize = 0x02f8_40e0;
const NEW: usize = 0x0da7_fca0;
const BIND: usize = 0x02fb_b5ac;
const PUSH: usize = 0x0da8_04f2;
const MENU: usize = 0xb0;
const ROW: usize = 0xe8;
const HANDLER: usize = 0x38;
const LABEL: usize = 0x18;
const SRC: usize = 0x30;
const FULL: usize = 0x48;

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && menu::available() || cfg!(test) && crate::host::has("fixture_gif_picker")
}
pub(super) fn group() -> Group {
    Group {
        name: "native_gif_picker",
        active: &READY,
        sites: vec![
            Site {
                at: 0x02f2_4bde,
                target: SELECTED,
                adapter: star as *const (),
            },
            // Skip the two dry runs that construct a menu to test non-emptiness.
            Site {
                at: 0x0300_f011,
                target: SEARCH,
                adapter: search as *const (),
            },
            Site {
                at: 0x0302_9e51,
                target: RESULTS,
                adapter: results as *const (),
            },
        ],
        data: &[
            (0x1445dd31, b"gif-picker-copy-link"),
            (0x1444f986, b"Remove from Favorites"),
            (0x1444f95a, b"Add to Favorites"),
        ],
        evidence: &[
            (
                0x02f24bc1,
                &[
                    0x49, 0x8d, 0x8c, 0x24, 0xc0, 3, 0, 0, 0x48, 0x8b, 0x85, 0x10, 0xa, 0, 0, 0x48, 0x8d, 0x78, 0x18, 0xc6, 0x85, 0x40,
                    0xa, 0,
                ],
            ),
            (0x02f24be3, &[0x88, 0x85, 0xf8, 9, 0, 0]),
            (
                0x02f24f77,
                &[0x80, 0xbd, 0xf8, 9, 0, 0, 0, 0x74, 0x6b, 0x48, 0x8d, 5, 0xff, 0xa9, 0x52, 0x11],
            ),
            (
                0x02fb54f2,
                &[
                    0xe8, 0xf9, 0xb5, 0xae, 8, 0x48, 0x8d, 0x57, 0x18, 0x48, 0x8d, 0x4d, 0xf0, 0xe8, 0xec, 0xb5, 0xae, 8, 0x90, 0x48, 0x8d,
                    0x57, 0x30, 0x48, 0x8d, 0x4d, 0xd8, 0xe8, 0xde, 0xb5, 0xae, 8, 0x90, 0x48, 0x8d, 0x57, 0x48, 0x48, 0x8d, 0x4d, 0xc0,
                    0xe8, 0xd0, 0xb5, 0xae, 8,
                ],
            ),
            (0x02fb5521, &[0x8b, 0x5f, 0x78, 0x44, 0x8b, 0x77, 0x7c, 0x44, 0x8a, 0xbf, 0x80]),
            (0x0d04f719, &[0x4c, 0x8b, 0x72, 0x38, 0x4c, 0x8b, 0x7a, 0x40]),
            (
                0x0d04f9f3,
                &[0x48, 0x8d, 0x57, 0x18, 0x48, 0x8d, 0x4d, 0xb8, 0xe8, 0xf0, 0x10, 0xa5, 0xfe],
            ),
            (0x0d04fa2b, &[0x48, 0x8b, 0x47, 0x78, 0x48, 0x89, 0x46, 0x30]),
            (0x0300efd2, &[0x48, 0x8d, 0x8d, 0, 1, 0, 0, 0xe8, 0x12, 0x1b, 0xa9, 8]),
            (
                0x0300eff4,
                &[
                    0x48, 0x8d, 0x55, 0xa0, 0x48, 0x89, 0x42, 0x10, 0xf, 0x10, 0x85, 0, 1, 0, 0, 0xf, 0x29, 2,
                ],
            ),
            (0x03029c3c, &[0x48, 0x8d, 0x8d, 8, 4, 0, 0, 0xe8, 0xa8, 0x6e, 0xa7, 8]),
            (
                0x03029e31,
                &[
                    0x48, 0x8d, 0x55, 0xc0, 0x48, 0x89, 0x42, 0x10, 0xf, 0x10, 0x85, 8, 4, 0, 0, 0xf, 0x29, 2,
                ],
            ),
            (
                0x02f83fba,
                &[
                    0x48, 0x8d, 0x15, 0x70, 0x9d, 0x4d, 0x11, 0x48, 0x8d, 0x8d, 0x80, 1, 0, 0, 0x4c, 0x8d, 0x4d, 0x60, 0x41, 0xb8, 0x14, 0,
                    0, 0, 0xe8, 0xc9, 0xbc, 0xaf, 0xa,
                ],
            ),
            (
                0x02f84181,
                &[
                    0x48, 0x8d, 0x15, 0xa9, 0x9b, 0x4d, 0x11, 0x48, 0x8d, 0x8d, 0x80, 1, 0, 0, 0x4c, 0x8d, 0x4d, 0x60, 0x41, 0xb8, 0x14, 0,
                    0, 0, 0xe8, 2, 0xbb, 0xaf, 0xa,
                ],
            ),
            (
                0x02f84040,
                &[
                    0x48, 0x8d, 0x55, 0xb0, 0x4c, 0x8d, 0x85, 0x80, 1, 0, 0, 0x48, 0x89, 0xf1, 0xe8, 0x9f, 0xc4, 0xaf, 0xa,
                ],
            ),
            (
                0x02f84207,
                &[
                    0x48, 0x8d, 0x55, 0xb0, 0x4c, 0x8d, 0x85, 0x80, 1, 0, 0, 0x48, 0x89, 0xf1, 0xe8, 0xd8, 0xc2, 0xaf, 0xa,
                ],
            ),
            (0x0da7fca8, &[0x48, 0x83, 0xc1, 0x38, 0xe8, 0xdf, 0xcf, 0xab, 0xfd]),
            (0x0b53ccbe, &[0x48, 0x8d, 0x8d, 0x20, 1, 0, 0, 0xe8, 0x99, 0x89, 0x7a, 2]),
            (0x0b53cdca, &[0x48, 0x89, 0x7e, 8, 0xc6, 6, 0x1a]),
            (
                0x02fbbc81,
                &[
                    0x41, 0xf, 0x10, 0, 0xf, 0x11, 0x45, 0xc0, 0x49, 0x8b, 0x40, 0x10, 0x48, 0x89, 0x45, 0xd0,
                ],
            ),
            (
                0x02fbbcef,
                &[
                    0x4c, 0x8d, 0xd, 0x52, 0x89, 0x4a, 0x11, 0x48, 0x89, 0xf1, 0xe8, 0xae, 0xf8, 0xff, 0xff,
                ],
            ),
            (0x02fbb5ca, &[0x80, 0x3a, 0x1a, 0x48, 0x89, 0x55, 0xe0, 0x75, 0x4e]),
            (
                0x02fbb60d,
                &[0x48, 0x89, 0x81, 0, 1, 0, 0, 0x48, 0x8b, 0x45, 0xe8, 0x48, 0x89, 0x81, 8, 1, 0, 0],
            ),
            (
                0x0da8051f,
                &[0x41, 0xb8, 0xe8, 0, 0, 0, 0x48, 0x89, 0xfa, 0xe8, 0xc3, 0xcf, 0x1a, 6],
            ),
            (
                0x0da8054a,
                &[0x48, 0x69, 0xcb, 0xe8, 0, 0, 0, 0x4c, 0x8b, 0xb5, 0x90, 0, 0, 0, 0x49, 3],
            ),
            (
                0x0da80571,
                &[
                    0x41, 0xb8, 0xb0, 0, 0, 0, 0x48, 0x89, 0xf1, 0x4c, 0x89, 0xf2, 0xe8, 0x6e, 0xcf, 0x1a, 6,
                ],
            ),
            (
                0x030304e0,
                &[0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x90, 2, 0, 0, 0x48, 0x8d],
            ),
            (
                0x03030df9,
                &[
                    0x4c, 0x89, 0xce, 0x4c, 0x89, 0xc7, 0x48, 0x89, 0xca, 0x48, 0x8d, 0x5c, 0x24, 0x48, 0x48, 0x89, 0xd9, 0xe8, 0xe1, 0xfc,
                    0xa6, 8,
                ],
            ),
            (
                0x0baa0b02,
                &[0x48, 0x8b, 0x72, 0x10, 0x48, 0x85, 0xf6, 0x74, 0x2e, 0x4c, 0x8b, 0x72, 8],
            ),
            (0x0baa0b3e, &[0x48, 0x89, 0x37, 0x48, 0x89, 0x5f, 8, 0x48, 0x89, 0x77, 0x10]),
            (
                0x0a7226f3,
                &[
                    0x48, 0x8b, 1, 0x48, 0x89, 0x45, 0xf8, 0x48, 0x8b, 0x49, 8, 0x48, 0x8b, 1, 0x48, 0x89, 0x4d, 0xf0, 0x48, 0x8b, 0x71,
                    0x10, 0x48, 0x85, 0xc0,
                ],
            ),
            (
                0x0a72270e,
                &[
                    0x48, 0x8d, 0x4e, 0xff, 0x48, 0x83, 0xe1, 0xf0, 0x48, 0x8b, 0x55, 0xf8, 0x48, 1, 0xd1, 0x48, 0x83, 0xc1, 0x10, 0xff,
                    0x15, 0x79, 0xea, 0x79, 0x10,
                ],
            ),
            (
                0x0a72273f,
                &[
                    0x48, 0x8b, 0x45, 0xf0, 0x48, 0x8b, 0x40, 8, 0x48, 0x83, 0xfe, 9, 0x41, 0xb8, 8, 0, 0, 0, 0x4c, 0xf, 0x43, 0xc6, 0x4c,
                    1, 0xc0, 0x48, 0x83, 0xc0, 0xf, 0x4c,
                ],
            ),
            (
                0x02fbb5db,
                &[0x48, 0x8b, 0x42, 8, 0x48, 0x89, 0x45, 0xf8, 0x48, 0x8b, 0x80, 0, 1, 0, 0],
            ),
            (
                0x02fbb630,
                &[
                    0x48, 0x8b, 0x4d, 0xe0, 0x48, 0x8b, 0x41, 0x30, 0x48, 0x89, 0x46, 0x30, 0xf, 0x10, 1, 0xf, 0x10, 0x49, 0x10, 0xf, 0x10,
                ],
            ),
            (
                0x02fc181f,
                &[
                    0x41, 0xb8, 0xb0, 0, 0, 0, 0x48, 0x89, 0xf1, 0x4c, 0x89, 0xca, 0xe8, 0xc0, 0xbc, 0xc6, 0x10,
                ],
            ),
            (0x096cee7d, &[0x4d, 0x69, 0x40, 0x10, 0xe8, 0, 0, 0, 0x49, 1, 0xc8, 0x48, 0x8d]),
        ],
    }
}

#[repr(C)]
struct Text {
    capacity: usize,
    ptr: *const u8,
    len: usize,
}
impl Text {
    // Only accept a bounded, initialized String from the tile being rendered.
    unsafe fn link(&self) -> Option<&str> {
        if self.ptr.is_null() || !(20..=384).contains(&self.len) || self.len > self.capacity || self.capacity > isize::MAX as usize {
            return None;
        }
        let s = std::str::from_utf8(std::slice::from_raw_parts(self.ptr, self.len)).ok()?;
        gif_share(s).then_some(s)
    }
}
// chat/gif_picker.rs:2223-2637. The tile clone copies five Strings, two
// dimensions, and a media discriminant. The key checked by the star is
// the second String. Its media URL can be different from the share target.
unsafe fn tile(key: *const Text) -> Option<Gif> {
    let row = key.cast::<u8>().sub(LABEL);
    let text = |offset| (*row.add(offset).cast::<Text>()).link();
    let src = [SRC, FULL].into_iter().filter_map(text).find(|s| public_gif(s));
    let url = (*key).link()?;
    let dim = |at| row.add(at).cast::<u32>().read_unaligned();
    let (width, height) = (dim(0x78), dim(0x7c));
    let (width, height) = if width > 16384 || height > 16384 { (0, 0) } else { (width, height) };
    Some(Gif {
        url: url.into(),
        src: src.filter(|s| *s != url).map(str::to_owned),
        width,
        height,
    })
}
unsafe extern "C" fn star(set: usize, key: *const Text) -> u8 {
    let check: unsafe extern "C" fn(usize, *const Text) -> u8 = std::mem::transmute(base() + SELECTED);
    let yes = check(set, key);
    let _ = catch_unwind(|| {
        if available() && !key.is_null() && crate::discord::confirmed().is_some() {
            gifs::observe_with(yes != 0, || tile(key));
        }
    });
    yes
}

// Each slot follows Phoenix's Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>.
// Neither a borrowed pointer nor a plugin function is retained in the Pick.
#[repr(C)]
struct Owner {
    strong: usize,
    weak: usize,
    data: *mut Pick,
}
unsafe extern "C" fn release(data: *mut *mut Pick) {
    drop(Box::from_raw(*data));
}
unsafe extern "C" fn clicked(data: *const *const Pick, _event: usize, _window: usize, _app: usize) {
    let _ = catch_unwind(|| {
        let action = (**data).clone();
        let _ = std::thread::Builder::new()
            .name("Phoenix GIF menu".into())
            .spawn(move || action.dispatch());
    });
}
unsafe extern "C" fn once(data: *mut *mut Pick, event: usize, window: usize, app: usize) {
    clicked(data as *const *const Pick, event, window, app);
    release(data);
}
fn table() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    let f = clicked as *const () as usize;
    VTABLE
        .get_or_init(|| {
            [
                release as *const () as usize,
                size_of::<*mut Pick>(),
                align_of::<*mut Pick>(),
                once as *const () as usize,
                f,
                f,
            ]
        })
        .as_ptr()
}
unsafe fn append(menu_out: *mut u8, pick: Pick) {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = format!("evi-gif-{:x}", NEXT.fetch_add(1, Ordering::Relaxed));
    let mut label = [0u64; 3];
    let mut item = [0u64; ROW / 8];
    let mut binding = [0u64; 7];
    let mut updated = [0u64; MENU / 8];
    let owner = menu::allocate(size_of::<Owner>()).cast::<Owner>();
    if owner.is_null() {
        return;
    }
    menu::smol(label.as_mut_ptr().cast(), pick.label());
    owner.write(Owner {
        strong: 1,
        weak: 1,
        data: Box::into_raw(Box::new(pick)),
    });
    let new: unsafe extern "C" fn(*mut u8, *const u8, usize, *mut u64) -> *mut u8 = std::mem::transmute(base() + NEW);
    let bind: unsafe extern "C" fn(*mut u64, *mut u8, *mut Owner, *const usize) -> *mut u8 = std::mem::transmute(base() + BIND);
    let push: unsafe extern "C" fn(*mut u64, *mut u8, *mut u8) -> *mut u8 = std::mem::transmute(base() + PUSH);
    let row = item.as_mut_ptr().cast();
    new(row, id.as_ptr(), id.len(), label.as_mut_ptr());
    bind(binding.as_mut_ptr(), row.add(HANDLER), owner, table());
    std::ptr::copy_nonoverlapping(binding.as_ptr().cast::<u8>(), row.add(HANDLER), size_of_val(&binding));
    push(updated.as_mut_ptr(), menu_out, row);
    std::ptr::copy_nonoverlapping(updated.as_ptr().cast::<u8>(), menu_out, MENU);
}
unsafe fn build(at: usize, out: *mut u8, link: *const Text) -> *mut u8 {
    // The original builder consumes the String, so take the safe copy first.
    let picks = catch_unwind(|| {
        if !available() || link.is_null() {
            return vec![];
        }
        (*link).link().map(gifs::menu).unwrap_or_default()
    })
    .unwrap_or_default();
    let original: unsafe extern "C" fn(*mut u8, *const Text) -> *mut u8 = std::mem::transmute(base() + at);
    let result = original(out, link);
    let _ = catch_unwind(|| {
        for pick in picks {
            append(out, pick);
        }
    });
    result
}
unsafe extern "C" fn results(out: *mut u8, link: *const Text) -> *mut u8 {
    build(RESULTS, out, link)
}
unsafe extern "C" fn search(out: *mut u8, link: *const Text) -> *mut u8 {
    build(SEARCH, out, link)
}

#[test]
fn picker_only_copies_bounded_public_fields() {
    #[repr(C)]
    struct Fake {
        fields: [Text; 5],
        width: u32,
        height: u32,
        kind: u8,
    }
    let text = |s: &'static str| Text {
        capacity: s.len(),
        ptr: s.as_ptr(),
        len: s.len(),
    };
    let mut row = Fake {
        fields: [
            text(""),
            text("https://tenor.com/view/example-123"),
            text("https://media.tenor.com/example/test.gif"),
            text(""),
            text(""),
        ],
        width: 180,
        height: 90,
        kind: 1,
    };
    assert_eq!(size_of::<Fake>(), 0x88);
    assert_eq!(size_of::<Owner>(), 24);
    let read = |f: &Fake| unsafe { tile(f.fields.as_ptr().add(1)) };
    let gif = read(&row).unwrap();
    assert_eq!(gif.width, 180);
    assert_eq!(gif.height, 90);
    assert!(gif.src.is_some());
    row.fields[1] = text("https://tenor.com/view/test-42?foo=1");
    assert!(read(&row).is_none());
    row.fields[2] = text("https://example.invalid/signed.gif");
    assert!(read(&row).is_none());
    row.fields[1].capacity = 0;
    assert!(read(&row).is_none());
}
