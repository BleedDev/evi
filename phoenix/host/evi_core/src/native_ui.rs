//! Hooks written against Phoenix 2.0.101989 (stable, Windows x64), for any Phoenix: each names places
//! in that build, places/ finds them in the one that's running, and what Evi's adapters read from
//! Phoenix's functions (`Extra`, `offset`) is read from the code found there. Each integration owns
//! its own call sites and checks the entire set before redirecting any of them onto
//! `PAGE_EXECUTE_READ` pages: one that Discord rewrote is off, the others work.
use crate::{scan::Image, tint};
use crate::places::{code::{self, Memory}, known};
use evi_plugin::extensions::{discord::DiscordOp, Action, Call, Look, Resource};
use iced_x86::{Code, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
};
use windows::Win32::System::{
    Diagnostics::Debug::FlushInstructionCache,
    Memory::{VirtualFree, VirtualProtect, MEM_RELEASE, PAGE_EXECUTE_READ, PAGE_PROTECTION_FLAGS},
    Threading::GetCurrentProcess,
};

pub(crate) mod above_composer;
pub(crate) mod blur;
pub(crate) mod channels;
pub(crate) mod client_ops;
pub(crate) mod compose;
pub(crate) mod composer_actions;
pub(crate) mod custom_status;
pub(crate) mod discord_ops;
pub(crate) mod dm_headers;
pub(crate) mod read_all;
pub(crate) mod entries;
pub(crate) mod fonts;
pub(crate) mod gifs;
pub(crate) mod header;
pub(crate) mod history_ops;
pub(crate) mod identify;
pub(crate) mod labels;
pub(crate) mod menu;
pub(crate) mod messages;
pub(crate) mod motion;
pub(crate) mod mounts;
pub(crate) mod navigation;
pub(crate) mod notifications;
pub(crate) mod presence;
pub(crate) mod quests;
pub(crate) mod rail;
pub(crate) mod requests;
pub(crate) mod rest;
pub(crate) mod share_source;
pub(crate) mod sidebar;
pub(crate) mod spotify;
pub(crate) mod targets;
pub(crate) mod typing;
pub(crate) mod unread;
pub(crate) mod viewer;
pub(crate) mod voice_sent;

/// The Phoenix the hooks were written against, 2.0.101989: every place in them is where it is there.
/// In any other build they're where places/ found them.
pub(crate) const BUILD: u64 = 0x12b9_0a00_ca39_6af2;

/// Where things are in the Phoenix that's running
struct Here {
    base: usize,
    /// (place in BUILD, place here), sorted; empty when BUILD is what's running
    places: Vec<(u32, u32)>,
    /// (instruction in BUILD, the offset it uses here), sorted
    offsets: Vec<(u32, i32)>,
    /// (instruction in BUILD, the constant it uses here), sorted: the groups' `values`
    values: Vec<(u32, u64)>,
}
static HERE: OnceLock<Here> = OnceLock::new();

/// The address here of a place in BUILD. Only for places its group lists (`uses`, sites), which are
/// known to be found before any of the group's hooks run.
pub(crate) fn at(was: usize) -> usize {
    let Some(h) = HERE.get() else { return was };
    if h.places.is_empty() {
        return h.base + was;
    }
    h.places.binary_search_by_key(&(was as u32), |p| p.0).map_or(0, |i| h.base + h.places[i].1 as usize)
}

/// The offset (of a field, or in a function's frame) that the instruction at `place` uses here, or the
/// number it puts in a register; it used `was` in BUILD. The place has to be in its group's evidence.
pub(crate) fn offset(place: usize, was: i32) -> i32 {
    HERE.get().and_then(|h| Some(h.offsets[h.offsets.binary_search_by_key(&(place as u32), |p| p.0).ok()?].1)).unwrap_or(was)
}

/// Where a field is that Phoenix adds to an address by itself (`mov ecx, 0x7e0; add rcx, [client]`):
/// the constant of the instruction at `place`, which was `was` in BUILD. The place has to be in its
/// group's `values`.
pub(crate) fn value(place: usize, was: usize) -> usize {
    HERE.get().and_then(|h| Some(h.values[h.values.binary_search_by_key(&(place as u32), |p| p.0).ok()?].1 as usize)).unwrap_or(was)
}

pub(crate) type Check = (usize, &'static [u8]);

/// An argument an adapter gets on top of the call's own, from what Phoenix's function keeps where
/// `.1` (an instruction before the call, in the group's evidence) says
#[derive(Clone, Copy)]
pub(crate) enum Extra {
    /// The value in the memory it names
    Value(Arg, usize),
    /// The address of the memory it names
    Address(Arg, usize),
    /// The register it writes
    Register(Arg, usize),
    /// The struct it reads a field of, soon after the call: in a register the call keeps, or taken
    /// from the frame in between
    Struct(Arg, usize),
}
/// The third and fourth arguments
#[derive(Clone, Copy)]
pub(crate) enum Arg {
    R8 = 0,
    R9 = 1,
}

pub(crate) struct Site {
    pub(crate) at: usize,
    pub(crate) target: usize,
    pub(crate) adapter: *const (),
    pub(crate) extra: &'static [Extra],
    /// Its group works without it
    pub(crate) optional: bool,
}
impl Site {
    pub(crate) const fn new(at: usize, target: usize, adapter: *const ()) -> Self {
        Self { at, target, adapter, extra: &[], optional: false }
    }
    pub(crate) const fn with(at: usize, target: usize, adapter: *const (), extra: &'static [Extra]) -> Self {
        Self { at, target, adapter, extra, optional: false }
    }
    pub(crate) const fn optional(at: usize, target: usize, adapter: *const ()) -> Self {
        Self { at, target, adapter, extra: &[], optional: true }
    }
}

#[derive(Default)]
pub(crate) struct Layout {
    /// Instructions in the evidence whose field may be elsewhere, or that put another size or offset in
    /// a register, as Evi reads which (`offset`) or only Phoenix uses it. Those in one list have to have moved by the same.
    pub(crate) moves: &'static [&'static [usize]],
    /// Instructions in the evidence whose constant is where a field is, which may be elsewhere (`value`)
    pub(crate) values: &'static [usize],
    /// Pairs whose offsets have to stay as far apart as they were
    pub(crate) apart: &'static [(usize, usize)],
    /// (table, offset in it, what's there)
    pub(crate) cells: &'static [(usize, usize, u64)],
    /// (call, place): the place is wherever that call leads (`settle`), also when the finder isn't
    /// sure of it. The call has to be in the group's evidence.
    pub(crate) leads: &'static [(usize, usize)],
}

pub(crate) struct Group {
    pub(crate) name: &'static str,
    pub(crate) active: &'static AtomicBool,
    /// Code the hooks rely on being as it was (places/code.rs `alike`)
    pub(crate) evidence: &'static [Check],
    pub(crate) data: &'static [Check],
    /// Functions and data Evi uses itself (`at`)
    pub(crate) uses: &'static [usize],
    pub(crate) layout: Layout,
    pub(crate) sites: Vec<Site>,
    /// Deferred detour installer run on the worker thread before plugins load.
    pub(crate) hook: Option<unsafe fn(&Image) -> Result<(), String>>,
}

/// A Phoenix to check the groups in: the running one, or a file
pub(crate) struct Seen<'a> {
    /// Its bytes at a place in it
    pub(crate) bytes: &'a dyn Fn(usize, usize) -> Option<&'a [u8]>,
    /// Where a place in BUILD is in it, and whether that's sure enough to call it
    pub(crate) find: &'a dyn Fn(u32) -> Option<(u32, bool)>,
}

