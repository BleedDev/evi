//! The functions a message row is built with (Linux; Windows: tint.rs, label.rs), for rows.rs' hooks.
//!
//! All are found from the one that builds a row, by what they do with what they're given: it's the only
//! function that names elements "message-avatar-trigger-{id}" and "message-edited-{id}". Every step
//! wants exactly one answer, and what the hooks go by (where a message keeps its id, where a context
//! keeps the theme's colours, that two functions take the same kind of context) is read from Phoenix's
//! code each time, so a build that differs is told instead of being drawn into wrongly.

use std::collections::BTreeSet;

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};

use crate::scan::Image;

/// (each packed format template starts with its first piece's length)
const AVATAR: &[u8] = b"\x17message-avatar-trigger-";
const EDITED: &[u8] = b"\x0fmessage-edited-";
const FLASH: &[u8] = b"jump-flash-tint";

/// The sizes a message's text is made with: `movabs rdx,(16.0, 22.0); mov [rsp+?],rdx; mov dword
/// [rsp+?],14.0`. They come right after its colour in the style it's drawn with
const TEXT_SIZES: &str = "48 ba 00 00 80 41 00 00 b0 41 48 89 54 24 ?? c7 44 24 ?? 00 00 60 41";
pub(crate) const SIZES: u64 = 0x41b0_0000_4180_0000;

/// What makes the tint for the row's flash out of its packed arguments: `rbx = (rdi >> 32) & 1; rsi =
/// (rdi >> 40) & 1; call`, the colour staying in edi
const MAKES_TINT: [u8; 27] = [
    0x53, 0x48, 0x83, 0xec, 0x10, 0x48, 0x89, 0xfb, 0x48, 0xc1, 0xeb, 0x20, 0x83, 0xe3, 0x01, 0x48, 0x89, 0xfe, 0x48, 0xc1, 0xee, 0x28, 0x83, 0xe6, 0x01, 0xff, 0x15,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    /// Builds a message's row: (the message, its view state, 4 flags, 2 more on the stack) -> element
    pub row: usize,
    /// Where a message keeps its id
    pub id: usize,
    /// Puts the row on the tint of a jump to it: (row, flash state (its byte at +8 is 2 for none), corners,
    /// colour, their size) -> row
    pub flash: usize,
    /// The tint that fades out: (name, its length, 0, colour | state << 32, how it moves, what makes
    /// it) -> element. Only `flash` calls it
    pub fading: usize,
    /// The same tint standing still: (colour, 0) -> element
    pub still: usize,
    /// Clones an Option<&(String, String)>: (out, the pair or null) -> out
    pub clone: usize,
    /// The "(edited)" marker: (&tooltip, &what screen readers say, context) -> element
    pub marker: usize,
    /// What it's drawn by: (&tooltip, &what screen readers say, &text, context, line height) -> element
    pub drawn: usize,
    /// Where a context keeps the theme's colours (u32 RRGGBBAA each)
    pub colours: usize,
    /// Puts a message's text into its row's content: (content, what it takes) -> content
    pub text: usize,
    /// Draws it: (.., message id, context, &style, .., .., size, ..) -> element
    pub render: usize,
    /// (parent, child) -> parent
    pub child: usize,
    pub div: usize,
    /// Give an element its two names, a String each: (element, &String) -> element
    pub names: [usize; 2],
}

type Code = Vec<Instruction>;

fn code(img: &Image, f: usize) -> Result<Code, String> {
    let (start, end) = img.function_bounds(f).filter(|b| b.0 == f).ok_or("no function starts there")?;
    let bytes = unsafe { img.bytes_at(start, end - start) }.ok_or("a function's code isn't there")?;
    Ok(Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE).into_iter().collect())
}

fn one<T>(what: &str, found: impl IntoIterator<Item = T>) -> Result<T, String> {
    let mut found = found.into_iter();
    match (found.next(), found.count()) {
        (Some(f), 0) => Ok(f),
        (None, _) => Err(format!("{what} wasn't found")),
        (_, n) => Err(format!("{what}: {} places look like it", n + 1)),
    }
}

/// Where the call at `i` goes
fn goes(img: &Image, i: &Instruction) -> Option<usize> {
    matches!(i.flow_control(), FlowControl::Call | FlowControl::IndirectCall).then(|| img.goes_to(i.ip() as usize)).flatten()
}

/// A function's calls to Phoenix's others: (which instruction, where it goes)
fn calls(img: &Image, code: &[Instruction]) -> Vec<(usize, usize)> {
    code.iter().enumerate().filter_map(|(k, i)| Some((k, goes(img, i)?))).filter(|c| img.function_start(c.1) == Some(c.1)).collect()
}

