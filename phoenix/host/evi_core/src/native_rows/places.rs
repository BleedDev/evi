//! Rows with a group each, so one that Discord rewrote is off alone.
use super::{
    lists::{px, Arena, Div},
    marks,
    phoenix::{append_marks, DIV_APPEND, DIV_CENTER, DIV_MIN_WIDTH, DIV_NEW, DIV_ROW},
    ICON,
};
use crate::native_ui::{at, offset, Arg, Extra, Group, Layout, Site};
use evi_plugin::{Place, Slot};
use std::{
    ffi::c_void,
    mem::transmute,
    panic::catch_unwind,
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
};

static POPOUT: AtomicBool = AtomicBool::new(false);
static PROFILE: AtomicBool = AtomicBool::new(false);
static VOICE: AtomicBool = AtomicBool::new(false);
static ACTIVE_NOW: AtomicBool = AtomicBool::new(false);

pub(super) fn ready(place: Place) -> bool {
    match place {
        Place::ProfilePopout => POPOUT.load(Ordering::Acquire),
        // The popout's site draws the side panel and your own full profile too
        Place::Profile => POPOUT.load(Ordering::Acquire) && PROFILE.load(Ordering::Acquire),
        Place::VoiceList => VOICE.load(Ordering::Acquire),
        Place::ActiveNow => ACTIVE_NOW.load(Ordering::Acquire),
        _ => false,
    }
}

type Element = *mut c_void;
type Child = unsafe extern "C" fn(Element, Element) -> Element;

const GAP: f32 = 4.0;

/// The person's icons in one spaced element, or null. Phoenix frees it with the row it's added to.
unsafe fn strip(user: u64, place: Place, slot: Slot) -> Element {
    catch_unwind(|| crate::cost::ui(crate::cost::Group::Rows, || {
        let mut icons = marks(user, place);
        icons.retain(|i| i.slot == slot);
        if icons.is_empty() {
            return null_mut();
        }
        let new: unsafe extern "C" fn() -> Element = transmute(at(DIV_NEW));
        // An empty element first: the space after it keeps the icons off the name
        let mut strip = new();
        append_marks(&mut strip, &icons, ICON, Some(GAP));
        strip
    }))
    .unwrap_or(null_mut())
}

const PROFILE_NAME_SITE: usize = 0x0116_053f;
const PROFILE_NAME: usize = 0x0ab5_59e0;
const PROFILE_BADGES_SITE: usize = 0x0116_03fa;
const PROFILE_PARTS_PUSH: usize = 0x009e_7fb5;
/// The profile view's own fields: whose it is, and which kind of view
const PROFILE_USER: usize = 0x0115_d2db;
const PROFILE_KIND: usize = 0x0116_054c;
const PROFILE_VIEW: Extra = Extra::Struct(Arg::R8, PROFILE_KIND);
/// Where the cache has its Users, as the popout and the full profile look a person up there
const USERS: &[usize] = &[0x0115_d2d3, 0x08f6_548d];

