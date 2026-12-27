//! Where Linux's Phoenix makes and draws its menus, for menus.rs, by how Discord's own code uses it.
//! Everything found has to look like what it is, or it counts as missing.

use std::collections::BTreeSet;

use super::Make;
use crate::scan::Image;

pub(super) const PATH: &[u8] = b"discord-desktop-workspace/src/menu.rs";

/// How much further a submenu has its row than an action: it fills the item to its end
const SUBMENU: usize = 0x10;

/// Phoenix's functions for menu items, and what an item is made of
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Places {
    /// MenuRow::new(out, &label, tick box, ticked)
    pub(super) row_new: usize,
    /// Where an action item keeps its row, and the row's size
    pub(super) row_at: usize,
    pub(super) row_size: usize,
    /// (out, item, id's text, its length)
    pub(super) with_id: usize,
    /// (out, item, &text): the line under the label
    pub(super) with_sub: usize,
    /// (out, item, tone)
    pub(super) tone: usize,
    /// Vec's reserve(vec, len, additional, align, size)
    pub(super) reserve: usize,
    /// The menu view's conversion of its items (out, &mut vec::IntoIter<MenuItem>)
    pub(super) collect: usize,
    /// Frees what one item holds (item)
    pub(super) drop: usize,
}

/// What one look over the code finds
enum Hit {
    /// A constructor of an action item: (where its row is, the row's size), and what it called before
    Made((usize, usize), Vec<usize>),
    Tone(usize),
    Reserve(usize),
    /// What a menu's items are handed to
    View(usize),
}

fn code(img: &Image, at: usize, n: usize) -> &'static [u8] {
    unsafe { img.bytes_at(at, n) }.unwrap_or(&[])
}

/// A function's first bytes, at most `most`
fn head(img: &Image, f: usize, most: usize) -> &'static [u8] {
    img.function_bounds(f).filter(|b| b.0 == f).map_or(&[], |(s, e)| code(img, s, most.min(e - s)))
}

fn has(code: &[u8], what: &[u8]) -> bool {
    code.windows(what.len()).any(|w| w == what)
}

/// `mov edx,n`: the third argument, which a copy's size is
fn edx(n: usize) -> [u8; 5] {
    let [a, b, c, d] = (n as u32).to_le_bytes();
    [0xba, a, b, c, d]
}

/// The function called at `at`
fn called(img: &Image, at: usize) -> Option<usize> {
    img.goes_to(at).filter(|&f| img.function_start(f) == Some(f))
}

/// The first of Phoenix's functions called in `[at, at + n)`
fn call_after(img: &Image, at: usize, n: usize) -> Option<usize> {
    (at..at + n).find_map(|a| called(img, a))
}

/// How many votes each has, the most first
fn counted<T: Ord + Copy>(mut votes: Vec<T>) -> Vec<(usize, T)> {
    votes.sort_unstable();
    let mut counts: Vec<(usize, T)> = votes.chunk_by(|a, b| a == b).map(|c| (c.len(), c[0])).collect();
    counts.sort_unstable_by(|a, b| b.cmp(a));
    counts
}

/// The most common one, if there are at least `min` of it and twice the runner-up's
fn winner<T: Ord + Copy>(votes: Vec<T>, min: usize) -> Option<T> {
    let counts = counted(votes);
    let second = counts.get(1).map_or(0, |c| c.0);
    counts.first().filter(|c| c.0 >= min && c.0 >= second * 2).map(|c| c.1)
}

/// How far `lea rdi,[r+disp8]` in `code` points past register `r` (`high`: r8 and up)
fn into(code: &[u8], r: u8, high: bool) -> Option<usize> {
    code.windows(4).rev().find(|w| w[..3] == [0x48 | high as u8, 0x8d, 0x78 | r]).map(|w| w[3] as usize)
}

