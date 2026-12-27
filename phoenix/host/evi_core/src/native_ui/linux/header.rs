use super::*;
use std::collections::BTreeSet;

pub(in crate::native_ui) fn group() -> Group {
    Group { name: "native_header_actions", active: &READY, texts: &["tb-pins-host"], files: &[], find }
}

/// `if len == capacity { grow(list) }` of what's called when the mouse goes up over an element
/// (MOUSE_UP_VEC_OFF), from after the first byte on; and where in it the call is
const FULL: &str = "3b ?? b0 01 00 00 75 ?? ?? 8d ?? b0 01 00 00 ff 15";
const GROWS: usize = 15;

const ELEMENT: &str = "48 8b 07 48 85 c0 74 06 80 78 10 00 74 05 48 8b 47 08 c3";

/// (what makes room in that list, whether the mouse is over an element)
fn listeners(r: &Reader) -> Result<(usize, usize), String> {
    let mut grow = BTreeSet::new();
    let mut hovered = BTreeSet::new();
    let mut outside = false;
    for at in r.img.find_text_hex(FULL) {
        let Ok(f) = r.function(at) else { continue };
        if f.end - f.start > 256 {
            continue;
        }
        // Small ones put in what's known when Phoenix is built: its functions are in a table
        for i in f.code.iter().filter(|i| i.mnemonic() == Mnemonic::Lea && i.is_ip_rel_memory_operand()) {
            let Some(called) = r.img.pointed(i.memory_displacement64() as usize + 5 * 8) else { continue };
            // (what it holds, event, phase, element, window, app): its button is the event's
            let button = |hex: &str| r.has(called, &["85 d2", hex]);
            if !button("8a 46 10") && !button("0f b6 46 10") {
                continue;
            }
            // Only for a mouse that goes up there's one that asks for a button outside an element
            grow.extend(r.img.goes_to(at + GROWS));
            outside |= r.body(called).starts_with(&[0x85, 0xd2, 0x0f, 0x84]);
            let Ok(c) = r.function(called) else { continue };
            let first = r.calls(&c, 0, c.code.len()).first().copied();
            if let Some((k, t)) = first.filter(|_| r.has(called, &["48 89 cf"])) {
                if c.code.get(k + 1).is_some_and(|n| n.mnemonic() == Mnemonic::Test && n.op0_register() == Register::AL) {
                    hovered.insert(t);
                }
            }
        }
    }
    if !outside {
        return Err("what's called when the mouse goes up isn't where it was".into());
    }
    let grow = one(grow.into_iter().collect(), || "what makes room for a click".into())?;
    Ok((grow, one(hovered.into_iter().collect(), || "whether the mouse is over something".into())?))
}

fn find(r: &Reader) -> Result<Found, String> {
    // (out, toolbar, what the button needs) -> out
    let pins = r.with(&["tb-pins-host"])?;
    if !r.ignores(pins.start, &[Register::RCX, Register::R8, Register::R9]) {
        return Err("the pins button takes more than it did".into());
    }
    let at = one(r.img.find_calls(pins.start), || "where the pins button goes".into())?;
    let bar = r.function(at)?;
    let site = bar.still(bar.at(at).ok_or("the toolbar can't be read")?)?;
    // What an element does with the mouse is where the element is, if it's still there. Phoenix has
    // this once for each kind, all of them alike
    let mouse = r.img.find_text_hex(ELEMENT).into_iter().find(|&t| r.img.function_start(t) == Some(t)).ok_or("an element's mouse wasn't found")?;
    let (grow, hovered) = listeners(r)?;
    Ok(Found {
        places: vec![(HEADER_PINS_FN, pins.start), (DIV_INTERACTIVITY, mouse), (VEC_GROW_DYN_FN, grow), (HITBOX_HOVERED, hovered)],
        offsets: vec![],
        sites: vec![Site::new(site, pins.start, detour as *const ())],
    })
}