pub(crate) fn popout_group() -> Group {
    Group {
        name: "native_profile_popout",
        active: &POPOUT,
        layout: Layout { moves: &[&[PROFILE_USER], &[PROFILE_KIND, 0x0116_ca31], USERS], ..Default::default() },
        uses: &[],
        sites: vec![
            Site::with(PROFILE_BADGES_SITE, PROFILE_PARTS_PUSH, popout_badges as *const (), &[PROFILE_VIEW]),
            Site::with(PROFILE_NAME_SITE, PROFILE_NAME, popout_name as *const (), &[PROFILE_VIEW]),
        ],
        hook: None,
        data: &[(0x1423_bf50, b"UserProfilePopout")],
        evidence: &[
            // The view's user is what Phoenix looks up in its Users store
            (0x0115_d220, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0xb8, 0x48, 0x1a, 0, 0]),
            (0x0115_d260, &[0x48, 0x89, 0xd7]),
            (0x0115_d2d3, &[0xb9, 0xa0, 0x3a, 0, 0, 0x48, 3, 0x0e, 0x4c, 0x8d, 0xb7, 0x60, 0x26, 0, 0, 0x4c, 0x89, 0xf2]),
            (0x08f6_548d, &[0xb9, 0xa0, 0x3a, 0, 0]),
            // Kind 0 is the one Phoenix calls UserProfilePopout
            (0x0116_ca31, &[0x49, 0x8d, 0x8e, 0x71, 0x2c, 0, 0]),
            (0x0116_d4d3, &[0x48, 0x8b, 0x85, 0x10, 0x27, 0, 0, 0x80, 0x38, 0, 0x74, 0x10]),
            (0x0116_d554, &[0x48, 0x8d, 5, 0xf5, 0xe9, 0xc, 0x13]),
            // The badges, the last part under the name, then the name's own row and the view's kind
            (0x0116_03f3, &[0x48, 0x8d, 0x8d, 0x90, 0x17, 0, 0]),
            (PROFILE_BADGES_SITE + 5, &[0x90, 0x40, 0x88, 0xb5, 0x95, 0x19, 0, 0]),
            (0x0116_0539, &[0x48, 0x89, 0xf1, 0x4c, 0x89, 0xf2]),
            (PROFILE_NAME_SITE + 5, &[0x90, 0x48, 0x89, 0x85, 0x20, 0x15, 0, 0, 0x0f, 0xb6, 0x87, 0x71, 0x2c, 0, 0]),
            (PROFILE_NAME, &[0x55, 0x56, 0x48, 0x81, 0xec, 0xc8, 1, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0]),
            (PROFILE_PARTS_PUSH, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x48]),
            (PROFILE_PARTS_PUSH + 0x36, &[0x4d, 0x85, 0xc9, 0x74, 0x0b, 0x48, 0x8b, 0x46, 8, 0x4c, 0x89, 0x0c, 0xd0, 0x48, 0xff, 0xc2]),
        ],
    }
}

fn place_of(kind: u8) -> Option<Place> {
    match kind {
        0 => Some(Place::ProfilePopout),
        // Your own full profile, and the side panel
        1 | 2 => Some(Place::Profile),
        _ => None,
    }
}

unsafe fn view_strip(view: *const u8, slot: Slot) -> Element {
    let user = view.add(offset(PROFILE_USER, 0x2660) as usize).cast::<u64>().read_unaligned();
    place_of(*view.add(offset(PROFILE_KIND, 0x2c71) as usize)).map_or(null_mut(), |place| strip(user, place, slot))
}

unsafe extern "C" fn popout_badges(parts: *mut c_void, badges: Element, view: *const u8) {
    let push: unsafe extern "C" fn(*mut c_void, Element) = transmute(at(PROFILE_PARTS_PUSH));
    push(parts, badges);
    push(parts, view_strip(view, Slot::ProfileBadges));
}

unsafe extern "C" fn popout_name(row: Element, name: *mut c_void, view: *const u8) -> Element {
    let add_name: Child = transmute(at(PROFILE_NAME));
    let row = add_name(row, name);
    let icons = view_strip(view, Slot::AfterName);
    if icons.is_null() {
        return row;
    }
    let child: Child = transmute(at(DIV_APPEND));
    child(row, icons)
}

const FULL_NAME_SITE: usize = 0x08e4_aa9f;
const FULL_CHILD: usize = 0x08dd_7090;
const FULL_USER: usize = 0x08e4_a971;