/// A constructor whose row's size is at `at`: `lea rdi,[r+<row at>]; ...; mov edx,<row size>;
/// call memcpy; mov qword [r+8],<0 or 1: which kind of handler>; ...; mov qword [r],2`
fn made(img: &Image, at: usize, size: usize) -> Option<Hit> {
    let (before, c) = (code(img, at - 0x18, 0x18), code(img, at, 0x4c));
    let row_size = u32::from_le_bytes(c.get(1..5)?.try_into().ok()?) as usize;
    if row_size >= size || c[5..7] != [0xff, 0x15] {
        return None;
    }
    let (op, rest) = c[11..].split_at(8);
    let (r, high) = (op[2] & 7, op[0] == 0x49);
    if !(op[0] == 0x48 || high) || op[1] != 0xc7 || op[2] & 0xf8 != 0x40 || op[3] != 8 || op[4] > 1 || op[5..] != [0; 3] || r == 4 || r == 5 {
        return None;
    }
    if !has(rest, &[op[0], 0xc7, r, 2, 0, 0, 0]) {
        return None;
    }
    let row_at = into(before, r, high)?;
    // (not what the function before it ends with)
    let from = img.function_start(at)?.max(at - 0x80);
    let calls: BTreeSet<usize> = (from..at).filter_map(|a| called(img, a)).collect();
    (row_at + SUBMENU + row_size == size).then(|| Hit::Made((row_at, row_size), calls.into_iter().collect()))
}

/// MenuRow::new fills in a row and calls nothing
fn is_row_new(img: &Image, f: usize) -> bool {
    img.function_bounds(f).is_some_and(|(s, e)| s == f && e - s < 0x200 && code(img, e - 1, 1) == [0xc3] && (s..e).all(|a| img.goes_to(a).is_none()))
}

/// A setter gives the item back: it copies all of it
fn copies_item(img: &Image, f: usize, size: usize) -> bool {
    has(head(img, f, 0x100), &edx(size))
}

/// `mov [rsi+rax+..],dl` into the item's row: the tone as it came. (The setter of whether it can be
/// clicked turns its argument around first: `xor dl,1`)
fn is_tone(img: &Image, f: usize, size: usize) -> bool {
    let c = head(img, f, 0x81);
    c.len() <= 0x80 && has(c, &[0x88, 0x94, 0x06]) && !has(c, &[0x80, 0xf2, 0x01]) && copies_item(img, f, size)
}

/// The setter of the line under the label finds the row for the item's kind (`cmovae`), and in it the
/// text it replaces (`add r,<far into the row>`)
fn is_with_sub(img: &Image, f: usize, size: usize) -> bool {
    let c = head(img, f, 0x60);
    has(c, &[0x48, 0x0f, 0x43]) && c.windows(3).any(|w| matches!(w[0], 0x48 | 0x49) && w[1] == 0x81 && w[2] & 0xf8 == 0xc0) && copies_item(img, f, size)
}

/// `cmp rax,-1`: it made room. What it calls for that has a rule of Vec's in it: one of things over
/// 1024 bytes grows from fewer (`cmp r8,0x401`)
fn is_reserve(img: &Image, f: usize) -> bool {
    let c = head(img, f, 0x21);
    c.len() <= 0x20 && has(c, &[0x48, 0x83, 0xf8, 0xff]) && call_after(img, f, 0x10).is_some_and(|g| has(head(img, g, 0x60), &[0x49, 0x81, 0xf8, 1, 4, 0, 0]))
}

/// The conversion goes through the items one at a time (`add r,<size>`), taking each one's row on its
/// own, from an iterator that says where its first and its end are ([rsi+8], [rsi+0x18])
fn is_collect(img: &Image, f: usize, size: usize, row_size: usize) -> bool {
    let c = head(img, f, 0xc0);
    let [a, b, ..] = (size as u32).to_le_bytes();
    let reads = |disp: u8| c.windows(4).any(|w| w[0] & 0xfb == 0x48 && w[1] == 0x8b && w[2] & 0xc7 == 0x46 && w[3] == disp);
    has(c, &edx(row_size)) && reads(8) && reads(0x10) && reads(0x18) && c.windows(7).any(|w| matches!(w[0], 0x48 | 0x49) && w[1] == 0x81 && w[2] & 0xf8 == 0xc0 && w[3..] == [a, b, 0, 0])
}

