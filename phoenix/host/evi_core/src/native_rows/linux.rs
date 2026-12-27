//! Where the rows' places are on Linux. A row's builder is the one function that uses the texts its
//! elements are named with; what it calls to build them is known by its shape.
use super::*;
use crate::native_ui::{one, slot, Extra, Arg, Found, Function, Group, Reader, Site};

pub(crate) fn group() -> Group {
    Group { name: "native_person_rows", active: &READY, texts: TEXTS, files: &[MEDIA, HOSTED], find }
}

const TEXTS: &[&str] = &["friend-row-item", "friend-row-extras", "friend-name", "dm-name", "dm-name-box", "dm"];
/// Phoenix's images are made in functions with lines of both of these
const MEDIA: &str = "mana-image/src/media.rs";
const HOSTED: &str = "leyline/src/hosted.rs";

/// The friend's row, and where its frame has whose it is
pub(crate) fn friend_row(r: &Reader) -> Result<(std::rc::Rc<Function>, i32), String> {
    let f = r.with(&["friend-row-item", "friend-name", "friend-row-extras"])?;
    let mut users = Vec::new();
    for text in ["friend-row-item", "friend-row-extras"] {
        for i in r.uses(&f, text) {
            // `mov r,[user]`, then the element's name is written
            let load = (i.saturating_sub(5)..i).rev().find(|&k| f.code[k].op0_register().is_gpr64() && f.from_frame(k + 1, f.code[k].op0_register()).is_some());
            users.push(load.and_then(|k| slot(&f.code[k])).ok_or("a friend row's user isn't from its frame")?);
        }
    }
    let user = users[0];
    if users.iter().any(|&u| u != user) {
        return Err("a friend row's names say two users".into());
    }
    Ok((f, user))
}

/// The row of a direct message, where the key with its channel is made, and where its frame has that
pub(crate) fn dm_row(r: &Reader) -> Result<(std::rc::Rc<Function>, usize, i32), String> {
    let f = r.with(&["dm-name", "dm-name-box", "dm"])?;
    let named = r.uses(&f, "dm-name").into_iter().min().ok_or("a DM row has no name")?;
    let key = one(r.uses(&f, "dm").into_iter().filter(|&i| i > named && f.keyed(i).is_ok()).collect(), || "a DM row's key".into())?;
    let channel = f.keyed(key)?;
    Ok((f, key, channel))
}

/// Adds what may be there to a row: (out, row, maybe an element) -> out
fn is_tag(r: &Reader, t: usize) -> bool {
    r.body(t).len() <= 128 && r.has(t, &["48 8d 7e 40 48 89 d6", "ba 88 00 00 00"])
}

/// (out, parent, child) -> out: makes the child an element of any kind, and puts that in the parent's list
pub(crate) fn arena_child(r: &Reader) -> Result<usize, String> {
    let (f, _) = friend_row(r)?;
    r.callee(&f, 0, f.code.len(), "what puts an element in another", |t| r.body(t).len() <= 128 && r.has(t, &["48 89 d6 ff 15", "48 8d 7b 40 48 89 e6", "ba 88 00 00 00"]))
}

/// What Evi builds its own elements with. [new, style, into any, push]
pub(crate) fn arena(r: &Reader) -> Result<[usize; 4], String> {
    let (f, _) = friend_row(r)?;
    let end = f.code.len();
    let new = r.callee(&f, 0, end, "what makes an element", |t| r.has(t, &["bf f8 04 00 00", "ba f8 04 00 00", "48 c7 83 80 00 00 00 00 00 00 00"]))?;
    let child = r.function(arena_child(r)?)?;
    let [any, push] = r.calls(&child, 0, child.code.len())[..].iter().take(2).map(|c| c.1).collect::<Vec<_>>()[..] else {
        return Err("what puts an element in another calls something else".into());
    };
    // An element's style is only asked for by what the row calls
    let mut asked: Vec<usize> = Vec::new();
    for (_, t) in r.calls(&f, 0, end) {
        if r.body(t).len() <= 256 {
            // (what only goes on to another function has no size of its own)
            let Ok(t) = r.function(t) else { continue };
            asked.extend(r.calls(&t, 0, t.code.len()).iter().map(|c| c.1));
        }
    }
    asked.sort_unstable();
    asked.dedup();
    asked.retain(|&t| r.body(t).len() <= 64 && r.has(t, &["80 78 10 00", "48 8b 47 08 48 8b 80 48 04 00 00 c3"]));
    Ok([new, one(asked, || "an element's style".into())?, any, push])
}