/// Someone else's full profile. Your own is drawn at the popout's site, as kind 1.
pub(crate) fn profile_group() -> Group {
    Group {
        name: "native_profile_full",
        active: &PROFILE,
        layout: Layout {
            // The person's id in the view, in the profile's data and in the card's; the view's kind
            moves: &[&[0x08f6_5495, 0x08fb_2d52], &[0x0911_1697, 0x08f3_32c6], &[0x08f3_3e0f, FULL_USER], &[0x0100_d184], USERS],
            // The id is handed on through these places in the frame
            apart: &[
                (0x08fb_2e64, 0x08fb_2fe5), (0x08fb_2e64, 0x08fb_3009), (0x08fb_307d, 0x08fb_30df), (0x08fb_30d1, 0x08fb_328c), (0x08f3_3458, 0x08f3_3885),
                (0x08fb_3285, 0x08fb_4180), (0x08fb_4179, 0x08fb_41b4), (0x08fb_41ad, 0x08fb_67dc), (0x08fb_41ad, 0x08fb_684b),
            ],
            ..Default::default()
        },
        uses: &[],
        sites: vec![Site::with(FULL_NAME_SITE, FULL_CHILD, full_name as *const (), &[Extra::Value(Arg::R8, FULL_USER)])],
        hook: None,
        data: &[(0x1725_fe2b, b"profile-name"), (0x1423_c193, b"UserProfileSidebar")],
        evidence: &[
            // The popout's name function runs for every kind; 1 then goes into the modal, 2 is UserProfileSidebar
            (0x0100_c8f9, &[0x4c, 0x8d, 0x85, 0xf0, 0x37, 0, 0, 0x4c, 0x89, 0xf2, 0x4d, 0x89, 0xf9, 0xe8, 0x15, 9, 0x15, 0]),
            (0x0100_d184, &[0x41, 0x8a, 0x86, 0x71, 0x2c, 0, 0]),
            (0x0100_d1a2, &[0x3c, 1, 0x0f, 0x85, 0xb5, 0, 0, 0]),
            (0x0100_d239, &[0xe8, 0x56, 0xb3, 0x1b, 0]),
            (0x0116_d958, &[0x48, 0x8b, 0x8d, 0x10, 0x27, 0, 0, 0x80, 0x39, 2, 0x75, 0x7c]),
            (0x0116_d9aa, &[0x48, 0x8d, 5, 0xe2, 0xe7, 0xc, 0x13]),
            (0x0115_d2d3, &[0xb9, 0xa0, 0x3a, 0, 0]),
            // The view's user, at +0x788, is what Phoenix looks up in its Users store
            (0x08f6_5466, &[0x48, 0x89, 0xd7]),
            (0x08f6_548d, &[0xb9, 0xa0, 0x3a, 0, 0, 0x48, 3, 0xb, 0x48, 0x8d, 0x97, 0x88, 7, 0, 0, 0xe8, 0x3f, 0xf8, 0xce, 3]),
            // It goes to +0x478 of the profile's data
            (0x08fb_2d52, &[0x48, 0x8b, 0x99, 0x88, 7, 0, 0]),
            (0x08fb_2e64, &[0x48, 0x89, 0x9d, 0xe0, 0x30, 0, 0]),
            (0x08fb_2fe5, &[0x48, 0x8b, 0x9d, 0xe0, 0x30, 0, 0]),
            (0x08fb_3009, &[0x48, 0x8b, 0x9d, 0xe0, 0x30, 0, 0]),
            (0x08fb_307d, &[0x48, 0x89, 0x9d, 0x48, 5, 0, 0]),
            (0x08fb_30d1, &[0x48, 0x8d, 0x8d, 0x20, 0x25, 0, 0, 0x48, 0x8d, 0xb5, 0xf0, 0x2d, 0, 0, 0x4c, 0x8d, 0x85, 0x38, 5, 0, 0]),
            (0x08fb_30f0, &[0xe8, 0xaa, 0xc5, 0x15, 0]),
            (0x0910_f6ec, &[0x4d, 0x8b, 0x60, 0x10]),
            (0x0910_f836, &[0x4d, 0x89, 0xee, 0x4d, 0x89, 0xe7]),
            (0x0910_f862, &[0x4d, 0x89, 0xe7]),
            (0x0911_1697, &[0x4d, 0x89, 0xbe, 0x78, 4, 0, 0]),
            (0x08fb_3285, &[0x48, 0x8d, 0x8d, 8, 0x0c, 0, 0, 0x48, 0x8d, 0x95, 0x20, 0x25, 0, 0, 0x41, 0xb8, 0xa8, 4, 0, 0]),
            // Then to +0x258 of the card's
            (0x08fb_4179, &[0x48, 0x8d, 0x8d, 0x78, 2, 0, 0, 0x48, 0x8d, 0x95, 8, 0x0c, 0, 0]),
            (0x08fb_4191, &[0xe8, 0xca, 0xf0, 0xf7, 0xff]),
            (0x08f3_329d, &[0x49, 0x89, 0xd6, 0x48, 0x89, 0xcb]),
            (0x08f3_32c6, &[0x4d, 0x8b, 0xae, 0x78, 4, 0, 0]),
            (0x08f3_3458, &[0x4c, 0x89, 0xad, 0xe8, 0x0d, 0, 0]),
            (0x08f3_3885, &[0x4c, 0x8b, 0xad, 0xe8, 0x0d, 0, 0]),
            (0x08f3_3e0f, &[0x4c, 0x89, 0xab, 0x58, 2, 0, 0]),
            (0x08fb_41ad, &[0x48, 0x8d, 0x8d, 0xb0, 0x10, 0, 0, 0x48, 0x8d, 0x95, 0x78, 2, 0, 0, 0x41, 0xb8, 0xc0, 2, 0, 0]),
            // The card's data goes down to the function that draws the name, last from rcx to rsi
            (0x08fb_67dc, &[0x48, 0x8d, 0x85, 0xb0, 0x10, 0, 0, 0x48, 0x89, 0x86, 0x90, 5, 0, 0]),
            (0x08fb_684b, &[0x48, 0x8d, 0x85, 0xb0, 0x10, 0, 0, 0x48, 0x89, 0x87, 0, 1, 0, 0]),
            (0x08e4_c543, &[0x4c, 0x8b, 0xb5, 0xb0, 0x0a, 0, 0]),
            (0x08e4_c579, &[0x4c, 0x89, 0xf1]),
            (0x08e4_c6a2, &[0x4c, 0x8b, 0xb5, 0x88, 0x0c, 0, 0]),
            (0x08e4_c6df, &[0x4c, 0x89, 0xf1]),
            (0x08e6_ca12, &[0x48, 0x8b, 0x9d, 0xb0, 0x0a, 0, 0]),
            (0x08e6_ca4c, &[0x48, 0x89, 0xd9]),
            (0x08e6_cc24, &[0x48, 0x8b, 0x9d, 0x88, 0x0c, 0, 0]),
            (0x08e6_cc65, &[0x48, 0x89, 0xd9]),
            (0x08e4_7574, &[0x48, 0x89, 0xce]),
            (0x08e4_7e6d, &[0x48, 0x89, 0xf1]),
            (0x08e4_7e7c, &[0xe8, 0xaf, 0xdb, 0xff, 0xff]),
            (0x08e4_5a5e, &[0x48, 0x89, 0xcf]),
            (0x08e4_5e53, &[0x48, 0x89, 0xf9, 0x48, 0x89, 0xf2, 0xe8, 0xdb, 0x49, 0, 0]),
            (0x08e4_a86e, &[0x48, 0x89, 0xce]),
            // The element called profile-name is rdi and gets the text, from the card's +0x138; the result is kept in r14
            (0x08e4_a90c, &[0x4c, 0x8d, 0x35, 0x18, 0x55, 0x41, 0xe, 0x41, 0xb8, 0xc, 0, 0, 0, 0x48, 0x89, 0xc1]),
            (0x08e4_a925, &[0x48, 0x89, 0xc7]),
            // The person's id, in the card's data
            (FULL_USER, &[0x48, 0x8b, 0x86, 0x58, 2, 0, 0]),
            (0x08e4_aa18, &[0x48, 0x8d, 0x96, 0x38, 1, 0, 0]),
            (0x08e4_aa99, &[0x48, 0x89, 0xf9, 0x48, 0x89, 0xc2]),
            (FULL_NAME_SITE + 5, &[0x90, 0x49, 0x89, 0xc6]),
            (FULL_CHILD, &[0x55, 0x56, 0x48, 0x81, 0xec, 0x88, 0, 0, 0]),
        ],
    }
}

