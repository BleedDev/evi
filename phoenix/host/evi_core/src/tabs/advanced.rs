//! Advanced > Patches, Performance, DevTools, drawn natively (see ui.rs for the widgets and how a frame works).
//!
//! What's honest on Phoenix:
//! - Patches: Evi patches Phoenix itself (no webpack), so the list is Evi's native patches, read from
//!   Evi's log (lib.rs, comp.rs, render.rs, pages.rs, paint.rs write it) once when the tab opens.
//! - Performance: Phoenix's memory and CPU, the CPU time of Evi's own threads, and how long this tab
//!   takes to draw, refreshed every second while it's open.
//! - DevTools: Evi's log and timings.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::data;
use crate::paint::{Colour, Rect};
use crate::ui::{ts, Ui};

#[cfg(target_os = "linux")]
#[path = "advanced/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "advanced/macos.rs"]
mod system;
#[cfg(windows)]
#[path = "advanced/windows.rs"]
mod system;

/// What Phoenix uses: memory in bytes, processor time so far in 100 ns
#[derive(Default)]
struct Measured {
    working: u64,
    private: u64,
    peak: u64,
    phoenix: u64,
    /// Evi's threads in it, and how many there are
    evi: u64,
    evi_threads: usize,
}

// ---- state --------------------------------------------------------------------------------------

#[derive(Default)]
pub struct State {
    look: Option<Look>,
    patches: Option<Patches>,
    patches_seen: Option<Instant>,
    /// Whether the launcher's theme is in Phoenix's memory: fixed for the run, so checked once
    theme: Option<Result<usize, String>>,
    perf: Perf,
    dev: Dev,
}

/// Colours Evi's CSS uses that `Dl` doesn't have, from the same Phoenix theme
#[derive(Clone, Copy)]
struct Look {
    code: Colour,
    group_head: Colour,
    critical_bg: Colour,
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Success,
    Warning,
    Danger,
    Muted,
}

/// A tab counts as opened again when it hasn't drawn for this long (frames come with every change)
const REOPEN: Duration = Duration::from_millis(1500);

fn log_path() -> PathBuf {
    std::env::var_os("EVI_PHOENIX_LOG").map(PathBuf::from).unwrap_or_else(|| crate::sys::log_dir().join("evi_phoenix.log"))
}

/// The end of Evi's log (it only grows): its last `max` bytes, from a line start
fn read_tail(path: &Path, max: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let from = len.saturating_sub(max);
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if from > 0 {
        if let Some(i) = text.find('\n') {
            text.drain(..=i);
        }
    }
    Some(text)
}

/// "[1797018713047] message" -> (unix ms, message)
fn log_line(line: &str) -> Option<(u64, &str)> {
    let rest = line.strip_prefix('[')?;
    let (t, msg) = rest.split_once("] ")?;
    Some((t.parse().ok()?, msg.trim_end()))
}

/// Unix ms as local "HH:MM:SS.mmm"
fn local_time(ms: u64) -> String {
    let Some(offset) = crate::sys::offset_at(ms) else { return String::new() };
    let t = (ms as i64 + offset * 60_000).rem_euclid(86_400_000);
    format!("{:02}:{:02}:{:02}.{:03}", t / 3_600_000, t / 60_000 % 60, t / 1000 % 60, t % 1000)
}