/// What frees an item asks for its kind (`sub r,2`). An action's row is at `row_at`; a submenu's is 0x10
/// further, after a click's handler at 0x18 that can be missing (`cmp dword [r+0x18],2`)
fn is_drop(img: &Image, f: usize, row_at: usize) -> bool {
    let c = head(img, f, 0x60);
    let row = |at: usize| c.windows(4).any(|w| w[..2] == [0x48, 0x8d] && w[2] & 0xf8 == 0x78 && w[3] as usize == at);
    c.windows(4).any(|w| w[0] == 0x48 && w[1] == 0x83 && w[2] & 0xf8 == 0xe8 && w[3] == 2) && row(row_at) && row(row_at + SUBMENU) && c.windows(4).any(|w| w[0] == 0x83 && w[2..] == [0x18, 2])
}

/// with_id is called with the id's length: "mark-channel-read" is 17 letters
const ID: &[u8] = b"mark-channel-read";
/// Add Note's "Only visible to you"
const SUB: &[u8] = b"NOTE_PRIVATE_DISCLAIMER";

/// (with_id, with_sub)
fn setters(img: &Image, size: usize) -> Result<(usize, usize), String> {
    let (ids, subs) = (img.find_bytes_anywhere(ID), img.find_bytes_anywhere(SUB));
    let all: Vec<usize> = ids.iter().chain(&subs).copied().collect();
    let (mut with_id, mut with_sub) = (Vec::new(), Vec::new());
    for l in img.find_leas(&all) {
        if ids.contains(&img.rel32_target(l + 3)) {
            // mov ecx,17 near it
            if has(code(img, l - 0x10, 0x30), &[0xb9, ID.len() as u8, 0, 0, 0]) {
                with_id.extend(call_after(img, l, 0x20).filter(|&f| copies_item(img, f, size)));
            }
        } else {
            // The text is translated first
            with_sub.extend((l..l + 0xa0).filter_map(|a| called(img, a)).find(|&f| is_with_sub(img, f, size)));
        }
    }
    let with_id = winner(with_id, 1).ok_or("with_id wasn't found")?;
    Ok((with_id, winner(with_sub, 1).ok_or("the subtext setter wasn't found")?))
}

/// What with_id frees the item with when it can't go on: after its `ret`, the first call
fn drop_of(img: &Image, with_id: usize, row_at: usize) -> Option<usize> {
    let (s, e) = img.function_bounds(with_id)?;
    let ret = s + code(img, s, e - s).windows(4).position(|w| w == [0xc3, 0x48, 0x89, 0xc3])?;
    call_after(img, ret, e - ret).filter(|&f| is_drop(img, f, row_at))
}