/// [new, as big as its parent, into any]
fn image(r: &Reader) -> Result<[usize; 3], String> {
    let mut found = Vec::new();
    for f in r.from_files(&[MEDIA, HOSTED])? {
        let end = f.code.len();
        let new = r.callee(&f, 0, end, "what makes an image", |t| r.has(t, &["ba f8 04 00 00", "66 c7 83 38 05 00 00 01 00"]));
        let full = r.call(&f, 0, end, "what stretches an image", |t| r.body(t).len() <= 64 && r.has(t, &["48 8b 86 48 04 00 00", "48 b9 02 00 00 00 00 00 80 3f", "48 89 88 e8 01 00 00 48 89 88 f0 01 00 00", "ba 68 05 00 00"]));
        // (only one of them makes images that size)
        let (Ok(new), Ok((i, full))) = (new, full) else { continue };
        let (_, any) = r.next_call(&f, i)?;
        if !r.has(any, &["ba 68 05 00 00", "ba 68 05 00 00", "48 c7 43 18 00 00 00 00"]) {
            return Err("an image isn't used as it was".into());
        }
        found.push([new, full, any]);
    }
    found.sort_unstable();
    found.dedup();
    one(found, || "what makes images".into())
}

fn find(r: &Reader) -> Result<Found, String> {
    let [new, style, any, push] = arena(r)?;
    let [image, full, image_any] = image(r)?;
    let (friend, user) = friend_row(r)?;
    let (i, friend_tag) = r.call(&friend, 0, friend.code.len(), "a friend's tag", |t| is_tag(r, t))?;
    friend.lent(user, i)?;
    let friend_site = friend.still(i)?;
    let (dm, _, channel) = dm_row(r)?;
    let boxed = one(r.uses(&dm, "dm-name-box"), || "a DM's name".into())?;
    let (i, dm_tag) = r.call(&dm, boxed, dm.code.len(), "a DM's tag", |t| is_tag(r, t))?;
    dm.lent(channel, i)?;
    let dm_site = dm.still(i)?;
    Ok(Found {
        places: vec![
            (lists::NEW, new),
            (lists::STYLE, style),
            (lists::INTO_ANY, any),
            (lists::PUSH, push),
            (lists::IMG_NEW, image),
            (lists::IMG_SIZE_FULL, full),
            (lists::IMG_INTO_ANY, image_any),
            (lists::FRIEND_TAG, friend_tag),
            (lists::DM_TAG, dm_tag),
        ],
        offsets: vec![],
        sites: vec![
            Site::with(friend_site, friend_tag, lists::friend as *const (), vec![Extra::Value(Arg::Fourth, user)]),
            Site::with(dm_site, dm_tag, lists::dm as *const (), vec![Extra::Value(Arg::Fourth, channel)]),
        ],
    })
}

/// Rows that are kept between frames have elements of another kind: names in the member list and
/// above messages
pub(crate) mod kept {
    use super::*;
    use crate::cost;
    use iced_x86::{Mnemonic, OpKind, Register};
    use std::sync::atomic::AtomicBool;

    pub(crate) static READY: AtomicBool = AtomicBool::new(false);
    const SPECIAL: &str = "message-time-text";
    const MEMBER: &str = "member-row";
    // Only here: Windows has a function for each thing a style can say, here Evi says it itself
    const STYLE: usize = 0x0b10_9cc2;

    pub(crate) fn group() -> Group {
        Group { name: "native_kept_rows", active: &READY, texts: &[SPECIAL, MEMBER], files: &[], find }
    }

    /// An image with a side in pixels, from what it's to show: (out, text, side, kind) -> out
    const IMAGE_BUILD: &str = "f3 0f 11 87 88 00 00 00 f3 0f 11 87 8c 00 00 00 88 97 99 00 00 00";

    /// Whether `t` only sets that things in an element are centred: its first call asks for the style
    fn is_center(r: &Reader, t: usize) -> bool {
        r.body(t).len() <= 80 && r.has(t, &["48 89 38", "c6 80 77 02 00 00 01", "48 8b 44 24 08"])
    }