fn group_digits(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn fmt_ms(v: f64) -> String {
    if v == 0.0 {
        "0 ms".into()
    } else if v < 0.1 {
        "<0.1 ms".into()
    } else if v < 10.0 {
        format!("{v:.1} ms")
    } else {
        format!("{} ms", group_digits(v.round() as usize))
    }
}

fn fmt_bytes(v: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = MB * 1024.0;
    let v = v as f64;
    if v >= GB {
        format!("{:.1} GB", v / GB)
    } else {
        format!("{} MB", group_digits((v / MB).round() as usize))
    }
}

fn fmt_secs(s: f64) -> String {
    if s < 60.0 {
        format!("{s:.1} s")
    } else if s < 3600.0 {
        format!("{} min {} s", (s / 60.0).floor(), (s % 60.0).floor())
    } else {
        format!("{} h {} min", (s / 3600.0).floor(), ((s % 3600.0) / 60.0).floor())
    }
}

fn fmt_pct(p: f64) -> String {
    if p > 0.0 && p < 0.1 {
        "<0.1%".into()
    } else {
        format!("{p:.1}%")
    }
}

pub(crate) use crate::sys::set_clipboard;

// ---- shared widgets -----------------------------------------------------------------------------

impl Ui {
    /// Reads what Advanced's first frame would (Phoenix's colour themes), while nothing is on screen
    pub(crate) fn warm_advanced(&mut self) {
        self.adv_look();
    }

    fn adv_look(&mut self) -> Look {
        if let Some(l) = self.tabs.advanced.look {
            return l;
        }
        // The theme in use is the one whose base colour is the pane's; its tokens give the rest
        let mut look = Look {
            code: self.c.pane.mix(Colour([0.0, 0.0, 0.0, 1.0]), 0.6),
            group_head: Colour([151.0 / 255.0, 151.0 / 255.0, 159.0 / 255.0, 0.08]),
            critical_bg: Colour([209.0 / 255.0, 46.0 / 255.0, 56.0 / 255.0, 0.08]),
        };
        if let Some(img) = system::image() {
            for theme in ["dark", "light", "midnight", "darker"] {
                let t = crate::paint::tokens(&img, theme);
                if t.maybe("background-base-low").is_some_and(|c| c.0[..3] == self.c.pane.0[..3]) {
                    look.code = t.maybe("background-base-lowest").map_or(look.code, |c| Colour([c.0[0], c.0[1], c.0[2], 1.0]));
                    look.group_head = t.maybe("background-mod-muted").unwrap_or(look.group_head);
                    look.critical_bg = t.maybe("background-feedback-critical").map(|c| if c.0[3] > 0.5 { c.alpha(0.12) } else { c }).unwrap_or(look.critical_bg);
                    break;
                }
            }
        }
        self.tabs.advanced.look = Some(look);
        look
    }

    fn adv_tone(&self, tone: Tone) -> (Colour, &'static str) {
        match tone {
            Tone::Success => (self.c.positive, "circleCheck"),
            Tone::Warning => (self.c.warning, "warning"),
            Tone::Danger => (self.c.critical, "circleError"),
            Tone::Muted => (self.c.subtle, "clock"),
        }
    }

    fn adv_status_w(&self, label: &str) -> f32 {
        14.0 + 4.0 + self.p.measure(label, &ts(12.0, 500, self.c.default, 16.0)).ceil()
    }

    /// Evi's Status: icon and words in the tone's colour (quiet: only the icon). Drawn ending at `right`.
    fn adv_status(&self, tone: Tone, label: &str, right: f32, y: f32, quiet: bool) -> f32 {
        let (c, icon) = self.adv_tone(tone);
        let w = self.adv_status_w(label);
        let x = right - w;
        self.icon(icon, x, y + 1.0, 14.0, c);
        self.p.text(label, x + 18.0, y, w, &ts(12.0, 500, if quiet { self.c.subtle } else { c }, 16.0), false);
        w
    }

    /// Evi's Section head: a heading-xl title, the description under it, an action at the end. Returns the bottom.
    pub(crate) fn adv_section_head(&mut self, title: &str, desc: &str, x: f32, y: f32, w: f32, action_w: f32) -> f32 {
        let tw = w - if action_w > 0.0 { action_w + 16.0 } else { 0.0 };
        let mut h = 30.0;
        self.p.text(title, x, y, tw, &ts(24.0, 400, self.c.strong, 30.0), false);
        if !desc.is_empty() {
            let dw = tw.min(72.0 * 7.6);
            h += 4.0 + self.p.text(desc, x, y + 34.0, dw, &ts(14.0, 400, self.c.subtle, 18.0), true).1;
        }
        y + h
    }

    /// Evi's code-inline: `key value` in a code-coloured box, wrapping anywhere. Returns its height.
    fn adv_code_inline(&self, key: &str, value: &str, x: f32, y: f32, w: f32, look: &Look, draw: bool) -> f32 {
        let s = ts(12.0, 400, self.c.default, 18.0).mono();
        let text = format!("{key}\u{a0}{value}");
        let (layout, _, h) = self.p.layout(&text, &s, w - 16.0, true);
        let h = h.max(18.0) + 8.0;
        if draw {
            self.p.fill(Rect::new(x, y, w, h), 6.0, look.code);
            self.p.tint(&layout, self.c.muted, 0, key.encode_utf16().count() as u32 + 1);
            self.p.draw_layout(&layout, x + 8.0, y + 4.0, self.c.default);
        }
        h
    }

    /// Evi's dl-error: mono text on the critical background with a critical edge
    fn adv_error(&self, text: &str, x: f32, y: f32, w: f32, look: &Look, draw: bool) -> f32 {
        let s = ts(12.0, 400, self.c.default, 18.0).mono();
        let (layout, _, h) = self.p.layout(text, &s, w - 24.0, true);
        let h = h + 16.0;
        if draw {
            self.p.fill(Rect::new(x, y, w, h), 8.0, look.critical_bg);
            self.p.clip(Rect::new(x, y, 2.0, h));
            self.p.fill(Rect::new(x, y, 10.0, h), 8.0, self.c.critical);
            self.p.unclip();
            self.p.draw_layout(&layout, x + 12.0, y + 8.0, self.c.default);
        }
        h
    }

    /// The bordered group behind rows (dl-list / dl-card / dl-perf-card)
    pub(crate) fn adv_group(&self, r: Rect) {
        self.p.fill(r, 12.0, self.c.group);
        self.p.stroke(r, 12.0, 1.0, self.c.border_group);
    }

    /// Evi's perf table: a header row, then rows; the first column takes the rest of the width.
    /// Returns the height.
    fn adv_table(&self, cols: &[&str], rows: &[Vec<String>], x: f32, y: f32, w: f32, look: &Look) -> f32 {
        let head = 36.0;
        let row = 36.0;
        let h = head + rows.len() as f32 * row;
        let r = Rect::new(x, y, w, h);
        self.adv_group(r);
        // Header background, inside the rounded group
        self.p.clip(Rect::new(x + 1.0, y + 1.0, w - 2.0, head - 1.0));
        self.p.fill(Rect::new(x + 1.0, y + 1.0, w - 2.0, head + 12.0), 11.0, look.group_head);
        self.p.unclip();
        let hs = ts(12.0, 600, self.c.muted, 16.0);
        let cs = ts(14.0, 400, self.c.default, 18.0);
        // Column widths: each numeric column fits its widest cell, 16px padding either side
        let mut widths: Vec<f32> = Vec::new();
        for (i, c) in cols.iter().enumerate().skip(1) {
            let mut cw = self.p.measure(c, &hs);
            for rw in rows {
                if let Some(v) = rw.get(i) {
                    cw = cw.max(self.p.measure(v, &cs));
                }
            }
            widths.push(cw.ceil() + 32.0);
        }
        let mut right = x + w;
        let mut edges = Vec::new();
        for cw in widths.iter().rev() {
            edges.push(right);
            right -= cw;
        }
        edges.reverse();
        let first_w = right - x - 16.0;
        self.p.text(cols[0], x + 16.0, y + 10.0, first_w, &hs, false);
        for (k, c) in cols.iter().enumerate().skip(1) {
            let e = edges[k - 1] - 16.0;
            let tw = self.p.measure(c, &hs);
            self.p.text(c, e - tw, y + 10.0, tw + 2.0, &hs, false);
        }
        for (n, rw) in rows.iter().enumerate() {
            let ry = y + head + n as f32 * row;
            self.p.fill(Rect::new(x + 1.0, ry, w - 2.0, 1.0), 0.0, self.c.divider);
            if let Some(name) = rw.first() {
                self.p.text(name, x + 16.0, ry + 8.0, first_w, &ts(16.0, 500, self.c.strong, 20.0), false);
            }
            for k in 1..rw.len().min(cols.len()) {
                let e = edges[k - 1] - 16.0;
                let tw = self.p.measure(&rw[k], &cs);
                self.p.text(&rw[k], e - tw, ry + 9.0, tw + 2.0, &cs, false);
            }
        }
        h
    }

    /// Evi's filter chips (dl-chip): returns the one clicked
    fn adv_chips(&mut self, id: &str, labels: &[&str], sel: usize, x: f32, y: f32) -> Option<usize> {
        let mut cx = x;
        let mut out = None;
        for (i, label) in labels.iter().enumerate() {
            let s = ts(14.0, 500, self.c.default, 18.0);
            let cw = self.p.measure(label, &s).ceil() + 26.0;
            let r = Rect::new(cx, y, cw, 30.0);
            let resp = self.hit(r);
            let on = i == sel;
            let hover = self.ease(&format!("{id}:{i}:h"), (resp.hover && !on) as u8 as f32, 0.15);
            let bg = if on { self.c.selected } else { self.c.hover.mix(self.c.emphasis, hover) };
            self.p.fill(r, 15.0, bg);
            self.p.stroke(r, 15.0, 1.0, if on { self.c.strong } else { self.c.control });
            self.p.text(label, cx + 13.0, y + 6.0, cw, &ts(14.0, 500, if on { self.c.strong } else { self.c.default }, 18.0), false);
            if on && resp.hover {
                self.hand = false;
            }
            if resp.clicked && !on {
                out = Some(i);
            }
            cx += cw + 8.0;
        }
        out
    }

    /// A row is on screen
    fn adv_visible(&self, y: f32, h: f32) -> bool {
        y + h >= self.view.y && y <= self.view.bottom()
    }
}

// ---- Patches ------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Health {
    Failed,
    NotApplied,
    Waiting,
    Off,
    Applied,
}

