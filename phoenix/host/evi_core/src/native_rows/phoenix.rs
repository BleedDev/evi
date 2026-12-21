//! Phoenix 2.0.101989. Only the host knows the two representations of a row.
use super::{lists, marks, BASE, READY};
use crate::{scan::Image, tint};
use evi_plugin::{Place, Slot};
use std::{ffi::c_void, sync::atomic::Ordering};
use windows::Win32::System::{
    Diagnostics::Debug::FlushInstructionCache, Threading::GetCurrentProcess,
};

// The outer member row returns a structure, NOT a Div. This inner builder
// appends Phoenix's optional tag and returns only the inline name Div. The
// member ID is the same value used to format member-row- and member-role-dot-.
const MEMBER_SITE: u32 = 0x0ddd_7c52;
const MEMBER_NAME: u32 = 0x0dde_0c5d;
const DIV_NEW: u32 = 0x06c3_f7f0;
const DIV_SIZE: u32 = 0x1253_13ea;
const DIV_ROW: u32 = 0x1254_dda2;
const DIV_CENTER: u32 = 0x1254_e0cb;
const DIV_GAP: u32 = 0x0824_36d5;
const DIV_APPEND: u32 = 0x1250_c5e7;
const DIV_MIN_WIDTH: u32 = 0x1253_46fd;
const ROW_LAYOUT: &[(u32, &[u8], &str)] = &[
    (
        0x05f0_dc4c,
        &[0x48, 0x89, 0x8d, 0xd0, 5, 0, 0],
        "chat message key",
    ),
    (
        0x05f0_e50b,
        &[0x4c, 0x8d, 0x8d, 0x30, 4, 0, 0, 0x49, 0x89, 0x11],
        "chat children",
    ),
    (
        0x05f0_e520,
        &[0x49, 0x89, 0x41, 0x10, 0x49, 0x89, 0x49, 0x18],
        "chat suffix elements",
    ),
    (
        DIV_MIN_WIDTH,
        &[0x55, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x6c, 0x24, 0x40],
        "min width",
    ),
    (
        DIV_MIN_WIDTH + 0x32,
        &[0x48, 0x89, 0x88, 0xf8, 1, 0, 0],
        "min width field",
    ),
    (
        DIV_ROW,
        &[0x55, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30],
        "badge row",
    ),
    (
        DIV_CENTER,
        &[0x55, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30],
        "badge centering",
    ),
    (
        DIV_GAP,
        &[0x55, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x6c, 0x24, 0x40],
        "badge spacing",
    ),
    (
        DIV_APPEND,
        &[0x55, 0x56, 0x48, 0x81, 0xec, 0x88, 0, 0, 0],
        "append div",
    ),
    (DIV_NEW, &[0xe9, 0x6b, 0x85, 0x35, 0x04], "badge div"),
    (
        DIV_SIZE,
        &[0x55, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x6c, 0x24, 0x40],
        "badge size",
    ),
    (
        DIV_SIZE + 0x32,
        &[
            0x48, 0x89, 0x88, 0xe8, 1, 0, 0, 0x48, 0x89, 0x88, 0xf0, 1, 0, 0,
        ],
        "badge width and height",
    ),
    (
        0x0ddd_618d,
        &[
            0x48, 0x81, 0xec, 8, 9, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0,
        ],
        "member frame",
    ),
    (
        0x0ddd_61ea,
        &[
            0x48, 0x8b, 0x82, 0x70, 2, 0, 0, 0x48, 0x89, 0x85, 0x68, 7, 0, 0,
        ],
        "member id",
    ),
    (
        MEMBER_SITE,
        &[0xe8, 6, 0x90, 0, 0, 0x90, 0x48, 0x89, 0x85, 0x60, 3, 0, 0],
        "member name site",
    ),
    (
        MEMBER_NAME,
        &[0x55, 0x56, 0x48, 0x81, 0xec, 0x98, 0, 0, 0],
        "member name builder",
    ),
];

/// Verified RVAs on Discord Phoenix 2.0.101989.
pub const RVA_DIV_INNER: u32 = 0x0b01_ece0;
pub const RVA_DIV_PUSH_CHILD: u32 = 0x0ae2_e1a0;
pub const RVA_ICON_BUILD: u32 = 0x0a04_54ca;
pub const RVA_ICON_INTO_ANY: u32 = 0x0062_1a1a;
/// Common chat/tree.rs header composition, independent of username-badges.
pub const RVA_HEADER_FN: u32 = 0x05f0_b874;
pub const RVA_HEADER_SITE: u32 = 0x05f0_e556;
pub const SIG_HEADER_FN: [u8; 8] = [0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53];
pub const SIG_HEADER_SITE: [u8; 5] = [0xe8, 0x19, 0xd3, 0xff, 0xff];