    fn find(r: &Reader) -> Result<Found, String> {
        // Above a message: (style, name, before, four that may follow), then a new element that's centred
        let mut above = Vec::new();
        for f in r.each(SPECIAL)? {
            let calls = r.calls(&f, 0, f.code.len());
            for w in calls.windows(3) {
                let close = w[2].0 - w[0].0 <= 7;
                let listed = |n: u64| f.code[w[0].0.saturating_sub(20)..w[0].0].iter().any(|c| is_store_to(c, Register::RCX, n));
                if close && is_center(r, w[2].1) && [0, 8, 16, 24].into_iter().all(listed) {
                    above.push((f.clone(), w[0], w[1].1, w[2].1));
                }
            }
        }
        let (f, (i, header), new, center) = one(above, || "a message's author".into())?;
        let header_site = f.still(i)?;
        let message = (0..f.code.len().min(40)).find(|&k| crate::native_ui::is_store(&f.code[k]) && f.code[k].op1_register() == Register::RDI && slot(&f.code[k]).is_some());
        let message = message.filter(|&k| f.holds(Register::RDI, 0, k)).and_then(|k| slot(&f.code[k])).ok_or("a message's row doesn't keep which it is")?;
        one(f.stores(message), || "a message in its row".into())?;

        let center = r.function(center)?;
        let style = r.calls(&center, 0, center.code.len()).first().ok_or("an element has no style")?.1;
        let inner = r.function(style)?;
        let inner = r.calls(&inner, 0, inner.code.len()).first().ok_or("a style isn't an element's")?.1;
        // (parent, child) -> parent
        let append = r.callee(&f, 0, f.code.len(), "what puts an element in a kept one", |t| r.body(t).len() <= 140 && r.has(t, &["48 89 38", "c7 06 00 00 00 00 48 89 5e 08"]))?;
        let appends = r.function(append)?;
        let [(_, first), (_, push), ..] = r.calls(&appends, 0, appends.code.len())[..] else { return Err("what puts an element in a kept one is unlike itself".into()) };
        if first != inner {
            return Err("a kept element is opened in two ways".into());
        }

        let build = one(r.img.find_text_hex(IMAGE_BUILD), || "what makes a small image".into())?;
        let build = r.img.function_start(build).ok_or("what makes a small image has no start")?;
        if !r.has(build, &["48 89 4f 78", "0f 11 4f 68", "c6 47 38 ff", "c6 87 84 00 00 00 02"]) {
            return Err("a small image isn't made as it was".into());
        }
        let mut made = Vec::new();
        for at in r.img.find_calls(build) {
            let Ok(f) = r.function(at) else { continue };
            if f.end - f.start <= 2000 {
                made.extend(r.calls(&f, 0, f.code.len()).into_iter().map(|c| c.1).filter(|&t| r.body(t).len() <= 192 && r.has(t, &["ba a8 00 00 00", "bf b8 00 00 00", "c7 03 07 00 00 00 48 c7 43 08 00 00 00 00 4c 89 7b 10"])));
            }
        }
        made.sort_unstable();
        made.dedup();
        let image_any = one(made, || "a small image as any element".into())?;

        // A member's name: (element, what follows it) -> element. The row starts by reading whose it is
        let mut members = Vec::new();
        for f in r.each(MEMBER)? {
            for (i, t) in r.calls(&f, 0, f.code.len()) {
                if r.body(t).len() <= 192 && r.has(t, &["80 7e 40 fe"]) {
                    members.push((f.clone(), i, t));
                }
            }
        }
        let places = vec![
            (DIV_NEW, new),
            (STYLE, style),
            (RVA_DIV_INNER, inner),
            (RVA_DIV_PUSH_CHILD, push),
            (RVA_ICON_BUILD, build),
            (RVA_ICON_INTO_ANY, image_any),
            (DIV_APPEND, append),
            (RVA_HEADER_FN, header),
        ];
        let mut sites = vec![Site::with(header_site, header, above_message as *const (), vec![Extra::Value(Arg::Fifth, message)])];
        for (f, i, t) in members {
            // `mov r,[member+n]` and `mov [frame],r`, with the member's flags read next to it
            let Some(user) = member(&f) else { continue };
            one(f.stores(user), || "a member in its row".into())?;
            // (there are a few of these functions, all alike)
            sites.push(Site::with(f.still(i)?, t, member_name as *const (), vec![Extra::Value(Arg::Third, user), Extra::Target(Arg::Fourth)]));
        }
        if sites.len() < 2 {
            return Err("a member's name wasn't found".into());
        }
        Ok(Found { places, offsets: vec![], sites })
    }