impl Seen<'_> {
    fn instruction(&self, was: u32) -> Option<Instruction> {
        let now = (self.find)(was)?.0;
        self.read(now)
    }
    fn read(&self, now: u32) -> Option<Instruction> {
        let bytes = (1..=15).rev().find_map(|n| (self.bytes)(now as usize, n))?;
        code::instructions(now, bytes).into_iter().next()
    }
}

fn displacement(i: &Instruction) -> Option<i64> {
    match code::memory(i) {
        Memory::Stack(_, d) | Memory::Field(d) => Some(d),
        _ => None,
    }
}

/// A size or an offset put in a register: `mov r32, 0x1f10`
fn number(i: &Instruction) -> Option<i64> {
    (i.code() == Code::Mov_r32_imm32).then(|| i.immediate32() as i64)
}

impl Group {
    fn instructions(&self) -> impl Iterator<Item = Instruction> + '_ {
        self.evidence.iter().flat_map(|&(at, bytes)| code::instructions(at as u32, bytes))
    }

    fn places(&self) -> Vec<usize> {
        let sites = self.sites.iter().flat_map(|s| [s.at, s.target]);
        let cells = self.layout.cells.iter().map(|c| c.0).chain(self.layout.leads.iter().map(|l| l.1));
        self.instructions().map(|i| i.ip() as usize).chain(self.data.iter().map(|c| c.0)).chain(self.uses.iter().copied()).chain(cells).chain(sites).collect()
    }

    /// What isn't as the hooks need it. Nothing: they work in that Phoenix.
    pub(crate) fn differences(&self, see: &Seen) -> Vec<String> {
        let mut bad = Vec::new();
        let may_move = |at: u64| self.layout.moves.iter().any(|m| m.iter().any(|&p| p as u64 == at));
        let a_value = |at: u64| self.layout.values.iter().any(|&p| p as u64 == at);
        let mut moved: HashMap<u32, i64> = HashMap::new();
        // A place in a function's frame can be elsewhere, but it's one place for all who use it
        let mut frame: HashMap<(usize, i64), (i64, u64)> = HashMap::new();
        for (block, &(at, bytes)) in self.evidence.iter().enumerate() {
            for was in code::instructions(at as u32, bytes) {
                let Some(now) = see.instruction(was.ip() as u32) else {
                    bad.push(format!("+{:#x} {:?} isn't there", was.ip(), was.mnemonic()));
                    continue;
                };
                let ok = if a_value(was.ip()) {
                    // A field of one of Phoenix's biggest structures, aligned as a pointer is
                    code::alike_but_for_the_constant(&was, &now) && code::constant(&now).is_some_and(|c| (8..0x10000).contains(&c) && c % 8 == 0)
                } else if may_move(was.ip()) {
                    code::alike_but_moved(&was, &now) || number(&was).and(number(&now)).is_some()
                } else {
                    code::alike(&was, &now)
                };
                if !ok {
                    bad.push(format!("+{:#x} {:?} {:x?} is {:?} {:x?} at +{:#x}", was.ip(), was.mnemonic(), code::memory(&was), now.mnemonic(), code::memory(&now), now.ip()));
                }
                if let (Some(a), Some(b)) = (number(&was), number(&now)) {
                    moved.insert(was.ip() as u32, b - a);
                }
                if let (Some(a), Some(b)) = (displacement(&was), displacement(&now)) {
                    moved.insert(was.ip() as u32, b - a);
                    if let (Memory::Stack(Register::RBP, a), Memory::Stack(Register::RBP, b)) = (code::memory(&was), code::memory(&now)) {
                        let (first, by) = *frame.entry((block, a)).or_insert((b, was.ip()));
                        if first != b {
                            bad.push(format!("+{:#x} and +{by:#x} no longer use the same place in the frame", was.ip()));
                        }
                    }
                }
            }
        }
        for together in self.layout.moves {
            if together.iter().any(|&p| moved.get(&(p as u32)) != moved.get(&(together[0] as u32))) {
                bad.push(format!("the fields at +{:x?} moved apart", together));
            }
        }
        for &(a, b) in self.layout.apart {
            let (x, y) = (moved.get(&(a as u32)), moved.get(&(b as u32)));
            if x.is_none() || x != y {
                bad.push(format!("+{a:#x} and +{b:#x} moved apart"));
            }
        }
        for &(at, bytes) in self.data {
            if (see.find)(at as u32).and_then(|f| (see.bytes)(f.0 as usize, bytes.len())) != Some(bytes) {
                bad.push(format!("the data at +{at:#x} differs"));
            }
        }
        for &(table, plus, value) in self.layout.cells {
            if (see.find)(table as u32).and_then(|f| (see.bytes)(f.0 as usize + plus, 8)) != Some(&value.to_le_bytes()[..]) {
                bad.push(format!("the table at +{table:#x} differs at {plus:#x}"));
            }
        }
        for s in &self.sites {
            if let Err(e) = s.calls(see).and_then(|_| s.stub(see, 0).map(|_| ())) {
                if !s.optional {
                    bad.push(e);
                }
            }
        }
        for &u in self.uses {
            match (see.find)(u as u32) {
                None => bad.push(format!("+{u:#x} isn't there")),
                Some((now, false)) => bad.push(format!("+{u:#x} may not be +{now:#x}")),
                _ => {}
            }
        }
        if self.sites.is_empty() && self.evidence.is_empty() && self.hook.is_none() {
            bad.push("empty integration group".into());
        }
        bad
    }
}

/// Room for one adapter's stub
const STUB: usize = 32;
/// What `tint::alloc_near` gives
const PAGE_BYTES: usize = 4096;
const STUBS_PER_PAGE: usize = PAGE_BYTES / STUB;

/// How many pages `total` stubs take
fn pages_needed(total: usize) -> usize {
    total.div_ceil(STUBS_PER_PAGE)
}

/// Where the stub with this index goes: (page, offset in it)
fn stub_slot(index: usize) -> (usize, usize) {
    (index / STUBS_PER_PAGE, index % STUBS_PER_PAGE * STUB)
}

/// `count` writable pages in reach of Phoenix's code, or none at all
unsafe fn alloc_pages(base: usize, count: usize) -> Option<Vec<*mut u8>> {
    let mut pages = Vec::with_capacity(count);
    for _ in 0..count {
        let Some(page) = tint::alloc_near(base) else {
            free_pages(&pages);
            return None;
        };
        pages.push(page);
    }
    Some(pages)
}

/// Gives back pages of `alloc_pages`. Only while no call leads into them.
unsafe fn free_pages(pages: &[*mut u8]) {
    for page in pages {
        let _ = VirtualFree(page.cast(), 0, MEM_RELEASE);
    }
}

/// Makes the pages code that can't be written to any more; stops at the first that can't be
unsafe fn seal_pages(pages: &[*mut u8]) -> windows::core::Result<()> {
    for page in pages {
        let mut old = PAGE_PROTECTION_FLAGS(0);
        VirtualProtect(page.cast(), PAGE_BYTES, PAGE_EXECUTE_READ, &mut old)?;
        FlushInstructionCache(GetCurrentProcess(), Some(page.cast()), PAGE_BYTES)?;
    }
    Ok(())
}

