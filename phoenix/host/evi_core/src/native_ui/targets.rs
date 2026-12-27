//! chat/context_menu.rs and nav/menus/group_dm.rs: identify action vtables before reading captured IDs.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use iced_x86::{Code, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};

#[cfg(windows)]
use super::*;

#[cfg(target_os = "linux")]
#[path = "targets/linux.rs"]
mod places;
#[cfg(target_os = "linux")]
pub(crate) use places::{find, install};
#[cfg(target_os = "linux")]
use places::{at, called, code, Seen};

static READY: AtomicBool = AtomicBool::new(false);
pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}

/// Where the menus' handlers are, read from Phoenix's own code instead of taken from the finder: they
/// are small functions that look alike, and a neighbour's would give Evi another id. Phoenix goes
/// from an action's name to its number, to the code that makes its row, to what that row's handler
/// keeps, to the handler. All of them or none.
#[cfg(windows)]
pub(crate) fn settle<'a>(found: &mut crate::places::known::Places, bytes: &dyn Fn(usize, usize) -> Option<&'a [u8]>) {
    let see = Seen { bytes: &|at, n| bytes(at, n), find: &|r| found.get(&r).copied() };
    let read = starts(&see).and_then(|s| handlers(&see, s));
    for (i, was) in HANDLERS.into_iter().enumerate() {
        match &read {
            Some(now) => found.insert(was as u32, (now[i], true)),
            None => found.remove(&(was as u32)),
        };
    }
}

/// Where a value in Phoenix's code comes from
#[derive(Clone, Debug, PartialEq)]
enum Value {
    /// The function was called with it (0 is the first)
    Argument(u8),
    /// A place on the stack, counted from where the function's return address is
    Stack(i64),
    /// What was in memory that far from another value
    At(Box<Value>, i64),
}

/// Where a call's arguments are: the first ones, by number (on Windows the fifth is on the stack)
#[cfg(windows)]
const ARGUMENTS: [Register; 4] = [Register::RCX, Register::RDX, Register::R8, Register::R9];
#[cfg(target_os = "linux")]
const ARGUMENTS: [Register; 6] = [Register::RDI, Register::RSI, Register::RDX, Register::RCX, Register::R8, Register::R9];

/// What registers and the stack hold on the way through a function
#[derive(Clone)]
struct Trace {
    registers: HashMap<Register, Value>,
    stack: HashMap<i64, Value>,
}

impl Trace {
    /// As a function starts
    fn new() -> Self {
        let registers = ARGUMENTS.into_iter().zip((0..).map(Value::Argument)).chain([(Register::RSP, Value::Stack(0))]).collect();
        let stack = if cfg!(windows) { [(0x28, Value::Argument(4))].into() } else { HashMap::new() };
        Self { registers, stack }
    }

    fn has(&self, r: Register) -> Option<&Value> {
        self.registers.get(&r)
    }

    /// An argument of a call made here (0 is the first), up to the fifth
    fn argument(&self, n: usize) -> Option<&Value> {
        if let Some(&r) = ARGUMENTS.get(n) {
            return self.has(r);
        }
        let Value::Stack(top) = self.has(Register::RSP)? else { return None };
        self.stack.get(&(top + 0x20))
    }

    /// The memory an instruction names: how far from which value
    fn memory(&self, i: &Instruction) -> Option<(Value, i64)> {
        let plain = (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory) && i.memory_index() == Register::None;
        plain.then(|| Some((self.has(i.memory_base())?.clone(), i.memory_displacement64() as i64)))?
    }

    /// What an instruction writes, when that's known
    fn result(&self, i: &Instruction) -> Option<Value> {
        let moved = |r, by: i64| match self.has(r) {
            Some(Value::Stack(s)) => Some(Value::Stack(s + by)),
            _ => None,
        };
        match i.code() {
            Code::Mov_rm64_r64 | Code::Mov_r64_rm64 if i.op1_kind() == OpKind::Register => self.has(i.op1_register()).cloned(),
            Code::Mov_r64_rm64 => match self.memory(i)? {
                (Value::Stack(s), by) => self.stack.get(&(s + by)).cloned(),
                (v, by) => Some(Value::At(Box::new(v), by)),
            },
            Code::Lea_r64_m => self.memory(i).and_then(|_| moved(i.memory_base(), i.memory_displacement64() as i64)),
            Code::Sub_rm64_imm32 | Code::Sub_rm64_imm8 => moved(i.op0_register(), -(i.immediate(1) as i64)),
            Code::Push_r64 => moved(Register::RSP, -8),
            _ => None,
        }
    }

