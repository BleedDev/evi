//! A plugin's icons in Phoenix's own views, moving ones too (`Image::Frames`, `Image::Cued`). Laying out Phoenix's
//! window takes 25 to 35 ms, so a moving icon is one wide picture of all its frames behind an icon-sized hole:
//! frame.rs moves it in the finished scene, and GPUI replays the rest.
use super::*;
use crate::{
    native_rows::{
        glyph_url,
        lists::{fill, px, Arena, Div},
        strip_url,
        tips::{self, Piece, Spot},
    },
    redraw,
};
use evi_plugin::extensions::ui::{Glyph, Image as Picture};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{mpsc, Arc, LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const LOOP_MS: u32 = 33;
const CUE_MS: u32 = 8;
/// How long unused pictures are kept
const KEPT: Duration = Duration::from_secs(60);

fn can_play() -> bool {
    mounts::can_draw() && crate::frame::on() && redraw::ready()
}

#[derive(Clone, Copy)]
pub(crate) struct Owner<'a> {
    pub plugin: &'a str,
    pub piece: Piece,
}

pub(super) struct Art {
    url: Arc<str>,
    count: usize,
    size: f32,
    /// `tips::moving_tags`; 0 when it doesn't move
    tags: [u32; 2],
}

impl Art {
    pub(super) unsafe fn icon(&self, arena: &Arena) -> Div {
        let mut hole = arena.cell(self.size, self.size);
        let s = arena.style_mut(&mut hole);
        header::flex_none(s);
        let inside = (&mut hole as *mut Div).cast();
        if self.count == 1 {
            arena.push_image(inside, &self.url);
            return hole;
        }
        *s.add(0x275) = 0; // Position::Relative
        fill(s, tips::background(self.tags[1]));
        let mut strip = arena.cell(self.size * self.count as f32, self.size);
        let s = arena.style_mut(&mut strip);
        *s.add(0x275) = 1; // Position::Absolute
        px(s, 0x1c8, 0.0);
        px(s, 0x1e0, 0.0);
        arena.push_image((&mut strip as *mut Div).cast(), &self.url);
        arena.child(inside, &mut strip);
        mounts::cut_off(hole)
    }

    /// After everything else is in `div`
    pub(super) unsafe fn follow(&self, arena: &Arena, div: &mut Div) {
        if self.tags[0] != 0 {
            arena.cover_box((div as *mut Div).cast(), tips::background(self.tags[0]));
        }
    }
}

pub(super) fn art(image: &Picture, owner: Owner, argb: u32, size: f32) -> Option<Art> {
    let (svgs, frame_ms, cued) = match image {
        Picture::Frames { svgs, frame_ms } => (svgs, *frame_ms, false),
        Picture::Cued { svgs, frame_ms } => (svgs, *frame_ms, true),
        image => return still(image, argb, size),
    };
    let tags = if can_play() && svgs.len() > 1 { tips::moving_tags(owner.piece) } else { [0; 2] };
    if tags.contains(&0) {
        return still(&Picture::Svg(svgs.first()?.clone()), argb, size);
    }
    let url = strip(svgs, argb, size)?;
    motion().clips.insert(tags[1], Clip { plugin: owner.plugin.into(), hover: tags[0], count: svgs.len(), frame_ms, cued });
    Some(Art { url, count: svgs.len(), size, tags: [if cued { tags[0] } else { 0 }, tags[1]] })
}

fn still(image: &Picture, argb: u32, size: f32) -> Option<Art> {
    let url = glyph_url(&Glyph { image: image.clone(), argb: Some(argb), fallback: None }, size)?;
    Some(Art { url, count: 1, size, tags: [0; 2] })
}

struct Strip {
    svgs: Vec<String>,
    argb: u32,
    size: f32,
    scale: f32,
    url: Arc<str>,
    used: Instant,
}

fn strip(svgs: &[String], argb: u32, size: f32) -> Option<Arc<str>> {
    thread_local! {
        static STRIPS: RefCell<Vec<Strip>> = const { RefCell::new(Vec::new()) };
    }
    let (scale, now) = (crate::frame::scale(), Instant::now());
    STRIPS.with_borrow_mut(|strips| {
        if let Some(s) = strips.iter_mut().find(|s| s.argb == argb && s.size == size && s.scale == scale && s.svgs == svgs) {
            s.used = now;
            return Some(s.url.clone());
        }
        let url = strip_url(svgs, argb, size)?;
        strips.retain(|s| now.duration_since(s.used) < KEPT);
        strips.push(Strip { svgs: svgs.to_vec(), argb, size, scale, url: url.clone(), used: now });
        Some(url)
    })
}

struct Clip {
    plugin: String,
    hover: u32,
    count: usize,
    frame_ms: u32,
    cued: bool,
}

struct Playing {
    at: f32,
    drawn: Instant,
    moving: bool,
}

#[derive(Default)]
struct Motion {
    /// By the tag of its pictures, as `cues`
    clips: HashMap<u32, Clip>,
    cues: HashMap<u32, Playing>,
    spots: Vec<Spot>,
    mouse: Option<(i32, i32)>,
    pointed_at: Option<u32>,
    open: Vec<String>,
}

static MOTION: LazyLock<Mutex<Motion>> = LazyLock::new(Default::default);

fn motion() -> MutexGuard<'static, Motion> {
    MOTION.lock().unwrap_or_else(|e| e.into_inner())
}

