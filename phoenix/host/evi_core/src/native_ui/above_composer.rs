//! Buttons above the message box (`Mount::AboveComposer`), laid out by Phoenix (2.0.101989).
//!
//! chat/composer.rs builds `composer-area`, a block whose one child in the flow is the message box
//! (wrapped for its shake); the typing line hangs above it on its own. The row goes into that block
//! just before the message box, so the chat gives up its height and nothing is covered.
use super::{
    header::{attach_mouse_up, flex_none, DIV_INTERACTIVITY},
    mounts, rail, *,
};
use crate::{
    native_rows::{
        actions::{GROUP_HOVER, THREAD_F32, ZOOM},
        lists::{fill, px, Arena, Div},
    },
    plugins::{
        people::{self, token_argb},
        services,
    },
};
use evi_plugin::extensions::ui::ButtonStyle;
use std::{
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
};

static READY: AtomicBool = AtomicBool::new(false);

const MESSAGE_BOX_SITE: usize = 0x0618_b362;
const AREA_CHILD_FN: usize = 0x0b7e_b190;

pub(crate) fn available() -> bool {
    composer_ready() && mounts::can_draw() && header::available()
}

const USES: &[usize] = &[ZOOM, THREAD_F32, rail::SET_GROUP_FN, GROUP_HOVER, DIV_INTERACTIVITY];
const EVIDENCE: &[Check] = &[
    // `lea rcx, "composer-shaker"; mov edx, 15`: the message box's shake, before the call
    (0x0618_b2d9, &[0x48, 0x8d, 0xd, 0x98, 0x87, 0x7a, 0xe, 0xba, 0xf, 0, 0, 0]),
    // out, parent (composer-area) and child (the message box) of the call
    (0x0618_b34d, &[0x48, 0x8d, 0x8d, 0x40, 0x1f, 0, 0, 0x48, 0x8d, 0x95, 0xd0, 0x17, 0, 0, 0x4c, 0x8d, 0x85, 0, 7, 0, 0]),
    // `child(out, parent, child)`: the child's element pushed on the parent itself, which is
    // then moved to `out` (0x88 bytes)
    (AREA_CHILD_FN, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x78, 0x48, 0x8d, 0x6c, 0x24, 0x70]),
    (0x0b7e_b1c7, &[0x48, 0x8d, 0x55, 0xd0, 0x48, 0x8b, 0x4d, 0xf8, 0xe8, 0x3c, 0xa9, 0x74, 1, 0x90, 0x41, 0xb8, 0x88, 0, 0, 0]),
    // Style: display flex, items centred, padding left and right
    (0x0cff_d74f, &[0xc6, 0x80, 0x77, 2, 0, 0, 1]),
    (0x0b52_4a83, &[0xc6, 0x80, 0x79, 2, 0, 0, 4]),
    (0x0b1e_3ee3, &[0x48, 0x89, 0x88, 0xb0, 1, 0, 0, 0x48, 0x89, 0x88, 0xa0, 1, 0, 0]),
];
static ALL_USES: [usize; USES.len() + compose::USES.len()] = both(USES, compose::USES, 0);
static ALL_EVIDENCE: [Check; EVIDENCE.len() + compose::EVIDENCE.len()] = both(EVIDENCE, compose::EVIDENCE, (0, &[]));

const fn both<T: Copy, const N: usize>(a: &[T], b: &[T], blank: T) -> [T; N] {
    let (mut all, mut i) = ([blank; N], 0);
    while i < N {
        all[i] = if i < a.len() { a[i] } else { b[i - a.len()] };
        i += 1;
    }
    all
}

/// This group's hooks serve both the row above the message box and the box itself (`compose`)
pub(super) fn composer_ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub(super) fn group() -> Group {
    Group {
        name: "native_above_composer",
        active: &READY,
        layout: Layout { moves: compose::MOVES, ..Default::default() },
        uses: &ALL_USES,
        sites: vec![Site::new(MESSAGE_BOX_SITE, AREA_CHILD_FN, detour as *const ()), compose::site()],
        hook: None,
        data: &[(0x1493_3a78, b"composer-shaker")],
        evidence: &ALL_EVIDENCE,
    }
}