    fn step(&mut self, i: &Instruction, info: &mut InstructionInfoFactory) {
        use Register::*;
        let (memory, result, top) = (self.memory(i), self.result(i), self.has(RSP).cloned());
        let writes = |a: OpAccess| !matches!(a, OpAccess::None | OpAccess::NoMemAccess | OpAccess::Read | OpAccess::CondRead);
        let info = info.info(i);
        for r in info.used_registers().iter().filter(|r| writes(r.access())) {
            self.registers.remove(&r.register().full_register());
        }
        if i.mnemonic() == Mnemonic::Call {
            // What a function may leave changed, and the return address it takes off again
            for r in [RAX, RCX, RDX, R8, R9, R10, R11].into_iter().chain(ARGUMENTS) {
                self.registers.remove(&r);
            }
            self.registers.extend(top.map(|t| (RSP, t)));
        }
        if i.op0_kind() == OpKind::Memory {
            if let (true, Some((Value::Stack(s), by))) = (writes(info.op0_access()), memory) {
                let at = s + by;
                self.stack.retain(|&k, _| k + 8 <= at || k >= at + i.memory_size().size() as i64);
                self.stack.extend(result.map(|v| (at, v)));
            }
        } else if let Some(v) = result {
            self.registers.insert(if i.mnemonic() == Mnemonic::Push { RSP } else { i.op0_register() }, v);
        }
    }

    /// Goes on from `at`, jumps on a condition not taken, to the first instruction `done` has an
    /// answer for. What's known is what was before it.
    fn follow<T>(&mut self, see: &Seen, mut at: u32, mut done: impl FnMut(&Self, &Instruction) -> Option<T>) -> Option<T> {
        let mut info = InstructionInfoFactory::new();
        for _ in 0..400 {
            let i = see.read(at)?;
            if let Some(t) = done(self, &i) {
                return Some(t);
            }
            // (on Linux Phoenix calls most of its functions through a pointer)
            let goes_on = matches!(i.flow_control(), FlowControl::Next | FlowControl::ConditionalBranch | FlowControl::Call) || cfg!(target_os = "linux") && i.flow_control() == FlowControl::IndirectCall;
            if !goes_on || i.is_string_instruction() {
                return None;
            }
            self.step(&i, &mut info);
            at = i.next_ip() as u32;
        }
        None
    }
}

#[cfg(windows)]
fn called(_: &Seen, i: &Instruction) -> Option<u32> {
    (i.code() == Code::Call_rel32_64).then(|| code::leads_to(i))?
}

/// Where a function goes on by the number its argument `n` points to: the table of how far from
/// itself each number's code is, and what's known there
fn switch(see: &Seen, function: u32, n: u8) -> Option<(u32, Trace)> {
    let mut trace = Trace::new();
    let start = trace.follow(see, function, |t, i| (i.code() == Code::Movzx_r32_rm8 && t.memory(i) == Some((Value::Argument(n), 0))).then(|| i.ip() as u32))?;
    let mut five = Vec::new();
    trace.follow(see, start, |_, i| {
        five.push(*i);
        (five.len() == 5).then_some(())
    })?;
    let [number, table, to, add, jump] = five[..] else { return None };
    let (by, base, at) = (number.op0_register().full_register(), table.op0_register(), to.op0_register());
    let is = table.code() == Code::Lea_r64_m
        && to.code() == Code::Movsxd_r64_rm32
        && (to.memory_base(), to.memory_index(), to.memory_index_scale(), to.memory_displacement64()) == (base, by, 4, 0)
        && matches!(add.code(), Code::Add_r64_rm64 | Code::Add_rm64_r64)
        && (add.op0_register(), add.op1_register()) == (at, base)
        && jump.code() == Code::Jmp_rm64
        && jump.op0_register() == at;
    is.then(|| Some((code::leads_to(&table)?, trace)))?
}

/// The name an arm of `NAME_OF`'s function answers with: where it is, and its length
fn name<'a>(see: &Seen<'a>, arm: u32) -> Option<&'a [u8]> {
    let text = see.read(arm).filter(|i| i.code() == Code::Lea_r64_m && i.op0_register() == Register::RAX)?;
    let mut len = see.read(text.next_ip() as u32)?;
    if len.is_jmp_short_or_near() {
        len = see.read(code::leads_to(&len)?)?;
    }
    let end = see.read(len.next_ip() as u32)?;
    let is = len.code() == Code::Mov_r32_imm32 && len.op0_register() == Register::EDX && end.mnemonic() == Mnemonic::Ret;
    is.then(|| (see.bytes)(code::leads_to(&text)? as usize, len.immediate32() as usize))?
}

