//! What makes Phoenix's own frame see-through for a wallpaper (backdrop.rs draws the picture under it).
//!
//! GPUI starts every frame of an "opaque" window with solid white (`background_appearance` 0: a clear
//! colour of four 1.0s, else four 0.0s). Phoenix's solid panels cover it, but once they're glass it
//! shows, and nothing under the frame ever does: plain grey (2026-12-26, the title bar was
//! 255 * 0.65^3). While a wallpaper shows, its renderer is told the window is transparent.
//!
//! Phoenix also paints the same panel several times on one spot (three to four frame backgrounds, the
//! chat's under the member list's). Solid, that's the same colour; as glass each one darkens the
//! picture again. In each frame, a glass panel painted right on another of the same kind that covers it
//! is left out (frame.rs hands the frame's quads over before GPUI sorts and compares them).
//!
//! Settings is a window drawn over the chat in the same frame: through glass the chat would show. Its
//! panels are solid in the frame itself, with the colours Phoenix has without a wallpaper. (Until
//! 2026-12-26 every colour of Phoenix's went solid while it was open: the chat around it lost the
//! picture, and what GPUI keeps between frames stayed black after it closed.)

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::log;
use crate::scan::Image;

/// `cmp byte [rbp+x], 0; je +3; xorps r, r; shufps r, r, 0`: the clear colour, from the third argument
const CLEAR_COLOUR: &str = "80 bd ?? ?? ?? ?? 00 74 03 0f 57 ?? 0f c6 ?? 00";

/// Read by `draw_entry`: 1 while something of Evi's is under the frames
static CLEAR: AtomicU8 = AtomicU8::new(0);
static DRAW: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);
static INSTALLING: Mutex<()> = Mutex::new(());

/// GPUI's DirectX renderer drawing one frame: (renderer, scene, background_appearance)
pub fn find(img: &Image) -> Result<usize, String> {
    let hits = img.find_text_hex(CLEAR_COLOUR);
    let [at] = hits[..] else { return Err(format!("GPUI's clear colour: {} places", hits.len())) };
    let start = img.function_start(at).ok_or("GPUI's clear colour is in no function")?;
    // The byte compared is the third argument, stored as the function begins
    let stores = unsafe {
        let x = std::slice::from_raw_parts((at + 2) as *const u8, 4);
        let head = std::slice::from_raw_parts(start as *const u8, (at - start).min(0x200));
        head.windows(7).any(|w| w[..3] == [0x44, 0x88, 0x85] && w[3..] == *x)
    };
    stores.then_some(start).ok_or_else(|| "GPUI's clear colour isn't its third argument".into())
}

#[unsafe(naked)]
unsafe extern "C" fn draw_entry() {
    core::arch::naked_asm!(
        "test r8b, r8b",
        "jne 2f",
        "cmp byte ptr [rip + {clear}], 0",
        "je 2f",
        "mov r8d, 1",
        "2:",
        "jmp qword ptr [rip + {draw}]",
        clear = sym CLEAR,
        draw = sym DRAW,
    )
}

/// Once; again is fine
pub unsafe fn install(img: &Image) -> Result<(), String> {
    let _one = INSTALLING.lock().unwrap_or_else(|e| e.into_inner());
    if ready() {
        return Ok(());
    }
    let r = find(img).and_then(|f| {
        crate::hook::install_raw(DRAW.as_ptr(), f, draw_entry as *const () as usize)?;
        log(&format!("wallpaper: Phoenix's frames can be see-through (drawn at {:#x})", f - img.base));
        Ok(())
    });
    READY.store(r.is_ok(), Ordering::SeqCst);
    FAILED.store(r.is_err(), Ordering::SeqCst);
    r
}

/// Phoenix's frames can be see-through
pub fn ready() -> bool {
    READY.load(Ordering::SeqCst)
}

/// They can't on this Phoenix, so a wallpaper can't show
pub fn failed() -> bool {
    FAILED.load(Ordering::SeqCst)
}

/// Whether Phoenix's next frames start see-through, not white
pub fn clear(on: bool) {
    CLEAR.store(on as u8, Ordering::SeqCst);
}

// ---- panels painted on panels --------------------------------------------------------------------