unsafe extern "C" fn full_name(name: Element, text: Element, user: u64) -> Element {
    let add_text: Child = transmute(at(FULL_CHILD));
    let name = add_text(name, text);
    let icons = strip(user, Place::Profile, Slot::AfterName);
    if icons.is_null() {
        return name;
    }
    // The name isn't a flex row, and a long one may only shrink if the row around it can
    let new: unsafe extern "C" fn() -> Element = transmute(at(DIV_NEW));
    let row: unsafe extern "C" fn(Element) -> Element = transmute(at(DIV_ROW));
    let center: unsafe extern "C" fn(Element) -> Element = transmute(at(DIV_CENTER));
    let min_width: unsafe extern "C" fn(Element, f32) -> Element = transmute(at(DIV_MIN_WIDTH));
    let child: Child = transmute(at(DIV_APPEND));
    child(child(min_width(center(row(new())), 0.0), name), icons)
}

const VOICE_NAME_SITE: usize = 0x122f_4842;
const VOICE_CHILD: usize = 0x06c8_3d3c;
const VOICE_USER: usize = 0x122f_279d;
const VOICE_HANDLERS: usize = 0x122f_31e0;

pub(crate) fn voice_group() -> Group {
    Group {
        name: "native_voice_rows",
        active: &VOICE,
        layout: Layout {
            moves: &[&[0x122e_1db5, 0x122f_2796]],
            // The user's id and the name go through these places in the frame
            apart: &[(0x122e_18d6, 0x122e_1d54), (0x122f_384a, 0x122f_3ea5), (0x122f_384a, 0x122f_4810)],
            ..Default::default()
        },
        uses: &[],
        sites: vec![Site::with(VOICE_NAME_SITE, VOICE_CHILD, voice as *const (), &[Extra::Value(Arg::R8, VOICE_USER), Extra::Value(Arg::R9, VOICE_HANDLERS)])],
        hook: None,
        data: &[],
        evidence: &[
            // The row's model keeps the voice state's user at +0xe0
            (0x122e_18c5, &[0x4d, 0x8b, 0x4e, 0x48]),
            (0x122e_18d6, &[0x4c, 0x89, 0x8d, 0x68, 4, 0, 0]),
            (0x122e_1d54, &[0x48, 0x8b, 0x9d, 0x68, 4, 0, 0]),
            (0x122e_1db5, &[0x48, 0x89, 0x9e, 0xe0, 0, 0, 0]),
            // rcx is the model; the fifth argument is the handlers, whose +0x20 draws the name itself
            (0x122f_275c, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x88, 5, 0, 0]),
            (0x122f_2793, &[0x48, 0x89, 0xcb, 0x48, 0x8b, 0x89, 0xe0, 0, 0, 0, 0x48, 0x89, 0x8d, 0x80, 4, 0, 0]),
            (VOICE_HANDLERS, &[0x48, 0x8b, 0x95, 0x70, 5, 0, 0]),
            (0x122f_3224, &[0x48, 0x8b, 0x4a, 0x20, 0x48, 0x85, 0xc9, 0x0f, 0x84, 0xcc, 0, 0, 0]),
            // Either name ends up at +0x3e0 and is added to the row in rax
            (0x122f_384a, &[0x48, 0x89, 0x85, 0xe0, 3, 0, 0]),
            (0x122f_3ea5, &[0x48, 0x89, 0x85, 0xe0, 3, 0, 0]),
            (0x122f_4810, &[0x48, 0x8b, 0x95, 0xe0, 3, 0, 0]),
            (0x122f_483f, &[0x48, 0x89, 0xc1]),
            (VOICE_NAME_SITE + 5, &[0x90, 0x48, 0x8b, 0x95, 0x58, 4, 0, 0]),
            (VOICE_CHILD, &[0x55, 0x56, 0x48, 0x81, 0xec, 0x88, 0, 0, 0]),
        ],
    }
}

