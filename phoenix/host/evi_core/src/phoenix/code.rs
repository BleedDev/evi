//! Reading Phoenix's functions where strings alone don't say enough (Linux): which function uses a
//! text, what it calls and in what order, and where in its frame it keeps something.
//!
//! What's looked for is said as a rule ("the one function that uses these two texts", "the one of its
//! calls that goes to a function with these bytes"). A rule that fits nothing, or two things, is an
//! error: what needs it stays off.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};

use crate::scan::Image;

/// How far from taking a text's address its length can be, in instructions
const NEAR: usize = 8;

/// A shorter text isn't looked for in the whole program
const SHORT: usize = 4;

pub(crate) struct Reader<'a> {
    pub(crate) img: &'a Image,
    /// Every place in the code that takes the address of a text's first letter, by text; for a source
    /// file, the places that say a line of it (what a panic there would tell)
    taken: HashMap<&'static str, Vec<usize>>,
    functions: RefCell<HashMap<usize, Rc<Function>>>,
}

pub(crate) struct Function {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) code: Vec<Instruction>,
    /// How much further down than its frame the stack is at each instruction: what's been pushed for a
    /// call by then
    pushed: Vec<i32>,
}

/// From the instructions in the order they're in. Where one can't be reached from the one before it,
/// nothing is pushed
fn pushed(code: &[Instruction]) -> Vec<i32> {
    let by = |i: &Instruction| match i.mnemonic() {
        Mnemonic::Push => 8,
        Mnemonic::Pop => -8,
        Mnemonic::Sub if i.op0_register() == Register::RSP && i.op1_kind() != OpKind::Register => i.immediate(1) as i32,
        Mnemonic::Add if i.op0_register() == Register::RSP && i.op1_kind() != OpKind::Register => (i.immediate(1) as i32).wrapping_neg(),
        _ => 0,
    };
    // The frame is made before the first call or branch
    let frame = code.iter().take_while(|i| i.flow_control() == FlowControl::Next).map(by).fold(0i32, |a, b| a.wrapping_add(b));
    let mut now = 0i32;
    let mut out = Vec::with_capacity(code.len());
    for (k, i) in code.iter().enumerate() {
        out.push(now.wrapping_sub(frame));
        now = now.wrapping_add(by(i));
        let leaves = code.get(k + 1).is_some_and(|n| matches!(n.mnemonic(), Mnemonic::Pop | Mnemonic::Ret));
        let apart = matches!(i.flow_control(), FlowControl::Return | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch | FlowControl::Exception | FlowControl::Interrupt);
        if apart || i.mnemonic() == Mnemonic::Add && now < frame && !leaves {
            now = frame;
        }
    }
    out
}

impl<'a> Reader<'a> {
    /// `texts`: all that will be asked about, as they're looked for at once; and the source files
    pub(crate) fn new(img: &'a Image, texts: &[&'static str], files: &[&'static str]) -> Self {
        // (some are asked about by more than one)
        // (a text of a few letters starts thousands of others: that's only looked for in one function)
        let texts: Vec<_> = texts.iter().copied().filter(|t| t.len() >= SHORT).collect::<HashSet<_>>().into_iter().collect();
        let mut taken = img.takers(&texts);
        taken.extend(files.iter().copied().collect::<HashSet<_>>().into_iter().map(|f| (f, img.tellers(f))));
        Self { img, taken, functions: RefCell::default() }
    }