const SIG_ICON_BUILD: [u8; 7] = [0x55, 0x56, 0x53, 0x48, 0x83, 0xec, 0x60];
const SIG_ICON_INTO_ANY: [u8; 8] = [0x55, 0x56, 0x57, 0x48, 0x81, 0xec, 0xe0, 0x00];
const SIG_DIV_PUSH_CHILD: [u8; 8] = [0x55, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x58];
const SIG_DIV_INNER: [u8; 5] = [0xe9, 0x4b, 0xbd, 0xf9, 0xff];
#[repr(C)]
struct PhxString {
    cap: usize,
    ptr: *const u8,
    len: usize,
}

type HeaderFn =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void) -> *mut c_void;
type DivInnerFn = unsafe extern "C" fn(*mut *mut c_void) -> *mut c_void;
type DivPushChildFn = unsafe extern "C" fn(*mut c_void, *const [u8; 32]);
type IconBuildFn =
    unsafe extern "C" fn(*mut [u8; 0xa8], *const PhxString, f32, u8) -> *mut [u8; 0xa8];
type IconIntoAnyFn = unsafe extern "C" fn(*mut [u8; 32], *mut [u8; 0xa8]) -> *mut [u8; 32];

unsafe fn append_marks(div_out: &mut *mut c_void, urls: &[std::sync::Arc<str>], member: bool) {
    if urls.is_empty() || (member && (*div_out).is_null()) {
        return;
    }
    let base = BASE.load(Ordering::Acquire);
    let div_inner: DivInnerFn = std::mem::transmute(base + RVA_DIV_INNER as usize);
    let div_push: DivPushChildFn = std::mem::transmute(base + RVA_DIV_PUSH_CHILD as usize);
    let icon_build: IconBuildFn = std::mem::transmute(base + RVA_ICON_BUILD as usize);
    let icon_into_any: IconIntoAnyFn = std::mem::transmute(base + RVA_ICON_INTO_ANY as usize);
    let new_div: unsafe extern "C" fn() -> *mut c_void =
        std::mem::transmute(base + DIV_NEW as usize);
    let size_div: unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void =
        std::mem::transmute(base + DIV_SIZE as usize);
    type Transform = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    let append: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        std::mem::transmute(base + DIV_APPEND as usize);
    let min_width: unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void =
        std::mem::transmute(base + DIV_MIN_WIDTH as usize);
    let badges = *div_out;
    if !member {
        let row: Transform = std::mem::transmute(base + DIV_ROW as usize);
        let center: Transform = std::mem::transmute(base + DIV_CENTER as usize);
        let gap: unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void =
            std::mem::transmute(base + DIV_GAP as usize);
        *div_out = gap(center(row(new_div())), 3.0);
        if !badges.is_null() {
            *div_out = append(*div_out, badges);
        }
    }
    let size_px = if member { 16. } else { 17. };
    for uri in urls {
        let src = PhxString {
            cap: 0, // Zero-alloc no-op free in Phoenix's RawVec::drop (`0xa3371c5`).
            ptr: uri.as_ptr(),
            len: uri.len(),
        };
        // A bare Img can be painted into the preceding text's bounds by
        // the member row. Give the image its own square layout subtree.
        let mut slot = min_width(size_div(new_div(), size_px), size_px);
        let holder = div_inner(&mut slot);
        let mut icon = [0u8; 0xa8];
        icon_build(&mut icon, &src, size_px, 0);
        icon[0x9d] = 1; // Matches Phoenix's SVG icon builder at 0x906c55a.
        let mut any_elem = [0u8; 32];
        icon_into_any(&mut any_elem, &mut icon);
        div_push(holder, &any_elem);
        *div_out = append(*div_out, slot);
    }
}

pub(crate) unsafe fn retained_pin(div:*mut u8,priority:usize)->*mut u8{
    use std::sync::{Arc,OnceLock};
    if div.is_null() || !READY.load(Ordering::Acquire){return div;}
    static PINS:[OnceLock<Option<Arc<str>>>;2]=[OnceLock::new(),OnceLock::new()];
    let uri=PINS[usize::from(priority!=0)].get_or_init(||{
        use evi_plugin::extensions::ui::Glyph;
        let glyph=Glyph{image:evi_plugin::Icon::PIN.into(),argb:Some(0xff000000|super::pin_color(priority)),fallback:None};
        let mark=super::Mark::glyph(&glyph,"Pinned")?;
        super::artwork(&mark).url()
    });
    let mut row=div.cast();
    if let Some(uri)=uri{append_marks(&mut row,std::slice::from_ref(uri),true);}
    row.cast()
}

unsafe extern "C" fn member_name(div: *mut c_void, tags: *mut c_void, user: u64) -> *mut c_void {
    type Member = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
    let original: Member = std::mem::transmute(BASE.load(Ordering::Acquire) + MEMBER_NAME as usize);
    let mut name = original(div, tags);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let urls = marks(user, Place::MemberList)
            .into_iter()
            .filter_map(|(_, m)| m.url())
            .collect::<Vec<_>>();
        append_marks(&mut name, &urls, true);
    }));
    name
}