/// The handler a function makes a menu item with. It writes that `by` bytes after the item's `kind`.
fn handler(see: &Seen, function: u32, kind: u64, by: i64) -> Option<u32> {
    let mut all = Vec::new();
    Trace::new().follow(see, function, |_, i| {
        all.push(*i);
        (i.mnemonic() == Mnemonic::Ret).then_some(())
    })?;
    let mut fit = all.windows(3).filter_map(|w| {
        let is = w[0].code() == Code::Lea_r64_m
            && w[1].code() == Code::Mov_rm64_r64
            && w[1].op1_register() == w[0].op0_register()
            && w[2].code() == Code::Mov_rm64_imm32
            && w[2].immediate(1) == kind
            && w[1].memory_base() == w[2].memory_base()
            && w[1].memory_displacement64() as i64 - w[2].memory_displacement64() as i64 == by;
        is.then(|| code::leads_to(&w[0]))?
    });
    let one = fit.next().filter(|_| fit.next().is_none())?;
    // What it has captured has to be kept at a multiple of 8: right after the two counts of its Rc
    ((see.bytes)(one as usize + 16, 8)? == 8u64.to_le_bytes()).then_some(one)
}

/// Where `handlers` starts reading: `EDIT_KEY`, `LEAVE_KEY`, `ROW`, and the function called at `NAME_OF`
#[cfg(windows)]
fn starts(see: &Seen) -> Option<[u32; 4]> {
    let place = |was: usize| Some((see.find)(was as u32)?.0);
    Some([place(EDIT_KEY)?, place(LEAVE_KEY)?, place(ROW)?, called(see, &see.read(place(NAME_OF)?)?)?])
}

/// Reads `HANDLERS`, in their order
fn handlers(see: &Seen, [edit, leave, row, name_of]: [u32; 4]) -> Option<Vec<u32>> {
    let mut all = Vec::new();

    // The group menu's items: right after an item's key is made of its name, the item is
    for (key, text) in [(edit, &b"EDIT_GDM"[..]), (leave, b"LEAVE_GROUP_DM")] {
        if (see.bytes)(code::leads_to(&see.read(key)?)? as usize, text.len()) != Some(text) {
            return None;
        }
        let mut calls = 0;
        let make = Trace::new().follow(see, key, |_, i| {
            calls += u32::from(i.mnemonic() == Mnemonic::Call);
            (calls == 2).then(|| called(see, i))
        })??;
        all.push(handler(see, make, 2, 0x18)?);
    }

    // The message menu's: every action has its arm in the function that makes the rows, and another
    // in the one that names them. The tables end where one leads out of its function.
    let (arms, trace) = switch(see, row, 2)?;
    let (names, _) = switch(see, name_of, 0)?;
    let arm = |table: u32, number: u32, function: u32| {
        let by = (see.bytes)(table as usize + 4 * number as usize, 4)?;
        table.checked_add_signed(i32::from_le_bytes(by.try_into().ok()?)).filter(|a| (function..function + 0x4000).contains(a))
    };
    let actions: Vec<(u32, Option<&[u8]>)> = (0..64).map_while(|n| Some((arm(arms, n, row)?, name(see, arm(names, n, name_of)?)))).collect();
    let action = |name: &str| {
        let mut named = actions.iter().filter(|a| a.1 == Some(name.as_bytes()));
        named.next().filter(|_| named.next().is_none()).map(|a| a.0)
    };
    // What the rows are made from has where the channel's and the message's ids are (the evidence at
    // 0x060f128c and 0x060f12b8)
    let id = |field| Value::At(Box::new(Value::At(Box::new(Value::At(Box::new(Value::Argument(1)), 0)), field)), 0);
    let (channel, message) = (id(0x10), id(0x40));

    let react = action("add-reaction")?;
    // It's the name of the action whose row is made that NAME_OF asks for
    trace.clone().follow(see, react, |t, i| (called(see, i) == Some(name_of)).then(|| t.argument(0) == Some(&Value::Argument(2)))).filter(|same| *same)?;
    let make = trace.clone().follow(see, react, |t, i| {
        let Some(&Value::Stack(kept)) = t.argument(3) else { return None };
        let ids = [t.stack.get(&(kept + 0x58)), t.stack.get(&(kept + 0x60))];
        (ids == [Some(&channel), Some(&message)]).then(|| called(see, i))?
    })?;
    all.push(handler(see, make, 1, 0x10)?);

    for name in ["report", "reply", "copy-text", "mark-unread", "copy-link", "copy-id"] {
        let both = name == "report";
        // The arm hands the ids to a function that keeps them, 0x40 after the conversation
        let keep = trace.clone().follow(see, action(name)?, |t, i| {
            let ids = if both { t.argument(3) == Some(&channel) && t.argument(4) == Some(&message) } else { t.argument(3) == Some(&message) };
            ids.then(|| called(see, i))?
        })?;
        let make = Trace::new().follow(see, keep, |t, i| {
            let Some(&Value::Stack(kept)) = t.argument(4) else { return None };
            let ids = t.stack.get(&(kept + 0x40)) == Some(&Value::Argument(3)) && (!both || t.stack.get(&(kept + 0x48)) == Some(&Value::Argument(4)));
            ids.then(|| called(see, i))?
        })?;
        all.push(handler(see, make, 2, 0x18)?);
    }
    (1..all.len()).all(|i| !all[..i].contains(&all[i])).then_some(all)
}