impl Health {
    fn tone(self) -> Tone {
        match self {
            Health::Failed => Tone::Danger,
            Health::NotApplied => Tone::Warning,
            Health::Waiting | Health::Applied => Tone::Success,
            Health::Off => Tone::Muted,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Health::Failed => "Failed",
            Health::NotApplied => "Not applied",
            Health::Waiting => "Applies when needed",
            Health::Off => "Off",
            Health::Applied => "Applied",
        }
    }
    fn order(self) -> u8 {
        match self {
            Health::Failed => 0,
            Health::NotApplied => 1,
            Health::Waiting => 2,
            Health::Off => 3,
            Health::Applied => 4,
        }
    }
}

#[derive(Clone)]
struct NativePatch {
    number: usize,
    name: &'static str,
    key: &'static str,
    what: String,
    health: Health,
    hint: Option<String>,
    detail: Option<String>,
    error: Option<String>,
}

struct Patches {
    rows: Vec<NativePatch>,
    /// Evi's log had a Phoenix session in it
    session: bool,
}

impl Ui {
    /// What the launcher applies: the enabled themes, then Quick CSS when it's on (launcher/evitheme.rs)
    fn adv_theme_sources(&self) -> Vec<String> {
        let dir = data::dir();
        let mut out = Vec::new();
        for f in self.data.settings.get("enabledThemes").and_then(|t| t.as_array()).into_iter().flatten() {
            let Some(f) = f.as_str() else { continue };
            if f.contains(['/', '\\']) || !dir.join("themes").join(f).is_file() {
                continue;
            }
            let name = self.data.themes.iter().find(|t| t.file == f).map(|t| t.name.clone()).filter(|n| !n.is_empty());
            out.push(name.unwrap_or_else(|| f.trim_end_matches(".css").trim_end_matches(".theme").to_string()));
        }
        if self.data.flag("quickCss", true) && std::fs::read_to_string(dir.join("quick.css")).is_ok_and(|t| !t.trim().is_empty()) {
            out.push("Quick CSS".into());
        }
        out
    }

    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_patches(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let look = self.adv_look();
        let now = Instant::now();
        let reopened = self.tabs.advanced.patches_seen.map_or(true, |t| now - t > REOPEN);
        self.tabs.advanced.patches_seen = Some(now);
        if reopened || self.tabs.advanced.patches.is_none() {
            let p = self.adv_read_patches(false);
            self.tabs.advanced.patches = Some(p);
        }
        let Some(patches) = self.tabs.advanced.patches.as_ref() else { return y };
        let rows = patches.rows.clone();
        let session = patches.session;

        // Toolbar: the summary, and Check again
        let bw = self.button_w("Check again", Some("refresh"));
        let problems = rows.iter().filter(|r| matches!(r.health, Health::Failed | Health::NotApplied)).count();
        let counts = format!("{} native patches", rows.len());
        let summary = if !session {
            "No native patches active".to_string()
        } else if problems == 0 {
            format!("{counts}, no problems found")
        } else if problems == 1 {
            format!("{counts}, 1 needs attention")
        } else {
            format!("{counts}, {problems} need attention")
        };
        self.p.text(&summary, x, y + 8.0, w - bw - 8.0, &ts(14.0, 500, self.c.subtle, 18.0), false);
        if self.button("adv-check", "Check again", Some("refresh"), x + w - bw, y, false, false) {
            let p = self.adv_read_patches(true);
            self.tabs.advanced.patches = Some(p);
        }
        let mut y = y + 34.0 + 24.0;

        if !session {
            let body = format!("Evi writes what it patched in Phoenix to {} when Phoenix starts with it. Start Phoenix with Evi's launcher, then check again.", log_path().display());
            let (h, clicked) = self.empty_state("wrench", "No native patches active", &body, Some(("Check again", "refresh")), x, y, w);
            if clicked {
                let p = self.adv_read_patches(true);
                self.tabs.advanced.patches = Some(p);
            }
            y += h + 24.0;
        } else {
            // Heights first, so the group can be drawn behind the rows
            let heights: Vec<f32> = rows.iter().map(|r| self.adv_patch_row(r, x, 0.0, w, &look, false)).collect();
            let total: f32 = heights.iter().sum::<f32>() + rows.len().saturating_sub(1) as f32;
            self.adv_group(Rect::new(x, y, w, total + 2.0));
            let mut ry = y + 1.0;
            for (i, r) in rows.iter().enumerate() {
                if i > 0 {
                    self.p.fill(Rect::new(x + 1.0, ry, w - 2.0, 1.0), 0.0, self.c.divider);
                    ry += 1.0;
                }
                if self.adv_visible(ry, heights[i]) {
                    self.adv_patch_row(r, x, ry, w, &look, true);
                }
                ry += heights[i];
            }
            y += total + 2.0 + 24.0;
        }
        y - 24.0
    }