/// What `code` calls, each once
fn called(img: &Image, code: &[Instruction]) -> BTreeSet<usize> {
    calls(img, code).into_iter().map(|c| c.1).collect()
}

/// The instruction that loads the address of text starting with `s`
fn loads(img: &Image, code: &[Instruction], s: &[u8]) -> Option<usize> {
    code.iter().position(|i| i.mnemonic() == Mnemonic::Lea && i.is_ip_rel_memory_operand() && unsafe { img.bytes_at(i.memory_displacement64() as usize, s.len()) } == Some(s))
}

/// The register this writes, whole (its 32 bit half clears the rest)
fn writes(i: &Instruction) -> Option<Register> {
    (i.op_count() > 0 && i.op0_kind() == OpKind::Register && i.op0_register().is_gpr() && !matches!(i.mnemonic(), Mnemonic::Cmp | Mnemonic::Test | Mnemonic::Push)).then(|| i.op0_register().full_register())
}

/// The instruction that sets `r` for the call at `k`, in what runs right before it
fn sets(code: &[Instruction], k: usize, r: Register) -> Option<&Instruction> {
    code[..k].iter().rev().take_while(|i| i.flow_control() == FlowControl::Next).find(|i| writes(i) == Some(r))
}

/// `mov r64,r64`: from which
fn copies(i: &Instruction) -> Option<Register> {
    (i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register().is_gpr64()).then(|| i.op1_register())
}

/// `mov r,[base+at]`: (base, at)
fn reads(i: &Instruction) -> Option<(Register, usize)> {
    (i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_index() == Register::None && i.op0_register().is_gpr()).then(|| (i.memory_base(), i.memory_displacement64() as usize))
}

/// The registers that hold what the function was given in `arg`, at each instruction up to its first
/// jump
fn keeps(code: &[Instruction], arg: Register) -> Vec<BTreeSet<Register>> {
    const LOST: [Register; 9] = [Register::RAX, Register::RCX, Register::RDX, Register::RSI, Register::RDI, Register::R8, Register::R9, Register::R10, Register::R11];
    let mut held = BTreeSet::from([arg]);
    let mut out = Vec::new();
    for i in code {
        out.push(held.clone());
        match i.flow_control() {
            FlowControl::Next => {}
            FlowControl::Call | FlowControl::IndirectCall => held.retain(|r| !LOST.contains(r)),
            _ => break,
        }
        if let Some(r) = writes(i) {
            held.remove(&r);
            if copies(i).is_some_and(|from| out.last().is_some_and(|h| h.contains(&from))) {
                held.insert(r);
            }
        }
    }
    out
}

/// How many arguments a function reads from the stack. None if its frame isn't plain
fn on_stack(code: &[Instruction]) -> Option<usize> {
    // (`mov rbp,rsp`)
    if code.iter().any(|i| i.op0_register() == Register::RBP && copies(i) == Some(Register::RSP)) {
        return None;
    }
    // How far down the stack is: what it makes room for first, and for the arguments of a call later
    let first = code.iter().position(|i| i.flow_control() != FlowControl::Next).unwrap_or(0);
    let (mut frame, mut down, mut most) = (0, 0usize, 0);
    for (k, i) in code.iter().enumerate() {
        let places = (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory) && i.memory_base() == Register::RSP;
        // (past where it returns to)
        if let (true, Some(o)) = (places, (i.memory_displacement64() as usize).checked_sub(down + 8)) {
            most = most.max(o / 8 + 1);
        }
        let of_stack = |m| i.mnemonic() == m && i.op0_register() == Register::RSP && i.op1_kind() != OpKind::Register;
        match i.mnemonic() {
            Mnemonic::Push => down += 8,
            Mnemonic::Pop => down = down.saturating_sub(8),
            _ if of_stack(Mnemonic::Sub) => down = down.wrapping_add(i.immediate(1) as usize),
            _ if of_stack(Mnemonic::Add) => down = down.saturating_sub(i.immediate(1) as usize),
            _ => {}
        }
        if k < first {
            frame = down;
        } else if matches!(i.flow_control(), FlowControl::Return | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch) {
            // (it gave everything back there: what follows is another way through)
            down = frame;
        }
    }
    Some(most)
}