    /// The function `at` is in
    pub(crate) fn function(&self, at: usize) -> Result<Rc<Function>, String> {
        let (start, end) = self.img.function_bounds(at).ok_or("it isn't in a function")?;
        if let Some(f) = self.functions.borrow().get(&start) {
            return Ok(f.clone());
        }
        let bytes = unsafe { self.img.bytes_at(start, end - start) }.ok_or("a function isn't there")?;
        let code: Vec<_> = Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE).into_iter().collect();
        let f = Rc::new(Function { start, end, pushed: pushed(&code), code });
        self.functions.borrow_mut().insert(start, f.clone());
        Ok(f)
    }

    /// Where `f` uses `text`, exactly that long: texts are kept one after another without an end, and
    /// one can start as another does
    pub(crate) fn uses(&self, f: &Function, text: &str) -> Vec<usize> {
        let starts = |i: &Instruction| i.mnemonic() == Mnemonic::Lea && i.is_ip_rel_memory_operand() && unsafe { self.img.bytes_at(i.memory_displacement64() as usize, text.len()) } == Some(text.as_bytes());
        let taken: Vec<usize> = match self.taken.get(text) {
            Some(t) => t.iter().filter_map(|&at| f.at(at)).collect(),
            None if text.len() < SHORT => (0..f.code.len()).filter(|&i| starts(&f.code[i])).collect(),
            None => Vec::new(),
        };
        taken
            .into_iter()
            // (a length is a whole number, not one byte of something)
            .filter(|&i| f.code[i.saturating_sub(NEAR)..f.code.len().min(i + NEAR)].iter().any(|c| c.op1_kind() != OpKind::Immediate8 && immediate(c) == Some(text.len() as u64)))
            .collect()
    }

    /// The address of the text that `f`'s instruction `i` takes
    pub(crate) fn taken_at(&self, f: &Function, i: usize) -> usize {
        f.code[i].memory_displacement64() as usize
    }

    /// The one function that uses all of `texts`
    pub(crate) fn with(&self, texts: &[&str]) -> Result<Rc<Function>, String> {
        let mut found = self.each(texts[0])?;
        found.retain(|f| texts.iter().all(|t| !self.uses(f, t).is_empty()));
        one(found, || format!("the function with \"{}\"", texts.join("\" and \"")))
    }

    /// Every function that uses `text`
    pub(crate) fn each(&self, text: &str) -> Result<Vec<Rc<Function>>, String> {
        let starts: std::collections::BTreeSet<usize> = self.taken.get(text).into_iter().flatten().filter_map(|&at| self.img.function_start(at)).collect();
        let mut found = Vec::new();
        for s in starts {
            let f = self.function(s)?;
            if !self.uses(&f, text).is_empty() {
                found.push(f);
            }
        }
        Ok(found)
    }

    /// Every function with lines of all these source files in it
    pub(crate) fn from_files(&self, files: &[&str]) -> Result<Vec<Rc<Function>>, String> {
        let of = |file: &str| -> HashSet<usize> { self.taken.get(file).into_iter().flatten().filter_map(|&at| self.img.function_start(at)).collect() };
        let mut all = of(files[0]);
        for file in &files[1..] {
            let these = of(file);
            all.retain(|f| these.contains(f));
        }
        all.into_iter().map(|f| self.function(f)).collect()
    }

    /// The one call of `f` (in that part of it) to a function `is` says yes to, as (instruction, function)
    pub(crate) fn call(&self, f: &Function, from: usize, to: usize, what: &str, is: impl Fn(usize) -> bool) -> Result<(usize, usize), String> {
        let mut all = self.calls(f, from, to);
        all.retain(|c| is(c.1));
        one(all, || what.into())
    }

    /// The first call of `f` after its instruction `i`
    pub(crate) fn next_call(&self, f: &Function, i: usize) -> Result<(usize, usize), String> {
        let k = (i + 1..f.code.len()).find(|&k| matches!(f.code[k].flow_control(), FlowControl::Call | FlowControl::IndirectCall)).ok_or("no call follows")?;
        Some(k).zip(self.target(&f.code[k])).ok_or_else(|| "what's called next isn't Phoenix's".into())
    }

    /// Whether the function at `f` takes no argument in any of `registers`: up to where it first
    /// branches or calls, it doesn't look at what they held
    pub(crate) fn ignores(&self, f: usize, registers: &[Register]) -> bool {
        let Ok(f) = self.function(f) else { return false };
        let mut info = InstructionInfoFactory::new();
        let mut open = registers.to_vec();
        for i in f.code.iter().take_while(|i| i.flow_control() == FlowControl::Next) {
            let used = info.info(i).used_registers();
            let is = |r: Register, reads: bool| used.iter().any(|u| u.register().full_register() == r && matches!(u.access(), OpAccess::Read | OpAccess::CondRead | OpAccess::ReadWrite | OpAccess::ReadCondWrite) == reads);
            // (`xor r,r` says it reads r, but doesn't)
            let clears = i.mnemonic() == Mnemonic::Xor && i.op1_kind() == OpKind::Register && i.op0_register() == i.op1_register();
            if !clears && open.iter().any(|&r| is(r, true)) {
                return false;
            }
            open.retain(|&r| !clears && !is(r, false) || clears && i.op0_register().full_register() != r);
        }
        true
    }

    /// Where the call `i` goes, if that's a function of Phoenix's
    pub(crate) fn target(&self, i: &Instruction) -> Option<usize> {
        matches!(i.flow_control(), FlowControl::Call | FlowControl::IndirectCall).then(|| self.img.goes_to(i.ip() as usize))?
    }

    /// The calls of `f` from one of its instructions up to another, as (instruction, function)
    pub(crate) fn calls(&self, f: &Function, from: usize, to: usize) -> Vec<(usize, usize)> {
        let to = to.min(f.code.len());
        (from.min(to)..to).filter_map(|i| Some((i, self.target(&f.code[i])?))).collect()
    }

    /// The one function `f` calls (in that part of it) that `is` says yes to
    pub(crate) fn callee(&self, f: &Function, from: usize, to: usize, what: &str, is: impl Fn(usize) -> bool) -> Result<usize, String> {
        let mut all: Vec<usize> = self.calls(f, from, to).into_iter().map(|c| c.1).collect();
        all.sort_unstable();
        all.dedup();
        all.retain(|&t| is(t));
        one(all, || what.into())
    }

    /// The code of the function that starts at `f`
    pub(crate) fn body(&self, f: usize) -> &'static [u8] {
        let n = self.img.function_bounds(f).map_or(0, |(start, end)| if start == f { end - f } else { 0 });
        unsafe { self.img.bytes_at(f, n) }.unwrap_or(&[])
    }

    /// Whether the function at `f` has each of `parts` in it, one after another: hex, `??` for any byte
    pub(crate) fn has(&self, f: usize, parts: &[&str]) -> bool {
        let mut rest = self.body(f);
        parts.iter().all(|p| {
            let p: Vec<Option<u8>> = p.split(' ').map(|b| u8::from_str_radix(b, 16).ok()).collect();
            let at = rest.windows(p.len()).position(|w| w.iter().zip(&p).all(|(b, p)| p.is_none_or(|p| p == *b)));
            at.inspect(|i| rest = &rest[i + p.len()..]).is_some()
        })
    }
}