    /// One patch row (dl-row): title and number, the code line, a hint, details, the status at the
    /// end; an error under it. Returns its height; draws only when `draw`.
    fn adv_patch_row(&self, r: &NativePatch, x: f32, y: f32, w: f32, look: &Look, draw: bool) -> f32 {
        let label = r.health.label();
        let sw = self.adv_status_w(label);
        let tw = w - 32.0 - 16.0 - sw;
        let tx = x + 16.0;
        let mut ty = y + 12.0;
        // Title line
        if draw {
            let (nw, _) = self.p.text(r.name, tx, ty, tw - 60.0, &ts(16.0, 500, self.c.strong, 20.0), false);
            self.p.text(&format!("Patch {}", r.number), tx + nw + 8.0, ty + 3.0, 80.0, &ts(12.0, 500, self.c.muted, 16.0), false);
        }
        ty += 20.0 + 2.0;
        ty += self.adv_code_inline(r.key, &r.what, tx, ty, tw, look, draw);
        if let Some(hint) = &r.hint {
            let s = ts(14.0, 400, self.c.subtle, 18.0);
            ty += 2.0 + if draw { self.p.text(hint, tx, ty + 2.0, tw, &s, true).1 } else { self.p.layout(hint, &s, tw, true).2 };
        }
        if let Some(d) = &r.detail {
            let s = ts(12.0, 400, self.c.muted, 16.0).mono();
            ty += 2.0 + if draw { self.p.text(d, tx, ty + 2.0, tw, &s, true).1 } else { self.p.layout(d, &s, tw, true).2 };
        }
        let head_bottom = ty.max(y + 12.0 + 32.0);
        if draw {
            let cy = y + 12.0 + (head_bottom - y - 12.0) / 2.0 - 8.0;
            self.adv_status(r.health.tone(), label, x + w - 16.0, cy, false);
        }
        let mut bottom = head_bottom;
        if let Some(e) = &r.error {
            bottom += 10.0 + self.adv_error(e, tx, bottom + 10.0, w - 32.0, look, draw);
        }
        bottom + 12.0 - y
    }
}