/// A panel's colour while it was glass (RRGGBBAA), and which of the settings' panels it is
#[derive(Clone, Copy, PartialEq, Debug)]
struct Glass {
    rgba: u32,
    panel: u8,
    /// Its alpha without a wallpaper
    solid: u8,
}

impl Glass {
    fn alpha(&self) -> f32 {
        (self.rgba & 0xff) as f32 / 255.0
    }
}

/// Every one so far: a quad left out says which it was, and GPUI replays quads from its view cache
static KINDS: Mutex<Vec<Glass>> = Mutex::new(Vec::new());
static ANY: AtomicBool = AtomicBool::new(false);
static ON: AtomicBool = AtomicBool::new(false);
/// The next frames say in the log what was painted twice
static SAY: AtomicU32 = AtomicU32::new(0);

/// A quad left out: an alpha nothing shows at (under 1/2000), its kind in the low bits
const LEFT_OUT: u32 = 0x3a00_0000;
const MOST: usize = 0x400;
/// In the low 12 bits of a settings panel's alpha: made solid already (no n/255 has them)
const SOLID: u32 = 0x5a5;
/// Which kind the settings window is, plus 1, and how many more frames it may still be fading out
static WINDOW: AtomicUsize = AtomicUsize::new(0);
static FADING: AtomicU32 = AtomicU32::new(0);

/// Phoenix's colours changed: which of them are glass now, and what they are without a wallpaper
pub fn colours(names: &[String], now: &[Vec<u32>], solid: &[Vec<u32>], on: bool) {
    if on {
        let mut kinds = KINDS.lock().unwrap_or_else(|e| e.into_inner());
        for (panel, tokens) in crate::backdrop::PANELS {
            for i in tokens.iter().filter_map(|t| names.iter().position(|n| n == t)) {
                for (rgba, solid) in now.iter().zip(solid).map(|(n, s)| (n[i], (s[i] & 0xff) as u8)).filter(|c| (1..0xff).contains(&(c.0 & 0xff))) {
                    if kinds.iter().all(|k| k.rgba != rgba) {
                        // (after many changes: what's on screen is drawn again with the new ones anyway)
                        if kinds.len() == MOST {
                            kinds.clear();
                            WINDOW.store(0, Ordering::Relaxed);
                        }
                        kinds.push(Glass { rgba, panel: panel as u8, solid });
                    }
                }
            }
        }
        ANY.store(!kinds.is_empty(), Ordering::SeqCst);
        SAY.store(3, Ordering::Relaxed);
    }
    ON.store(on, Ordering::SeqCst);
}

/// One quad's part in this
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Panel {
    pub index: usize,
    pub order: u32,
    /// Left, top, right, bottom of what shows of it
    pub rect: [f32; 4],
    kind: usize,
    out: bool,
}

/// What a quad of this colour (red, green, blue, alpha) is, None for all but Phoenix's glass panels
fn kind_of(kinds: &[Glass], rgb: impl FnOnce() -> [f32; 3], alpha: f32) -> Option<(usize, bool)> {
    let bits = alpha.to_bits();
    if alpha <= 0.0 || alpha >= 1.0 || bits & 0xfff == SOLID {
        return None;
    }
    if bits & !(MOST as u32 - 1) == LEFT_OUT {
        let k = (bits & (MOST as u32 - 1)) as usize;
        return (k < kinds.len()).then_some((k, true));
    }
    let a = |k: &Glass| (alpha - k.alpha()).abs() < 0.0005;
    if !kinds.iter().any(a) {
        return None;
    }
    let rgb = rgb();
    kinds.iter().position(|k| a(k) && same_colour(rgb, k.rgba)).map(|k| (k, false))
}

impl Panel {
    fn covers(&self, p: &Panel) -> bool {
        let (k, p) = (self.rect, p.rect);
        k[0] <= p[0] + 1.0 && k[1] <= p[1] + 1.0 && k[2] >= p[2] - 1.0 && k[3] >= p[3] - 1.0
    }
}

fn same_colour(rgb: [f32; 3], rgba: u32) -> bool {
    rgb.iter().zip([24, 16, 8]).all(|(c, s)| (c * 255.0 - ((rgba >> s) & 0xff) as f32).abs() < 0.6)
}

fn solid(alpha: f32) -> f32 {
    f32::from_bits((alpha.min(0.9995).to_bits() & !0xfff) | SOLID)
}

