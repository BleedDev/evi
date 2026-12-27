//! What Evi changes in Phoenix's own views and requests, on Linux: where each of its functions is.
//! Windows' are in native_ui/ (most of them written against one build and found again by places/);
//! here each goes by a text, a source location or a shape of its own, and by how it's called.
//!
//! What a function gets and gives back is said where it's hooked (native_ui/).

use std::collections::BTreeSet;

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

use crate::scan::Image;

/// The only one of `found`, all different
fn only(what: &str, found: impl IntoIterator<Item = usize>) -> Result<usize, String> {
    let found: BTreeSet<usize> = found.into_iter().collect();
    match found.first() {
        Some(&one) if found.len() == 1 => Ok(one),
        _ => Err(format!("{} places look like {what}", found.len())),
    }
}

fn body(img: &Image, f: usize) -> &'static [u8] {
    img.function_bounds(f).filter(|b| b.0 == f).and_then(|(s, e)| unsafe { img.bytes_at(s, e - s) }).unwrap_or(&[])
}

fn has(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|w| w == part)
}

/// Whether the code at `at` has these bytes, None for any
fn is(img: &Image, at: usize, like: &[Option<u8>]) -> bool {
    unsafe { img.bytes_at(at, like.len()) }.is_some_and(|b| b.iter().zip(like).all(|(b, l)| l.is_none_or(|l| l == *b)))
}

/// The number that the instruction whose offset is at `at` reads (`[rip+offset]`, the offset last)
fn number(img: &Image, at: usize) -> Option<f32> {
    let b = unsafe { img.bytes_at(img.rel32_target(at), 4) }?;
    Some(f32::from_le_bytes(b.try_into().ok()?))
}

/// `(place, where it goes)` of every call in the function at `f`
fn calls(img: &Image, f: usize) -> Vec<(usize, usize)> {
    let Some((s, e)) = img.function_bounds(f) else { return Vec::new() };
    (s..e).filter_map(|at| Some((at, img.goes_to(at)?))).collect()
}

/// What plays the sound for a message: the one that logs it, and that first asks whether there's a
/// sound at all (`cmp qword ptr [rdi+0x18],-1`)
pub(crate) fn message_sound(img: &Image) -> Result<usize, String> {
    let asks = |f: usize| has(body(img, f), &[0x48, 0x83, 0x7f, 0x18, 0xff]);
    img.memo_one("notif:submit1", "Phoenix's message sound", asks, || only("Phoenix's message sound", img.fns_referencing(b"notification sound: playing").into_iter().filter(|&f| asks(f))))
}

/// What writes the gateway's IDENTIFY. Each kind of outgoing message has its own copy of one function,
/// all alike and with the same text for when it fails: it's the one whose message has a `qos_token`,
/// two calls further in (the `op` and `d` around it, then what's in `d`)
pub(crate) fn identify(img: &Image) -> Result<usize, String> {
    let what = "what writes IDENTIFY";
    img.memo_one("identify:serialize1", what, |f| img.function_start(f) == Some(f), || {
        let token = img.fns_referencing(b"qos_token");
        let inner = |f: usize| calls(img, f).into_iter().map(|c| c.1).filter(|&g| g != f).collect::<BTreeSet<_>>();
        let writes = |f: usize| inner(f).into_iter().any(|around| inner(around).iter().any(|d| token.contains(d)));
        only(what, img.fns_referencing(b"gateway: couldn't write an outgoing frame").into_iter().filter(|&f| writes(f)))
    })
}