#[cfg(windows)]
pub(super) fn group() -> Group {
    Group {
        name: "native_menu_targets",
        active: &READY,
        layout: Layout {
            moves: &[&[0x060f_0b62], &[0x060f_0b70]],
            // How large what each handler has captured is
            cells: &[(EDIT, 8, 8), (LEAVE, 8, 8), (REACTIONS, 8, 0x78), (REPORT, 8, 0x50), (SINGLE[0], 8, 0x48), (SINGLE[1], 8, 0x48), (SINGLE[2], 8, 0x48), (SINGLE[3], 8, 0x48), (SINGLE[4], 8, 0x48)],
            ..Default::default()
        },
        uses: &HANDLERS,
        sites: vec![],
        hook: None,
        data: &[],
        evidence: &[
            (0x02b8c92f, &[0x48, 0x89, 0xd7]),
            // Where `handlers` starts reading
            (EDIT_KEY, &[0x48, 0x8d, 0x15, 0xd7, 0x1a, 0x89, 0x11]),
            (LEAVE_KEY, &[0x48, 0x8d, 0x15, 0x2a, 0x17, 0x89, 0x11]),
            (ROW, &[0x55]),
            (NAME_OF, &[0xe8, 0x2c, 0x24, 0xe1, 0xff]),
            (0x02b8d08c, &[0x48, 0x89, 0x7c, 0x24, 0x20, 0x48, 0x8d, 0x8d, 0x70, 0xc, 0, 0, 0x48, 0x8d, 0x95, 0x50, 0xa, 0, 0, 0x45, 0x31, 0xc0, 0xe8, 8, 0x80, 0xe3, 0xff]),
            (0x02b8d453, &[0x48, 0x89, 0x7c, 0x24, 0x20, 0x48, 0x8d, 0x8d, 0x70, 0xc, 0, 0, 0x48, 0x8d, 0x95, 0x50, 0xa, 0, 0, 0x45, 0x31, 0xc0, 0xe8, 0xe2, 0x7c, 0xe3, 0xff]),
            (0x029c50e0, &[0x48, 0x89, 0xf9, 0xe8, 0x8c, 0xbe, 0x78, 0xfd]),
            (0x029c50ff, &[0x48, 0xc7, 0x46, 8, 0, 0, 0, 0, 0x48, 0x89, 0x7e, 0x10, 0x48, 0x8d, 5, 0xae, 0xef, 0xa3, 0x11, 0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0]),
            (0x029c51a0, &[0x48, 0xc7, 0x46, 8, 0, 0, 0, 0, 0x48, 0x89, 0x7e, 0x10, 0x48, 0x8d, 5, 0x3d, 0xef, 0xa3, 0x11, 0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0]),
            (0x00150f95, &[0xb9, 1, 0, 0, 0, 0x48, 0x89, 8, 0x48, 0x89, 0x48, 8, 0x48, 0x89, 0x70, 0x10]),
            (0x060f0b62, &[0x48, 0x8b, 0x87, 0x98, 0, 0, 0, 0x48, 0x89, 0x85, 0xc0, 0xf, 0, 0, 0x48, 0x8b, 0x87, 0x90, 0, 0, 0, 0x48, 0x89, 0x85, 0xc0, 0x10, 0, 0]),
            (0x060f1244, &[0x4c, 0x8d, 0x9d, 0xc0, 0x10, 0, 0]),
            (0x060f128c, &[0x4d, 0x89, 0x5c, 0x24, 0x10]),
            (0x060f12b8, &[0x48, 0x8d, 0x95, 0xc0, 0xf, 0, 0, 0x49, 0x89, 0x54, 0x24, 0x40]),
            (0x06241f26, &[0x49, 0x8b, 0x55, 8, 0x4d, 0x8b, 0x75, 0x10, 0x4d, 0x8b, 6]),
            (0x06241f71, &[0x49, 0x8b, 0x45, 0x40]),
            (0x06241fff, &[0x49, 0x8b, 0xe, 0x49, 0x89, 0x49, 0x58, 0x49, 0x89, 0x41, 0x60]),
            (0x06242023, &[0x48, 0x8d, 0x8d, 0x20, 4, 0, 0, 0x48, 0x8d, 0x55, 0xc8, 0xe8, 0x17, 0xa1, 0xf, 0]),
            (0x0633c19b, &[0x48, 0x8b, 0x8d, 0xa8, 1, 0, 0, 0xe8, 0x33, 0x90, 0x14, 0, 0x90, 0x48, 0x89, 0x85, 0x98, 1, 0, 0, 0x48, 0x8d, 5, 0x4a, 0x6a, 0x61, 0xe, 0x48, 0x89, 0x85, 0xa0, 1, 0, 0, 0x48, 0xc7, 0x85, 0x90, 1, 0]),
            (0x0633c1eb, &[0xf, 0x10, 0x85, 0x90, 1, 0, 0, 0xf, 0x11, 6, 0x48, 0x8b, 0x85, 0xa0, 1, 0, 0, 0x48, 0x89, 0x46, 0x10, 0x48, 0xc7, 0x46, 0x18, 1, 0, 0, 0]),
            (0x06485208, &[0xb9, 0xf, 0, 0, 0, 0xf3, 0x48, 0xa5, 0xe8, 0x1b, 0xca, 0xb7, 0xf9, 0xb9, 0x88, 0, 0, 0, 0xba, 8, 0, 0, 0, 0xe8]),
        ],
    }
}

