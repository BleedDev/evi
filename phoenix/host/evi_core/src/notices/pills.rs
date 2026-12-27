//! `Notice::Status`: Discord's own status toast, drawn as the desktop app's stand-in for it is
//! (renderer/toolkit/toastFallback.ts): a pill of at most 280 at the top and centre, one at a time
//! with the rest waiting, in and out over 300 ms. The mouse goes through it, and its clock runs
//! whether you're looking or not, as Discord's does.
use super::{ease_in, ease_out};
use crate::paint::{Colour, Rect};
use crate::ui::{ts, Ui};
use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const EXIT: Duration = Duration::from_millis(300);
/// Waiting at most, from one plugin
const MOST: usize = 16;
const WIDEST: f32 = 280.0;
const PAD: f32 = 12.0;
const LINE: f32 = 20.0;

struct Pill {
    from: String,
    tone: &'static str,
    text: String,
    stays: Duration,
    /// None while it waits its turn
    shown: Option<Instant>,
}

static PILLS: Mutex<VecDeque<Pill>> = Mutex::new(VecDeque::new());

fn pills() -> MutexGuard<'static, VecDeque<Pill>> {
    PILLS.lock().unwrap_or_else(|e| e.into_inner())
}

fn add(queue: &mut VecDeque<Pill>, from: &str, text: &str, tone: &str, ms: u32) -> bool {
    let text = text.trim();
    if text.is_empty() || text.len() > 512 || queue.iter().filter(|p| p.from == from).count() >= MOST {
        return false;
    }
    let tone = match tone { "success" => "success", "failure" => "failure", _ => "info" };
    queue.push_back(Pill { from: from.into(), tone, text: text.into(), stays: Duration::from_millis(ms.clamp(1000, 30_000).into()), shown: None });
    true
}

pub(crate) fn status(id: &str, text: &str, tone: &str, ms: u32) -> bool {
    let ok = crate::plugins::services::alerts_on() && add(&mut pills(), id, text, tone, ms);
    if ok {
        crate::render::wake();
    }
    ok
}

/// `from`'s, or all of them
pub(super) fn clear(from: Option<&str>) {
    pills().retain(|p| from.is_some_and(|id| p.from != id));
}

pub(super) fn any() -> bool {
    !pills().is_empty()
}

/// Until the one that's up has to go
pub(super) fn wait() -> Option<Duration> {
    let queue = pills();
    let first = queue.front()?;
    Some(first.shown.map_or(Duration::ZERO, |at| (at + first.stays).saturating_duration_since(Instant::now())).clamp(Duration::from_millis(10), Duration::from_millis(500)))
}

/// Takes away what's over; the next one starts when the last ended, drawn or not
fn turn(queue: &mut VecDeque<Pill>, now: Instant) {
    let mut start = now;
    while let Some(first) = queue.front_mut() {
        let end = *first.shown.get_or_insert(start) + first.stays + EXIT;
        if now < end {
            return;
        }
        queue.pop_front();
        start = end;
    }
}