/// The only one there is
pub(crate) fn one<T>(mut found: Vec<T>, what: impl Fn() -> String) -> Result<T, String> {
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!("{} wasn't found", what())),
        n => Err(format!("{} could be {n} things", what())),
    }
}

/// The number an instruction puts somewhere
pub(crate) fn immediate(i: &Instruction) -> Option<u64> {
    (i.mnemonic() == Mnemonic::Mov && matches!(i.op1_kind(), OpKind::Immediate8 | OpKind::Immediate16 | OpKind::Immediate32 | OpKind::Immediate64 | OpKind::Immediate8to32 | OpKind::Immediate8to64 | OpKind::Immediate32to64)).then(|| i.immediate(1))
}

/// `[rsp+n]`, and nothing else: where a function keeps something in its frame
pub(crate) fn slot(i: &Instruction) -> Option<i32> {
    (i.memory_base() == Register::RSP && i.memory_index() == Register::None).then_some(i.memory_displacement64() as i64 as i32)
}

fn is_load(i: &Instruction) -> bool {
    i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Memory
}

/// `mov [memory], register`
pub(crate) fn is_store(i: &Instruction) -> bool {
    i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Memory && i.op1_kind() == OpKind::Register
}

impl Function {
    /// Which of its instructions is at `at`
    pub(crate) fn at(&self, at: usize) -> Option<usize> {
        self.code.binary_search_by_key(&(at as u64), |i| i.ip()).ok()
    }

    /// Whether the instruction `i` changes the register `r`, or could (a call, for one it may change)
    pub(crate) fn writes(&self, i: usize, r: Register) -> bool {
        let i = &self.code[i];
        if matches!(i.flow_control(), FlowControl::Call | FlowControl::IndirectCall) {
            return !matches!(r, Register::RBX | Register::RBP | Register::RSP | Register::R12 | Register::R13 | Register::R14 | Register::R15);
        }
        let mut info = InstructionInfoFactory::new();
        info.info(i).used_registers().iter().any(|u| u.register().full_register() == r && !matches!(u.access(), OpAccess::Read | OpAccess::CondRead | OpAccess::NoMemAccess | OpAccess::None))
    }

    /// Where in the frame the value came from that `r` holds before the instruction `i`, by the
    /// instructions before it
    pub(crate) fn from_frame(&self, i: usize, r: Register) -> Option<i32> {
        let mut r = r.full_register();
        for k in (i.saturating_sub(40)..i).rev() {
            if !self.writes(k, r) {
                continue;
            }
            let c = &self.code[k];
            if is_load(c) && c.op0_register().is_gpr64() {
                return self.slot(k);
            }
            if c.mnemonic() == Mnemonic::Mov && c.op1_kind() == OpKind::Register && c.op0_register().is_gpr64() {
                r = c.op1_register();
                continue;
            }
            return None;
        }
        None
    }