/// Where they are in 2.0.101989 for Windows. On Linux these only say which one is meant (`at`)
const EDIT: usize = 0x1440_40c0;
const LEAVE: usize = 0x1440_40f0;
const REACTIONS: usize = 0x1495_2c00;
const REPORT: usize = 0x1495_3560;
/// Reply, copy text, mark unread, copy link and copy id
const SINGLE: [usize; 5] = [0x1495_3230, 0x1495_32c0, 0x1495_33e0, 0x1495_3440, 0x1495_35f0];

const HANDLERS: [usize; 9] = [EDIT, LEAVE, REACTIONS, REPORT, SINGLE[0], SINGLE[1], SINGLE[2], SINGLE[3], SINGLE[4]];

/// In the function that makes the group menu: the names of its two items
#[cfg(windows)]
const EDIT_KEY: usize = 0x02b8_d05a;
#[cfg(windows)]
const LEAVE_KEY: usize = 0x02b8_d41a;
/// The function that makes one row of the message menu, and in it, the call that names an action
#[cfg(windows)]
const ROW: usize = 0x0624_1d72;
#[cfg(windows)]
const NAME_OF: usize = 0x0624_2037;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Group(u64),
    Message(Option<u64>, u64),
}

unsafe fn capture(row: *const u8) -> Option<Target> {
    let read = |n: usize| row.add(n).cast::<usize>().read_unaligned();
    let (rc, vt, submenu) = match read(0) {
        1 => (read(8), read(16), true),
        2 if read(8) == 0 => (read(16), read(24), false),
        _ => return None,
    };
    let vt = HANDLERS.into_iter().find(|&t| at(t) == vt)?;
    let (offset, pair) = match vt {
        EDIT | LEAVE if !submenu => (0, false),
        REACTIONS if submenu => (0x58, true),
        REPORT if !submenu => (0x40, true),
        v if !submenu && SINGLE.contains(&v) => (0x40, false),
        _ => return None,
    };
    if rc % 8 != 0 || !crate::frame::readable(rc, 16 + offset + if pair { 16 } else { 8 }) {
        return None;
    }
    let data = (rc as *const u8).add(16 + offset).cast::<u64>();
    let id = data.read_unaligned();
    if id == 0 {
        return None;
    }
    if matches!(vt, EDIT | LEAVE) {
        Some(Target::Group(id))
    } else if pair {
        Some(Target::Message(Some(id), data.add(1).read_unaligned()))
    } else {
        Some(Target::Message(None, id))
    }
}

/// Whether a menu's items are this large
fn item(size: usize) -> bool {
    #[cfg(windows)]
    return size == super::menu::ITEM;
    // (menus.rs read it from Phoenix; what's looked at of each is this much)
    #[cfg(target_os = "linux")]
    return size >= 32;
}

fn resolve(rows: impl Iterator<Item = Target>, current: Option<u64>) -> Option<Target> {
    let mut result = None;
    for row in rows {
        let next = match row {
            Target::Message(channel, msg) => {
                let selected = current?;
                if selected == 0 || msg == 0 || selected == msg || channel.is_some_and(|c| c != selected) {
                    return None;
                }
                Target::Message(Some(selected), msg)
            }
            Target::Group(id) if id != 0 => row,
            _ => return None,
        };
        if result.is_some_and(|prev| prev != next) {
            return None;
        }
        result = Some(next);
    }
    result
}