// ---- Performance --------------------------------------------------------------------------------

#[derive(Default)]
struct Perf {
    /// Last CPU reading: (when, Phoenix's CPU time, Evi's threads' CPU time), 100 ns units
    last: Option<(Instant, u64, u64)>,
    numbers: Option<Numbers>,
    sampled: Option<Instant>,
    draws: Draws,
    ticker: Option<Arc<Mutex<Instant>>>,
}

#[derive(Clone, Default)]
struct Numbers {
    working: u64,
    private: u64,
    peak: u64,
    /// CPU over the last second; false on the first sample
    has_now: bool,
    phoenix_now: f64,
    evi_now: f64,
    phoenix_total: f64,
    evi_total: f64,
    evi_threads: usize,
    /// Evi's layer's swap chain: 2 buffers of the window's client size
    layer: Option<u64>,
    cores: usize,
}

struct Draws {

    frames: u64,
    total: Duration,
    worst: Duration,
    recent: VecDeque<(Instant, Duration)>,
}

impl Default for Draws {
    fn default() -> Draws {
        Draws { frames: 0, total: Duration::ZERO, worst: Duration::ZERO, recent: VecDeque::new() }
    }
}

const WINDOW_S: u64 = 10;

impl Draws {
    fn add(&mut self, d: Duration) {
        let now = Instant::now();
        self.frames += 1;
        self.total += d;
        self.worst = self.worst.max(d);
        self.recent.push_back((now, d));
        while self.recent.front().is_some_and(|(t, _)| now - *t > Duration::from_secs(WINDOW_S)) {
            self.recent.pop_front();
        }
    }
}

impl Ui {
    fn adv_sample(&mut self) {
        let perf = &mut self.tabs.advanced.perf;
        let now = Instant::now();
        if perf.sampled.is_some_and(|t| now - t < Duration::from_millis(950)) {
            return;
        }
        perf.sampled = Some(now);
        let mut n = Numbers { cores: std::thread::available_parallelism().map_or(1, |c| c.get()), ..Default::default() };
        let m = system::measure();
        (n.working, n.private, n.peak) = (m.working, m.private, m.peak);
        n.evi_threads = m.evi_threads;
        n.phoenix_total = m.phoenix as f64 / 1e7;
        n.evi_total = m.evi as f64 / 1e7;
        if let Some((t, p0, e0)) = perf.last {
            let wall = (now - t).as_secs_f64() * 1e7 * n.cores as f64;
            if wall > 0.0 {
                n.has_now = true;
                n.phoenix_now = (m.phoenix.saturating_sub(p0)) as f64 / wall * 100.0;
                n.evi_now = (m.evi.saturating_sub(e0)) as f64 / wall * 100.0;
            }
        }
        perf.last = Some((now, m.phoenix, m.evi));
        // Evi's threads are part of Phoenix: thread and process times tick separately, so keep
        // Evi's share from reading higher than the whole
        n.evi_total = n.evi_total.min(n.phoenix_total);
        n.evi_now = n.evi_now.min(n.phoenix_now);
        n.layer = system::layer();
        perf.numbers = Some(n);
    }