unsafe extern "C" fn voice(row: Element, name: Element, user: u64, handlers: *const usize) -> Element {
    let add: Child = transmute(at(VOICE_CHILD));
    let icons = strip(user, Place::VoiceList, Slot::AfterName);
    if icons.is_null() {
        return add(row, name);
    }
    let child: Child = transmute(at(DIV_APPEND));
    // A name a handler drew isn't a flex row, so the icons go beside it
    if !handlers.is_null() && *handlers.add(4) == 0 {
        add(row, child(name, icons))
    } else {
        child(add(row, name), icons)
    }
}

const ACTIVE_NAME_SITE: usize = 0x02ac_5b84;
const ACTIVE_CHILD: usize = 0x0dcb_cd50;
/// What the card's title is: 2 when it's one person's name
const ACTIVE_KIND: usize = 0x02ac_53eb;
/// In the frame of the function that builds a card: the party's first person, and the column the name goes into
const PARTY_FIRST: usize = 0x02ac_4296;
const ACTIVE_COLUMN: usize = 0x02ac_5b7d;

pub(crate) fn active_now_group() -> Group {
    Group {
        name: "native_active_now",
        active: &ACTIVE_NOW,
        layout: Layout { apart: &[(0x02ac_2b8f, 0x02ac_39bc), (0x02ac_39ad, 0x02ac_428f), (PARTY_FIRST, 0x02ac_53c1)], ..Default::default() },
        uses: &[],
        sites: vec![Site::with(ACTIVE_NAME_SITE, ACTIVE_CHILD, active_now as *const (), &[Extra::Register(Arg::R9, ACTIVE_KIND)])],
        hook: None,
        data: &[],
        evidence: &[
            // +0x2440 in the frame is the party's first person, from the list at the party's +0x30
            (0x02ac_2b88, &[0x49, 0x8b, 0x47, 0x30, 0x48, 0x8b, 8, 0x48, 0x89, 0x8d, 0xa0, 0x23, 0, 0]),
            (0x02ac_39ad, &[0x48, 0x8d, 0x85, 0x78, 0x17, 0, 0]),
            (0x02ac_39bc, &[0x48, 0x8b, 0x8d, 0xa0, 0x23, 0, 0, 0x48, 0x89, 0x48, 0x70]),
            (0x02ac_428f, &[0x48, 0x8b, 0x85, 0xe8, 0x17, 0, 0, 0x48, 0x89, 0x85, 0x40, 0x24, 0, 0]),
            // The title: 2 in its +0x18 when the party is one person, whose name it then is
            (0x02ac_53c1, &[0x4c, 0x8b, 0x85, 0x40, 0x24, 0, 0]),
            (0x02a6_fbab, &[0x48, 0x83, 0x7a, 0x50, 1, 0x0f, 0x85]),
            (0x02a6_fbd3, &[0x31, 0xd2, 0x49, 0x89, 0xf1]),
            (0x02a6_fdb7, &[0x48, 0xc7, 0x43, 0x18, 2, 0, 0, 0]),
            (0x02ac_53ce, &[0x48, 0x8d, 0xb5, 0x30, 0x18, 0, 0]),
            (ACTIVE_KIND, &[0x4c, 0x8b, 0x76, 0xf8]),
            (0x02ac_53fe, &[0x49, 0x83, 0xfe, 2, 0x0f, 0x85]),
            // The name goes into a column, with the subtitle after it
            (0x02ac_5b43, &[0x0f, 0x10, 0x85, 0x38, 0x23, 0, 0]),
            (0x02ac_5b51, &[0x4c, 0x8d, 0x85, 0x70, 0x20, 0, 0]),
            (0x02ac_5b76, &[0x48, 0x8d, 0x8d, 0x90, 0x0f, 0, 0, 0x48, 0x8d, 0x95, 0x10, 0x18, 0, 0]),
            (ACTIVE_NAME_SITE + 5, &[0x90, 0x0f, 0x28, 0x85, 0x40, 0x22, 0, 0]),
            (ACTIVE_CHILD, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x78]),
            // Style: display flex, items centred
            (0x0cff_d74f, &[0xc6, 0x80, 0x77, 2, 0, 0, 1]),
            (0x0b52_4a83, &[0xc6, 0x80, 0x79, 2, 0, 0, 4]),
        ],
    }
}