/// The settings window in this frame, one of Phoenix's glass panels in the middle of its window:
/// (its first quad, its rect, how far it has faded in)
fn settings(kinds: &[Glass], panels: &[Panel], quads: &[Quad], view: [f32; 2], scale: f32) -> Option<(usize, [f32; 4], f32)> {
    let window = |q: &mut dyn Iterator<Item = ([f32; 4], f32)>| crate::frame::window_quad(q, view, scale, None).map(|w| w.0);
    let same = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 0.6);
    // As it is, or solid from an earlier frame (GPUI replays quads from its view cache)
    let kept = |q: &&Quad| q.colour[3].to_bits() & 0xfff == SOLID;
    let mut there = panels.iter().map(|p| (quads[p.index].bounds, 1.0)).chain(quads.iter().filter(kept).map(|q| (q.bounds, 1.0)));
    if let Some(rect) = window(&mut there) {
        let first = quads.iter().enumerate().filter(|(i, q)| same(q.bounds, rect) && (kept(q) || panels.iter().any(|p| p.index == *i))).map(|q| q.0).min()?;
        if let Some(p) = panels.iter().find(|p| p.index == first) {
            WINDOW.store(p.kind + 1, Ordering::Relaxed);
        }
        FADING.store(60, Ordering::Relaxed);
        return Some((first, rect, 1.0));
    }
    // Fading out: its colour, fainter
    let left = FADING.load(Ordering::Relaxed);
    let kind = kinds.get(WINDOW.load(Ordering::Relaxed).checked_sub(1)?).filter(|_| left > 0)?;
    FADING.store(left - 1, Ordering::Relaxed);
    let faint = |q: &&Quad| q.colour[3] > 0.0 && q.colour[3] < kind.alpha() && same_colour(crate::frame::hsl_to_rgb(q.colour[0], q.colour[1], q.colour[2]), kind.rgba);
    let rect = window(&mut quads.iter().filter(faint).map(|q| (q.bounds, q.colour[3])))?;
    let first = quads.iter().position(|q| faint(&q) && same(q.bounds, rect))?;
    Some((first, rect, quads[first].colour[3] / kind.alpha()))
}

/// The settings window's panels, as solid as they are without a wallpaper: (quad, alpha)
fn solid_settings(kinds: &[Glass], quads: &[Quad], (first, rect, fade): (usize, [f32; 4], f32)) -> Vec<(usize, f32)> {
    let mut out = Vec::new();
    // (what's painted after its background and inside it)
    for (i, q) in quads.iter().enumerate().skip(first) {
        let (b, a) = (q.bounds, q.colour[3]);
        let inside = b[0] >= rect[0] - 2.0 && b[1] >= rect[1] - 2.0 && b[0] + b[2] <= rect[0] + rect[2] + 2.0 && b[1] + b[3] <= rect[1] + rect[3] + 2.0;
        if !inside || a <= 0.0 || a.to_bits() & 0xfff == SOLID {
            continue;
        }
        let rgb = || crate::frame::hsl_to_rgb(q.colour[0], q.colour[1], q.colour[2]);
        let kind = match kind_of(kinds, rgb, a) {
            Some((k, _)) => Some(&kinds[k]),
            None if fade < 1.0 => {
                let rgb = rgb();
                kinds.iter().find(|k| (a - k.alpha() * fade).abs() < 0.003 && same_colour(rgb, k.rgba))
            }
            None => None,
        };
        if let Some(k) = kind {
            out.push((i, solid(k.solid as f32 / 255.0 * fade)));
        }
    }
    out
}