    /// Where in the frame the instruction `i` reads or writes, whatever is pushed by then
    fn slot(&self, i: usize) -> Option<i32> {
        slot(&self.code[i])?.checked_sub(self.pushed[i])
    }

    /// The instructions that write to `[rsp+at]`, or to what's around it
    pub(crate) fn stores(&self, at: i32) -> Vec<usize> {
        let mut info = InstructionInfoFactory::new();
        let to = |k: usize, info: &mut InstructionInfoFactory| {
            let at = at as i64 + self.pushed[k] as i64;
            info.info(&self.code[k]).used_memory().iter().any(|m| {
                let n = m.memory_size().size() as i64;
                m.base() == Register::RSP && m.index() == Register::None && !matches!(m.access(), OpAccess::Read | OpAccess::CondRead | OpAccess::NoMemAccess | OpAccess::None) && {
                    let d = m.displacement() as i64;
                    d < at + 8 && d + n > at
                }
            })
        };
        (0..self.code.len()).filter(|&i| slot(&self.code[i]).is_some() && to(i, &mut info)).collect()
    }

    /// Where the function keeps, for as long as it runs, what it has at `[rsp+at]`: it's put there once,
    /// before `site`, and nobody has its address by then
    pub(crate) fn kept(&self, at: i32, site: usize) -> Result<usize, String> {
        self.kept_unless(at, site, |_| true)
    }

    /// The same for what others may look at by then, but not as a place for what they give back (their
    /// first argument)
    pub(crate) fn lent(&self, at: i32, site: usize) -> Result<usize, String> {
        self.kept_unless(at, site, |i| i.op0_register() == Register::RDI)
    }

    fn kept_unless(&self, at: i32, site: usize, handed: impl Fn(&Instruction) -> bool) -> Result<usize, String> {
        let put = one(self.stores(at), || format!("what's kept at {at:#x} of its frame"))?;
        let handed = (0..site).any(|k| self.code[k].mnemonic() == Mnemonic::Lea && self.slot(k) == Some(at) && handed(&self.code[k]));
        if put > site || handed {
            return Err(format!("what's at {at:#x} of its frame can change"));
        }
        Ok(put)
    }

    /// Whether `r` holds the same from after the instruction `from` up to `to`
    pub(crate) fn holds(&self, r: Register, from: usize, to: usize) -> bool {
        (from + 1..to).all(|i| !self.writes(i, r))
    }

    /// The key Phoenix gives an element from an id and a text, made in the frame around the instruction
    /// `i` that takes the text's address: the id is written 16 bytes before the text. Where the frame
    /// had that id
    pub(crate) fn keyed(&self, i: usize) -> Result<i32, String> {
        let text = self.code[i].op0_register();
        let near = i.saturating_sub(NEAR)..self.code.len().min(i + NEAR);
        let put = |r: Option<Register>, at: Option<i32>| near.clone().find(|&k| is_store(&self.code[k]) && r.is_none_or(|r| self.code[k].op1_register() == r && k > i) && slot(&self.code[k]).is_some_and(|s| at.is_none_or(|a| a == s)));
        let key = put(Some(text), None).and_then(|k| slot(&self.code[k])).ok_or("a key's text isn't put in the frame")?;
        let id = put(None, Some(key - 16)).ok_or("a key's id isn't put in the frame")?;
        self.from_frame(id, self.code[id].op1_register()).ok_or_else(|| "a key's id isn't from the frame".into())
    }

    /// The address of the call `i`, if its frame is there as it is everywhere else: nothing was pushed
    /// for it
    pub(crate) fn still(&self, i: usize) -> Result<usize, String> {
        self.frame_is_still(i).then(|| self.code[i].ip() as usize).ok_or_else(|| "something's pushed for a call".into())
    }

    fn frame_is_still(&self, i: usize) -> bool {
        if self.pushed[i] != 0 {
            return false;
        }
        let end = self.code[..i].iter().rposition(|c| c.flow_control() != FlowControl::Next).map_or(0, |k| k + 1);
        !self.code[end..i].iter().any(|c| matches!(c.mnemonic(), Mnemonic::Push | Mnemonic::Pop) || (matches!(c.mnemonic(), Mnemonic::Sub | Mnemonic::Add) && c.op0_register() == Register::RSP))
    }
}