impl Site {
    /// Where its call is, once that calls the function Evi's adapter stands in for
    fn calls(&self, see: &Seen) -> Result<u32, String> {
        let (at, _) = (see.find)(self.at as u32).ok_or_else(|| format!("the call at +{:#x} isn't there", self.at))?;
        let (target, sure) = (see.find)(self.target as u32).ok_or_else(|| format!("+{:#x} isn't there", self.target))?;
        if !sure {
            return Err(format!("+{:#x} may not be +{target:#x}", self.target));
        }
        let call = see.read(at).filter(|i| i.code() == Code::Call_rel32_64).ok_or_else(|| format!("+{at:#x} isn't a call"))?;
        if code::leads_to(&call) != Some(target) {
            return Err(format!("+{at:#x} doesn't call +{target:#x}"));
        }
        Ok(at)
    }

    /// Loads the adapter's extra arguments, then jumps to it. Every other argument stays as the call
    /// passed it, those on the stack too.
    fn stub(&self, see: &Seen, adapter: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        for extra in self.extra {
            let (Extra::Value(to, from) | Extra::Address(to, from) | Extra::Register(to, from) | Extra::Struct(to, from)) = *extra;
            let mut i = see.instruction(from as u32).ok_or_else(|| format!("+{from:#x} isn't there"))?;
            let mut value = matches!(extra, Extra::Value(..));
            if let Extra::Struct(..) = extra {
                match self.comes_from(see, &i)? {
                    Some(load) => (i, value) = (load, true),
                    None => {
                        let n = i.memory_base().number() as u8;
                        out.extend([0x49 | (n >> 3) << 2, 0x89, 0xc0 | (n & 7) << 3 | to as u8]);
                        continue;
                    }
                }
            }
            if let Extra::Register(..) = extra {
                let r = i.op0_register();
                self.still(see, &i, r)?;
                let n = r.number() as u8;
                out.extend([0x49 | (n >> 3) << 2, 0x89, 0xc0 | (n & 7) << 3 | to as u8]);
                continue;
            }
            let (base, by) = (i.memory_base(), i.memory_displacement64() as i64);
            if displacement(&i).is_none() || i.memory_index() != Register::None {
                return Err(format!("+{from:#x} doesn't name a place in memory"));
            }
            // Pushed since: where the call returns to
            let by = by + if base == Register::RSP { 8 } else { 0 };
            if !matches!(base, Register::RSP | Register::RBP) {
                self.still(see, &i, base)?;
            }
            let by = i32::try_from(by).map_err(|_| "too far")?;
            let n = base.number() as u8;
            let op = if value { 0x8b } else { 0x8d };
            out.extend([0x4c | n >> 3, op, 0x80 | (to as u8) << 3 | n & 7]);
            if n & 7 == 4 {
                out.push(0x24);
            }
            out.extend(by.to_le_bytes());
        }
        out.extend([0xff, 0x25, 0, 0, 0, 0]);
        out.extend(adapter.to_le_bytes());
        if out.len() > STUB { Err("its stub is too long".into()) } else { Ok(out) }
    }

    /// Where the struct that `reads` uses is at the call, which comes before it: `None` when that's its
    /// register already, else the `mov` from the frame that puts it there
    fn comes_from(&self, see: &Seen, reads: &Instruction) -> Result<Option<Instruction>, String> {
        use Register::*;
        let r = reads.memory_base();
        let call = (see.find)(self.at as u32).ok_or("the call isn't there")?.0;
        let n = reads.ip().checked_sub(call as u64).filter(|n| (5..0x400).contains(n)).ok_or("it isn't soon after the call")?;
        let between = (see.bytes)(call as usize, n as usize).map(|b| code::instructions(call, b)).ok_or("the call isn't there")?;
        let mut info = InstructionInfoFactory::new();
        let mut writes = |i: &Instruction| info.info(i).used_registers().iter().any(|u| u.register().full_register() == r && !matches!(u.access(), OpAccess::Read | OpAccess::CondRead | OpAccess::NoMemAccess | OpAccess::None));
        let kept = matches!(r, RBX | RSI | RDI | R12 | R13 | R14 | R15);
        let Some(load) = between.iter().rev().find(|i| writes(i)) else {
            return if kept { Ok(Option::None) } else { Err(format!("{r:?} isn't kept up to +{:#x}", reads.ip())) };
        };
        let slot = |i: &Instruction| (i.memory_base() == RBP && i.memory_index() == Register::None).then(|| i.memory_displacement64());
        if load.code() != Code::Mov_r64_rm64 || load.op1_kind() != OpKind::Memory || slot(load).is_none() {
            return Err(format!("{r:?} is written at +{:#x}, after the call", load.ip()));
        }
        // The frame's place is written before the call, not after
        if between.iter().any(|i| i.op_count() > 0 && i.op0_kind() == OpKind::Memory && !matches!(i.mnemonic(), Mnemonic::Cmp | Mnemonic::Test) && slot(i) == slot(load)) {
            return Err(format!("what +{:#x} reads is written after the call", load.ip()));
        }
        Ok(Some(*load))
    }

    /// `r` holds at the call what it holds at `from`: one calls keep, not written in between
    fn still(&self, see: &Seen, from: &Instruction, r: Register) -> Result<(), String> {
        use Register::*;
        let end = (see.find)(self.at as u32).map_or(0, |f| f.0 as u64);
        if !matches!(r, RBX | RSI | RDI | R12 | R13 | R14 | R15) {
            return Err(format!("{r:?} isn't kept up to the call"));
        }
        let start = from.next_ip();
        let bytes = end.checked_sub(start).filter(|n| *n < 0x2000).and_then(|n| (see.bytes)(start as usize, n as usize)).ok_or("the call isn't after it")?;
        let mut info = InstructionInfoFactory::new();
        for i in code::instructions(start as u32, bytes) {
            let writes = info.info(&i).used_registers().iter().any(|u| u.register().full_register() == r && !matches!(u.access(), OpAccess::Read | OpAccess::CondRead | OpAccess::NoMemAccess | OpAccess::None));
            if writes {
                return Err(format!("{r:?} is written at +{:#x}, before the call", i.ip()));
            }
        }
        Ok(())
    }
}

/// Places read from Phoenix's own code instead of taken from the finder, which can take a lookalike
/// for the real one: what a known call leads to, and the message menu's actions. One that can't be
/// read is taken out, so its groups are off. So is one the finder has elsewhere: the evidence in that
/// function would be about another than the one called. Not for BUILD, where places are what they are.
fn settle<'a>(found: &mut known::Places, bytes: &dyn Fn(usize, usize) -> Option<&'a [u8]>) {
    for (call, place) in groups().iter().flat_map(|g| g.layout.leads) {
        let to = found.get(&(*call as u32)).filter(|f| f.1).and_then(|f| {
            let bytes = (5..=15).rev().find_map(|n| bytes(f.0 as usize, n))?;
            let i = code::instructions(f.0, bytes).into_iter().next().filter(|i| i.code() == Code::Call_rel32_64)?;
            code::leads_to(&i)
        });
        match to {
            Some(to) if found.get(&(*place as u32)).is_none_or(|f| f.0 == to) => found.insert(*place as u32, (to, true)),
            _ => found.remove(&(*place as u32)),
        };
    }
    targets::settle(found, bytes);
}

/// Whether plugins can ask for a group by its name
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Able {
    /// Yes, once it's in: `finalize` tells `host::able`
    Name,
    /// Being in isn't all there is to it, or its name isn't one for plugins: `finalize` has a rule of
    /// its own for it, or what uses the group says whether it works
    Elsewhere,
}