pub(crate) unsafe fn identify(items: *const u8, n: usize, size: usize) -> Option<evi_plugin::MenuTarget> {
    use evi_plugin::{MenuKind, MenuTarget};
    if !available() || !item(size) || items.is_null() || !(1..200).contains(&n) {
        return None;
    }
    let mut rows = (0..n).filter_map(|i| capture(items.add(i * size))).peekable();
    let current = match rows.peek()? {
        Target::Message(..) => Some(crate::discord::id(&crate::pages::here()?.0)?),
        Target::Group(_) => None,
    };
    let mut target = MenuTarget::default();
    match resolve(rows, current)? {
        Target::Group(id) => {
            if crate::discord::known_guild(id).is_some() {
                return None;
            }
            target.kind = MenuKind::Channel;
            target.channel = Some(id.to_string());
        }
        Target::Message(Some(channel), msg) => {
            target.kind = MenuKind::Message;
            target.channel = Some(channel.to_string());
            target.message = Some(msg.to_string());
            target.guild = crate::discord::known_guild(channel).map(|id| id.to_string());
        }
        _ => return None,
    }
    Some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_handler_supplies_the_id() {
        let mut rc = [0u64; 18];
        (rc[0], rc[1], rc[2], rc[10], rc[11], rc[13], rc[14]) = (1, 1, 42, 14, 22, 14, 22);
        let read = |item: &[usize; 4]| unsafe { capture(item.as_ptr().cast()) };
        let p = rc.as_ptr() as usize;
        assert_eq!(read(&[2, 0, p, EDIT]), Some(Target::Group(42)));
        assert_eq!(read(&[2, 0, p, LEAVE]), Some(Target::Group(42)));
        assert_eq!(read(&[2, 0, p, REPORT]), Some(Target::Message(Some(14), 22)));
        assert_eq!(read(&[1, p, REACTIONS, 0]), Some(Target::Message(Some(14), 22)));
        assert_eq!(read(&[2, 0, p, SINGLE[0]]), Some(Target::Message(None, 14)));
        for r in [[2, 0, p, 123], [2, 0, p, REACTIONS], [1, p, EDIT, 0], [2, 1, p, EDIT], [2, 0, 0, EDIT]] {
            assert_eq!(read(&r), None);
        }
    }

    #[test]
    fn channel_and_target_must_agree() {
        use Target::*;
        let m = Message(Some(20), 32);
        assert_eq!(resolve([m, Message(None, 32)].into_iter(), Some(20)), Some(m));
        assert_eq!(resolve([m].into_iter(), Some(11)), None);
        assert_eq!(resolve([m].into_iter(), None), None);
        assert_eq!(resolve([Group(5), Group(5)].into_iter(), None), Some(Group(5)));
        for rows in [[Group(5), Group(6)], [Group(5), m], [m, Message(None, 33)], [m, Message(Some(20), 0)]] {
            assert_eq!(resolve(rows.into_iter(), Some(20)), None);
        }
    }
}

#[cfg(all(test, windows))]
mod reading_tests {
    use super::*;

    /// A made-up Phoenix with both menus, its functions and texts wherever the test puts them
    struct Made(Vec<u8>);
    impl Made {
        fn put(&mut self, at: usize, bytes: &[u8]) -> usize {
            self.0[at..at + bytes.len()].copy_from_slice(bytes);
            at + bytes.len()
        }
        /// An instruction that ends in how far away `to` is
        fn far(&mut self, at: usize, op: &[u8], to: usize) -> usize {
            let end = at + op.len() + 4;
            self.put(at, op);
            self.put(end - 4, &(to as i32 - end as i32).to_le_bytes())
        }
        fn call(&mut self, at: usize, to: usize) -> usize {
            self.far(at, &[0xe8], to)
        }
        /// Where the code for a number is, in a table of them
        fn arm(&mut self, table: usize, number: usize, to: usize) {
            self.put(table + 4 * number, &(to as i32 - table as i32).to_le_bytes());
        }
        /// A menu item's handler, and the function that makes the item
        fn handler(&mut self, make: usize, handler: usize, end: &[u8]) {
            let at = self.far(make, &[0x48, 0x8d, 5], handler);
            self.put(at, end);
            self.put(handler + 16, &8u64.to_le_bytes());
        }
        /// Where `settle` takes the handlers to be, were its places found here
        fn settled(&self) -> Option<Vec<u32>> {
            let mut found: crate::places::known::Places = [(EDIT_KEY, 0x100), (LEAVE_KEY, 0x111), (ROW, 0x1000), (NAME_OF, NAMING)].into_iter().map(|(was, now)| (was as u32, (now as u32, false))).collect();
            found.insert(REPORT as u32, (0x666, true));
            settle(&mut found, &|at, n| self.0.get(at..at + n));
            let all: Vec<u32> = HANDLERS.iter().filter_map(|&h| found.get(&(h as u32)).filter(|f| f.1).map(|f| f.0)).collect();
            assert!(all.is_empty() || all.len() == HANDLERS.len(), "all or none");
            (!all.is_empty()).then_some(all)
        }
    }