unsafe extern "C" fn header_detour(
    style: *mut c_void,
    name: *mut c_void,
    prefix: *mut c_void,
    children: *mut *mut c_void,
) -> *mut c_void {
    let orig: HeaderFn = std::mem::transmute(BASE.load(Ordering::Acquire) + RVA_HEADER_FN as usize);
    if !children.is_null() && READY.load(Ordering::Acquire) {
        let _ = std::panic::catch_unwind(|| {
            // The chat builder saves the message key at +5d0, the suffixes at +430.
            let msg = children
                .cast::<u8>()
                .wrapping_add(0x5d0 - 0x430)
                .cast::<u64>()
                .read_unaligned();
            let Some(user) = crate::discord::people::header_author(msg) else {
                return;
            };
            let mut before = Vec::new();
            let mut after = Vec::new();
            for (slot, icon) in marks(user, Place::ChatHeader) {
                let Some(url) = icon.url() else { continue };
                if slot == Slot::AfterTimestamp {
                    after.push(url)
                } else {
                    before.push(url)
                }
            }
            append_marks(&mut *children, &before, false);
            let timestamp = children.add(1);
            if !(*timestamp).is_null() {
                append_marks(&mut *timestamp, &after, false);
            }
        });
    }
    orig(style, name, prefix, children)
}

unsafe fn write_jmp_stub(dst: *mut u8, detour: usize) {
    let mut stub = [0u8; 14];
    stub[0] = 0xff;
    stub[1] = 0x25;
    stub[6..14].copy_from_slice(&detour.to_le_bytes());
    std::ptr::copy_nonoverlapping(stub.as_ptr(), dst, stub.len());
}

const HELPERS: &[(u32, &[u8], &str)] = &[
    (RVA_ICON_BUILD, &SIG_ICON_BUILD, "icon"),
    (RVA_ICON_INTO_ANY, &SIG_ICON_INTO_ANY, "icon element"),
    (RVA_DIV_PUSH_CHILD, &SIG_DIV_PUSH_CHILD, "child"),
    (RVA_DIV_INNER, &SIG_DIV_INNER, "div"),
    (RVA_HEADER_FN, &SIG_HEADER_FN, "chat header"),
    (RVA_HEADER_SITE, &SIG_HEADER_SITE, "chat site"),
];

pub(super) unsafe fn install(img: &Image) -> Result<(), String> {
    if img.id != 0x12b9_0a00_ca39_6af2 {
        return Err("unverified Phoenix build".into());
    }
    let base = img.base;
    for &(rva, bytes, label) in ROW_LAYOUT.iter().chain(HELPERS).chain(lists::LAYOUT) {
        let at = base + rva as usize;
        if at < img.text.0
            || at + bytes.len() > img.text.0 + img.text.1
            || std::slice::from_raw_parts(at as *const u8, bytes.len()) != bytes
        {
            return Err(format!("unexpected {label} on this build"));
        }
    }
    let stub_header = tint::alloc_near(base).ok_or("no space for row adapters")?;
    BASE.store(base, Ordering::Release);
    write_jmp_stub(stub_header, header_detour as *const () as usize);
    let member = stub_header.add(16);
    // Win64 third argument (R8) = the member-row ID saved in this
    // frame at +0x768. RCX/RDX and stack layout stay as Phoenix set them.
    let id_arg = [0x4c_u8, 0x8b, 0x85, 0x68, 7, 0, 0];
    std::ptr::copy_nonoverlapping(id_arg.as_ptr(), member, id_arg.len());
    write_jmp_stub(member.add(id_arg.len()), member_name as *const () as usize);
    let friend = stub_header.add(48);
    write_jmp_stub(friend, lists::friend as *const () as usize);
    let dm = stub_header.add(64);
    // The name builder holds the DM channel in RDI through its tag call.
    // Pass it as the unused fourth Win64 argument, leaving all three inputs intact.
    let channel = [0x49u8, 0x89, 0xf9];
    std::ptr::copy_nonoverlapping(channel.as_ptr(), dm, channel.len());
    write_jmp_stub(dm.add(channel.len()), lists::dm as *const () as usize);

    let plan = [
        (base + RVA_HEADER_SITE as usize, stub_header as usize),
        (base + MEMBER_SITE as usize, member as usize),
        (base + lists::FRIEND_SITE as usize, friend as usize),
        (base + lists::DM_SITE as usize, dm as usize),
    ];
    FlushInstructionCache(GetCurrentProcess(), Some(stub_header.cast()), 96)
        .map_err(|e| e.to_string())?;
    // The host lives for the life of Phoenix. Until all four adapters are ready
    // they only delegate to Phoenix, including on a partial installation.
    for (site, target) in plan {
        tint::recall(site, target)?;
    }
    READY.store(true, Ordering::Release);
    Ok(())
}