unsafe extern "C" fn active_now(out: *mut Div, column: *mut Div, name: *mut [u64; 4], kind: u64) -> *mut Div {
    let child: unsafe extern "C" fn(*mut Div, *mut Div, *mut [u64; 4]) -> *mut Div = transmute(at(ACTIVE_CHILD));
    let icons = catch_unwind(|| crate::cost::ui(crate::cost::Group::Rows, || {
        if kind != 2 {
            return vec![];
        }
        let user = column.byte_offset((offset(PARTY_FIRST, 0x2440) - offset(ACTIVE_COLUMN, 0x1810)) as isize).cast::<u64>().read_unaligned();
        marks(user, Place::ActiveNow)
    }))
    .unwrap_or_default();
    if icons.is_empty() {
        return child(out, column, name);
    }
    let mut named = crate::cost::ui(crate::cost::Group::Rows, || {
        let arena = Arena::get();
        let (mut row, mut holder) = (arena.flex(), arena.div());
        // A long name may shrink, the icons after it may not
        for div in [&mut row, &mut holder] {
            px(arena.style_mut(div), 0x1f8, 0.0);
        }
        arena.push_any(&mut holder, name);
        let row_ptr = (&mut row as *mut Div).cast();
        arena.child(row_ptr, &mut holder);
        for icon in &icons {
            arena.tagged_box(row_ptr, &icon.url, ICON, GAP, icon.tag);
        }
        arena.any(&mut row)
    });
    child(out, column, &mut named)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_need_both_groups() {
        assert_eq!([0, 1, 2, 3].map(place_of), [Some(Place::ProfilePopout), Some(Place::Profile), Some(Place::Profile), None]);
        for (popout, full) in [(false, true), (true, false), (true, true)] {
            POPOUT.store(popout, Ordering::Release);
            PROFILE.store(full, Ordering::Release);
            assert_eq!(ready(Place::Profile), popout && full);
        }
        POPOUT.store(false, Ordering::Release);
        PROFILE.store(false, Ordering::Release);
    }
}