    const ARMS: usize = 0x5000;
    const NAMES: usize = 0x5100;
    const NAMING: usize = 0x6ff0;
    const REPLY: usize = 3;
    fn arm(number: usize) -> usize {
        0x1100 + 0x40 * number
    }
    fn table(number: usize) -> usize {
        0x6000 + 0x30 * number
    }

    /// `texts`: the actions' names, by number
    fn made(texts: &[&str]) -> Made {
        let mut m = Made(vec![0xcc; 0x7000]);
        let plain = [0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0, 0xc3]; // mov [rsi+0x18],rax; mov qword [rsi],2; ret
        // The group menu: lea rdx,[name]; call key; call make
        let mut at = 0x100;
        for (text, make, handler) in [(&b"EDIT_GDM"[..], 0x200, 0x6800), (b"LEAVE_GROUP_DM", 0x240, 0x6830)] {
            let name = m.0.iter().skip(0x4000).position(|&b| b == 0xcc).unwrap() + 0x4000;
            m.put(name, text);
            at = m.far(at, &[0x48, 0x8d, 0x15], name);
            at = m.call(at, 0x300);
            at = m.call(at, make);
            m.handler(make, handler, &plain);
        }
        // The rows: push rbp; sub rsp,0x100; lea rbp,[rsp+0x80]; mov rdi,r8; mov r13,[rdx]; movzx eax,byte [r8]
        let at = m.put(0x1000, &[0x55, 0x48, 0x81, 0xec, 0, 1, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0, 0x4c, 0x89, 0xc7, 0x4c, 0x8b, 0x2a, 0x41, 0xf, 0xb6, 0]);
        let at = m.far(at, &[0x48, 0x8d, 0xd], ARMS);
        m.put(at, &[0x48, 0x63, 4, 0x81, 0x48, 1, 0xc8, 0xff, 0xe0]); // movsxd rax,[rcx+rax*4]; add rax,rcx; jmp rax
        // The names: movzx eax,byte [rcx]
        let at = m.put(0x3000, &[0xf, 0xb6, 1]);
        let at = m.far(at, &[0x48, 0x8d, 0x15], NAMES);
        m.put(at, &[0x48, 0x63, 4, 0x82, 0x48, 1, 0xd0, 0xff, 0xe0]);
        m.call(NAMING, 0x3000);
        let mut text = 0x4100;
        for (n, name) in texts.iter().enumerate() {
            m.arm(ARMS, n, arm(n));
            m.arm(NAMES, n, 0x3100 + 0x20 * n);
            m.put(text, name.as_bytes());
            let at = m.far(0x3100 + 0x20 * n, &[0x48, 0x8d, 5], text);
            // Some lengths are shared: jmp to the next instruction stands for that
            let at = if n % 2 == 0 { m.put(at, &[0xeb, 0]) } else { at };
            m.put(at, &[0xba, name.len() as u8, 0, 0, 0, 0xc3]);
            text += name.len();
            let (keep, make) = (0x2000 + 0x40 * n, 0x2800 + 0x40 * n);
            if *name == "add-reaction" {
                // mov r14,[r13+0x10]; mov rax,[r13+0x40]; mov rax,[rax]; lea r9,[rbp+0x10]; mov rcx,[r14];
                // mov [r9+0x58],rcx; mov [r9+0x60],rax; call make; mov rcx,rdi; call names
                let at = m.put(arm(n), &[0x4d, 0x8b, 0x75, 0x10, 0x49, 0x8b, 0x45, 0x40, 0x48, 0x8b, 0, 0x4c, 0x8d, 0x4d, 0x10, 0x49, 0x8b, 0xe, 0x49, 0x89, 0x49, 0x58, 0x49, 0x89, 0x41, 0x60]);
                let at = m.call(at, make);
                let at = m.put(at, &[0x48, 0x89, 0xf9]);
                let at = m.call(at, 0x3000);
                m.put(at, &[0xc3]);
                m.handler(make, table(n), &[0x48, 0x89, 0x85, 0xa0, 1, 0, 0, 0x48, 0xc7, 0x85, 0x90, 1, 0, 0, 1, 0, 0, 0, 0xc3]); // mov [rbp+0x1a0],rax; mov qword [rbp+0x190],1; ret
                continue;
            }
            let at = if *name == "report" {
                // mov rax,[r13+0x10]; mov rcx,[r13+0x40]; mov r14,[rax]; mov r12,[rcx]; mov [rsp+0x20],r12
                m.put(arm(n), &[0x49, 0x8b, 0x45, 0x10, 0x49, 0x8b, 0x4d, 0x40, 0x4c, 0x8b, 0x30, 0x4c, 0x8b, 0x21, 0x4c, 0x89, 0x64, 0x24, 0x20])
            } else {
                m.put(arm(n), &[0x49, 0x8b, 0x45, 0x40, 0x4c, 0x8b, 0x30]) // mov rax,[r13+0x40]; mov r14,[rax]
            };
            let at = m.call(at, 0x300);
            let at = m.put(at, &[0x4d, 0x89, 0xf1]); // mov r9,r14
            let at = m.call(at, keep);
            m.put(at, &[0xc3]);
            // push rbp; sub rsp,0xf8; lea rbp,[rsp+0x80]; mov rdi,r9; lea rbx,[rbp-0x10]; mov rax,[rbp+0xa8];
            // mov [rbp+0x30],rdi; mov [rbp+0x38],rax; mov [rsp+0x20],rbx; call make; ret
            let at = m.put(keep, &[0x55, 0x48, 0x81, 0xec, 0xf8, 0, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0, 0x4c, 0x89, 0xcf, 0x48, 0x8d, 0x5d, 0xf0, 0x48, 0x8b, 0x85, 0xa8, 0, 0, 0, 0x48, 0x89, 0x7d, 0x30, 0x48, 0x89, 0x45, 0x38, 0x48, 0x89, 0x5c, 0x24, 0x20]);
            let at = m.call(at, make);
            m.put(at, &[0xc3]);
            m.handler(make, table(n), &plain);
        }
        m
    }

