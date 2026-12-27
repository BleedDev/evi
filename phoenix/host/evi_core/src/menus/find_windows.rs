//! Where Windows' Phoenix makes and draws its menus, for menus.rs, by how Discord's own code uses it.

use super::{Make, RED};
use crate::scan::Image;

pub(super) const PATH: &[u8] = b"discord-desktop-workspace/src\\menu.rs";

fn code(img: &Image) -> &'static [u8] {
    let (start, len) = img.text;
    unsafe { std::slice::from_raw_parts(start as *const u8, len) }
}

fn rel_call(code: &[u8], at: usize, start: usize) -> Option<usize> {
    (code.get(at) == Some(&0xe8) && at + 5 <= code.len()).then(|| {
        let rel = i32::from_le_bytes([code[at + 1], code[at + 2], code[at + 3], code[at + 4]]);
        (start + at + 5).wrapping_add_signed(rel as isize)
    })
}

/// The most common vote, if it has at least `min` and twice the runner-up's
fn winner(mut votes: Vec<usize>, min: usize) -> Option<usize> {
    votes.sort_unstable();
    let mut counts: Vec<(usize, usize)> = Vec::new();
    for v in votes {
        match counts.last_mut() {
            Some(c) if c.0 == v => c.1 += 1,
            _ => counts.push((v, 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    let first = *counts.first()?;
    let second = counts.get(1).map_or(0, |c| c.1);
    (first.1 >= min && first.1 >= second * 2).then_some(first.0)
}

/// A leaf (no calls before its first ret, within 0x200 bytes)
fn is_leaf(f: usize) -> bool {
    let c = unsafe { std::slice::from_raw_parts(f as *const u8, 0x200) };
    match c.iter().position(|&b| b == 0xc3) {
        Some(r) => !c[..r].contains(&0xe8),
        None => false,
    }
}

/// One of Discord's item constructors at `c[i]`: `lea rcx,[r+<row at>]; ...; mov r8d,<row size>;
/// call memcpy; mov qword [r+8],0 (an Rc<dyn Fn> action) ... mov qword [r],2`: (row at << 16 |
/// row size, what it called shortly before).
fn constructor(c: &[u8], i: usize, start: usize) -> Option<(usize, Vec<usize>)> {
    if i < 0x80 || i + 0x40 >= c.len() || c[i] != 0x41 || c[i + 1] != 0xb8 || c[i + 6] != 0xe8 {
        return None;
    }
    let j = i + 11;
    let rex = c[j];
    if !(rex == 0x48 || rex == 0x49) || c[j + 1] != 0xc7 || c[j + 2] & 0xf8 != 0x40 || c[j + 3] != 8 || c[j + 4..j + 8] != [0, 0, 0, 0] {
        return None;
    }
    let r = c[j + 2] & 7;
    if r == 4 || r == 5 {
        return None;
    }
    // mov qword [r],2 soon after
    if !(j + 8..j + 0x20).any(|k| c[k] == rex && c[k + 1] == 0xc7 && c[k + 2] == r && c[k + 3..k + 7] == [2, 0, 0, 0]) {
        return None;
    }
    let size = u32::from_le_bytes([c[i + 2], c[i + 3], c[i + 4], c[i + 5]]) as usize;
    // lea rcx,[r+disp8] shortly before
    let l = (i.saturating_sub(0x18)..i).rev().find(|&k| c[k] == rex && c[k + 1] == 0x8d && c[k + 2] == 0x48 | r)?;
    let row_at = c[l + 3] as usize;
    let mut seen: Vec<usize> = (l.saturating_sub(0x80)..l).filter_map(|k| rel_call(c, k, start)).collect();
    seen.sort_unstable();
    seen.dedup();
    Some(((row_at << 16) | size, seen))
}

/// MenuRow::new, where an item keeps its row and the row's size: what nearly all of Discord's item
/// constructors called shortly before. Kept with one of them, which is looked at again.
fn find_row_new(img: &Image) -> Option<(usize, usize, usize)> {
    let start = img.text.0;
    let c = code(img);
    let search = || {
        crate::scan::walk();
        let made: Vec<(usize, usize, Vec<usize>)> = (0x80..c.len().saturating_sub(0x40)).filter_map(|i| constructor(c, i, start).map(|(s, called)| (i, s, called))).collect();
        let f = winner(made.iter().flat_map(|m| m.2.iter().copied()).collect(), 20)?;
        let shape = winner(made.iter().map(|m| m.1).collect(), 20)?;
        let site = made.iter().find(|m| m.1 == shape && m.2.contains(&f))?.0;
        is_leaf(f).then_some([(f - img.base) as u64, shape as u64, (start + site - img.base) as u64])
    };
    let ok = |v: &[u64]| match *v {
        [] => true,
        [f, shape, site] => {
            let (f, site) = (img.base + f as usize, (img.base + site as usize).wrapping_sub(start));
            site < c.len() && constructor(c, site, start).is_some_and(|(s, called)| s as u64 == shape && called.contains(&f)) && f >= start && f + 0x200 < start + c.len() && is_leaf(f)
        }
        _ => false,
    };
    let v = crate::scans::get(img.id, "menus:row_new1", ok, || search().into_iter().flatten().collect());
    let [f, shape, _] = v[..] else { return None };
    Some((img.base + f as usize, shape as usize >> 16, shape as usize & 0xffff))
}

/// with_id(out, &item, id.ptr, id.len): what "mark-channel-read" (17 bytes) is passed to
fn find_with_id(img: &Image) -> Option<usize> {
    let (start, _) = img.text;
    let c = code(img);
    let strs = img.find_bytes_anywhere(b"mark-channel-read");
    let mut votes = Vec::new();
    for l in img.find_leas(&strs) {
        let at = l - start;
        if let Some(k) = (at..at + 0x20).find(|&k| c[k..k + 6] == [0x41, 0xb9, 0x11, 0, 0, 0]) {
            if let Some(t) = (k + 6..k + 12).find_map(|m| rel_call(c, m, start)) {
                votes.push(t);
            }
        }
    }
    winner(votes, 1)
}

/// The subtext setter (out, &item, &SmolStr): the first setter called after Add Note's
/// "NOTE_PRIVATE_DISCLAIMER" ("Only visible to you"), after its translation
fn find_with_sub(img: &Image) -> Option<usize> {
    let (start, _) = img.text;
    let c = code(img);
    let strs = img.find_bytes_anywhere(b"NOTE_PRIVATE_DISCLAIMER");
    let mut votes = Vec::new();
    for l in img.find_leas(&strs) {
        let at = l - start;
        // the item kind switch (cmovae) and `add rcx,<subtext>`
        let setter = |t: usize| {
            t >= start && t + 0x80 < start + c.len() && {
                let body = &c[t - start..t - start + 0x80];
                body.windows(4).any(|w| w == [0x48, 0x0f, 0x43, 0xc1]) && body.windows(3).any(|w| w == [0x48, 0x81, 0xc1])
            }
        };
        if let Some(t) = (at..at + 0xa0).filter_map(|k| rel_call(c, k, start)).find(|&t| setter(t)) {
            votes.push(t);
        }
    }
    winner(votes, 1)
}

/// The tone setter (out, &item, tone): called after `mov r8b,2` all over, storing r8b into the
/// item's row (`mov [rdx+rax+..],r8b`), unlike the enabled setter (`xor r8b,1` first)
fn find_tone(img: &Image) -> Option<usize> {
    let (start, _) = img.text;
    let c = code(img);
    let called = |i: usize| {
        if !c[i..].starts_with(&[0x41, 0xb0, RED]) {
            return None;
        }
        let t = rel_call(c, i + 3, start).filter(|&t| t >= start && t + 0x60 < start + c.len())?;
        let body = &c[t - start..t - start + 0x60];
        (body.windows(4).any(|w| w == [0x44, 0x88, 0x84, 0x02]) && !body.windows(4).any(|w| w == [0x41, 0x80, 0xf0, 0x01])).then_some(t)
    };
    witnessed(img, "menus:tone1", |f, site| called(site - start) == Some(f), || {
        crate::scan::walk();
        let votes: Vec<(usize, usize)> = (0..c.len()).filter_map(|i| called(i).map(|t| (t, start + i))).collect();
        let f = winner(votes.iter().map(|v| v.0).collect(), 5)?;
        votes.into_iter().find(|v| v.0 == f)
    })
}

/// The enabled setter (out, &item, enabled): the one function that stores its argument the other way
/// round into the item's row (`xor r8b,1; mov [rdx+rax+..],r8b`)
pub(super) fn find_enabled(img: &Image, _size: usize) -> Option<usize> {
    const FLIP: [u8; 8] = [0x41, 0x80, 0xf0, 0x01, 0x44, 0x88, 0x84, 0x02];
    let (start, _) = img.text;
    let c = code(img);
    let holds = |i: usize| c.get(i..).is_some_and(|c| c.starts_with(&FLIP)).then(|| img.function_start(start + i)).flatten();
    witnessed(img, "menus:enabled1", |f, site| holds(site - start) == Some(f), || {
        crate::scan::walk();
        let mut all = (0..c.len()).filter_map(|i| if c[i] == FLIP[0] { holds(i).map(|f| (f, start + i)) } else { None });
        all.next().filter(|_| all.next().is_none())
    })
}

/// Phoenix's functions for menu items, not measured yet
pub(super) fn parts(img: &Image, size: usize) -> Result<Make, String> {
    let (row_new, row_at, row_size) = find_row_new(img).ok_or("MenuRow::new wasn't found")?;
    let with_id = find_with_id(img).ok_or("with_id wasn't found")?;
    let with_sub = find_with_sub(img).ok_or("the subtext setter wasn't found")?;
    let tone = find_tone(img).ok_or("the tone setter wasn't found")?;
    Ok(Make { row_new, with_id, with_sub, tone, enabled: find_enabled(img, size), row_at, row_size, label: 0, id: 0, sub: 0 })
}

/// The first function `f` calls soon after it starts
pub(super) fn first_call(img: &Image, f: usize) -> Option<usize> {
    let w = f - img.text.0;
    (w..w + 0x40).find_map(|k| rel_call(code(img), k, img.text.0))
}

/// A search's answer with the place in Phoenix's code that gave it, kept per build (scans.rs):
/// `ok(answer, place)` looks at that place again, instead of searching all the code each start.
/// The keys' numbers go up whenever their searches change.
fn witnessed(img: &Image, key: &str, ok: impl Fn(usize, usize) -> bool, find: impl FnOnce() -> Option<(usize, usize)>) -> Option<usize> {
    let at = |o: u64| Some(img.base.checked_add(o as usize)?).filter(|&a| a >= img.text.0 && a < img.text.0 + img.text.1);
    let v = crate::scans::get(
        img.id,
        key,
        |v| match *v {
            [] => true,
            [f, site] => at(f).zip(at(site)).is_some_and(|(f, site)| ok(f, site)),
            _ => false,
        },
        || find().map(|(f, site)| [(f - img.base) as u64, (site - img.base) as u64]).into_iter().flatten().collect(),
    );
    v.first().map(|&f| img.base + f as usize)
}

/// Through MenuItem's grow_one: `sub rsp,0x28; mov rdx,[rcx]; mov qword [rsp+0x20],<size>;
/// mov r8d,1; mov r9d,8; call reserve`
pub(super) fn find_reserve(img: &Image, size: usize) -> Option<usize> {
    let mut pat = vec![0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x11, 0x48, 0xc7, 0x44, 0x24, 0x20];
    pat.extend_from_slice(&(size as u32).to_le_bytes());
    pat.extend_from_slice(&[0x41, 0xb8, 1, 0, 0, 0, 0x41, 0xb9, 8, 0, 0, 0, 0xe8]);
    let start = img.text.0;
    let c = code(img);
    // The function called at a grow_one like that
    let called = |i: usize| c[i..].starts_with(&pat).then(|| rel_call(c, i + pat.len() - 1, start)).flatten();
    witnessed(img, "menus:reserve1", |f, site| called(site - start) == Some(f), || {
        crate::scan::walk();
        (0..c.len()).find_map(|i| if c[i] == pat[0] { called(i).map(|f| (f, start + i)) } else { None })
    })
}

/// Phoenix calls a menu's builder, then hands its Vec to the conversion as an iterator:
/// `imul rdx,[rbx+0x10],<item size>` (the end) and the next call. Every such call has to agree.
pub(super) fn find_collect(img: &Image, size: usize) -> Result<usize, String> {
    let mut pat = vec![0x48, 0x69, 0x53, 0x10];
    pat.extend_from_slice(&(size as u32).to_le_bytes());
    let start = img.text.0;
    let c = code(img);
    // The call after an `imul` like that
    let called = |i: usize| {
        let at = i + pat.len();
        c[i..].starts_with(&pat).then(|| (at..(at + 0x28).min(c.len() - 5)).find(|&j| c[j] == 0xe8).and_then(|j| rel_call(c, j, start))).flatten()
    };
    let mut err = String::from("the menu view's item conversion wasn't found");
    let ok = |f, site| called(site - start) == Some(f) && img.function_start(f) == Some(f);
    witnessed(img, "menus:collect2", ok, || {
        crate::scan::walk();
        let votes: Vec<(usize, usize)> = (0..c.len()).filter(|&i| c[i] == pat[0]).filter_map(|i| called(i).map(|f| (f, start + i))).collect();
        let mut fns: Vec<usize> = votes.iter().map(|v| v.0).collect();
        fns.sort_unstable();
        fns.dedup();
        match fns[..] {
            [f] if img.function_start(f) == Some(f) => Some(votes[0]),
            [_] => {
                err = "the menu view's item conversion isn't a function start".into();
                None
            }
            _ => {
                err = format!("the menu view's item conversion: {} candidates", fns.len());
                None
            }
        }
    })
    .ok_or(err)
}