    /// Keeps frames coming about once a second while a live tab is open: a thread wakes the
    /// renderer, and stops by itself once the tab hasn't drawn for a few seconds.
    fn adv_tick(&mut self) {
        if self.data.read_only {
            return;
        }
        let perf = &mut self.tabs.advanced.perf;
        if let Some(seen) = &perf.ticker {
            *seen.lock().unwrap() = Instant::now();
            return;
        }
        let seen = Arc::new(Mutex::new(Instant::now()));
        perf.ticker = Some(seen.clone());
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            if seen.lock().unwrap().elapsed() > Duration::from_millis(2500) {
                break;
            }
            crate::render::wake();
        });
        // The thread clears nothing itself: a stale ticker is replaced the next time
        let _ = &perf.ticker;
    }

    fn adv_ticker_alive(&mut self) {
        // A ticker whose tab hasn't drawn for a while has stopped: forget it so a new one starts
        if let Some(seen) = &self.tabs.advanced.perf.ticker {
            if seen.lock().unwrap().elapsed() > Duration::from_millis(2500) {
                self.tabs.advanced.perf.ticker = None;
            }
        }
    }

    /// The draw-time table rows: this tab's frames
    fn adv_draw_rows(&self, d: &Draws) -> Vec<Vec<String>> {
        let recent: Duration = d.recent.iter().map(|(_, t)| *t).sum();
        vec![vec![
            "Drawing this tab".into(),
            fmt_ms(recent.as_secs_f64() * 1000.0),
            fmt_ms(d.total.as_secs_f64() * 1000.0),
            group_digits(d.frames as usize),
            fmt_ms(d.worst.as_secs_f64() * 1000.0),
        ]]
    }

    fn adv_cpu_rows(&self, n: &Numbers) -> Vec<Vec<String>> {
        let evi = match n.evi_threads {
            0 => "Evi".to_string(),
            1 => "Evi (1 thread)".to_string(),
            t => format!("Evi ({t} threads)"),
        };
        // "Now" needs two samples a second apart
        let now = |v: f64| if n.has_now { fmt_pct(v) } else { "\u{2014}".to_string() };
        vec![
            vec![evi, now(n.evi_now), fmt_secs(n.evi_total)],
            vec!["All of Phoenix".into(), now(n.phoenix_now), fmt_secs(n.phoenix_total)],
        ]
    }

    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_performance(&mut self, x: f32, y: f32, w: f32) -> f32 {
        // The table times the drawing: the theme read and the once-a-second sample aren't drawing
        let look = self.adv_look();
        self.adv_ticker_alive();
        self.adv_tick();
        self.adv_sample();
        let t0 = Instant::now();
        let n = self.tabs.advanced.perf.numbers.clone().unwrap_or_default();
        let mut y = y;

        // Evi's own drawing
        let bw = self.button_w("Start over", Some("refresh"));
        let head = self.adv_section_head(
            "Evi in Phoenix",
            "How long Evi takes to draw this tab, timed around its own work, updated every second. Evi only draws while one of its pages is open and something on it changes.",
            x,
            y,
            w,
            bw,
        );
        if self.button("adv-perf-reset", "Start over", Some("refresh"), x + w - bw, head - 34.0, false, false) {
            self.tabs.advanced.perf.draws = Draws::default();
        }
        y = head + 20.0;
        let rows = self.adv_draw_rows(&self.tabs.advanced.perf.draws);
        y += self.adv_table(&["Part", &format!("Last {WINDOW_S} s"), "Since start", "Frames", "Worst frame"], &rows, x, y, w, &look);
        y += 24.0;

        // CPU
        y = self.adv_section_head("CPU", &format!("How much of your processor's {} cores Phoenix uses, and Evi's threads in it: in the last second and since Phoenix started.", n.cores), x, y, w, 0.0) + 20.0;
        let rows = self.adv_cpu_rows(&n);
        y += self.adv_table(&["Part", "Now", "Since start"], &rows, x, y, w, &look);
        y += 24.0;

        // Memory
        y = self.adv_section_head("Memory", system::LAYER.0, x, y, w, 0.0) + 20.0;
        let mut rows = vec![vec!["Phoenix".to_string(), fmt_bytes(n.working)], vec!["Phoenix, private".to_string(), fmt_bytes(n.private)]];
        if let Some(l) = n.layer {
            rows.push(vec![system::LAYER.1.into(), fmt_bytes(l)]);
        }
        rows.push(vec!["Phoenix at its most".into(), fmt_bytes(n.peak)]);
        y += self.adv_table(&["Part", "Memory"], &rows, x, y, w, &look);
        self.tabs.advanced.perf.draws.add(t0.elapsed());
        y
    }
}