    fn is_store_to(c: &iced_x86::Instruction, base: Register, at: u64) -> bool {
        crate::native_ui::is_store(c) && c.memory_base() == base && c.memory_displacement64() == at
    }

    /// Where a member's row has whose it is in its frame: from its second argument's +0x270
    fn member(f: &Function) -> Option<i32> {
        let head = f.code.len().min(40);
        (0..head).find_map(|k| {
            let c = &f.code[k];
            let loads = c.mnemonic() == Mnemonic::Mov && c.op0_register().is_gpr64() && c.op1_kind() == OpKind::Memory && c.memory_displacement64() == 0x270;
            let base = c.memory_base();
            let from = loads && f.holds(base, 0, k) && (base == Register::RSI || f.code[..k].iter().any(|m| m.mnemonic() == Mnemonic::Mov && m.op0_register() == base && m.op1_kind() == OpKind::Register && m.op1_register() == Register::RSI));
            from.then(|| (k + 1..head).find(|&s| crate::native_ui::is_store(&f.code[s]) && f.code[s].op1_register() == c.op0_register() && slot(&f.code[s]).is_some())).flatten().and_then(|s| slot(&f.code[s]))
        })
    }

    type Div = *mut c_void;
    type AnyElement = [u8; 32];

    /// An element's style. Null when there's none
    unsafe fn style(div: &mut Div) -> *mut u8 {
        let style: unsafe extern "C" fn(*mut Div) -> *mut u8 = std::mem::transmute(at(STYLE));
        style(div)
    }

    /// As Windows' (phoenix.rs), without texts: plugins aren't offered those here
    pub(crate) unsafe fn append_marks(div_out: &mut Div, icons: &[RowIcon], side: f32, space: Option<Space>) {
        if icons.is_empty() || (space.is_none() && (*div_out).is_null()) || !crate::gpui_abi::memory::available() {
            return;
        }
        let new: unsafe extern "C" fn() -> Div = std::mem::transmute(at(DIV_NEW));
        let append: unsafe extern "C" fn(Div, Div) -> Div = std::mem::transmute(at(DIV_APPEND));
        let inner: unsafe extern "C" fn(*mut Div) -> *mut c_void = std::mem::transmute(at(RVA_DIV_INNER));
        let push: unsafe extern "C" fn(*mut c_void, *const AnyElement) = std::mem::transmute(at(RVA_DIV_PUSH_CHILD));
        let build: unsafe extern "C" fn(*mut [u8; 0xa8], *const [u64; 3], f32, u8) -> *mut c_void = std::mem::transmute(at(RVA_ICON_BUILD));
        let into_any: unsafe extern "C" fn(*mut AnyElement, *mut [u8; 0xa8]) -> *mut c_void = std::mem::transmute(at(RVA_ICON_INTO_ANY));
        if let Some(space) = space {
            let before = *div_out;
            let mut row = new();
            let s = style(&mut row);
            // Beside each other, centred
            *s.add(0x279) = 4;
            *s.add(0x277) = 1;
            lists::px(s, 0x200, space.icon);
            *div_out = if before.is_null() { row } else { append(row, before) };
        }
        for url in icons.iter().filter_map(RowIcon::picture) {
            let mut slot = new();
            let s = style(&mut slot);
            for at in [0x1e8, 0x1f0, 0x1f8] {
                lists::px(s, at, side);
            }
            // (Phoenix takes the text and the image, and frees them)
            let mut text = [0u64; 3];
            crate::gpui_abi::memory::smol(text.as_mut_ptr().cast(), url);
            let mut icon = [0u8; 0xa8];
            build(&mut icon, &text, side, 0);
            icon[0x9d] = 1; // As Phoenix's own images in its rows
            let mut any = [0u8; 32];
            into_any(&mut any, &mut icon);
            push(inner(&mut slot), &any);
            *div_out = append(*div_out, slot);
        }
    }

    unsafe extern "C" fn member_name(name: Div, tags: Div, user: u64, original: MemberName) -> Div {
        named_member(original(name, tags), user)
    }

    unsafe extern "C" fn above_message(style: Div, name: Div, before: Div, children: *mut Div, message: u64) -> Div {
        let original: HeaderFn = std::mem::transmute(at(RVA_HEADER_FN));
        if !children.is_null() && READY.load(Ordering::Acquire) {
            let _ = std::panic::catch_unwind(|| cost::ui(cost::Group::Rows, || marks_in_header(message, children)));
        }
        original(style, name, before, children)
    }
}