/// Straight ARGB: (background, text)
fn colours(style: ButtonStyle, disabled: bool, icon: u32) -> (u32, u32) {
    let faint = |argb: u32, alpha: u32| (argb & 0x00ff_ffff) | alpha << 24;
    match style {
        _ if disabled => (faint(icon, 0x14), faint(icon, 0x80)),
        ButtonStyle::Primary => (0xff58_65f2, 0xffff_ffff),
        ButtonStyle::Danger => (0xffda_373c, 0xffff_ffff),
        _ => (faint(icon, 0x29), icon),
    }
}

/// For all plugins together
const MOST: usize = 8;
/// A hover group each, so the mouse on one doesn't light the others
const NAMES: [&str; MOST] = [
    "evi-above-composer-0", "evi-above-composer-1", "evi-above-composer-2", "evi-above-composer-3",
    "evi-above-composer-4", "evi-above-composer-5", "evi-above-composer-6", "evi-above-composer-7",
];
/// Before the zoom
const HIGH: f32 = 24.0;
const ICON: f32 = 16.0;

unsafe fn content(arena: &Arena, button: &services::BarButton, ink: u32, gap: f32, z: f32) -> Option<Div> {
    let icon = button.image.as_ref().and_then(|image| motion::art(image, button.owner(), ink, ICON * z));
    if icon.is_none() && button.label.is_empty() {
        return None;
    }
    let mut row = arena.flex();
    if let Some(art) = &icon {
        arena.child((&mut row as *mut Div).cast(), &mut art.icon(arena));
    }
    if !button.label.is_empty() {
        let mut label = mounts::text(arena, &button.label, mounts::BODY_XS_MEDIUM, ink);
        if icon.is_some() {
            px(arena.style_mut(&mut label), 0x230, gap * z);
        }
        arena.child((&mut row as *mut Div).cast(), &mut label);
    }
    if let Some(art) = icon {
        art.follow(arena, &mut row);
    }
    Some(row)
}

unsafe fn sized(style: *mut u8, height: f32, padding: f32) {
    for (at, value) in [(0x1f0, height), (0x1b0, padding), (0x1a0, padding)] {
        px(style, at, value);
    }
}

unsafe fn pressable(arena: &Arena, div: &mut Div, button: services::BarButton) {
    if !button.disabled {
        *arena.style_mut(div).add(0x27d) = 5; // CursorStyle::PointingHand
        attach_mouse_up(div, Box::new(move |_| button.press()));
    }
}

unsafe fn chip(arena: &Arena, button: services::BarButton, z: f32) -> Option<Div> {
    let style = if button.active { ButtonStyle::Primary } else { button.style };
    let (back, ink) = colours(style, button.disabled, people::interactive_argb());
    let mut chip = content(arena, &button, ink, 6.0, z)?;
    let s = arena.style_mut(&mut chip);
    sized(s, HIGH * z, 10.0 * z);
    rail::corners(s, 4.0 * z);
    fill(s, mounts::hsla(back));
    pressable(arena, &mut chip, button);
    Some(chip)
}

/// The content is there twice, one over the other: a picture can't change its colour, so the mouse swaps which shows
unsafe fn segment(arena: &Arena, button: services::BarButton, name: &'static str, z: f32) -> Option<Div> {
    let resting = match button.active {
        true => token_argb(&["interactive-text-active", "text-strong"]),
        false => token_argb(&["interactive-text-default", "interactive-icon-default", "icon-muted"]),
    };
    let ink = if button.disabled { colours(button.style, true, resting).1 } else { resting };
    let padded = |ink| {
        let mut content = content(arena, &button, ink, 12.0, z)?;
        sized(arena.style_mut(&mut content), (HIGH - 2.0) * z, 8.0 * z);
        Some(content)
    };
    let mut segment = arena.flex();
    let s = arena.style_mut(&mut segment);
    *s.add(0x275) = 0; // Position::Relative
    px(s, 0x1f0, (HIGH - 2.0) * z);
    let inside = (&mut segment as *mut Div).cast();
    let mut layer = padded(ink)?;
    if button.disabled {
        arena.child(inside, &mut layer);
        return Some(segment);
    }
    let mut lit = padded(token_argb(&["interactive-text-hover", "text-strong"]))?;
    arena.child(inside, &mut rail::hovering(layer, name, 0, |s| rail::opacity(s, 0.0)));
    let s = arena.style_mut(&mut lit);
    *s.add(0x275) = 1; // Position::Absolute
    px(s, 0x1c8, 0.0);
    px(s, 0x1e0, 0.0);
    rail::opacity(s, 0.0);
    arena.child(inside, &mut rail::hovering(lit, name, 0, |s| rail::opacity(s, 1.0)));
    pressable(arena, &mut segment, button);
    let set_group: unsafe extern "C" fn(*mut Div, *mut Div, *const u8, usize) -> *mut Div = transmute(at(rail::SET_GROUP_FN));
    Some(rail::made(|out| { set_group(out, &mut segment, name.as_ptr(), name.len()); }))
}