// ---- DevTools -----------------------------------------------------------------------------------

#[derive(Default)]
struct Dev {
    section: usize,
    /// Evi's log, newest first: (unix ms, message)
    lines: Vec<(u64, String)>,
    seen: Option<Instant>,
    open_row: Option<usize>,
    draws: Draws,
}

const LOG_SHOWN: usize = 100;
const DT_SECTIONS: [&str; 2] = ["Evi\u{2019}s log", "Timings"];

impl Ui {
    fn adv_read_log(&mut self) {
        let text = read_tail(&log_path(), 256 * 1024).unwrap_or_default();
        let mut lines: Vec<(u64, String)> = text.lines().filter_map(log_line).map(|(t, m)| (t, m.to_string())).collect();
        lines.reverse();
        self.tabs.advanced.dev.lines = lines;
        self.tabs.advanced.dev.open_row = None;
    }

    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_devtools(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let look = self.adv_look();
        let t0 = Instant::now();
        let sel = self.tabs.advanced.dev.section.min(DT_SECTIONS.len() - 1);
        if let Some(i) = self.adv_chips("dt-sections", &DT_SECTIONS, sel, x, y) {
            self.tabs.advanced.dev.section = i;
            crate::render::wake();
        }
        let mut y = y + 30.0 + 24.0;
        y = match sel {
            0 => self.adv_dt_log(x, y, w, &look),
            _ => self.adv_dt_timings(x, y, w, &look),
        };
        self.tabs.advanced.dev.draws.add(t0.elapsed());
        y
    }