impl Ui {
    pub(super) fn draw_pill(&mut self, window: Rect, now: Instant) {
        let (tone, text, age, stays) = {
            let mut queue = pills();
            turn(&mut queue, now);
            let Some(p) = queue.front() else { return };
            (p.tone, p.text.clone(), p.shown.map_or(Duration::ZERO, |at| now.saturating_duration_since(at)), p.stays)
        };
        let (gone, still) = (age.checked_sub(stays), crate::ui::boxes::reduced_motion());
        let off = match gone {
            Some(over) => ease_in(over.as_secs_f32() / EXIT.as_secs_f32()),
            None => 1.0 - ease_out(age.as_secs_f32() / EXIT.as_secs_f32()),
        };
        if gone.is_some() || age < EXIT {
            self.animating = true;
        }
        let token = |name: &str, or: u32| self.boxes.as_ref().map_or(Colour::hex(&format!("#{:06x}{:02x}", or & 0xff_ffff, or >> 24)), |b| b.token(name, or));
        let solid = |c: Colour| Colour([c.0[0], c.0[1], c.0[2], 1.0]);
        let (ground, tint, edge, icon) = match tone {
            "success" => (
                token("background-base-low", 0xff1e_1f22),
                Some(token("toast-success-background", 0x1f00_8545)),
                token("toast-success-border", 0xff34_995b),
                Some(("circleCheck", token("icon-feedback-positive", 0xff3b_a55c))),
            ),
            "failure" => (
                token("background-base-low", 0xff1e_1f22),
                Some(token("toast-critical-background", 0x1fda_373c)),
                token("toast-critical-border", 0xffda_373c),
                Some(("circleCross", token("icon-feedback-critical", 0xffda_373c))),
            ),
            _ => (token("background-surface-highest", 0xff2b_2d31), None, token("border-normal", 0x14ff_ffff), None),
        };
        let ground = solid(ground);
        let style = ts(16.0, 400, self.c.strong, LINE);
        let before = if icon.is_some() { 18.0 + 8.0 } else { 0.0 };
        let room = WIDEST.min(window.w - 16.0) - 2.0 * PAD - before;
        let (_, w, h) = self.p.layout(&text, &style, room, true);
        // (a pixel over, or rounding wraps the last word)
        let (w, h) = ((w.ceil() + 1.0).min(room), h.clamp(LINE, 2.0 * LINE));
        let all = w + before + 2.0 * PAD;
        // 8 under the title bar (32, as for the announcement)
        let r = Rect::new((window.x + (window.w - all) / 2.0).round(), window.y + 32.0 + 8.0, all, h + 2.0 * PAD);
        unsafe { self.push_card(r, 1.0 - off, 0.0, if still { 0.0 } else { -r.h * off }, 1.0) };
        for (spread, a) in [(24.0, 0.04), (14.0, 0.05), (6.0, 0.06)] {
            self.p.fill(Rect::new(r.x - spread / 2.0, r.y + spread / 2.0, r.w + spread, r.h + spread / 2.0), 12.0 + spread / 2.0, Colour([0.0, 0.0, 0.0, a]));
        }
        self.p.fill(r, 12.0, ground);
        if let Some(tint) = tint {
            self.p.fill(r, 12.0, tint);
        }
        self.p.stroke(r, 12.0, 1.0, edge);
        if let Some((name, colour)) = icon {
            self.icon(name, r.x + PAD, r.y + (r.h - 18.0) / 2.0, 18.0, colour);
        }
        self.p.text_lines(&text, r.x + PAD + before, r.y + PAD, w, &style, 2);
        unsafe { self.pop_card() };
    }
}

/// For previews: one that's up already
pub(super) fn preview(text: &str, tone: &str) {
    let mut queue = pills();
    queue.clear();
    add(&mut queue, "preview", text, tone, 30_000);
    if let Some(p) = queue.front_mut() {
        p.shown = Instant::now().checked_sub(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time_and_none_lost() {
        let (mut queue, start) = (VecDeque::new(), Instant::now());
        for n in 0..3 {
            assert!(add(&mut queue, "a", &n.to_string(), "info", 5000));
        }
        let up = |queue: &mut VecDeque<Pill>, ms: u64| {
            turn(queue, start + Duration::from_millis(ms));
            queue.front().map(|p| p.text.clone())
        };
        assert_eq!(up(&mut queue, 0).as_deref(), Some("0"));
        assert_eq!(up(&mut queue, 5299).as_deref(), Some("0"));
        assert_eq!(up(&mut queue, 5300).as_deref(), Some("1"));
        // Nothing was drawn for a while: the second went by meanwhile
        assert_eq!(up(&mut queue, 11_000).as_deref(), Some("2"));
        assert_eq!(up(&mut queue, 15_900), None);
    }

    #[test]
    fn a_plugin_only_fills_its_own_queue() {
        let mut queue = VecDeque::new();
        assert!((0..MOST).all(|_| add(&mut queue, "a", "x", "info", 0)));
        assert!(!add(&mut queue, "a", "x", "info", 0) && add(&mut queue, "b", "x", "success", 99_999));
        assert!(!add(&mut queue, "b", " ", "info", 5000));
        assert_eq!((queue[0].stays, queue[MOST].stays), (Duration::from_secs(1), Duration::from_secs(30)));
    }
}