/// Which alphas change so no panel is painted on its own kind: (quad, alpha)
fn thinned(kinds: &[Glass], panels: &mut [Panel], on: bool) -> Vec<(usize, f32)> {
    panels.sort_unstable_by_key(|p| (p.order, p.index));
    let tall = panels.iter().fold(0.0, |h: f32, p| h.max(p.rect[3] - p.rect[1])) / 2.0;
    // (whether it's painted: one left out still counts as nothing in between)
    let mut under: Vec<(Panel, bool)> = Vec::new();
    let mut change = Vec::new();
    for &p in panels.iter() {
        let glass = kinds[p.kind];
        // One of the window's big areas, thin enough that whatever is under it shows anyway
        let area = glass.panel <= 2 && glass.rgba & 0xff <= 0x80 && p.rect[3] - p.rect[1] >= tall;
        // Else only right on the other: a menu over text keeps hiding it. (GPUI gives what's painted the
        // order after the highest it touches, so with something in between there's a gap)
        let mut next = p.order;
        let twice = on
            && under.iter().rev().filter(|(k, _)| k.covers(&p)).any(|(k, painted)| {
                let right_on = next - k.order <= 1;
                if right_on {
                    next = k.order;
                }
                *painted && kinds[k.kind].panel == glass.panel && (area || right_on)
            });
        under.push((p, !twice));
        if twice {
            if !p.out {
                change.push((p.index, f32::from_bits(LEFT_OUT | p.kind as u32)));
            }
            continue;
        }
        if p.out {
            change.push((p.index, if on { kinds[p.kind].alpha() } else { kinds[p.kind].solid as f32 / 255.0 }));
        }
    }
    change
}

/// A plain-coloured quad of a frame
#[derive(Clone, Copy)]
pub struct Quad {
    pub order: u32,
    /// x, y, width, height
    pub bounds: [f32; 4],
    pub mask: [f32; 4],
    /// Hue, saturation, lightness, alpha
    pub colour: [f32; 4],
}
impl Quad {
    /// One that isn't plain: nothing here looks at it
    pub const NONE: Quad = Quad { order: 0, bounds: [0.0; 4], mask: [0.0; 4], colour: [0.0; 4] };
}

/// Whether frames have panels to look at
pub fn any() -> bool {
    ANY.load(Ordering::Relaxed)
}

/// A frame of Phoenix's, `view` big, before GPUI sorts it (its UI thread): which quads' alphas change
pub fn frame(quads: &[Quad], view: [f32; 2], scale: f32) -> Vec<(usize, f32)> {
    let kinds = KINDS.lock().unwrap_or_else(|e| e.into_inner());
    let mut panels: Vec<Panel> = Vec::new();
    for (index, q) in quads.iter().enumerate() {
        let (b, m, c) = (q.bounds, q.mask, q.colour);
        let Some((kind, out)) = kind_of(&kinds, || crate::frame::hsl_to_rgb(c[0], c[1], c[2]), c[3]) else { continue };
        let rect = [b[0].max(m[0]), b[1].max(m[1]), (b[0] + b[2]).min(m[0] + m[2]), (b[1] + b[3]).min(m[1] + m[3])];
        // (a button or a badge that happens to have a panel's colour stays as it is)
        if out || (rect[2] - rect[0] >= 40.0 && rect[3] - rect[1] >= 16.0) {
            panels.push(Panel { index, order: q.order, rect, kind, out });
        }
    }
    let on = ON.load(Ordering::Relaxed);
    let mut change = match settings(&kinds, &panels, quads, view, scale) {
        Some(at) => {
            let c = solid_settings(&kinds, quads, at);
            static SAID: AtomicU32 = AtomicU32::new(0);
            if !c.is_empty() && SAID.fetch_add(1, Ordering::Relaxed) < 5 {
                log(&format!("wallpaper: settings at {:.0?} (faded in {:.2}), {} of its panels solid", at.1, at.2, c.len()));
            }
            c
        }
        None => Vec::new(),
    };
    panels.retain(|p| change.iter().all(|c| c.0 != p.index));
    let thin = thinned(&kinds, &mut panels, on);
    if on && panels.len() > 1 && SAY.load(Ordering::Relaxed) > 0 {
        SAY.fetch_sub(1, Ordering::Relaxed);
        log(&format!("wallpaper: {} glass panels in this frame, {} painted on their own kind", panels.len(), panels.iter().filter(|p| p.out).count() + thin.iter().filter(|c| c.1 < 0.001).count()));
    }
    change.extend(thin);
    change
}