    fn adv_dt_log(&mut self, x: f32, y: f32, w: f32, look: &Look) -> f32 {
        let _ = look;
        let now = Instant::now();
        let dev = &mut self.tabs.advanced.dev;
        let reopened = dev.seen.map_or(true, |t| now - t > REOPEN);
        dev.seen = Some(now);
        if reopened {
            self.adv_read_log();
        }

        let b1 = self.button_w("Open log", Some("terminal"));
        let b2 = self.button_w("Open data folder", Some("folder"));
        let head = self.adv_section_head("Evi\u{2019}s log", &format!("What Evi did in Phoenix, newest first. It\u{2019}s a text file {}.", system::LOG_AT), x, y, w, b1 + 8.0 + b2);
        if self.button("dt-open-log", "Open log", Some("terminal"), x + w - b2 - 8.0 - b1, head - 34.0, false, false) {
            data::open_path(&log_path());
        }
        if self.button("dt-open-data", "Open data folder", Some("folder"), x + w - b2, head - 34.0, false, false) {
            data::open_path(&data::dir());
        }
        let mut y = head + 20.0;

        // Filter, and read it again
        self.search("dt-log-filter", "Filter the log", Rect::new(x, y, w - 8.0 - 32.0, 40.0));
        if self.icon_button("dt-log-refresh", "refresh", x + w - 32.0, y + 4.0) {
            self.adv_read_log();
        }
        y += 40.0 + 8.0;
        let q = self.text.get("dt-log-filter").map_or(String::new(), |s| s.trim().to_lowercase());
        let lines = &self.tabs.advanced.dev.lines;
        let matching: Vec<usize> = (0..lines.len()).filter(|&i| q.is_empty() || lines[i].1.to_lowercase().contains(&q)).collect();
        let total = lines.len();
        let s = ts(14.0, 400, self.c.subtle, 18.0);
        let status = if q.is_empty() || matching.is_empty() {
            format!("{} {}.", group_digits(total), if total == 1 { "line" } else { "lines" })
        } else {
            format!("{} of {} lines match.", group_digits(matching.len()), group_digits(total))
        };
        let more = if matching.len() > LOG_SHOWN { format!(" Showing the newest {LOG_SHOWN}.") } else { String::new() };
        if total > 0 && (q.is_empty() || !matching.is_empty()) {
            y += self.p.text(&format!("{status}{more}"), x, y, w, &s, true).1 + 8.0;
        }

        if total == 0 {
            let body = format!("Evi writes to {} when Phoenix starts with it.", log_path().display());
            let (h, _) = self.empty_state("terminal", "Evi\u{2019}s log is empty", &body, None, x, y, w);
            return y + h;
        }
        if matching.is_empty() {
            let raw = self.text.get("dt-log-filter").cloned().unwrap_or_default();
            return y + self.p.text(&format!("No line matches \u{201c}{}\u{201d}.", raw.trim()), x, y, w, &s, true).1;
        }

        // The rows (dl-dt-log): time and message, one line each; a click opens one in full
        let shown: Vec<usize> = matching.into_iter().take(LOG_SHOWN).collect();
        let mono = ts(12.0, 400, self.c.default, 18.0).mono();
        let time_s = ts(12.0, 400, self.c.muted, 18.0).mono();
        let tw = self.p.measure("00:00:00.000", &time_s).ceil();
        let mw = w - 32.0 - tw - 12.0;
        let open = self.tabs.advanced.dev.open_row;
        let heights: Vec<f32> = shown
            .iter()
            .map(|&i| if open == Some(i) { (self.p.layout(&self.tabs.advanced.dev.lines[i].1, &mono, mw, true).2 + 12.0).max(32.0) } else { 32.0 })
            .collect();
        let list_h = heights.iter().sum::<f32>() + shown.len().saturating_sub(1) as f32 + 2.0;
        self.adv_group(Rect::new(x, y, w, list_h));
        let mut ry = y + 1.0;
        let mut toggle = None;
        for (k, &i) in shown.iter().enumerate() {
            if k > 0 {
                self.p.fill(Rect::new(x + 1.0, ry, w - 2.0, 1.0), 0.0, self.c.divider);
                ry += 1.0;
            }
            let h = heights[k];
            if self.adv_visible(ry, h) {
                let r = Rect::new(x + 1.0, ry, w - 2.0, h);
                let resp = self.hit(r);
                let is_open = open == Some(i);
                let hover = self.ease(&format!("dt-log:{k}"), (resp.hover && !is_open) as u8 as f32, 0.15);
                let first = k == 0;
                let last = k + 1 == shown.len();
                let bg = if is_open { Some(self.c.selected) } else if hover > 0.0 { Some(self.c.hover.alpha(hover)) } else { None };
                if let Some(bg) = bg {
                    // The group's rounded corners stay round at its ends
                    self.p.clip(r);
                    let radius = if first || last { 11.0 } else { 0.0 };
                    self.p.fill(Rect::new(r.x, r.y - if first { 0.0 } else { 12.0 }, r.w, r.h + if first { 0.0 } else { 12.0 } + if last { 0.0 } else { 12.0 }), radius, bg);
                    self.p.unclip();
                }
                let (t, msg) = &self.tabs.advanced.dev.lines[i];
                self.p.text(&local_time(*t), x + 16.0, ry + 6.0, tw + 2.0, &time_s, false);
                let ms = ts(12.0, 400, if is_open { self.c.strong } else { self.c.default }, 18.0).mono();
                if is_open {
                    self.p.text(msg, x + 16.0 + tw + 12.0, ry + 6.0, mw, &ms, true);
                } else {
                    self.p.text_lines(msg, x + 16.0 + tw + 12.0, ry + 6.0, mw, &ms, 1);
                }
                if resp.clicked {
                    toggle = Some(i);
                }
            }
            ry += h;
        }
        if let Some(i) = toggle {
            let dev = &mut self.tabs.advanced.dev;
            dev.open_row = if dev.open_row == Some(i) { None } else { Some(i) };
        }
        y + list_h
    }

    fn adv_dt_timings(&mut self, x: f32, y: f32, w: f32, look: &Look) -> f32 {
        self.adv_ticker_alive();
        self.adv_tick();
        self.adv_sample();
        let n = self.tabs.advanced.perf.numbers.clone().unwrap_or_default();
        let bw = self.button_w("Open Performance", Some("clock"));
        let head = self.adv_section_head("Timings", "Evi\u{2019}s own work in Phoenix, updated every second.", x, y, w, bw);
        if self.button("dt-open-perf", "Open Performance", Some("clock"), x + w - bw, head - 34.0, false, false) {
            self.tab.insert("advanced", 1);
            crate::render::wake();
        }
        let mut y = head + 20.0;
        let rows = self.adv_cpu_rows(&n);
        y += self.adv_table(&["Part", "Now", "Since start"], &rows, x, y, w, look) + 8.0;
        let rows = self.adv_draw_rows(&self.tabs.advanced.dev.draws);
        y += self.adv_table(&["Part", &format!("Last {WINDOW_S} s"), "Since start", "Frames", "Worst frame"], &rows, x, y, w, look);
        y
    }
}