/// GPUI's ways from a font to the one that's loaded: `[font_id, resolve_font, a window's]`. The first
/// two are what calls the one that loads a font, which has a text for when it can't. (Two more have
/// that text without its length in front: they don't build it into a sentence.) A window keeps the
/// answers of the second
pub(crate) fn fonts(img: &Image) -> Result<[usize; 3], String> {
    // Both read a field of the text system early. For font_id that's the second argument, as the first
    // is where its answer goes: `mov rax,[rsi+0x20]`, against `mov rax,[rdi+0x20]`
    let gets = |f: usize| {
        let b = body(img, f);
        let b = &b[..b.len().min(96)];
        [[0x48, 0x8b, 0x46, 0x20], [0x48, 0x8b, 0x47, 0x20]].map(|reads| has(b, &reads))
    };
    let mut err = "GPUI's font lookups weren't found".to_string();
    let found = img.memo_found("fonts:resolve3", |f| img.function_start(f) == Some(f), || {
        let scan = || {
            let loads = only("what loads GPUI's fonts", img.fns_referencing(b"\x14failed to load font "))?;
            let by: BTreeSet<usize> = img.find_calls(loads).into_iter().filter_map(|c| img.function_start(c)).collect();
            if by.len() != 2 {
                return Err(format!("{} functions load fonts, not two", by.len()));
            }
            let id = only("GPUI's font_id", by.iter().copied().filter(|&f| gets(f) == [true, false]))?;
            let resolve = only("GPUI's resolve_font", by.iter().copied().filter(|&f| gets(f) == [false, true]))?;
            // To look for a font among those it keeps, a window's hashes and compares it with what the
            // other two do that with. Nothing else that calls the second has any use for these
            let inner = |f: usize| calls(img, f).into_iter().map(|c| c.1).collect::<BTreeSet<_>>();
            let shared: BTreeSet<usize> = inner(id).intersection(&inner(resolve)).copied().collect();
            let asks: Vec<(usize, BTreeSet<usize>)> = img
                .find_calls(resolve)
                .into_iter()
                .filter_map(|c| img.function_start(c))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(|f| (f, inner(f).intersection(&shared).copied().collect()))
                .collect();
            let own = |f: &usize, uses: &BTreeSet<usize>| uses.iter().filter(|u| !asks.iter().any(|(g, theirs)| g != f && theirs.contains(u))).count();
            let window = only("a window's fonts", asks.iter().filter(|(f, uses)| own(f, uses) >= 2).map(|a| a.0))?;
            Ok(vec![id, resolve, window])
        };
        scan().unwrap_or_else(|e: String| {
            err = e;
            Vec::new()
        })
    });
    match found[..] {
        [id, resolve, window] if gets(id) == [true, false] && gets(resolve) == [false, true] => Ok([id, resolve, window]),
        _ => Err(err),
    }
}

/// What opens a link of Discord's in the app. It's handed over as a pointer where the app starts (in
/// the background, it isn't used), and it's what asks for the link's way through the app
pub(crate) fn open_link(img: &Image) -> Result<usize, String> {
    let what = "what opens Discord's links";
    img.memo_one("nav:open1", what, |f| img.function_start(f) == Some(f), || {
        let starts = img.fns_referencing(b"a background launch: the app stays as it is");
        let taken: BTreeSet<usize> = starts.into_iter().filter_map(|f| img.function_bounds(f)).flat_map(|(s, e)| [img.calls_in(s, e), img.loads_in(s, e)].concat()).collect();
        let ways = img.fns_referencing(b"deep link: nothing in the app");
        let asks: BTreeSet<usize> = ways.into_iter().flat_map(|f| img.find_calls(f)).filter_map(|c| img.function_start(c)).collect();
        only(what, taken.intersection(&asks).copied())
    })
}

/// Whether the function at `f` reads a seventh argument, the first that's on the stack, as a number of
/// 32 bits: `mov r32,[rsp+all that it has put there itself, and where it returns to]`
fn takes_seven(img: &Image, f: usize) -> bool {
    let code = body(img, f);
    let (mut own, mut code) = (8, Decoder::with_ip(64, &code[..code.len().min(96)], f as u64, DecoderOptions::NONE).into_iter());
    code.any(|i| {
        match i.mnemonic() {
            Mnemonic::Push => own += 8,
            Mnemonic::Sub if i.op0_register() == Register::RSP => own += i.immediate(1),
            _ => {}
        }
        i.mnemonic() == Mnemonic::Mov && i.op0_register().is_gpr32() && i.op1_kind() == OpKind::Memory && i.memory_base() == Register::RSP && i.memory_index() == Register::None && i.memory_displacement64() == own
    })
}

/// What enlarges the small preview of a picture (native_ui/blur.rs): of placeholder.rs, the one that
/// goes over pixels of four bytes from its second argument to its third (`and rdx,-4; add rdx,rsi`)
/// and takes seven
pub(crate) fn preview(img: &Image) -> Result<usize, String> {
    let what = "what enlarges previews";
    let takes = |f: usize| {
        let b = body(img, f);
        has(&b[..b.len().min(96)], &[0x48, 0x83, 0xe2, 0xfc, 0x48, 0x01, 0xf2]) && takes_seven(img, f)
    };
    img.memo_one("blur:scale1", what, takes, || {
        let places: Vec<usize> = img.panic_locations(b"mana-image/src/placeholder.rs").into_iter().map(|p| p.0).collect();
        only(what, img.find_leas(&places).into_iter().filter_map(|at| img.function_start(at)).filter(|&f| takes(f)))
    })
}