#[cfg(test)]
pub fn ready_for_test() {
    READY.store(true, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[inline(never)]
    extern "C" fn drawn(_renderer: usize, _scene: usize, appearance: u32) -> usize {
        std::hint::black_box((appearance & 0xff) as usize)
    }

    #[test]
    fn opaque_frames_start_see_through_only_over_a_wallpaper() {
        DRAW.store(drawn as *const () as usize, Ordering::SeqCst);
        let draw: extern "C" fn(usize, usize, u32) -> usize = unsafe { std::mem::transmute(draw_entry as *const ()) };
        // (GPUI passes a byte: the rest of the register is anything)
        assert_eq!([draw(1, 2, 0x7700), draw(1, 2, 0x7702)], [0, 2]);
        clear(true);
        assert_eq!([draw(1, 2, 0x7700), draw(1, 2, 1), draw(1, 2, 0x7702)], [1, 1, 2]);
        clear(false);
        assert_eq!(draw(1, 2, 0), 0);
    }

    const FRAME: Glass = Glass { rgba: 0x0000_0059, panel: 0, solid: 0xff };
    const SIDE: Glass = Glass { rgba: 0x0000_0040, panel: 1, solid: 0xff };

    fn panel(index: usize, order: u32, rect: [f32; 4], kind: usize) -> Panel {
        Panel { index, order, rect, kind, out: false }
    }

    #[test]
    fn a_panel_on_its_own_kind_is_left_out() {
        let kinds = [FRAME, SIDE];
        let window = [0.0, 0.0, 2560.0, 1540.0];
        // What the user's window had: the frame four times, the chat under the member list
        let mut p = vec![
            panel(9, 5, [2262.0, 90.0, 2560.0, 1540.0], 1),
            panel(0, 1, window, 0),
            panel(1, 2, window, 0),
            panel(2, 3, [0.0, 36.0, 2560.0, 1540.0], 0),
            panel(3, 4, [424.0, 36.0, 2560.0, 1540.0], 1),
        ];
        let change = thinned(&kinds, &mut p, true);
        let left_out = |c: &(usize, f32)| kind_of(&kinds, || [0.0; 3], c.1).unwrap();
        assert_eq!(change.iter().map(|c| c.0).collect::<Vec<_>>(), [1, 2, 9]);
        assert_eq!(change.iter().map(left_out).collect::<Vec<_>>(), [(0, true), (0, true), (1, true)]);
        assert!(change.iter().all(|c| c.1 > 0.0 && c.1 * 255.0 < 0.2));

        // GPUI replays them as they are: nothing more to change
        for p in &mut p {
            p.out = change.iter().any(|c| c.0 == p.index);
        }
        assert!(thinned(&kinds, &mut p, true).is_empty());
        // What was under one is gone: it's back, as glass
        let mut alone: Vec<Panel> = p.iter().copied().filter(|p| p.index == 9).collect();
        assert_eq!(thinned(&kinds, &mut alone, true), [(9, 64.0 / 255.0)]);
        // The wallpaper is off: every one is solid again
        let back = thinned(&kinds, &mut p, false);
        assert_eq!(back.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(), [(1, 1.0), (2, 1.0), (9, 1.0)]);
    }

    #[test]
    fn a_menu_over_text_stays() {
        let kinds = [Glass { rgba: 0x0000_00d9, panel: 4, solid: 0xff }, SIDE];
        let window = panel(0, 7, [100.0, 100.0, 900.0, 700.0], 0);
        // A card right on a window of the same kind; a menu over the window's text (order 8)
        let card = panel(1, 8, [120.0, 120.0, 400.0, 200.0], 0);
        let menu = panel(2, 9, [500.0, 300.0, 700.0, 500.0], 0);
        assert_eq!(thinned(&kinds, &mut [window, card, menu], true).iter().map(|c| c.0).collect::<Vec<_>>(), [1]);
        // The bar at the bottom of the channel list, over its rows; without rows it's one too many
        let list = panel(0, 2, [0.0, 0.0, 300.0, 1000.0], 1);
        let bar = |order| panel(1, order, [10.0, 900.0, 290.0, 990.0], 1);
        assert!(thinned(&kinds, &mut [list, bar(4)], true).is_empty());
        assert_eq!(thinned(&kinds, &mut [list, bar(3)], true).len(), 1);
    }

    #[test]
    fn settings_is_solid_and_the_chat_around_it_isnt() {
        // Phoenix 2.0.102170 in midnight, as the user's window had it (2026-12-26)
        let kinds = [FRAME, SIDE, Glass { rgba: 0x0000_001f, panel: 2, solid: 0xff }, Glass { rgba: 0x1010_1310, panel: 3, solid: 0x20 }];
        let (view, all) = ([2560.0, 1540.0], [0.0, 0.0, 2560.0, 1540.0]);
        let window = [492.0, 81.0, 1575.0, 1378.0];
        let a = |v: u32| v as f32 / 255.0;
        let grey = |rgba: u32, alpha: f32| {
            let c = |s: u32| ((rgba >> s) & 0xff) as f32 / 255.0;
            let [h, s, l] = crate::frame::rgb_to_hsl(c(24), c(16), c(8));
            [h, s, l, alpha]
        };
        let q = |bounds, colour| Quad { order: 1, bounds, mask: all, colour };
        let frame = |fade: f32| {
            vec![
                q(all, grey(0, a(0x59))),
                q([426.0, 37.0, 2134.0, 1503.0], grey(0, a(0x40))),
                q(all, grey(0, 0.72 * fade)),
                q(window, grey(0, a(0x40) * fade)),
                q([492.0, 81.0, 400.0, 1378.0], grey(0, a(0x59) * fade)),
                q([1000.0, 200.0, 600.0, 60.0], grey(0x1010_1300, a(0x10) * fade)),
                q([1000.0, 400.0, 100.0, 40.0], grey(0x5865_f200, fade)),
            ]
        };
        let panels = |quads: &[Quad]| -> Vec<Panel> {
            let at = |(index, q): (usize, &Quad)| kind_of(&kinds, || crate::frame::hsl_to_rgb(q.colour[0], q.colour[1], q.colour[2]), q.colour[3]).map(|(kind, out)| Panel { index, order: 1, rect: [0.0; 4], kind, out });
            quads.iter().enumerate().filter_map(at).collect()
        };
        let look = |quads: &[Quad]| settings(&kinds, &panels(quads), quads, view, 1.25).map(|s| (s, solid_settings(&kinds, quads, s)));
        let close = |got: &[(usize, f32)], want: &[(usize, f32)]| assert!(got.len() == want.len() && got.iter().zip(want).all(|(g, w)| g.0 == w.0 && (g.1 - w.1).abs() < 0.01), "{got:?}, not {want:?}");
        WINDOW.store(0, Ordering::Relaxed);

        // Only a chat: nothing
        assert!(look(&frame(1.0)[..2]).is_none());
        // Open: its window and what's in it as without a wallpaper, the chat, the dimming and a button as they are
        let mut quads = frame(1.0);
        let (at, change) = look(&quads).unwrap();
        assert_eq!((at.0, at.2), (3, 1.0));
        close(&change, &[(3, 1.0), (4, 1.0), (5, a(0x20))]);
        // Replayed as they were left: still settings, nothing more to change
        for (i, alpha) in change {
            assert!(alpha <= 1.0);
            quads[i].colour[3] = alpha;
        }
        assert!(look(&quads).unwrap().1.is_empty());
        // One panel drawn anew in it
        quads[4].colour[3] = a(0x59);
        close(&look(&quads).unwrap().1, &[(4, 1.0)]);
        // Closing: half gone, all of it by as much
        let (at, change) = look(&frame(0.5)).unwrap();
        assert_eq!(at.0, 3);
        close(&change, &[(3, 0.5), (4, 0.5), (5, a(0x20) / 2.0)]);
        // Closed
        assert!(look(&frame(1.0)[..2]).is_none());
        // None of Phoenix's own alphas is taken for one made solid
        assert!((0..=255).all(|n| a(n).to_bits() & 0xfff != SOLID));
    }

    #[test]
    fn only_phoenixs_glass_counts() {
        let kinds = [FRAME, Glass { rgba: 0x2022_2540, panel: 1, solid: 0xff }];
        let c = |v: u32| v as f32 / 255.0;
        assert_eq!(kind_of(&kinds, || [0.0; 3], c(0x59)), Some((0, false)));
        assert_eq!(kind_of(&kinds, || [c(0x20), c(0x22), c(0x25)], c(0x40)), Some((1, false)));
        // Another colour, another alpha, solid, nothing
        assert_eq!(kind_of(&kinds, || [c(0x24), c(0x22), c(0x25)], c(0x40)), None);
        for a in [0.0, c(0x58), c(0x5a), 1.0] {
            assert_eq!(kind_of(&kinds, || [0.0; 3], a), None);
        }
    }
}