/// A group, and what Evi says about it
struct Registered {
    group: Group,
    able: Able,
    /// What it brings, for `check`. Empty: nothing a plugin asks for
    brings: &'static str,
}

/// Every group, in the order they go in. All that's said about one by its name is here.
fn registry() -> Vec<Registered> {
    use Able::{Elsewhere, Name};
    let on = |group, able, brings| Registered { group, able, brings };
    vec![
        on(menu::group(), Name, "attach_menu"),
        on(crate::native_rows::group(), Name, "native_person_rows, chat_header, member_list, dm_list, friends_list"),
        on(crate::native_rows::text_group(), Elsewhere, ""),
        on(crate::native_rows::actions::group(), Elsewhere, "icons with a friend's round buttons"),
        on(crate::native_rows::places::popout_group(), Elsewhere, "decorate_profile_popouts"),
        on(crate::native_rows::places::profile_group(), Elsewhere, "icons after the name on a full profile"),
        on(crate::native_rows::places::voice_group(), Elsewhere, "decorate_voice"),
        on(crate::native_rows::places::active_now_group(), Elsewhere, "decorate_active_now"),
        on(sidebar::group(), Name, "native_dm_list"),
        on(dm_headers::group(), Elsewhere, "native_dm_headers"),
        on(channels::group(), Elsewhere, "native_channel_pins"),
        on(header::group(), Elsewhere, "native_header_actions"),
        on(composer_actions::group(), Elsewhere, "native_composer_actions"),
        on(mounts::text_group(), Elsewhere, "the text in native_above_composer, native_member_line and native_panel_line"),
        on(mounts::members_group(), Elsewhere, "native_member_line"),
        on(mounts::panel_group(), Elsewhere, "native_panel_line"),
        on(above_composer::group(), Elsewhere, "native_above_composer"),
        on(gifs::group(), Name, "native_gif_picker"),
        on(viewer::group(), Name, "native_viewer_zoom"),
        on(labels::group(), Name, "lookup"),
        on(targets::group(), Name, ""),
        on(history_ops::group(), Name, "native_history_ops"),
        on(discord_ops::group(), Elsewhere, "native_discord_ops, discord_ops, ext.discord_ops"),
        on(read_all::group(), Elsewhere, "native_read_all"),
        on(unread::group(), Elsewhere, "native_unread"),
        on(rail::group(), Elsewhere, "native_rail_button"),
        on(quests::group(), Elsewhere, "native_quests, discord_ops, ext.discord_ops"),
        on(rest::group(), Elsewhere, "discord, editing and deleting messages, custom statuses, Spotify and searching history"),
        on(blur::group(), Name, "fast image previews"),
        on(entries::group(), Elsewhere, "single rows in ext.stream_cover, and ext.on_screen"),
        on(crate::page_element::group(), Elsewhere, "Evi's pages in GPUI's own frame"),
    ]
}

fn groups() -> Vec<Group> {
    registry().into_iter().map(|r| r.group).collect()
}

/// Why a group stays off on a Phoenix nobody read by hand yet: quests read and write Phoenix's own
/// structures at offsets the group's evidence doesn't all show
fn unchecked(img: &Image, name: &str) -> Option<String> {
    (name == "native_quests" && quests::fields(img.id).is_none()).then(|| "it hasn't been checked on this Phoenix yet".into())
}

struct Pending {
    name: &'static str,
    able: Able,
    active: &'static AtomicBool,
    hook: Option<unsafe fn(&Image) -> Result<(), String>>,
    result: Result<(), String>,
}

static PENDING: OnceLock<Vec<Pending>> = OnceLock::new();

/// The program file that's running, and the starter beside this DLL
unsafe fn files() -> Option<(PathBuf, PathBuf)> {
    Some((std::env::current_exe().ok()?, crate::own_dir()?.join("evi_starter.exe")))
}

/// The running Phoenix's bytes at a place in it
unsafe fn image_bytes(img: &Image, at: usize, n: usize) -> Option<&'static [u8]> {
    let a = img.base + at;
    let in_text = a >= img.text.0 && a + n <= img.text.0 + img.text.1;
    (in_text || img.rdata_left(a) >= n).then(|| std::slice::from_raw_parts(a as *const u8, n))
}

/// Runs in `DllMain` before Phoenix starts threads: finds the groups' places in this Phoenix, checks
/// each group there, and points its call sites at `PAGE_EXECUTE_READ` pages. Defers I/O,
/// `host::able`, and `retour` detours to `finalize()` on the worker thread.
pub(crate) unsafe fn install(img: &Image) {
    let found = if img.id == BUILD {
        None
    } else {
        // Waited for only when nobody has read this build here yet (once per Discord update)
        let read = files().ok_or("its files aren't where they should be".to_string()).and_then(|(exe, starter)| known::get(img.id, &exe, &starter, &places(), std::time::Duration::from_secs(5)));
        match read {
            Ok(mut p) => {
                settle(&mut p, &|at, n| image_bytes(img, at, n));
                Some(p)
            }
            Err(e) => {
                crate::log(&format!("places: this Phoenix couldn't be read ({e}); what needs it is off until the next start"));
                Some(Default::default())
            }
        }
    };
    let find = |r: u32| found.as_ref().map_or(Some((r, true)), |f| f.get(&r).copied());
    let bytes = |at: usize, n: usize| image_bytes(img, at, n);
    let see = Seen { bytes: &bytes, find: &find };
    // Nothing is wrong with the groups then: evi.rest isn't told they don't fit this Phoenix
    let unread = found.as_ref().is_some_and(|f| f.is_empty());
    let mut verified: Vec<(Registered, Result<(), String>)> = registry()
        .into_iter()
        .map(|entry| {
            let g = &entry.group;
            let r = match unchecked(img, g.name) {
                Some(why) => Err(why),
                None if unread && !g.differences(&see).is_empty() => Err("this Phoenix couldn't be read".into()),
                None => crate::pulls::placed(img, g.name, || {
                    let bad = g.differences(&see);
                    match bad.len() {
                        0 => Ok(()),
                        n => Err(format!("{n} differences in this Phoenix: {}", bad[..n.min(3)].join("; "))),
                    }
                }),
            };
            (entry, r)
        })
        .collect();
    let mut offsets: Vec<(u32, i32)> = verified
        .iter()
        .flat_map(|(e, _)| e.group.instructions().collect::<Vec<_>>())
        .filter_map(|i| Some((i.ip() as u32, see.instruction(i.ip() as u32).and_then(|i| number(&i).or(displacement(&i)))? as i32)))
        .collect();
    offsets.sort_unstable();
    offsets.dedup();
    let mut values: Vec<(u32, u64)> = verified
        .iter()
        .flat_map(|(e, _)| e.group.layout.values)
        .filter_map(|&p| Some((p as u32, code::constant(&see.instruction(p as u32)?)?)))
        .collect();
    values.sort_unstable();
    values.dedup();
    let places = found.iter().flatten().map(|(&was, &(now, _))| (was, now)).collect::<Vec<_>>();
    let nothing = found.is_some() && places.is_empty();
    if HERE.set(Here { base: img.base, places, offsets, values }).is_err() || nothing {
        return;
    }
    sidebar::ready_ids();

    let mut group_slots = vec![Vec::new(); verified.len()];
    let fail_sites = |v: &mut [(Registered, Result<(), String>)], msg: &str| {
        for (e, r) in v {
            if r.is_ok() && !e.group.sites.is_empty() {
                *r = Err(msg.into());
            }
        }
    };
    let total: usize = verified.iter().filter(|(_, r)| r.is_ok()).map(|(e, _)| e.group.sites.len()).sum();
    let pages = alloc_pages(img.base, pages_needed(total)).unwrap_or_else(|| {
        fail_sites(&mut verified, "no space for native UI adapters");
        Vec::new()
    });
    if !pages.is_empty() {
        // Never more than `total`, which the pages are for
        let mut cursor = 0usize;
        for ((entry, r), slots) in verified.iter_mut().zip(&mut group_slots) {
            if r.is_err() {
                continue;
            }
            let g = &entry.group;
            let mut planned = Vec::with_capacity(g.sites.len());
            for site in &g.sites {
                let made = site.calls(&see).and_then(|at| Ok((img.base + at as usize, site.stub(&see, site.adapter as usize)?)));
                let (at, stub) = match made {
                    Ok(m) => m,
                    Err(_) if site.optional => continue,
                    Err(e) => {
                        *r = Err(e);
                        break;
                    }
                };
                let (page, offset) = stub_slot(cursor);
                let slot = pages[page].add(offset);
                if tint::rel32(at + 5, slot as usize).is_none() {
                    *r = Err("adapter out of range".into());
                    break;
                }
                std::ptr::copy_nonoverlapping(stub.as_ptr(), slot, stub.len());
                planned.push((at, slot as usize));
                cursor += 1;
            }
            if r.is_ok() {
                *slots = planned;
            }
        }
        // No call leads into the pages yet: that's below, for the slots that are left
        if let Err(err) = seal_pages(&pages) {
            fail_sites(&mut verified, &err.to_string());
            group_slots.iter_mut().for_each(Vec::clear);
            free_pages(&pages);
        }
    }

    let pending = verified
        .into_iter()
        .zip(group_slots)
        .map(|((Registered { group: g, able, .. }, mut r), planned)| {
            if r.is_ok() {
                for (at, stub) in planned {
                    if let Err(e) = tint::recall(at, stub) {
                        r = Err(e);
                        break;
                    }
                }
                if r.is_ok() && g.hook.is_none() {
                    g.active.store(true, Ordering::Release);
                }
            }
            Pending { name: g.name, able, active: g.active, hook: g.hook, result: r }
        })
        .collect();
    let _ = PENDING.set(pending);
}