/// `test rsi,rsi; je L; ..; add r,0x18; ..; L: mov qword [r],-1`: clones two Strings one after the
/// other, or says there are none
fn clones_a_pair(code: &[Instruction]) -> bool {
    let Some(k) = code.iter().position(|i| i.flow_control() == FlowControl::ConditionalBranch) else { return false };
    let none = code[k].near_branch_target();
    k > 0
        && code[k].mnemonic() == Mnemonic::Je
        && code[k - 1].mnemonic() == Mnemonic::Test
        && (code[k - 1].op0_register(), code[k - 1].op1_register()) == (Register::RSI, Register::RSI)
        && code.iter().any(|i| i.mnemonic() == Mnemonic::Add && i.op0_register() != Register::RSP && i.op1_kind() != OpKind::Register && i.op1_kind() != OpKind::Memory && i.immediate(1) == 0x18)
        && code.iter().any(|i| i.ip() == none && i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Memory && i.memory_displacement64() == 0 && i.op1_kind() != OpKind::Register && i.immediate(1) == u64::MAX)
}

pub(crate) fn find(img: &Image) -> Result<Found, String> {
    let users = |s| crate::frame::string_users(img, s).into_iter().collect::<BTreeSet<_>>();
    let row = one("what builds a message's row", users(AVATAR).intersection(&users(EDITED)).copied())?;
    let r = code(img, row)?;
    let r_calls = calls(img, &r);
    let parts: Vec<(usize, Code)> = called(img, &r).into_iter().filter_map(|f| Some((f, code(img, f).ok()?))).collect();
    let part = |f: usize| parts.iter().find(|p| p.0 == f).map(|p| &p.1).ok_or("a part of the row can't be read");
    if on_stack(&r) != Some(2) {
        return Err(format!("the row is built with {:?} arguments on the stack, not 2", on_stack(&r)));
    }

    // "message-edited-{id}" and "edited-{id}" on the marker: `add id,ID`, a text, a name, a text, a name
    let (naming, n) = one("what names the marker", parts.iter().filter(|p| loads(img, &p.1, EDITED).is_some()))?;
    let [(k, text1), (_, name1), (_, text2), (_, name2), ..] = calls(img, n)[..] else { return Err("the marker isn't named as expected".into()) };
    let ids: Vec<usize> = n[..k].iter().filter(|i| i.mnemonic() == Mnemonic::Add && i.op0_register() != Register::RSP && i.op1_kind() != OpKind::Register && i.op1_kind() != OpKind::Memory).map(|i| i.immediate(1) as usize).collect();
    let id = one("where a message keeps its id", ids)?;
    if text1 != text2 || name1 == name2 || !(0x40..0x4000).contains(&id) {
        return Err("the marker isn't named as expected".into());
    }
    // The message is what the row is built from: its first argument, kept in one place of its frame
    let from = keeps(&r, Register::RDI);
    let (entry, _) = r.split_at(from.len().min(r.len()));
    let kept = r_calls.iter().filter(|c| c.1 == *naming).filter_map(|c| sets(&r, c.0, Register::RSI).and_then(reads)).collect::<BTreeSet<_>>();
    let (Register::RSP, message) = one("where the row keeps its message", kept)? else { return Err("the row doesn't keep its message".into()) };
    let stores = |i: &Instruction| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Memory && i.memory_base() == Register::RSP && i.memory_displacement64() as usize == message && i.op1_kind() == OpKind::Register;
    let given = |i: &Instruction| {
        // Its register got the argument at the start and nothing else since
        let reg = i.op1_register();
        entry.iter().zip(&from).any(|(_, h)| h.contains(&reg)) && r.iter().take_while(|j| j.ip() < i.ip()).filter(|j| writes(j) == Some(reg)).count() == 1
    };
    if !r.iter().find(|i| stores(i)).is_some_and(given) {
        return Err("the row's message isn't its first argument".into());
    }

    // The jump's tint
    let (flash, b) = one("the row's flash", parts.iter().filter(|p| loads(img, &p.1, FLASH).is_some()))?;
    let at = loads(img, b, FLASH).unwrap_or(0);
    let b_calls = calls(img, b);
    let mut after = b_calls.iter().filter(|c| c.0 > at);
    let (Some(&(k, fading)), Some(&(_, child))) = (after.next(), after.next()) else { return Err("the row's flash isn't made as expected".into()) };
    let state = b.iter().any(|i| i.mnemonic() == Mnemonic::Movzx && i.op1_kind() == OpKind::Memory && (i.memory_base(), i.memory_displacement64()) == (Register::RSI, 8));
    let maker = sets(b, k, Register::R9).filter(|i| i.is_ip_rel_memory_operand()).and_then(|i| img.pointed(i.memory_displacement64() as usize)).ok_or("what makes the row's tint wasn't found")?;
    if !state || on_stack(b) != Some(0) || unsafe { img.bytes_at(maker, MAKES_TINT.len()) } != Some(&MAKES_TINT) {
        return Err("the row's flash isn't made as expected".into());
    }
    let still = calls(img, &code(img, maker)?).first().map(|c| c.1).ok_or("the tint itself wasn't found")?;

    // The "(edited)" marker: made right after each clone of the times it says
    let (clone, _) = one("what clones the edited pair", parts.iter().filter(|p| clones_a_pair(&p.1)))?;
    let made: Vec<(usize, usize)> = r_calls.windows(2).filter(|w| w[0].1 == *clone).map(|w| w[1]).collect();
    let marker = one("the marker", made.iter().map(|c| c.1).collect::<BTreeSet<_>>())?;
    let m = part(marker)?;
    let m_calls = calls(img, m);
    let mine = called(img, &r);
    let context = keeps(m, Register::RDX);
    let kept = |reg: Register, k: usize| context.iter().any(|h| h.contains(&reg)) && m[..k].iter().filter(|i| writes(i) == Some(reg)).count() == 1;
    let drawn = one("what draws the marker", m_calls.iter().filter(|c| mine.contains(&c.1) && sets(m, c.0, Register::RCX).and_then(copies).is_some_and(|reg| kept(reg, c.0))).map(|c| c.1))?;
    if on_stack(m) != Some(0) {
        return Err("the marker isn't made as expected".into());
    }
    // It reads one colour, chat-text-muted, from the context's copy of the theme's
    let e = part(drawn)?;
    let first = calls(img, e).first().map_or(0, |c| c.0);
    let reg = one("where the marker keeps its context", keeps(e, Register::RCX).get(first).into_iter().flatten().copied().filter(|r| *r != Register::RCX))?;
    let until = e.iter().skip(first).position(|i| writes(i) == Some(reg)).map_or(e.len(), |k| first + k);
    let uses = e[..until].iter().filter(|i| (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory) && i.memory_base() == reg);
    let read = one("the marker's colour", uses)?;
    let (true, Some((_, read)), Some(0)) = (read.op0_register().is_gpr32(), reads(read), on_stack(e)) else {
        return Err("the marker's colour isn't read as expected".into());
    };
    let token = |name: &[u8]| unsafe { img.token_index(name) }.ok_or_else(|| format!("the theme has no {}", String::from_utf8_lossy(name)));
    let muted = 4 * token(b"chat-text-muted")?;
    let colours = read.checked_sub(muted).ok_or("the marker's colour isn't chat-text-muted")?;
    // The row hands the start of the same colours to others: `mov r,[its context]; lea r,[r+COLOURS]`
    let contexts: BTreeSet<usize> = r_calls.iter().filter(|c| c.1 == drawn).filter_map(|c| sets(&r, c.0, Register::RCX)).chain(made.iter().filter_map(|c| sets(&r, c.0, Register::RDX))).filter_map(reads).filter(|c| c.0 == Register::RSP).map(|c| c.1).collect();
    let of_row = |i: Option<&Instruction>| i.and_then(reads).is_some_and(|(b, at)| b == Register::RSP && contexts.contains(&at));
    let same = |k: usize| r[k].mnemonic() == Mnemonic::Lea && r[k].memory_index() == Register::None && r[k].memory_displacement64() as usize == colours && of_row(sets(&r, k, r[k].memory_base()));
    if contexts.is_empty() || !(0..r.len()).any(same) {
        return Err("the row's own colours are elsewhere than the marker's".into());
    }

    // The text
    let made_by = |f: usize| parts.iter().any(|p| called(img, &p.1).contains(&f));
    let text = one("what puts the text into the row", img.find_text_hex(TEXT_SIZES).into_iter().filter_map(|a| img.function_start(a)).collect::<BTreeSet<_>>().into_iter().filter(|&f| made_by(f)))?;
    let t = code(img, text)?;
    let t_calls = calls(img, &t);
    // `rsi = [message+ID], rdx = the context, rcx = a style in the frame`
    let renders = |k: usize| {
        let context = sets(&t, k, Register::RDX).and_then(copies)?;
        let style = sets(&t, k, Register::RCX)?;
        (sets(&t, k, Register::RSI).and_then(reads)?.1 == id && style.mnemonic() == Mnemonic::Lea && style.memory_base() == Register::RSP).then_some(context)
    };
    let (render, context) = one("what draws the text", t_calls.iter().filter_map(|&(k, f)| Some((f, renders(k)?))))?;
    if on_stack(&code(img, render)?) != Some(1) {
        return Err("the text isn't drawn with the arguments expected".into());
    }
    // Its context is the same kind as the marker's: one function is given either
    let by_row: BTreeSet<usize> = r_calls.iter().filter(|c| of_row(sets(&r, c.0, Register::RDI))).map(|c| c.1).collect();
    let by_text: BTreeSet<usize> = t_calls.iter().filter(|c| sets(&t, c.0, Register::RDI).and_then(copies) == Some(context)).map(|c| c.1).collect();
    if by_row.intersection(&by_text).next().is_none() {
        return Err("the text's context isn't known to be the marker's".into());
    }
    let div = b_calls[0].1;
    let first_of = |c: &[Instruction]| calls(img, c).first().map(|c| c.1);
    if first_of(e) != Some(div) || !t_calls.iter().any(|c| c.1 == child) || !r_calls.iter().any(|c| c.1 == child) {
        return Err("how elements are put together isn't clear".into());
    }
    Ok(Found { row, id, flash: *flash, fading, still, clone: *clone, marker, drawn, colours, text, render, child, div, names: [name1, name2] })
}