fn search(img: &Image, size: usize) -> Result<Places, String> {
    let (low, high) = (size as u32 & 0xffff, size as u32 >> 16);
    // `mov edx,<up to an item's size>`, `mov dl,2`, `mov r8d,<an item's size>`, `imul r,[r+disp8],..`
    let worth = |w: u32| {
        (w & 0xff == 0xba) & (w >> 8 < size as u32) | (w & 0xffff == 0x02b2) | (w == 0xb841 | low << 16) | (w & 0xc0_fff8 == 0x40_6948)
    };
    let hits = img.sweep(worth, |w, at| {
        // (what's looked at around it has to be code too)
        if at < img.text.0 + 0x80 || at + 0x60 > img.text.0 + img.text.1 {
            return None;
        }
        let tone = |at| call_after(img, at, 0x14).filter(|&f| is_tone(img, f, size)).map(Hit::Tone);
        match w & 0xff {
            0xb2 => tone(at + 2),
            0xba if code(img, at, 5) == edx(2) => tone(at + 5),
            0xba => made(img, at, size),
            0x41 => {
                let near = u32::from_le_bytes(code(img, at + 2, 4).try_into().ok()?) >> 16 == high && has(code(img, at - 0x10, 0x20), &[0xb9, 8, 0, 0, 0]);
                near.then(|| call_after(img, at + 6, 0x10)).flatten().filter(|&f| is_reserve(img, f)).map(Hit::Reserve)
            }
            _ => {
                let sib = (w >> 16 & 7 == 4) as usize;
                let is = code(img, at + 4 + sib, 4) == (size as u32).to_le_bytes();
                is.then(|| call_after(img, at + 8 + sib, 0x40)).flatten().map(Hit::View)
            }
        }
    });
    let (mut shapes, mut news, mut tones, mut reserves, mut views) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for h in hits {
        match h {
            Hit::Made(shape, calls) => {
                shapes.push(shape);
                news.extend(calls);
            }
            Hit::Tone(f) => tones.push(f),
            Hit::Reserve(f) => reserves.push(f),
            Hit::View(f) => views.push(f),
        }
    }
    let (row_at, row_size) = winner(shapes, 20).ok_or("no action items are made as Evi knows them")?;
    let row_new = winner(news, 20).filter(|&f| is_row_new(img, f)).ok_or("MenuRow::new wasn't found")?;
    let tone = winner(tones, 5).ok_or("the tone setter wasn't found")?;
    // (Phoenix has a few copies of it, each as good as the others)
    let reserve = counted(reserves).first().map(|r| r.1).ok_or("Phoenix's Vec reserve wasn't found")?;
    views.retain(|&f| is_collect(img, f, size, row_size));
    let collect = winner(views, 5).ok_or("the menu view's item conversion wasn't found")?;
    let (with_id, with_sub) = setters(img, size)?;
    let drop = drop_of(img, with_id, row_at).ok_or("what frees a menu item wasn't found")?;
    Ok(Places { row_new, row_at, row_size, with_id, with_sub, tone, reserve, collect, drop })
}

impl Places {
    fn looks_right(&self, img: &Image, size: usize) -> bool {
        self.row_at + SUBMENU + self.row_size == size
            && is_row_new(img, self.row_new)
            && copies_item(img, self.with_id, size)
            && is_with_sub(img, self.with_sub, size)
            && is_tone(img, self.tone, size)
            && is_reserve(img, self.reserve)
            && is_collect(img, self.collect, size, self.row_size)
            && is_drop(img, self.drop, self.row_at)
    }

    fn kept(&self, img: &Image) -> Vec<u64> {
        let functions = [self.row_new, self.with_id, self.with_sub, self.tone, self.reserve, self.collect, self.drop];
        functions.into_iter().map(|f| f - img.base).chain([self.row_at, self.row_size]).map(|v| v as u64).collect()
    }

    fn read(img: &Image, kept: &[u64]) -> Option<Self> {
        let &[a, b, c, d, e, f, g, row_at, row_size] = kept else { return None };
        // (an answer that's out of the program can't be one)
        let at = |o: u64| img.base.checked_add(o as usize).filter(|&a| img.contains(a));
        Some(Self { row_new: at(a)?, with_id: at(b)?, with_sub: at(c)?, tone: at(d)?, reserve: at(e)?, collect: at(f)?, drop: at(g)?, row_at: row_at as usize, row_size: row_size as usize })
    }
}

/// What frees one menu item
pub(super) fn find_drop(img: &Image, size: usize) -> Result<usize, String> {
    Ok(places(img, size)?.drop)
}

/// All of it, in a Phoenix whose menu items are `size` bytes
pub(super) fn places(img: &Image, size: usize) -> Result<Places, String> {
    let mut err = String::from("Phoenix's functions for menu items weren't found");
    let ok = |v: &[u64]| v.is_empty() || Places::read(img, v).is_some_and(|p| p.looks_right(img, size));
    let kept = crate::scans::get(img.id, "menus:linux1", ok, || match search(img, size) {
        Ok(p) => p.kept(img),
        Err(e) => {
            err = e;
            Vec::new()
        }
    });
    Places::read(img, &kept).ok_or(err)
}