/// Reads the Phoenix builds Discord downloads while it's open, before it restarts into them
pub(crate) fn read_ahead() {
    if let Some((exe, starter)) = unsafe { files() } {
        let _ = std::thread::Builder::new().name("evi places".into()).spawn(move || known::ahead(exe, starter, places(), BUILD));
    }
}

/// Runs on the worker thread before `Data::load()`: completes deferred detours (`fonts`,
/// `native_commands`), logs status, updates `host::able`, and finalizes `native_rows`.
pub(crate) unsafe fn finalize(img: &Image) {
    let Some(pending) = PENDING.get() else { return };
    let mut went_in: Vec<&str> = Vec::with_capacity(pending.len());
    for entry in pending {
        let result = match (&entry.result, entry.hook) {
            (Ok(()), Some(install_hook)) => {
                let r = install_hook(img);
                if r.is_ok() {
                    entry.active.store(true, Ordering::Release);
                }
                r
            }
            (Ok(()), None) => Ok(()),
            (Err(e), _) => Err(e.clone()),
        };
        let ok = result.is_ok();
        if ok {
            went_in.push(entry.name);
        }
        if entry.able == Able::Name {
            crate::host::able(entry.name, ok);
        }
        match result {
            Ok(()) => crate::log(&format!("Phoenix: {} ready", entry.name)),
            Err(e) => crate::log(&format!("Phoenix: {} off ({e})", entry.name)),
        }
    }
    // The rules of those that are `Able::Elsewhere`
    let ready = |name: &str| went_in.contains(&name);
    let rows_ready = ready("native_person_rows");
    let header_ready = ready("native_header_actions");
    let history_ops_ready = ready("native_history_ops");
    crate::host::able("here", history_ops_ready);
    let discord_ops_live = ready("native_discord_ops") && history_ops_ready;
    let quests_live = ready("native_quests") && history_ops_ready;
    let read_all_live = read_all::available();
    let any_discord_ops = discord_ops_live || quests_live || read_all_live;
    crate::host::able("native_channel_pins", ready("native_channel_pins") && rows_ready);
    crate::host::able("native_header_actions", header_ready && rows_ready);
    crate::host::able("native_composer_actions", ready("native_composer_actions") && header_ready && rows_ready);
    crate::host::able("native_above_composer", above_composer::available());
    crate::host::able("native_rail_button", rail::available());
    crate::host::able("native_unread", unread::available());
    crate::host::able("native_member_line", mounts::available(&evi_plugin::extensions::ui::Mount::MemberList));
    crate::host::able("native_panel_line", mounts::available(&evi_plugin::extensions::ui::Mount::UserPanel));
    crate::host::able("native_discord_ops", discord_ops_live);
    crate::host::able("native_quests", quests_live);
    crate::host::able("native_read_all", read_all_live);
    crate::host::able("discord_ops", any_discord_ops);
    crate::host::able("ext.discord_ops", any_discord_ops);
    if rows_ready {
        crate::host::able("row_text", crate::native_rows::texts());
        crate::native_rows::finalize();
    }
    crate::host::able("native_dm_headers", dm_headers::available());
    // The DM list may have been made without them already
    crate::plugins::services::invalidate_layout();
}

/// The scanned integrations that went in or never will, this run
static SETTLED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
/// Plugins told that something doesn't work here while its integration was still being looked for:
/// (plugin, integration)
static TOLD_NO: Mutex<Vec<(String, &'static str)>> = Mutex::new(Vec::new());

/// The integration a plugin's call can't do without. They're looked for after Phoenix's first frame
/// on a build nobody has read yet, so "it doesn't work here" can be too early.
pub(crate) fn needed_by(call: &Call) -> Option<&'static str> {
    if let Call::ProbeAction(Action::DiscordOp(op)) = call {
        return match op {
            DiscordOp::SetStatus { .. } => Some("native_status_ops"),
            DiscordOp::SetCustomStatus(_) | DiscordOp::ClearCustomStatus | DiscordOp::RestoreCustomStatus
            | DiscordOp::SendMessage { .. } | DiscordOp::EditMessage { .. } | DiscordOp::DeleteMessage { .. } | DiscordOp::SpotifyPlayer => Some("native_rest"),
            _ => None,
        };
    }
    let (Call::Probe(r) | Call::Register { resource: r, .. } | Call::Update { resource: r, .. }) = call else { return None };
    match r {
        Resource::HideTyping => Some("native_typing"),
        Resource::IdentifyProperties { .. } => Some("native_identify"),
        Resource::Look(Look::PhoenixFonts { .. }) => Some("native_font_families"),
        Resource::Sound { name, .. } if name == "message1" => Some("native_message_sound"),
        Resource::StreamCover { .. } | Resource::CaptureCover { .. } | Resource::OnScreen { .. } => Some(COVERS),
        _ => None,
    }
}

/// A plugin asks for something `integration` does. Noted before it's answered: when the integration
/// goes in only later, the plugin starts again (`start_again`).
pub(crate) fn asked(plugin: &str, integration: &'static str) {
    if SETTLED.lock().unwrap_or_else(|e| e.into_inner()).contains(&integration) {
        return;
    }
    let mut g = TOLD_NO.lock().unwrap_or_else(|e| e.into_inner());
    if !g.iter().any(|(p, i)| p == plugin && *i == integration) {
        g.push((plugin.into(), integration));
    }
}

