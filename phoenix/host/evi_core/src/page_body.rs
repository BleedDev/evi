//! Evi's settings pages get a page of their own in Phoenix's settings.
//!
//! Evi's rows borrow the ids of pages a normal account never sees (lib.rs), so Phoenix built that
//! page, Discord's staff's, and Evi's was drawn over it: whatever was see-through showed it, and it
//! kept its own focus and scrolling underneath. One function makes the body of every settings page
//! (`Body::find`); for Evi's rows it's now an empty box of Evi's, as Phoenix makes the box around
//! its own native pages, without Discord's page in it. Phoenix never lays out or draws that page.
//! A page that's drawn in Phoenix's own frame gets Evi's element in that box (page_element.rs).

use crate::{hook, log, scan::Image};
use retour::GenericDetour;
use std::sync::{atomic::{AtomicU8, Ordering}, OnceLock};

type Div = *mut u8;
type BodyFn = extern "system" fn(body: *const u8, window: usize, cx: usize) -> Div;
type NewFn = extern "system" fn() -> Div;
type IdFn = extern "system" fn(Div, *const u8, usize) -> Div;
type StyleFn = extern "system" fn(Div) -> Div;

static BODY: OnceLock<GenericDetour<BodyFn>> = OnceLock::new();
static MAKE: OnceLock<Make> = OnceLock::new();
/// The page settings' header was last built for (a page id; 0 is none of Evi's)
static PAGE: AtomicU8 = AtomicU8::new(0);

const NAME: &[u8] = b"us-page-native";
/// (static: Phoenix keeps the pointer)
static ID: &[u8] = b"evi-page";

struct Make {
    new: NewFn,
    id: IdFn,
    styles: Vec<StyleFn>,
}

/// What `find` found
pub struct Body {
    pub at: usize,
    pub new: usize,
    pub id: usize,
    /// Each takes the box and gives it back filled out: size, shrink, grow
    pub styles: Vec<usize>,
}

/// Phoenix builds settings for this page (its header comes first, lib.rs)
pub fn shows(page: u8) {
    PAGE.store(page, Ordering::Release);
}

extern "system" fn body_hook(body: *const u8, window: usize, cx: usize) -> Div {
    let page = PAGE.load(Ordering::Acquire);
    if crate::settings_section::evi_row(page).is_some() {
        // One Evi draws itself: Phoenix makes the box as for a page of its own, around Evi's element
        if let Some(page) = crate::pages::of_row(crate::settings_section::evi_row(page)).filter(|p| crate::in_frame::shows(p)) {
            if let Some(ours) = unsafe { crate::page_element::body(body, page) } {
                return BODY.get().unwrap().call((&ours as *const crate::page_element::Body).cast(), window, cx);
            }
        }
        if let Some(m) = MAKE.get() {
            // As Phoenix does it: the box, its name, what fills the pane
            let named = (m.id)((m.new)(), ID.as_ptr(), ID.len());
            return m.styles.iter().fold(named, |d, style| style(d));
        }
    }
    BODY.get().unwrap().call(body, window, cx)
}

/// The function that makes a settings page's body, and what it makes its native pages' box with:
/// `match body { native => div().id("us-page-native").size_full()….child(page), .. }`, one call after
/// another on what the last gave back
pub unsafe fn find(img: &Image) -> Result<Vec<Body>, String> {
    let names = img.find_bytes_anywhere(NAME);
    let mut found: Vec<Body> = Vec::new();
    for lea in img.find_leas(&names) {
        let Some((s, e)) = img.function_bounds(lea) else { continue };
        if e - s > 0x300 || found.iter().any(|b| b.at == s) {
            continue;
        }
        let bytes = |a: usize, n: usize| if a >= s && a + n <= e { std::slice::from_raw_parts(a as *const u8, n) } else { &[][..] };
        // The choice between the three kinds of body, before anything is made
        let head = bytes(s, 0x40.min(e - s));
        if !head.windows(4).any(|w| w == [0x48, 0x83, 0xf9, 0x02]) || !head.windows(3).any(|w| w == [0x83, 0xf8, 0x01]) {
            continue;
        }
        let Some(b) = chain(img, s, e, &bytes) else { continue };
        found.push(b);
    }
    if found.is_empty() {
        return Err("no function makes settings pages' bodies as Evi knows it".into());
    }
    Ok(found)
}

/// `call new; lea rdx,[name]; mov r8d,14; mov rcx,rax; call id; (mov rcx,rax; call style)…`
unsafe fn chain<'a>(img: &Image, s: usize, e: usize, bytes: &dyn Fn(usize, usize) -> &'a [u8]) -> Option<Body> {
    let call = |a: usize| {
        let to = (bytes(a, 1) == [0xe8]).then(|| img.rel32_target(a + 1))?;
        (to >= img.text.0 && to < img.text.0 + img.text.1).then_some(to)
    };
    let to_next = |a: usize| (bytes(a, 3) == [0x48, 0x89, 0xc1]).then(|| call(a + 3)).flatten();
    for a in s..e {
        if bytes(a, 1) != [0xe8] || bytes(a + 5, 3) != [0x48, 0x8d, 0x15] || bytes(a + 12, 6) != [0x41, 0xb8, NAME.len() as u8, 0, 0, 0] {
            continue;
        }
        let name = img.rel32_target(a + 8);
        if !img.contains(name) || std::slice::from_raw_parts(name as *const u8, NAME.len()) != NAME {
            continue;
        }
        let (Some(new), Some(id)) = (call(a), to_next(a + 18)) else { continue };
        let styles: Vec<usize> = (0..8).map_while(|i| to_next(a + 26 + i * 8)).collect();
        if (1..8).contains(&styles.len()) {
            return Some(Body { at: s, new, id, styles });
        }
    }
    None
}

pub unsafe fn install(img: &Image) -> Result<usize, String> {
    let mut found = find(img)?;
    // (more than one: Phoenix's other settings windows have their own, and which is the user's isn't
    // known then)
    if found.len() != 1 {
        return Err(format!("{} functions make settings pages' bodies", found.len()));
    }
    let b = found.remove(0);
    let _ = MAKE.set(Make {
        new: std::mem::transmute::<usize, NewFn>(b.new),
        id: std::mem::transmute::<usize, IdFn>(b.id),
        styles: b.styles.iter().map(|&f| std::mem::transmute::<usize, StyleFn>(f)).collect(),
    });
    hook::install(&BODY, std::mem::transmute::<usize, BodyFn>(b.at), body_hook as BodyFn)?;
    log(&format!("settings: Evi's rows have pages of their own (page body at {:#x})", b.at - img.base));
    Ok(b.at)
}