/// `find`, and that every hook could go in (Phoenix isn't changed)
pub(crate) fn check(img: &Image) -> Result<Found, String> {
    let f = find(img)?;
    for (what, at) in [("message row", f.row), ("its flash", f.flash), ("the flash's tint", f.fading), ("edited pair", f.clone), ("edited marker", f.marker), ("its element", f.drawn), ("message text", f.text), ("its element", f.render)] {
        let way = crate::hook::way(img, at).map_err(|e| format!("{what}: {e}"))?;
        crate::log(&format!("{what}: {:#x}, {way}", at - img.base));
    }
    crate::log(&format!("rows: a message's id at +{:#x}, a context's colours from +{:#x}, tint {:#x}, child {:#x}, div {:#x}, names {:#x}, {:#x}", f.id, f.colours, f.still - img.base, f.child - img.base, f.div - img.base, f.names[0] - img.base, f.names[1] - img.base));
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8]) -> Code {
        Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE).into_iter().collect()
    }

    #[test]
    fn arguments_are_followed_to_where_they_are_kept() {
        // push rbx; mov rbx,rdi; mov rax,rsi; call +0; mov rdi,rbx; mov rbx,rcx; je +0
        let c = read(&[0x53, 0x48, 0x89, 0xfb, 0x48, 0x89, 0xf0, 0xe8, 0, 0, 0, 0, 0x48, 0x89, 0xdf, 0x48, 0x89, 0xcb, 0x74, 0]);
        let first = keeps(&c, Register::RDI);
        assert_eq!(first[2], BTreeSet::from([Register::RDI, Register::RBX]));
        assert_eq!(first[4], BTreeSet::from([Register::RBX]));
        assert_eq!(first[6], BTreeSet::from([Register::RDI]));
        assert_eq!(sets(&c, 3, Register::RAX).and_then(copies), Some(Register::RSI));
        // Not past a call
        assert!(sets(&c, 5, Register::RAX).is_none());
    }

    #[test]
    fn arguments_on_the_stack_are_counted() {
        // push rbx; sub rsp,0x20; mov rax,[rsp+0x38]; call +0; mov [rsp+0x18],rax
        let two = [0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0x44, 0x24, 0x38, 0xe8, 0, 0, 0, 0, 0x48, 0x89, 0x44, 0x24, 0x18];
        assert_eq!(on_stack(&read(&two)), Some(2));
        assert_eq!(on_stack(&read(&two[10..])), Some(3));
        // Room for a call's own: push rax; mov rax,[rsp+0x38] is the first one still
        let mut more = two[..5].to_vec();
        more.extend([0xe8, 0, 0, 0, 0, 0x50, 0x48, 0x8b, 0x44, 0x24, 0x38]);
        assert_eq!(on_stack(&read(&more)), Some(1));
        assert_eq!(on_stack(&read(&[0x55, 0x48, 0x89, 0xe5, 0xc3])), None);
    }

    #[test]
    fn a_pairs_clone_has_its_shape() {
        // push rbx; mov rbx,rdi; test rsi,rsi; je L; add r14,0x18; ret; L: mov qword [rbx],-1; ret
        let c = [0x53, 0x48, 0x89, 0xfb, 0x48, 0x85, 0xf6, 0x74, 5, 0x49, 0x83, 0xc6, 0x18, 0xc3, 0x48, 0xc7, 0x03, 0xff, 0xff, 0xff, 0xff, 0xc3];
        assert!(clones_a_pair(&read(&c)));
        let mut other = c;
        other[12] = 0x20;
        assert!(!clones_a_pair(&read(&other)));
    }
}