fn settled(name: &'static str) {
    SETTLED.lock().unwrap_or_else(|e| e.into_inner()).push(name);
}

/// The plugins that asked for one of `now_in` before it was in
fn told_no(now_in: &[&str]) -> Vec<String> {
    let mut all = TOLD_NO.lock().unwrap_or_else(|e| e.into_inner());
    // The others may still go in
    let (now, later) = std::mem::take(&mut *all).into_iter().partition(|(_, i)| now_in.contains(i));
    *all = later;
    let now: Vec<(String, &str)> = now;
    let mut ids: Vec<String> = now.into_iter().map(|(p, _)| p).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Plugins ask what works once, as they start: those told "not here" about an integration that has
/// gone in since start again
fn start_again(now_in: &[&str]) {
    let ids = told_no(now_in);
    for id in &ids {
        crate::log(&format!("plugins: {id} starts again: what it asked for works now"));
        crate::plugins::unload(id);
    }
    if !ids.is_empty() {
        crate::plugins::resync();
    }
}

/// What `StreamCover`, `CaptureCover` and `OnScreen` can't do without: frames that can be read, with
/// everything in them made with its box
const COVERS: &str = "covers";

/// Once frames can be read, or never will be. `late`: plugins may have been told no
pub(crate) fn covers_settled(late: bool) {
    if SETTLED.lock().unwrap_or_else(|e| e.into_inner()).contains(&COVERS) {
        return;
    }
    let to_come = || !entries::able() && entries::will_be_able() && crate::frame::on() && crate::redraw::ready();
    if !late || !to_come() {
        settled(COVERS);
        if late && entries::able() {
            start_again(&[COVERS]);
        }
        return;
    }
    // Not waited for: Discord may start in the tray, and has a window to make again only once it shows
    let _ = std::thread::Builder::new().name("evi covers".into()).spawn(move || {
        let from = std::time::Instant::now();
        // Asked again until it's done: the window is only known once a frame was read
        while to_come() {
            entries::frames_read(false);
            std::thread::sleep(std::time::Duration::from_millis(if from.elapsed().as_secs() < 5 { 50 } else { 1000 }));
        }
        settled(COVERS);
        if entries::able() {
            start_again(&[COVERS]);
        }
    });
}

/// Installs the signature/string-scanned native integrations (`scans.rs` cached; build-independent).
/// Before the plugins load (`early`), those whose places are known; the others once Phoenix's first
/// frame is out, as they're searched for.
pub(crate) unsafe fn install_scanned(img: &Image, early: bool) {
    let items: [(&'static str, fn(&Image), unsafe fn(&Image) -> Result<(), String>); 14] = [
        ("native_commands", |i| drop(crate::native_commands::find(i)), crate::native_commands::install),
        ("native_font_families", |i| drop(fonts::find(i)), fonts::install),
        ("native_message_sound", |i| drop(notifications::find(i)), notifications::install),
        ("native_navigation", |i| drop(navigation::find(i)), navigation::install),
        ("native_identify", |i| drop(identify::find(i)), identify::install),
        ("native_typing", |i| drop(typing::find(i)), typing::install),
        ("native_presence", |i| drop(presence::find(i)), presence::install),
        ("channel_select", |i| drop(crate::composer::find_open(i)), crate::composer::install_open),
        ("drafts", |i| drop(crate::composer::find_store(i)), crate::composer::install_store),
        ("voice_select", |i| drop(voice_sent::find(i)), voice_sent::install),
        ("native_voice_ops", |i| drop(client_ops::find(i)), client_ops::install),
        ("native_status_ops", |i| drop(client_ops::find_status(i)), client_ops::install_status),
        ("native_requests", |i| drop(requests::find(i)), requests::install),
        ("native_share_source", |i| drop(share_source::find(i)), share_source::install),
    ];
    let mut late = Vec::new();
    for (name, look, put) in items {
        if SETTLED.lock().unwrap_or_else(|e| e.into_inner()).contains(&name) {
            continue;
        }
        if early && !crate::pulls::is_off(img.id, name) && !crate::scans::kept(|| look(img)) {
            continue;
        }
        let res = crate::pulls::hook(img, name, || put(img));
        let ok = res.is_ok();
        crate::host::able(name, ok);
        if name == "native_identify" {
            crate::host::able("identify_properties", ok);
        }
        if name == "native_requests" {
            crate::host::able("discord", rest::available());
            crate::host::able("requests", ok);
            crate::host::able("sending", ok);
        }
        settled(name);
        if ok && !early {
            late.push(name);
        }
        if name == "native_requests" {
            // Its group went in (or didn't) at the start, but it works only with these
            settled("native_rest");
            if !early && rest::available() {
                late.push("native_rest");
            }
        }
        match res {
            Ok(()) => crate::log(&format!("Phoenix: {name} ready")),
            Err(e) => crate::log(&format!("Phoenix: {name} off ({e})")),
        }
    }
    if !early {
        start_again(&late);
    }
}

/// For `lib.rs::check_build` / `bin/probe.rs`: verifies scanned + exact-build integrations without patching.
pub(crate) unsafe fn check(img: &Image, exe: &std::path::Path) -> Vec<(&'static str, &'static str, Result<(), String>)> {
    let mut out = vec![
        ("native_commands", "native_commands", crate::native_commands::find(img).map(|f| crate::log(&format!("commands: table {:#x} ({}), collect {:#x}, classify {:#x}, submit {:#x}, trigger {:#x}, empties {}", f.table - img.base, f.builtins, f.collect - img.base, f.classify - img.base, f.submit_site - img.base, f.trigger.map_or(0, |t| t - img.base), f.empties)))),
        ("native_font_families", "native_font_families", fonts::find(img).map(|(l, s)| crate::log(&format!("fonts: local {:#x}, shared {:#x}", l - img.base, s - img.base)))),
        ("native_message_sound", "native_message_sound", notifications::find(img).map(|f| crate::log(&format!("notifications: submit {:#x}", f - img.base)))),
        ("native_navigation", "native_navigation", navigation::find(img).map(|f| crate::log(&format!("navigation: open {:#x}", f - img.base)))),
        ("native_identify", "identify_properties", identify::find(img).map(|(f, d)| crate::log(&format!("identify: serialize {:#x}, dealloc {:?}", f - img.base, d.map(|a| a - img.base))))),
        ("native_typing", "hide_typing", typing::find(img).map(|f| crate::log(&format!("typing: note {:#x}", f - img.base)))),
        ("native_presence", "showing a custom status at once", presence::find(img).map(|f| crate::log(&format!("presence: send {:#x}", f - img.base)))),
        ("channel_select", "channel_select", crate::composer::find_open(img).map(|f| crate::log(&format!("composer: open {:#x}", f - img.base)))),
        ("drafts", "drafts", crate::composer::find_store(img).map(|f| crate::log(&format!("composer: store {:#x}", f - img.base)))),
        ("voice_select", "voice_select", voice_sent::find(img).map(|f| crate::log(&format!("voice: op 4 {:#x}", f - img.base)))),
        ("native_voice_ops", "voice", client_ops::find(img).map(|[join, leave]| crate::log(&format!("voice: join {:#x}, leave {:#x}", join - img.base, leave - img.base)))),
        ("native_status_ops", "the status in discord_ops", client_ops::find_status(img).map(|f| crate::log(&format!("status: set {:#x}", f - img.base)))),
        ("native_requests", "discord, requests, sending", requests::find(img).map(|f| crate::log(&format!("requests: dispatch {:#x}, bytes {:#x}", f.dispatch - img.base, f.from_vec - img.base)))),
        ("native_share_source", "what a stream shows, for ext.stream_cover", share_source::find(img).map(|f| crate::log(&format!("share source: {:#x}", f - img.base)))),
    ];
    let mut found = match (img.id == BUILD, files()) {
        (true, _) => None,
        (_, Some((_, starter))) => known::get(img.id, exe, &starter, &places(), std::time::Duration::from_secs(30)).map_err(|e| crate::log(&format!("places: {e}"))).ok().or(Some(Default::default())),
        _ => Some(Default::default()),
    };
    if let Some(p) = &mut found {
        settle(p, &|at, n| image_bytes(img, at, n));
    }
    let find = |r: u32| found.as_ref().map_or(Some((r, true)), |f| f.get(&r).copied());
    let bytes = |at: usize, n: usize| image_bytes(img, at, n);
    let see = Seen { bytes: &bytes, find: &find };
    out.extend(registry().into_iter().map(|Registered { group: g, brings, .. }| {
        let mut bad = g.differences(&see);
        bad.extend(unchecked(img, g.name));
        let res = if bad.is_empty() { Ok(()) } else { Err(bad.join("; ")) };
        (g.name, brings, res)
    }));
    out
}

/// Every place in Phoenix the hooks above name, as in the build they were written against
pub fn places() -> std::collections::BTreeSet<u32> {
    groups().iter().flat_map(Group::places).map(|r| r as u32).collect()
}

/// How each group fares in a Phoenix file, for `atlas check`: (group, what isn't as it needs it)
pub fn trial(p: &code::Program, found: &known::Places, build: u64) -> Vec<(&'static str, Vec<String>)> {
    let bytes = |at: usize, n: usize| p.at(at, n);
    let mut found = found.clone();
    if build != BUILD {
        settle(&mut found, &bytes);
    }
    let find = |r: u32| found.get(&r).copied();
    let see = Seen { bytes: &bytes, find: &find };
    groups().iter().map(|g| (g.name, g.differences(&see))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_site_is_one_groups_and_nothing_works_in_an_unknown_phoenix() {
        let see = Seen { bytes: &|_, _| None, find: &|_| None };
        let mut seen = std::collections::HashSet::new();
        let mut sites = 0;
        for group in groups() {
            assert!(!group.differences(&see).is_empty(), "{}", group.name);
            sites += group.sites.len();
            for site in &group.sites {
                assert!(seen.insert(site.at), "duplicate site +{:#x}", site.at);
                assert!(!site.adapter.is_null());
            }
            // What they read offsets from is in the evidence, so it's checked
            let evidence: std::collections::HashSet<usize> = group.instructions().map(|i| i.ip() as usize).collect();
            let extras = group.sites.iter().flat_map(|s| s.extra).map(|e| match *e {
                Extra::Value(_, p) | Extra::Address(_, p) | Extra::Register(_, p) | Extra::Struct(_, p) => p,
            });
            for p in extras.chain(group.layout.moves.iter().flat_map(|m| m.iter().copied())).chain(group.layout.apart.iter().flat_map(|a| [a.0, a.1])).chain(group.layout.leads.iter().map(|l| l.0)).chain(group.layout.values.iter().copied()) {
                assert!(evidence.contains(&p), "{}: +{p:#x} isn't in its evidence", group.name);
            }
        }
        assert!(sites > 0);
    }

    /// What plugins are told about each group, and what `probe` prints for it
    #[test]
    fn every_group_is_registered_once_with_what_it_brings() {
        let all = registry();
        let names: std::collections::HashSet<_> = all.iter().map(|e| e.group.name).collect();
        assert_eq!(names.len(), all.len(), "two groups have the same name");
        assert!(!names.contains(""));
        // Parts of other features, with nothing of their own that a plugin asks for
        let nothing: Vec<_> = all.iter().filter(|e| e.brings.is_empty()).map(|e| e.group.name).collect();
        assert_eq!(nothing, ["native_row_text", "native_menu_targets"]);
        let by_name: Vec<_> = all.iter().filter(|e| e.able == Able::Name).map(|e| e.group.name).collect();
        assert_eq!(
            by_name,
            ["native_menu_tree", "native_person_rows", "native_dm_list", "native_gif_picker", "native_viewer_zoom", "lookup", "native_menu_targets", "native_history_ops", "native_blur"]
        );
        // `finalize` looks these up by name
        for name in ["native_person_rows", "native_channel_pins", "native_header_actions", "native_composer_actions", "native_history_ops", "native_discord_ops", "native_quests"] {
            assert!(names.contains(name), "{name}");
        }
        let registered: std::collections::BTreeSet<u32> = all.iter().flat_map(|e| e.group.places()).map(|p| p as u32).collect();
        assert_eq!(registered, places());
    }

    #[test]
    fn stubs_fill_one_page_after_the_other() {
        const { assert!(STUB <= PAGE_BYTES && PAGE_BYTES % STUB == 0) };
        assert_eq!([0, 1, 128, 129, 256, 257].map(pages_needed), [0, 1, 1, 2, 2, 3]);
        assert_eq!([0, 1, 127, 128, 255, 256].map(stub_slot), [(0, 0), (0, 32), (0, 4064), (1, 0), (1, 4064), (2, 0)]);
        for total in [0, 1, 128, 129, 256, 257] {
            let slots: Vec<_> = (0..total).map(stub_slot).collect();
            assert!(slots.iter().all(|&(page, offset)| page < pages_needed(total) && offset <= PAGE_BYTES - STUB));
            // Each starts where the one before it ends, or on the next page
            assert!(slots.windows(2).all(|w| w[1] == (w[0].0, w[0].1 + STUB) || w[0].1 == PAGE_BYTES - STUB && w[1] == (w[0].0 + 1, 0)));
        }
    }

    /// Before the plugins load, only what's known goes in (or is known not to be there); a plugin that
    /// asked for the rest too early is remembered until that is in
    #[test]
    fn what_goes_in_late_is_told_to_plugins_that_asked() {
        let root = std::env::temp_dir().join(format!("evi-late-test-{}", std::process::id()));
        let _env = crate::data::EnvGuard::set(&[("LOCALAPPDATA", root.as_path())]);
        let img = unsafe { Image::current() }.unwrap();
        crate::scans::get(img.id, "notif:submit1", |_| true, Vec::new);
        unsafe { install_scanned(&img, true) };
        assert_eq!(*crate::lock(&SETTLED), ["native_message_sound"]);

        let ctx = crate::host::HostCtx::new("asks-early");
        let ask = |r: Resource| crate::plugins::services::exchange(&ctx, &serde_json::to_string(&Call::Probe(r)).unwrap());
        ask(Resource::HideTyping);
        ask(Resource::HideTyping);
        ask(Resource::IdentifyProperties { browser: Some("x".into()), os: None, device: None });
        assert_eq!(told_no(&["native_typing"]), ["asks-early"]);
        assert_eq!(told_no(&["native_identify"]), ["asks-early"], "kept while something else went in");
        // Once it's in (or never will be), the answer is the last one
        settled("native_typing");
        ask(Resource::HideTyping);
        assert!(told_no(&["native_typing"]).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A struct read just after the call is found in the register the call keeps, or where it's taken
    /// from the frame, and nowhere else
    #[test]
    fn a_struct_read_after_the_call_is_passed_to_it() {
        const CALL: [u8; 6] = [0xe8, 0, 1, 0, 0, 0x90];
        const KEEPS_RESULT: [u8; 4] = [0x48, 0x89, 0x45, 0x20];
        const LOADS: [u8; 4] = [0x48, 0x8b, 0x45, 0x10];
        const FROM_RAX: [u8; 4] = [0x0f, 0xb6, 0x40, 0x2f];
        const FROM_RDI: [u8; 4] = [0x0f, 0xb6, 0x47, 0x2f];
        let stub = |parts: &[&[u8]]| {
            let code = parts.concat();
            let bytes = |at: usize, n: usize| code.get(at..at + n).map(|b| unsafe { std::slice::from_raw_parts(b.as_ptr(), n) });
            let reads = code.len() - 4;
            let see = Seen { bytes: &bytes, find: &|r| Some((r, true)) };
            let extra: &'static [Extra] = Box::leak(Box::new([Extra::Struct(Arg::R8, reads)]));
            Site::with(0, 0x105, std::ptr::null(), extra).stub(&see, 0).map(|s| s[..s.len() - 14].to_vec())
        };
        assert_eq!(stub(&[&CALL, &KEEPS_RESULT, &FROM_RDI]).unwrap(), [0x49, 0x89, 0xf8]);
        assert_eq!(stub(&[&CALL, &KEEPS_RESULT, &LOADS, &FROM_RAX]).unwrap(), [0x4c, 0x8b, 0x85, 0x10, 0, 0, 0]);
        // In a register the call doesn't keep, or in a place of the frame written since
        assert!(stub(&[&CALL, &KEEPS_RESULT, &FROM_RAX]).is_err());
        assert!(stub(&[&CALL, &[0x48, 0x89, 0x45, 0x10], &LOADS, &FROM_RAX]).is_err());
    }

    /// Every `at(..)` and `offset(..)` in the hooks names a place some group has checked
    #[test]
    fn the_atlas_has_every_place() {
        let atlas = crate::places::atlas::Atlas::read(include_bytes!("../atlas.bin")).unwrap();
        assert_eq!(atlas.places.iter().copied().collect::<std::collections::BTreeSet<_>>(), places(), "run `atlas make` again");
    }

    /// What a known call leads to is the place, unless the finder has it elsewhere
    #[test]
    fn a_place_is_where_its_call_leads() {
        let (call, place) = groups().iter().find_map(|g| g.layout.leads.first().copied()).unwrap();
        let (call, place) = (call as u32, place as u32);
        // call +0x100, and something else
        let code: &[u8] = &[0xe8, 0xfb, 0, 0, 0, 0x48, 0x89, 0x45, 0x40];
        let bytes = |at: usize, n: usize| code.get(at..at + n);
        let settled = |before: &[(u32, (u32, bool))]| {
            let mut found: known::Places = before.iter().copied().collect();
            settle(&mut found, &bytes);
            found.get(&place).copied()
        };
        assert_eq!(settled(&[(call, (0, true))]), Some((0x100, true)));
        assert_eq!(settled(&[(call, (0, true)), (place, (0x100, false))]), Some((0x100, true)));
        assert_eq!(settled(&[(call, (0, true)), (place, (0x200, true))]), None);
        // The call isn't sure, isn't a call, or isn't there at all
        assert_eq!(settled(&[(call, (0, false)), (place, (0x100, true))]), None);
        assert_eq!(settled(&[(call, (5, true)), (place, (0x100, true))]), None);
        assert_eq!(settled(&[(place, (0x100, true))]), None);
    }

    /// A field's place that's a constant in the code may change, nothing else about it
    #[test]
    fn values_are_read_where_the_code_found_has_them() {
        static OFF: AtomicBool = AtomicBool::new(false);
        // mov ecx, 0x7e0; add rcx, [rax]; mov r8, rbx
        const WAS: &[u8] = &[0xb9, 0xe0, 0x07, 0, 0, 0x48, 0x03, 0x08, 0x49, 0x89, 0xd8];
        let group = || Group {
            name: "made up",
            active: &OFF,
            evidence: &[(0x1000, WAS)],
            data: &[],
            uses: &[],
            layout: Layout { values: &[0x1000], ..Default::default() },
            sites: vec![],
            hook: None,
        };
        let differences = |code: &[u8]| {
            let code = code.to_vec().leak();
            let bytes = |at: usize, n: usize| code.get(at..at + n).map(|b| &*b);
            group().differences(&Seen { bytes: &bytes, find: &|r| Some((r - 0x1000, true)) }).len()
        };
        let with = |at: usize, b: u8| {
            let mut code = WAS.to_vec();
            code[at] = b;
            differences(&code)
        };
        assert_eq!([with(0, 0xb9), with(1, 0x48), with(2, 0x08)], [0, 0, 0]);
        // Not aligned, too far, another instruction after it
        assert_eq!([with(1, 0xe1), with(3, 1), with(6, 0x2b)].map(|n| n > 0), [true; 3]);
        assert_eq!(value(0x1000, 0x7e0), 0x7e0);
    }

    /// Requests of Evi's own say in their evidence where everything is; quests don't
    #[test]
    fn only_quests_wait_for_a_checked_build() {
        let img = unsafe { Image::current() }.unwrap();
        let waits: Vec<_> = groups().iter().map(|g| g.name).filter(|n| unchecked(&img, n).is_some()).collect();
        assert_eq!(waits, ["native_quests"]);
    }

    /// A made-up Phoenix: one function that keeps an id in its frame, at another place than before
    #[test]
    fn stubs_read_where_the_code_found_keeps_things() {
        // mov [rbp+0x40],rax; lea rdx,[rbx+0x20]; mov rdi,rcx; call +0x100
        let code: &[u8] = &[0x48, 0x89, 0x45, 0x40, 0x48, 0x8d, 0x53, 0x20, 0x48, 0x89, 0xcf, 0xe8, 0xf0, 0, 0, 0];
        let bytes = |at: usize, n: usize| code.get(at..at + n);
        let find = |r: u32| Some((r - 0x1000, true));
        let see = Seen { bytes: &bytes, find: &find };
        let make = |extra| Site::with(0x100b, 0x1100, std::ptr::null(), extra).stub(&see, 0x1122_3344_5566_7788);
        let jump = [0xff, 0x25, 0, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11];
        let with = |b: &[u8]| Ok([b, &jump[..]].concat());
        assert_eq!(make(&[]), with(&[]));
        assert_eq!(make(&[Extra::Value(Arg::R8, 0x1000)]), with(&[0x4c, 0x8b, 0x85, 0x40, 0, 0, 0]));
        assert_eq!(make(&[Extra::Address(Arg::R9, 0x1004)]), with(&[0x4c, 0x8d, 0x8b, 0x20, 0, 0, 0]));
        assert_eq!(make(&[Extra::Register(Arg::R9, 0x1008)]), with(&[0x49, 0x89, 0xf9]));
        assert!(Site::new(0x100b, 0x1100, std::ptr::null()).calls(&see).is_ok());
        assert!(Site::new(0x100b, 0x1104, std::ptr::null()).calls(&see).is_err());
        // rcx isn't kept over calls, and a register written before the call isn't what it was
        assert!(Site::with(0x100b, 0x1100, std::ptr::null(), &[Extra::Address(Arg::R9, 0x1004)]).still(&see, &see.instruction(0x1000).unwrap(), Register::RCX).is_err());
        assert!(Site::new(0x100b, 0x1100, std::ptr::null()).still(&see, &see.instruction(0x1000).unwrap(), Register::RDI).is_err());
    }
}