/// The picture viewer's zoom (native_ui/viewer.rs)
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Viewer {
    /// How far a picture can be zoomed in: what setting the zoom calls first
    pub(crate) limit: usize,
    /// The zoom that's asked for, kept between 1 and that: what it calls next
    pub(crate) clamp: usize,
    /// The zoom after a turn of the wheel
    pub(crate) wheel: usize,
    /// The zoom after the minus key
    pub(crate) minus: usize,
    /// Where the viewer keeps its zoom
    pub(crate) zoom: usize,
}

/// `call [limit]; movaps xmm1,xmm0; movss xmm0,[what was asked for]; call [clamp]; movss [it],xmm0`
const SETS_ZOOM: &str = "ff 15 ?? ?? ?? ?? 0f 28 c8 f3 0f 10 44 24 ?? ff 15 ?? ?? ?? ?? f3 0f 11 44 24";
/// `movss xmm2,[1.0]; maxss xmm1,xmm2; ucomiss xmm1,xmm2`
const CLAMPS: [Option<u8>; 15] = [Some(0xf3), Some(0x0f), Some(0x10), Some(0x15), None, None, None, None, Some(0xf3), Some(0x0f), Some(0x5f), Some(0xca), Some(0x0f), Some(0x2e), Some(0xca)];
/// `current * exp(turned * 0.01)`: `push rax; movss [rsp+4],xmm0; mulss xmm1,[0.01]; movaps xmm0,xmm1;
/// call [expf]; mulss xmm0,[rsp+4]; pop rax; ret`
const WHEEL: &str = "50 f3 0f 11 44 24 04 f3 0f 59 0d ?? ?? ?? ?? 0f 28 c1 ff 15 ?? ?? ?? ?? f3 0f 59 44 24 04 58 c3";
/// `current > 2.51 ? max(current / 1.25, 2.5) : 1`: `movss xmm1,[2.51]; cmpltss xmm1,xmm0;
/// divss xmm0,[1.25]; maxss xmm0,[2.5]`
const MINUS: &str = "f3 0f 10 0d ?? ?? ?? ?? f3 0f c2 c8 01 f3 0f 5e 05 ?? ?? ?? ?? f3 0f 5f 05";

/// Where the viewer keeps its zoom: the one field far into it that setting the zoom writes a float to
fn zoom_field(img: &Image, sets: usize) -> Result<usize, String> {
    let mut code = Decoder::with_ip(64, body(img, sets), sets as u64, DecoderOptions::NONE);
    let (mut i, mut fields) = (Instruction::default(), BTreeSet::new());
    while code.can_decode() {
        code.decode_out(&mut i);
        let writes = i.mnemonic() == Mnemonic::Movss && i.op0_kind() == OpKind::Memory;
        if writes && ![Register::RSP, Register::RIP].contains(&i.memory_base()) && i.memory_index() == Register::None && (0x100..0x4000).contains(&i.memory_displacement64()) {
            fields.insert(i.memory_displacement64() as usize);
        }
    }
    only("the viewer's zoom", fields)
}

pub(crate) fn viewer(img: &Image) -> Result<Viewer, String> {
    let start = |f: usize| img.function_start(f) == Some(f);
    let clamps = |f: usize| start(f) && is(img, f, &CLAMPS) && number(img, f + 4) == Some(1.0);
    let within = |site: usize| Some((img.goes_to(site)?, img.goes_to(site + 15).filter(|&f| clamps(f))?));
    let site = img.memo_one("viewer:sets1", "what sets the viewer's zoom", |at| within(at).is_some(), || {
        only("what sets the viewer's zoom", img.find_text_hex(SETS_ZOOM).into_iter().filter(|&at| within(at).is_some()))
    })?;
    let (limit, clamp) = within(site).ok_or("what sets the viewer's zoom changed")?;
    let zoom = zoom_field(img, img.function_start(site).ok_or("what sets the viewer's zoom has no start")?)?;
    let shaped = |what: &str, shape: &str, numbers: &[(usize, f32)]| {
        only(what, img.find_text_hex(shape).into_iter().filter(|&f| start(f) && numbers.iter().all(|&(at, n)| number(img, f + at) == Some(n))))
    };
    Ok(Viewer {
        limit,
        clamp,
        wheel: shaped("the viewer's wheel", WHEEL, &[(11, 0.01)])?,
        minus: shaped("the viewer's minus key", MINUS, &[(4, 2.51), (17, 1.25), (25, 2.5)])?,
        zoom,
    })
}