/// What greys an item out (out, item, enabled): the one setter that turns its argument around first
pub(super) fn find_enabled(img: &Image, size: usize) -> Option<usize> {
    let is = |f: usize| {
        let c = head(img, f, 0x81);
        c.len() <= 0x80 && has(c, &[0x88, 0x94, 0x06]) && has(c, &[0x80, 0xf2, 0x01]) && copies_item(img, f, size)
    };
    let kept = crate::scans::get(
        img.id,
        "menus:enabled_linux1",
        |v| v.is_empty() || matches!(*v, [f] if img.base.checked_add(f as usize).is_some_and(|f| img.contains(f) && is(f))),
        || {
            let all: BTreeSet<usize> = img.find_text_hex("80 f2 01").into_iter().filter_map(|a| img.function_start(a)).filter(|&f| is(f)).collect();
            if all.len() == 1 { all.into_iter().map(|f| (f - img.base) as u64).collect() } else { Vec::new() }
        },
    );
    kept.first().map(|&f| img.base + f as usize)
}

/// Phoenix's functions for menu items, not measured yet
pub(super) fn parts(img: &Image, size: usize) -> Result<Make, String> {
    let Places { row_new, row_at, row_size, with_id, with_sub, tone, .. } = places(img, size)?;
    Ok(Make { row_new, with_id, with_sub, tone, enabled: find_enabled(img, size), row_at, row_size, label: 0, id: 0, sub: 0 })
}

pub(super) fn find_reserve(img: &Image, size: usize) -> Option<usize> {
    places(img, size).ok().map(|p| p.reserve)
}

pub(super) fn find_collect(img: &Image, size: usize) -> Result<usize, String> {
    Ok(places(img, size)?.collect)
}

/// The first function `f` calls soon after it starts
pub(super) fn first_call(img: &Image, f: usize) -> Option<usize> {
    call_after(img, f, 0x40)
}

/// How Phoenix opens a submenu whose items come from a function that takes only the app: `cmp dword
/// [rdx],1; jne ..; mov rax,[rdx+8]; mov r8,[rdx+0x10]`, what it captured after its Rc's two counts,
/// and `mov rdi,rbx; mov rdx,rcx; call [r8+0x28]`: (out, captured, app)
const OPENS: &str = "83 3a 01 75 ?? 48 8b 42 08 4c 8b 42 10 49 8b 50 10 48 ff ca 48 83 e2 f0 48 8d 34 10 48 83 c6 10 48 89 df 48 89 ca 41 ff 50 28";

/// Submenus open as Evi's are made for (menus/tree.rs)
pub(super) fn opens_submenus(img: &Image) -> bool {
    !img.find_text_hex(OPENS).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vote_needs_a_clear_winner() {
        assert_eq!(winner(vec![7, 8, 7, 7, 8, 7], 4), Some(7));
        assert_eq!(winner(vec![7, 8, 7, 7, 8, 7], 5), None);
        assert_eq!(winner(vec![7, 8, 7, 7, 8], 1), None);
        assert_eq!(winner::<usize>(Vec::new(), 1), None);
    }

    #[test]
    fn reads_where_a_row_goes() {
        // lea rdi,[rbx+0x20]; lea rsi,[rsp+8], and the same from r12
        assert_eq!(into(&[0x48, 0x8d, 0x7b, 0x20, 0x48, 0x8d, 0x74, 0x24, 8], 3, false), Some(0x20));
        assert_eq!(into(&[0x49, 0x8d, 0x7c, 0x20], 4, true), Some(0x20));
        assert_eq!(into(&[0x48, 0x8d, 0x7b, 0x20], 3, true), None);
    }
}