/// The edge is a surface of its own under the bar's, 1 px larger all around
unsafe fn joined(arena: &Arena, buttons: Vec<services::BarButton>, names: &[&'static str], z: f32) -> Option<Div> {
    let line = mounts::hsla(token_argb(&["border-subtle", "border-normal"]));
    let mut bar = arena.flex();
    let s = arena.style_mut(&mut bar);
    px(s, 0x1f0, (HIGH - 2.0) * z);
    rail::corners(s, (HIGH / 2.0 - 1.0) * z);
    fill(s, mounts::hsla(token_argb(&["background-surface-high", "background-base-low"])));
    let inside = (&mut bar as *mut Div).cast();
    let mut first = true;
    for mut segment in buttons.into_iter().zip(names).filter_map(|(b, name)| segment(arena, b, name, z)) {
        if !std::mem::take(&mut first) {
            let mut divider = arena.cell(z, (HIGH - 2.0) * z);
            let s = arena.style_mut(&mut divider);
            flex_none(s);
            fill(s, line);
            arena.child(inside, &mut divider);
        }
        arena.child(inside, &mut segment);
    }
    if first {
        return None;
    }
    let mut edge = mounts::flex(arena, 0.0, [z; 4]);
    let s = arena.style_mut(&mut edge);
    px(s, 0x1f0, HIGH * z);
    rail::corners(s, HIGH / 2.0 * z);
    fill(s, line);
    arena.child((&mut edge as *mut Div).cast(), &mut bar);
    Some(edge)
}

unsafe fn add_row(area: *mut Div) {
    let Some(bars) = services::above_composer().filter(|b| !b.is_empty()) else { return };
    let (arena, z) = (Arena::get(), rail::zoom());
    let mut parts = Vec::new();
    let mut names = &NAMES[..];
    for bar in bars {
        let shown = bar.buttons.len().min(names.len());
        let (own, rest) = names.split_at(shown);
        names = rest;
        let buttons = bar.buttons.into_iter().take(shown);
        if bar.joined {
            parts.extend(joined(&arena, buttons.collect(), own, z));
        } else {
            parts.extend(buttons.filter_map(|b| chip(&arena, b, z)));
        }
    }
    if parts.is_empty() {
        return;
    }
    let mut row = arena.flex();
    px(arena.style_mut(&mut row), 0x1f0, 32.0 * z);
    for (i, mut part) in parts.into_iter().enumerate() {
        if i > 0 {
            px(arena.style_mut(&mut part), 0x230, 8.0 * z);
        }
        arena.child((&mut row as *mut Div).cast(), &mut part);
    }
    arena.child(area.cast(), &mut row);
}

type ChildFn = unsafe extern "C" fn(*mut Div, *mut Div, *mut u8) -> *mut Div;

unsafe extern "C" fn detour(out: *mut Div, area: *mut Div, message_box: *mut u8) -> *mut Div {
    if available() && !area.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| add_row(area))));
    }
    let orig: ChildFn = transmute(at(AREA_CHILD_FN));
    orig(out, area, message_box)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_stay_readable() {
        let icon = 0xffb5_bac1;
        assert_eq!(colours(ButtonStyle::Secondary, false, icon), (0x29b5_bac1, icon));
        assert_eq!(colours(ButtonStyle::Primary, true, icon), (0x14b5_bac1, 0x80b5_bac1), "disabled wins");
        assert_eq!(colours(ButtonStyle::Primary, false, icon).1, 0xffff_ffff);
    }
}