/// The frame to show, and for how long
fn loop_at(elapsed: Duration, count: usize, frame_ms: u32) -> (usize, Duration) {
    let (elapsed, each) = (elapsed.as_millis(), u128::from(frame_ms.max(LOOP_MS)));
    ((elapsed / each % count as u128) as usize, Duration::from_millis((each - elapsed % each) as u64))
}

impl Motion {
    /// Whether that changed which icon the mouse is on
    fn point(&mut self) -> bool {
        let on = self.mouse.and_then(|at| self.spots.iter().find(|s| tips::within(s.bounds, at))).map(|s| s.tag);
        std::mem::replace(&mut self.pointed_at, on) != on
    }

    /// The frame to show, and when the next one is due
    fn frame(&mut self, strip: u32, still: bool, elapsed: Duration, now: Instant) -> Option<(usize, Option<Duration>)> {
        let clip = self.clips.get(&strip)?;
        if !clip.cued {
            let (at, left) = loop_at(elapsed, clip.count, clip.frame_ms);
            return Some(if still { (0, None) } else { (at, Some(left)) });
        }
        let on = self.pointed_at == Some(clip.hover) || self.open.contains(&clip.plugin);
        let target = if on { clip.count as f32 - 1.0 } else { 0.0 };
        let each = Duration::from_millis(clip.frame_ms.max(CUE_MS).into());
        let cue = self.cues.entry(strip).or_insert(Playing { at: 0.0, drawn: now, moving: false });
        let by = match () {
            _ if still => f32::INFINITY,
            _ if cue.moving => now.duration_since(cue.drawn).as_secs_f32() / each.as_secs_f32(),
            _ => 1.0,
        };
        cue.at = if cue.at < target { (cue.at + by).min(target) } else { (cue.at - by).max(target) };
        (cue.drawn, cue.moving) = (now, cue.at != target);
        Some((cue.at.round() as usize, cue.moving.then_some(each)))
    }
}

/// Keeps only the icons that move
pub(crate) fn any(tagged: &mut Vec<(u32, [f32; 4])>) -> bool {
    if !tagged.is_empty() {
        let motion = motion();
        tagged.retain(|(tag, _)| motion.clips.contains_key(tag));
    }
    !tagged.is_empty()
}

/// Once moved, a strip starts left of its hole
fn is_strip([x, y, w, h]: [f32; 4], mask: [f32; 4], [hx, hy, hw, hh]: [f32; 4], count: usize) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() < 1.5;
    near(y, hy) && near(h, hh) && near(w, hw * count as f32) && x < hx + 1.5 && x + w > hx + hw - 1.5 && mask[0] > hx - 1.5 && mask[0] + mask[2] < hx + hw + 1.5
}

/// `holes` by the tags of their pictures, `sprites` with their masks. Whether one past the first was an icon's:
/// they are where Evi looks for them then, each as big as it thinks
pub(crate) fn play(holes: &[(u32, [f32; 4])], sprites: &mut [(&mut [f32; 4], [f32; 4])]) -> bool {
    static SINCE: LazyLock<Instant> = LazyLock::new(Instant::now);
    let (still, elapsed, now) = (crate::ui::boxes::reduced_motion(), SINCE.elapsed(), Instant::now());
    let mut motion = motion();
    let (mut frames, mut next, mut past_first) = (HashMap::new(), None::<Duration>, false);
    for &(tag, hole) in holes {
        let Some((at, due)) = *frames.entry(tag).or_insert_with(|| motion.frame(tag, still, elapsed, now)) else { continue };
        let count = motion.clips[&tag].count;
        let mut found = false;
        for (i, (bounds, _)) in sprites.iter_mut().enumerate().filter(|(_, (b, m))| is_strip(**b, *m, hole, count)) {
            bounds[0] = hole[0] - at as f32 * bounds[2] / count as f32;
            found = true;
            past_first |= i > 0;
        }
        // Phoenix makes a frame by itself once it has loaded the picture
        if let Some(due) = due.filter(|_| found) {
            next = Some(next.map_or(due, |n| n.min(due)));
        }
    }
    drop(motion);
    if let Some(wait) = next {
        replay_after(wait);
    }
    past_first
}

fn replay_after(wait: Duration) {
    static AT: LazyLock<Option<mpsc::Sender<Instant>>> = LazyLock::new(|| {
        let (send, asked) = mpsc::channel::<Instant>();
        let waits = move || {
            while let Ok(mut at) = asked.recv() {
                while let Ok(other) = asked.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    at = at.min(other);
                }
                redraw::replay();
            }
        };
        std::thread::Builder::new().name("evi motion".into()).spawn(waits).ok().map(|_| send)
    });
    if let Some(send) = &*AT {
        let _ = send.send(Instant::now() + wait);
    }
}

pub(crate) fn drawn(spots: Vec<Spot>) {
    let mut motion = motion();
    motion.spots = spots;
    if motion.point() {
        redraw::replay();
    }
}

/// `None`: not over what Phoenix draws
pub(crate) fn mouse(at: Option<(i32, i32)>) {
    let mut motion = motion();
    motion.mouse = at;
    if motion.point() {
        redraw::replay();
    }
}

/// The icons with these pictures are gone, and other pieces get their tags
pub(crate) fn forget(strips: &[u32]) {
    let mut motion = motion();
    for tag in strips {
        motion.clips.remove(tag);
        motion.cues.remove(tag);
    }
}

pub(super) fn has_window(plugin: &str) -> bool {
    motion().open.iter().any(|p| p == plugin)
}

pub(crate) fn windows(open: Vec<String>) {
    let mut motion = motion();
    if motion.open != open {
        motion.open = open;
        redraw::everything();
    }
}