    const TEXTS: [&str; 9] = ["publish", "add-reaction", "copy-id", "reply", "copy-text", "copy-link", "report", "mark-unread", "copy-project-id"];

    #[test]
    fn handlers_are_read_by_their_actions_names() {
        let places = crate::native_ui::places();
        for start in [EDIT_KEY, LEAVE_KEY, ROW, NAME_OF] {
            assert!(places.contains(&(start as u32)), "+{start:#x}");
        }
        let numbers = |n: [usize; 7]| Some([0x6800, 0x6830].into_iter().chain(n.map(|n| table(n) as u32)).collect::<Vec<_>>());
        assert_eq!(made(&TEXTS).settled(), numbers([1, 6, 3, 4, 7, 5, 2]));
        // Discord added one and moved another
        let texts = ["copy-author-id", "reply", "copy-text", "add-reaction", "copy-id", "report", "copy-link", "mark-unread"];
        assert_eq!(made(&texts).settled(), numbers([3, 5, 1, 2, 7, 6, 4]));
    }

    #[test]
    fn no_handler_is_taken_when_one_cant_be_read() {
        let off = |what: &str, change: &dyn Fn(&mut Made)| {
            let mut m = made(&TEXTS);
            change(&mut m);
            assert_eq!(m.settled(), None, "{what}");
        };
        assert!(made(&TEXTS).settled().is_some());
        let mut texts = TEXTS;
        texts[0] = "reply";
        assert_eq!(made(&texts).settled(), None, "two actions with one name");
        texts[0] = "publish";
        texts[REPLY] = "answer";
        assert_eq!(made(&texts).settled(), None, "an action that's gone");
        off("another id is handed on", &|m| drop(m.put(arm(REPLY) + 3, &[0x48])));
        off("the id is kept elsewhere", &|m| drop(m.put(0x2000 + 0x40 * REPLY + 33, &[0x28])));
        off("another kind of item", &|m| drop(m.put(0x2800 + 0x40 * REPLY + 14, &[1])));
        off("what's captured starts elsewhere", &|m| drop(m.put(table(REPLY) + 16, &[16])));
        off("two actions, one handler", &|m| m.handler(0x2800 + 0x40 * REPLY, table(4), &[0x48, 0x89, 0x46, 0x18, 0x48, 0xc7, 6, 2, 0, 0, 0, 0xc3]));
        off("another item in the group menu", &|m| drop(m.put(0x4000, b"KICK")));
        off("the row isn't found by the action", &|m| drop(m.put(0x1016, &[0x41, 0xf, 0xb6, 1])));
        off("the tables aren't there", &|m| drop(m.far(0x101a, &[0x48, 0x8d, 0xd], 0x100_0000)));
        assert_eq!(Made(vec![0; 0x7000]).settled(), None);
    }

    /// In the build the places are from, they're what's read
    #[test]
    #[ignore = "needs EVI_DISCORD pointing at the Discord.exe of 2.0.101989"]
    fn the_known_build_gives_its_own_places() {
        let exe = std::path::PathBuf::from(std::env::var_os("EVI_DISCORD").unwrap());
        assert_eq!(crate::places::known::build_of(&exe), Some(BUILD));
        let p = code::Program::open(&exe).unwrap();
        let see = Seen { bytes: &|at, n| p.at(at, n), find: &|r| Some((r, true)) };
        let read = handlers(&see, starts(&see).unwrap());
        assert_eq!(read, Some(HANDLERS.map(|h| h as u32).to_vec()));
    }
}
