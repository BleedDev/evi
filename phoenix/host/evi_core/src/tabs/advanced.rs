//! Advanced > Patches, Performance, Patch Helper, DevTools, drawn natively (see ui.rs for the widgets and how a frame works).
//!
//! What's honest on Phoenix:
//! - Patches: Evi patches Phoenix itself (no webpack), so the list is Evi's native patches, read from
//!   Evi's log (lib.rs, comp.rs, render.rs, pages.rs, paint.rs write it) once when the tab opens.
//! - Performance: Phoenix's memory and CPU, the CPU time of Evi's own threads, and how long this tab
//!   takes to draw, refreshed every second while it's open.
//! - Patch Helper: works. Discord's web app is fetched (the scripts discord.com/app loads at start),
//!   cached in the temp folder, split into webpack modules and searched off the render thread.
//! - DevTools: Evi's log, and links; what needs Discord's web code is a calm note.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};


use windows::Win32::Foundation::{FILETIME, HANDLE, HMODULE};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::DirectWrite::{IDWriteTextLayout, DWRITE_FONT_WEIGHT, DWRITE_HIT_TEST_METRICS, DWRITE_TEXT_RANGE};

use crate::data;
use crate::paint::{Colour, Rect};
use crate::ui::{ts, Ui};

// ---- state --------------------------------------------------------------------------------------

#[derive(Default)]
pub struct State {
    look: Option<Look>,
    patches: Option<Patches>,
    patches_seen: Option<Instant>,
    /// Whether the launcher's theme is in Phoenix's memory: fixed for the run, so checked once
    theme: Option<Result<usize, String>>,
    perf: Perf,
    helper: Helper,
    dev: Dev,
}

/// Colours Evi's CSS uses that `Dl` doesn't have, from the same Phoenix theme
#[derive(Clone, Copy)]
struct Look {
    code: Colour,
    group_head: Colour,
    critical_bg: Colour,
    accent: Colour,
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

fn rgb(c: Colour) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.0[0], g: c.0[1], b: c.0[2], a: c.0[3] }
}

fn log_path() -> PathBuf {
    std::env::var_os("EVI_PHOENIX_LOG").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("evi_phoenix.log"))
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
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ft = ms * 10_000 + 116_444_736_000_000_000;
    let ft = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    unsafe {
        let mut utc = Default::default();
        let mut local = Default::default();
        if FileTimeToSystemTime(&ft, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            return String::new();
        }
        format!("{:02}:{:02}:{:02}.{:03}", local.wHour, local.wMinute, local.wSecond, local.wMilliseconds)
    }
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

/// Puts `text` on the clipboard (Copy buttons)
pub(crate) fn set_clipboard(text: &str) -> bool {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let utf16: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, utf16.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(utf16.as_ptr(), p, utf16.len());
                let _ = GlobalUnlock(g);
                ok = SetClipboardData(13, HANDLE(g.0)).is_ok();
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Wakes the renderer after `after` (a label that changes back, a debounce running out)
fn wake_later(after: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(after);
        crate::render::wake();
    });
}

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
            // Evi's CSS hard-codes its accent (--dl-accent-solid)
            accent: Colour::hex("#e0508f"),
        };
        if let Some(img) = unsafe { discord_image() } {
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
            unsafe {
                if let Ok(brush) = self.p.ctx.CreateSolidColorBrush(&rgb(self.c.muted), None) {
                    let n = key.encode_utf16().count() as u32 + 1;
                    let _ = layout.SetDrawingEffect(&brush, DWRITE_TEXT_RANGE { startPosition: 0, length: n });
                }
            }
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

    /// A small note under a tab (dl-perf-note: text-xs, muted)
    fn adv_note(&self, text: &str, x: f32, y: f32, w: f32) -> f32 {
        self.p.text(text, x, y, w.min(72.0 * 6.6), &ts(12.0, 400, self.c.muted, 16.0), true).1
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

/// Phoenix's Discord.exe as mapped in this process (Phoenix itself, or the preview's copy)
unsafe fn discord_image() -> Option<crate::scan::Image> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let h = GetModuleHandleW(windows::core::w!("Discord.exe")).ok()?;
    crate::scan::Image::at(h.0 as usize).ok()
}

/// How many of Phoenix's colour values in memory differ from its Discord.exe on disk: what the
/// launcher's theme changed before Phoenix started.
fn theme_changes() -> Result<usize, String> {
    use std::io::{Read, Seek, SeekFrom};
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
    unsafe {
        let img = discord_image().ok_or("Phoenix's image isn't loaded here")?;
        let start = img.find_rdata(b"{\n  \"name\": \"Mana\"").ok_or("Phoenix has no colour themes in this build")?;
        let mem = std::slice::from_raw_parts(start as *const u8, 1 << 20);
        let end = mem.windows(2).position(|w| w == b"\n}").ok_or("Phoenix's colour themes have no end")? + 2;
        let mem = &mem[..end];
        let mut name = [0u16; 1024];
        let n = GetModuleFileNameW(HMODULE(img.base as _), &mut name) as usize;
        let path = PathBuf::from(String::from_utf16_lossy(&name[..n]));
        // Its address in memory, as an offset in the file (the PE section table)
        let rva = start - img.base;
        let rd32 = |o: usize| std::ptr::read_unaligned((img.base + o) as *const u32) as usize;
        let rd16 = |o: usize| std::ptr::read_unaligned((img.base + o) as *const u16) as usize;
        let pe = rd32(0x3c);
        let (nsec, opt) = (rd16(pe + 6), rd16(pe + 20));
        let mut offset = None;
        for i in 0..nsec {
            let s = pe + 24 + opt + 40 * i;
            let (vsize, va, raw) = (rd32(s + 8), rd32(s + 12), rd32(s + 20));
            if rva >= va && rva < va + vsize {
                offset = Some(raw + rva - va);
            }
        }
        let offset = offset.ok_or("Phoenix's colour themes aren't in a section")?;
        let mut f = std::fs::File::open(&path).map_err(|e| format!("Couldn't open {}: {e}", path.display()))?;
        f.seek(SeekFrom::Start(offset as u64)).map_err(|e| e.to_string())?;
        let mut disk = vec![0u8; mem.len()];
        f.read_exact(&mut disk).map_err(|e| e.to_string())?;
        Ok(mem.split(|&b| b == b'\n').zip(disk.split(|&b| b == b'\n')).filter(|(a, b)| a != b).count())
    }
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

    fn adv_read_patches(&mut self, recheck_theme: bool) -> Patches {
        let text = read_tail(&log_path(), 512 * 1024).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter_map(log_line).map(|(_, m)| m).collect();
        // This run of Phoenix: from Evi's last start
        let start = lines.iter().rposition(|m| m.starts_with("evi_core ") && m.ends_with(" loaded"));
        let session: Vec<&str> = start.map_or(Vec::new(), |s| lines[s..].to_vec());
        let has = |p: &str| session.iter().any(|m| m.starts_with(p));
        let last = |p: &str| session.iter().rev().find(|m| m.starts_with(p)).map(|m| m[p.len()..].to_string());
        let any = !session.is_empty();
        let mut rows = Vec::new();
        let mut push = |name: &'static str, key: &'static str, what: String, health: Health, hint: Option<String>, detail: Option<String>, error: Option<String>| {
            rows.push(NativePatch { number: rows.len() + 1, name, key, what, health, hint, detail, error });
        };
        let waiting = |hint: &str| (Health::Waiting, Some(hint.to_string()));

        // 1. The settings section (lib.rs install)
        let section_failed = last("settings section skipped: ");
        let found = last("found everything in ").map(|s| {
            let ms = s.split(' ').next().unwrap_or("?").to_string();
            let pick = |k: &str| s.split(&format!("{k} ")).nth(1).and_then(|r| r.split([',', ' ']).next()).map(|v| format!("{k} {v}"));
            let parts: Vec<String> = ["label", "visible", "sidebar"].iter().filter_map(|k| pick(k)).collect();
            format!("{} \u{b7} found in {ms} ms", parts.join(" \u{b7} "))
        });
        let (h, hint, err) = if let Some(e) = section_failed.clone() {
            (Health::Failed, Some("Phoenix changed the code Evi looks for. Its settings work as usual, without Evi's section.".into()), Some(e))
        } else if has("Evi section added above Billing") || has("settings section ready") {
            (Health::Applied, None, None)
        } else {
            (Health::NotApplied, any.then(|| "Evi hasn't added its section in this run yet.".to_string()), None)
        };
        push("Evi settings section", "hooks", "label() \u{b7} is_visible() \u{b7} the sidebar list builder".into(), h, hint, found.filter(|_| h == Health::Applied), err);

        // 2. Row icons
        let icons = crate::EVI_ICON_NAMES.join(" \u{b7} ");
        let (h, hint, detail, err) = if let Some(e) = last("row icons skipped: ") {
            (Health::Failed, Some("Evi's rows show without their icons.".into()), None, Some(e))
        } else if let Some(s) = last("row icons set in ") {
            let tables = s.split(' ').next().unwrap_or("?").to_string();
            let ids = s.split(": ").nth(1).unwrap_or("").trim_matches(['[', ']']).to_string();
            (Health::Applied, None, Some(format!("Icons {ids} in {tables} tables")), None)
        } else if section_failed.is_some() {
            (Health::NotApplied, Some("They come with the settings section.".into()), None, None)
        } else {
            (Health::NotApplied, None, None, None)
        };
        push("Row icons", "writes", icons, h, hint, detail, err);

        // 3. The composition layer (comp.rs)
        let comp_err = last("pages: can't draw in Phoenix's windows: ")
            .or_else(|| last("composition: couldn't add Evi's layer: "))
            .or_else(|| session.iter().rev().find(|m| m.starts_with("composition: can't hook vtable slot")).map(|m| m.to_string()));
        let layer = last("composition: Evi's layer is on window ");
        let (h, hint, detail, err) = if let Some(l) = layer.clone() {
            let (win, size) = l.split_once(' ').unwrap_or((&l, ""));
            (Health::Applied, None, Some(format!("Window {win} \u{b7} {}", size.trim_matches(['(', ')']))), None)
        } else if let Some(e) = comp_err.clone() {
            (Health::Failed, Some("Evi's pages can't show in Phoenix's window.".into()), None, Some(e))
        } else if has("composition: watching ") {
            let (h, hint) = waiting("Evi adds it when Phoenix sets up its window.");
            (h, hint, None, None)
        } else {
            (Health::NotApplied, any.then(|| "Evi loaded after Phoenix set up its window. Start Phoenix with Evi's launcher.".to_string()), None, None)
        };
        push("Composition layer for Evi's pages", "hooks", "DCompositionCreateDevice \u{2192} CreateTargetForHwnd \u{2192} SetRoot".into(), h, hint, detail, err);

        // 4. Input over the pages (render.rs)
        let (h, hint, err) = if let Some(e) = last("pages: render thread stopped: ") {
            (Health::Failed, Some("Evi's pages stopped drawing.".into()), Some(e))
        } else if has("pages: listening to the mouse over Evi's pages") {
            (Health::Applied, None, None)
        } else {
            let (h, hint) = waiting("Evi takes the mouse over its page the first time one opens.");
            (h, hint, None)
        };
        push("Input over Evi's pages", "hooks", "Phoenix's window procedure".into(), h, hint, None, err);

        // 5. Page detection (pages.rs): while this tab shows, it works
        let open = crate::pages::open();
        let (h, hint, detail, err) = if let Some(e) = last("settings: Phoenix won't say which page it shows: ").or_else(|| last("pages: no drawing in GPUI's frame: ")) {
            (Health::Failed, Some("Evi can't tell when one of its pages is open.".into()), None, Some(e))
        } else if let Some(o) = open {
            (Health::Applied, None, Some(format!("Open now: {}", o.page)), None)
        } else {
            let (h, hint) = waiting("Evi reads Phoenix's settings while they're open.");
            (h, hint, None, None)
        };
        push("Page detection", "reads", "Phoenix's settings header and its frames".into(), h, hint, detail, err);

        // 6. Fonts (paint.rs)
        let fonts = last("pages: ").and(session.iter().rev().find(|m| m.starts_with("pages: ") && m.contains(" of Discord's fonts loaded")).map(|m| m.to_string()));
        let (h, hint, detail, err) = if let Some(e) = last("pages: fonts: ") {
            (Health::Failed, Some("Evi's pages use Segoe UI and Consolas instead.".into()), None, Some(e))
        } else if let Some(f) = fonts {
            let n: usize = f.trim_start_matches("pages: ").split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
            if n > 0 {
                (Health::Applied, None, Some(format!("{n} fonts")), None)
            } else {
                (Health::NotApplied, Some("Phoenix's image had no fonts Evi knows, so its pages use Segoe UI.".into()), None, None)
            }
        } else {
            let (h, hint) = waiting("They load when Evi first draws a page.");
            (h, hint, None, None)
        };
        push("Discord's fonts", "reads", "gg sans \u{b7} gg mono from Phoenix's image".into(), h, hint, detail, err);

        // 7. The theme (the launcher, before Phoenix starts)
        let sources = self.adv_theme_sources();
        let (h, hint, detail, err) = if sources.is_empty() {
            (Health::Off, Some("No theme or Quick CSS is on, so Phoenix keeps its own colours.".into()), None, None)
        } else {
            if recheck_theme || self.tabs.advanced.theme.is_none() {
                self.tabs.advanced.theme = Some(theme_changes());
            }
            let from = format!("From {}", sources.join(" + "));
            match self.tabs.advanced.theme.clone().unwrap() {
                Ok(n) if n > 0 => (Health::Applied, None, Some(format!("{from} \u{b7} {n} colours changed")), None),
                Ok(_) => (Health::NotApplied, Some("Phoenix started without Evi's launcher, so it has its own colours.".into()), Some(from), None),
                Err(e) => (Health::NotApplied, Some(format!("Couldn't compare Phoenix's colours: {e}")), Some(from), None),
            }
        };
        push("Theme", "rewrites", "themes/mana.json in Phoenix's memory, before it starts".into(), h, hint, detail, err);

        rows.sort_by_key(|r| r.health.order());
        Patches { rows, session: any }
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
        let h = self.p.text(
            "Plugins' own patches change Discord's web code, which Phoenix doesn't run. They apply in Evi on Discord's desktop app, with a health check after every Discord update.",
            x,
            y,
            w.min(72.0 * 7.6),
            &ts(14.0, 400, self.c.subtle, 18.0),
            true,
        );
        y + h.1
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
    /// Evi's module (base, size), for telling its threads apart
    module: Option<(usize, usize)>,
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

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationThread(thread: HANDLE, class: u32, info: *mut core::ffi::c_void, len: u32, ret: *mut u32) -> i32;
}

/// Evi's own module in this process: (base, size)
fn evi_module() -> Option<(usize, usize)> {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
    use windows::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut h = HMODULE::default();
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            windows::core::PCWSTR(evi_module as *const () as *const u16),
            &mut h,
        )
        .ok()?;
        let mut mi = MODULEINFO::default();
        GetModuleInformation(GetCurrentProcess(), h, &mut mi, std::mem::size_of::<MODULEINFO>() as u32).ok()?;
        Some((mi.lpBaseOfDll as usize, mi.SizeOfImage as usize))
    }
}

/// CPU time of every thread started in Evi's module (its render, pages and network
/// threads), and how many there are
fn evi_threads_cpu(module: (usize, usize)) -> (u64, usize) {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetThreadTimes, OpenThread, THREAD_QUERY_INFORMATION};
    let mut total = 0;
    let mut count = 0;
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return (0, 0) };
        let pid = GetCurrentProcessId();
        let mut e = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut ok = Thread32First(snap, &mut e).is_ok();
        while ok {
            if e.th32OwnerProcessID == pid {
                if let Ok(t) = OpenThread(THREAD_QUERY_INFORMATION, false, e.th32ThreadID) {
                    let mut start: usize = 0;
                    let st = NtQueryInformationThread(t, 9, &mut start as *mut usize as *mut _, std::mem::size_of::<usize>() as u32, std::ptr::null_mut());
                    if st == 0 && start >= module.0 && start < module.0 + module.1 {
                        let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
                        if GetThreadTimes(t, &mut c, &mut x, &mut k, &mut u).is_ok() {
                            total += ft(k) + ft(u);
                            count += 1;
                        }
                    }
                    let _ = windows::Win32::Foundation::CloseHandle(t);
                }
            }
            ok = Thread32Next(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    (total, count)
}

impl Ui {
    fn adv_sample(&mut self) {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let perf = &mut self.tabs.advanced.perf;
        let now = Instant::now();
        if perf.sampled.is_some_and(|t| now - t < Duration::from_millis(950)) {
            return;
        }
        perf.sampled = Some(now);
        if perf.module.is_none() {
            perf.module = evi_module();
        }
        let mut n = Numbers { cores: std::thread::available_parallelism().map_or(1, |c| c.get()), ..Default::default() };
        unsafe {
            let mut m = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, m.cb).is_ok() {
                n.working = m.WorkingSetSize as u64;
                n.private = m.PrivateUsage as u64;
                n.peak = m.PeakWorkingSetSize as u64;
            }
            let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let mut phoenix = 0;
            if GetProcessTimes(GetCurrentProcess(), &mut c, &mut x, &mut k, &mut u).is_ok() {
                phoenix = ft(k) + ft(u);
            }
            let (evi, threads) = perf.module.map_or((0, 0), evi_threads_cpu);
            n.evi_threads = threads;
            n.phoenix_total = phoenix as f64 / 1e7;
            n.evi_total = evi as f64 / 1e7;
            if let Some((t, p0, e0)) = perf.last {
                let wall = (now - t).as_secs_f64() * 1e7 * n.cores as f64;
                if wall > 0.0 {
                    n.has_now = true;
                    n.phoenix_now = (phoenix.saturating_sub(p0)) as f64 / wall * 100.0;
                    n.evi_now = (evi.saturating_sub(e0)) as f64 / wall * 100.0;
                }
            }
            perf.last = Some((now, phoenix, evi));
            // Evi's threads are part of Phoenix: thread and process times tick separately, so keep
            // Evi's share from reading higher than the whole
            n.evi_total = n.evi_total.min(n.phoenix_total);
            n.evi_now = n.evi_now.min(n.phoenix_now);
        }
        // Evi's layer is as big as the window it draws in (render.rs resizes it to the client area)
        n.layer = crate::pages::open().map(|o| {
            let (w, h) = crate::comp::client_size(o.hwnd);
            2 * 4 * w as u64 * h as u64
        });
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
        y = self.adv_section_head("Memory", "What Phoenix uses right now. Evi's pages draw into a layer of their own, which takes graphics memory while Phoenix is open.", x, y, w, 0.0) + 20.0;
        let mut rows = vec![vec!["Phoenix".to_string(), fmt_bytes(n.working)], vec!["Phoenix, private".to_string(), fmt_bytes(n.private)]];
        if let Some(l) = n.layer {
            rows.push(vec!["Evi's page layer (graphics)".into(), fmt_bytes(l)]);
        }
        rows.push(vec!["Phoenix at its most".into(), fmt_bytes(n.peak)]);
        y += self.adv_table(&["Part", "Memory"], &rows, x, y, w, &look);
        y += 24.0;
        y += self.adv_note(
            "Plugin timings, recordings, Game Mode and the memory settings are in Evi on Discord's desktop app, where plugins run.",
            x,
            y,
            w,
        );
        self.tabs.advanced.perf.draws.add(t0.elapsed());
        y
    }
}

// ---- Patch Helper -------------------------------------------------------------------------------

const DEBOUNCE: Duration = Duration::from_millis(250);
const CONTEXT: usize = 160;
const MAX_MARK: usize = 1200;
const MAX_MATCHES: usize = 1000;
const MAX_LISTED: usize = 20;
/// `\i`: any identifier (patching/source.ts)
const IDENT: &str = r"(?:[A-Za-z_$][\w$]*)";
const WEB: &str = "https://discord.com";

#[derive(Clone)]
enum Web {
    Idle,
    Loading { done: usize, total: usize },
    Ready { files: Arc<Vec<PathBuf>>, modules: usize },
    Failed(String),
}

#[derive(Clone, Default)]
struct Excerpt {
    lead: String,
    mark: String,
    tail: String,
    clip_start: bool,
    clip_end: bool,
}

#[derive(Clone, Default)]
struct PhResult {
    find_err: Option<String>,
    match_err: Option<String>,
    candidates: Vec<String>,
    module: Option<String>,
    match_count: usize,
    first: Option<Excerpt>,
    groups: Vec<Option<String>>,
    before: Option<Excerpt>,
    after: Option<Excerpt>,
    changed: bool,
    snippet: Option<String>,
    scanned: usize,
}

#[derive(Clone, PartialEq, Default)]
struct Query {
    find: String,
    matcher: String,
    replace: String,
    preferred: Option<String>,
}

struct Helper {
    web: Arc<Mutex<Web>>,
    query: Query,
    gen: u64,
    changed_at: Instant,
    /// (generation, result) of the last finished check
    slot: Arc<Mutex<Option<(u64, PhResult)>>>,
    running: Arc<AtomicBool>,
    woken_for: u64,
    preferred: Option<String>,
    copied: Option<(&'static str, Instant)>,
}

impl Default for Helper {
    fn default() -> Helper {
        Helper {
            web: Arc::new(Mutex::new(Web::Idle)),
            query: Query::default(),
            gen: 0,
            changed_at: Instant::now(),
            slot: Arc::new(Mutex::new(None)),
            running: Arc::new(AtomicBool::new(false)),
            woken_for: 0,
            preferred: None,
            copied: None,
        }
    }
}

fn web_cache() -> PathBuf {
    std::env::temp_dir().join("evi_phoenix_web")
}

/// The scripts discord.com/app loads at start ("/assets/<name>.js"), each once
fn script_paths(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(i) = rest.find("\"/assets/") {
        rest = &rest[i + 1..];
        let Some(end) = rest.find('"') else { break };
        let p = &rest[..end];
        if p.ends_with(".js") && !p.contains(['/', '\\']) == false && p[8..].chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_') && seen.insert(p.to_string()) {
            out.push(p.to_string());
        }
        rest = &rest[end..];
    }
    out
}

/// Fetches Discord's web app into the cache folder (file names are content hashes, so a cached file
/// never goes stale), then counts its modules. Progress goes to `web`.
fn web_load(web: &Arc<Mutex<Web>>) -> Result<(Vec<PathBuf>, usize), String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Evi-Phoenix").build();
    let html = agent.get(&format!("{WEB}/app")).call().map_err(|e| e.to_string())?.into_string().map_err(|e| e.to_string())?;
    let scripts = script_paths(&html);
    if scripts.is_empty() {
        return Err("discord.com/app lists no scripts".into());
    }
    let dir = web_cache();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let files: Vec<PathBuf> = scripts.iter().map(|s| dir.join(s.trim_start_matches("/assets/"))).collect();
    let total = files.len();
    let missing: Vec<usize> = (0..total).filter(|&i| !files[i].is_file()).collect();
    let done = Arc::new(AtomicUsize::new(total - missing.len()));
    let next = Arc::new(AtomicUsize::new(0));
    let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    *web.lock().unwrap() = Web::Loading { done: done.load(Ordering::Relaxed), total };
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::Relaxed);
                let Some(&i) = missing.get(k) else { break };
                if error.lock().unwrap().is_some() {
                    break;
                }
                let got = agent.get(&format!("{WEB}{}", scripts[i])).call().map_err(|e| e.to_string()).and_then(|r| {
                    let mut b = Vec::new();
                    std::io::Read::read_to_end(&mut r.into_reader(), &mut b).map_err(|e| e.to_string())?;
                    Ok(b)
                });
                match got {
                    Ok(b) => {
                        let tmp = files[i].with_extension("part");
                        if std::fs::write(&tmp, &b).and_then(|_| std::fs::rename(&tmp, &files[i])).is_err() {
                            *error.lock().unwrap() = Some(format!("Couldn't save to {}", dir.display()));
                        }
                        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                        *web.lock().unwrap() = Web::Loading { done: d, total };
                        if d % 8 == 0 {
                            crate::render::wake();
                        }
                    }
                    Err(e) => *error.lock().unwrap() = Some(e),
                }
            });
        }
    });
    if let Some(e) = error.lock().unwrap().take() {
        return Err(e);
    }
    // An older build's files go
    let keep: HashSet<&PathBuf> = files.iter().collect();
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if !keep.contains(&e.path()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let modules = files.iter().map(|f| std::fs::read(f).map_or(0, |b| module_heads(&b).len())).sum();
    Ok((files, modules))
}

/// Where each webpack module starts in a chunk: (id, start of its factory source, start of its
/// entry). Discord writes `{123(e,t,n){…},456(e,t,n){…}}`; older builds `123:function(…){…}` or
/// `123:(e,t,n)=>{…}`.
fn module_heads(b: &[u8]) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let mut i = 0;
    while i + 3 < b.len() {
        if (b[i] == b'{' || b[i] == b',') && b[i + 1].is_ascii_digit() {
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_digit() && j - i <= 8 {
                j += 1;
            }
            let params = |mut k: usize| -> Option<usize> {
                // "(a,b,c)" then the body or arrow; returns the index after the opening brace
                if b.get(k) != Some(&b'(') {
                    return None;
                }
                k += 1;
                while k < b.len() && (ident(b[k]) || b[k] == b',') && k - i < 40 {
                    k += 1;
                }
                if b.get(k) != Some(&b')') {
                    return None;
                }
                k += 1;
                if b.get(k) == Some(&b'{') {
                    return Some(k + 1);
                }
                if b.get(k..k + 3) == Some(b"=>{") {
                    return Some(k + 3);
                }
                None
            };
            let found = if b.get(j) == Some(&b'(') {
                params(j).map(|_| i + 1)
            } else if b.get(j) == Some(&b':') {
                if b.get(j + 1..j + 9) == Some(b"function") {
                    params(j + 9).map(|_| j + 1)
                } else {
                    params(j + 1).map(|_| j + 1)
                }
            } else {
                None
            };
            if let Some(src) = found {
                out.push((String::from_utf8_lossy(&b[i + 1..j]).into_owned(), src, i));
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// A module's source as Evi patches it: method shorthand `123(e,t,n){` becomes `function(e,t,n){`
fn normalize(src: &str) -> String {
    let digits = src.bytes().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && src.as_bytes().get(digits) == Some(&b'(') {
        format!("function{}", &src[digits..])
    } else {
        src.to_string()
    }
}

enum Pattern {
    Text(String),
    Regex { re: fancy_regex::Regex, global: bool, typed: String },
}

impl Pattern {
    /// Text as typed, or /source/flags as a regex with `\i` expanded
    fn parse(text: &str) -> Result<Pattern, String> {
        let regex = text.len() > 2 && text.starts_with('/') && {
            let close = text.rfind('/').unwrap_or(0);
            close > 0 && text[close + 1..].chars().all(|c| c.is_ascii_lowercase())
        };
        if !regex {
            return Ok(Pattern::Text(text.to_string()));
        }
        let close = text.rfind('/').unwrap();
        let (src, flags) = (&text[1..close], &text[close + 1..]);
        let mut pat = String::new();
        let mut inline = String::new();
        for f in flags.chars() {
            match f {
                'i' | 's' | 'm' => inline.push(f),
                'g' | 'y' | 'u' | 'd' | 'v' => {}
                other => return Err(format!("Invalid flags supplied to RegExp constructor '{other}'")),
            }
        }
        if !inline.is_empty() {
            pat.push_str(&format!("(?{inline})"));
        }
        let mut chars = src.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('i') => pat.push_str(IDENT),
                    Some('/') => pat.push('/'),
                    Some(n) => {
                        pat.push('\\');
                        pat.push(n);
                    }
                    None => pat.push('\\'),
                }
            } else {
                pat.push(c);
            }
        }
        let re = fancy_regex::Regex::new(&pat).map_err(|e| format!("Invalid regular expression: /{src}/: {e}"))?;
        Ok(Pattern::Regex { re, global: flags.contains('g'), typed: text.to_string() })
    }

    fn is_match(&self, s: &str) -> bool {
        match self {
            Pattern::Text(t) => s.contains(t.as_str()),
            Pattern::Regex { re, .. } => re.is_match(s).unwrap_or(false),
        }
    }

    /// As a JS literal in a patch: a string, or the regex as typed
    fn literal(&self) -> String {
        match self {
            Pattern::Text(t) => serde_json::to_string(t).unwrap_or_default(),
            Pattern::Regex { typed, .. } => typed.clone(),
        }
    }
}

struct Found {
    start: usize,
    end: usize,
    groups: Vec<Option<(usize, usize)>>,
    names: Vec<(String, Option<(usize, usize)>)>,
}

/// What String.prototype.replace acts on: the first occurrence, or every one for a global regex
fn find_matches(code: &str, p: &Pattern) -> Vec<Found> {
    match p {
        Pattern::Text(t) => code.find(t.as_str()).map(|i| vec![Found { start: i, end: i + t.len(), groups: vec![], names: vec![] }]).unwrap_or_default(),
        Pattern::Regex { re, global, .. } => {
            let names: Vec<(usize, String)> = re.capture_names().enumerate().filter_map(|(i, n)| n.map(|n| (i, n.to_string()))).collect();
            let conv = |c: &fancy_regex::Captures<str>| Found {
                start: c.get(0).map_or(0, |m| m.start()),
                end: c.get(0).map_or(0, |m| m.end()),
                groups: (1..c.len()).map(|i| c.get(i).map(|m| (m.start(), m.end()))).collect(),
                names: names.iter().map(|(i, n)| (n.clone(), c.get(*i).map(|m| (m.start(), m.end())))).collect(),
            };
            if *global {
                re.captures_iter(code).filter_map(|c| c.ok()).take(MAX_MATCHES).map(|c| conv(&c)).collect()
            } else {
                re.captures(code).ok().flatten().map(|c| vec![conv(&c)]).unwrap_or_default()
            }
        }
    }
}

/// `replace` with JS's replacement patterns ($$, $&, $`, $', $n, $<name>) for each match
fn js_replace(code: &str, matches: &[Found], replace: &str) -> String {
    let mut out = String::with_capacity(code.len() + 64);
    let mut at = 0;
    for m in matches {
        out.push_str(&code[at..m.start]);
        let r = replace.as_bytes();
        let mut k = 0;
        while k < r.len() {
            if r[k] == b'$' && k + 1 < r.len() {
                let n = r[k + 1];
                match n {
                    b'$' => {
                        out.push('$');
                        k += 2;
                        continue;
                    }
                    b'&' => {
                        out.push_str(&code[m.start..m.end]);
                        k += 2;
                        continue;
                    }
                    b'`' => {
                        out.push_str(&code[..m.start]);
                        k += 2;
                        continue;
                    }
                    b'\'' => {
                        out.push_str(&code[m.end..]);
                        k += 2;
                        continue;
                    }
                    b'<' if !m.names.is_empty() => {
                        if let Some(close) = replace[k + 2..].find('>') {
                            let name = &replace[k + 2..k + 2 + close];
                            if let Some((_, g)) = m.names.iter().find(|(n, _)| n == name) {
                                if let Some((s, e)) = g {
                                    out.push_str(&code[*s..*e]);
                                }
                            }
                            k += 3 + close;
                            continue;
                        }
                    }
                    b'0'..=b'9' => {
                        // Two digits when that group exists, else one
                        let one = (n - b'0') as usize;
                        let two = r.get(k + 2).filter(|c| c.is_ascii_digit()).map(|c| one * 10 + (c - b'0') as usize);
                        let (g, len) = match two {
                            Some(t) if t >= 1 && t <= m.groups.len() => (t, 3),
                            _ => (one, 2),
                        };
                        if g >= 1 && g <= m.groups.len() {
                            if let Some((s, e)) = m.groups[g - 1] {
                                out.push_str(&code[s..e]);
                            }
                            k += len;
                            continue;
                        }
                    }
                    _ => {}
                }
            }
            let ch = replace[k..].chars().next().unwrap();
            out.push(ch);
            k += ch.len_utf8();
        }
        at = m.end;
    }
    out.push_str(&code[at..]);
    out
}

fn floor_char(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn excerpt(code: &str, start: usize, end: usize) -> Excerpt {
    let from = floor_char(code, start.saturating_sub(CONTEXT));
    let to = ceil_char(code, end + CONTEXT);
    let mut mark = code[start..end].to_string();
    if mark.len() > MAX_MARK {
        let a = floor_char(&mark, MAX_MARK / 2);
        let b = ceil_char(&mark, mark.len() - MAX_MARK / 2);
        mark = format!("{} \u{2026} {}", &mark[..a], &mark[b..]);
    }
    Excerpt { lead: code[from..start].to_string(), mark, tail: code[end..to].to_string(), clip_start: from > 0, clip_end: to < code.len() }
}

/// The smallest region that differs between two strings: (start, end in a, end in b)
fn changed_region(a: &str, b: &str) -> (usize, usize, usize) {
    let (x, y) = (a.as_bytes(), b.as_bytes());
    let max = x.len().min(y.len());
    let mut p = 0;
    while p < max && x[p] == y[p] {
        p += 1;
    }
    let mut s = 0;
    while s < max - p && x[x.len() - 1 - s] == y[y.len() - 1 - s] {
        s += 1;
    }
    let p = floor_char(a, p).min(floor_char(b, p));
    (p, ceil_char(a, a.len() - s), ceil_char(b, b.len() - s))
}

/// Evaluates a draft like patching/helper.ts evaluatePatch, against the cached web app
fn evaluate(q: &Query, files: &[PathBuf], scanned: usize) -> PhResult {
    let mut r = PhResult { scanned, ..Default::default() };
    let find = match Pattern::parse(&q.find) {
        Ok(p) => Some(p),
        Err(e) => {
            r.find_err = Some(e);
            None
        }
    };
    let matcher = if q.matcher.is_empty() {
        None
    } else {
        match Pattern::parse(&q.matcher) {
            Ok(p) => Some(p),
            Err(e) => {
                r.match_err = Some(e);
                None
            }
        }
    };
    if let (Some(f), Some(m)) = (&find, &matcher) {
        r.snippet = Some(
            ["{".to_string(), format!("    find: {},", f.literal()), "    replace: {".into(), format!("        match: {},", m.literal()), format!("        with: {},", serde_json::to_string(&q.replace).unwrap_or_default()), "    },".into(), "},".into()].join("\n"),
        );
    }
    let Some(find) = find else { return r };
    let mut sources: Vec<(String, String)> = Vec::new();
    for f in files {
        let Ok(bytes) = std::fs::read(f) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        if !find.is_match(&text) {
            continue;
        }
        let heads = module_heads(text.as_bytes());
        for (k, (id, src, _)) in heads.iter().enumerate() {
            let end = heads.get(k + 1).map_or(text.len(), |n| n.2);
            let code = &text[*src..end.max(*src)];
            if find.is_match(code) {
                r.candidates.push(id.clone());
                if sources.len() < 50 {
                    sources.push((id.clone(), code.to_string()));
                }
            }
        }
    }
    let module = q.preferred.clone().filter(|p| r.candidates.contains(p)).or_else(|| r.candidates.first().cloned());
    let (Some(module), Some(matcher)) = (module, matcher) else {
        r.module = q.preferred.clone().filter(|p| r.candidates.contains(p)).or_else(|| r.candidates.first().cloned());
        return r;
    };
    r.module = Some(module.clone());
    let Some(src) = sources.iter().find(|(id, _)| *id == module).map(|s| s.1.clone()) else { return r };
    let code = normalize(&src);
    let found = find_matches(&code, &matcher);
    r.match_count = found.len();
    let Some(first) = found.first() else { return r };
    r.first = Some(excerpt(&code, first.start, first.end));
    r.groups = first.groups.iter().map(|g| g.map(|(s, e)| code[s..e].to_string())).collect();
    let replace = q.replace.replace("$self", "Evi.$(\"your-plugin\")");
    let patched = js_replace(&code, &found, &replace);
    r.changed = patched != code;
    if r.changed {
        let (s, ea, eb) = changed_region(&code, &patched);
        r.before = Some(excerpt(&code, s, ea));
        r.after = Some(excerpt(&patched, s, eb));
    }
    r
}

impl Ui {
    /// Starts fetching Discord's web app (in a preview: fetches it now, there's no background)
    fn adv_web_start(&mut self) {
        let web = self.tabs.advanced.helper.web.clone();
        if !matches!(*web.lock().unwrap(), Web::Idle) {
            return;
        }
        *web.lock().unwrap() = Web::Loading { done: 0, total: 0 };
        let run = move || {
            let result = web_load(&web);
            *web.lock().unwrap() = match result {
                Ok((files, modules)) => Web::Ready { files: Arc::new(files), modules },
                Err(e) => Web::Failed(e),
            };
            crate::render::wake();
        };
        if self.data.read_only {
            run();
        } else {
            std::thread::spawn(run);
        }
    }

    /// Runs the check for the current draft once typing pauses
    fn adv_ph_check(&mut self, files: Arc<Vec<PathBuf>>, modules: usize) {
        let h = &mut self.tabs.advanced.helper;
        let done = h.slot.lock().unwrap().as_ref().map_or(0, |s| s.0);
        if done == h.gen || h.running.load(Ordering::Relaxed) {
            return;
        }
        let waited = h.changed_at.elapsed();
        if waited < DEBOUNCE && !self.data.read_only {
            if h.woken_for != h.gen {
                h.woken_for = h.gen;
                wake_later(DEBOUNCE - waited + Duration::from_millis(5));
            }
            return;
        }
        let (q, gen, slot, running) = (h.query.clone(), h.gen, h.slot.clone(), h.running.clone());
        running.store(true, Ordering::Relaxed);
        let run = move || {
            let r = evaluate(&q, &files, modules);
            *slot.lock().unwrap() = Some((gen, r));
            running.store(false, Ordering::Relaxed);
            crate::render::wake();
        };
        if self.data.read_only {
            run();
        } else {
            std::thread::spawn(run);
        }
    }

    /// A text field with Evi's label and description above it (dl-field). Returns the bottom.
    fn adv_text_field(&mut self, id: &str, label: &str, desc: &str, placeholder: &str, x: f32, y: f32, w: f32) -> f32 {
        self.p.text(label, x, y, w, &ts(16.0, 500, self.c.strong, 20.0), false);
        let dh = self.p.text(desc, x, y + 28.0, w, &ts(14.0, 400, self.c.subtle, 18.0), true).1;
        let fy = y + 28.0 + dh + 8.0;
        self.field(id, placeholder, Rect::new(x, fy, w, 40.0), None);
        fy + 40.0
    }

    /// A result card (dl-card): a head with the title and the status, a body below. `body`
    /// lays out from (x, y, w), drawing only when told, and returns its height.
    #[allow(clippy::too_many_arguments)]
    fn adv_ph_card(
        &mut self,
        title: &str,
        status: Option<(Tone, &str)>,
        button: Option<(&str, &str, &str)>,
        x: f32,
        y: f32,
        w: f32,
        look: &Look,
        body: Option<&mut dyn FnMut(&mut Ui, f32, bool) -> f32>,
    ) -> (f32, bool) {
        let head = 56.0;
        let mut body = body;
        let body_h = body.as_mut().map(|b| b(self, 0.0, false));
        let h = head + body_h.map_or(0.0, |b| b + 32.0);
        let r = Rect::new(x, y, w, h);
        let mut clicked = false;
        if !self.adv_visible(y, h) {
            return (y + h, false);
        }
        self.adv_group(r);
        let hh = if body_h.is_some() { head } else { h };
        self.p.clip(Rect::new(x + 1.0, y + 1.0, w - 2.0, hh - 1.0 - if body_h.is_some() { 0.0 } else { 0.0 }));
        self.p.fill(Rect::new(x + 1.0, y + 1.0, w - 2.0, hh - 2.0 + if body_h.is_some() { 12.0 } else { 0.0 }), 11.0, look.group_head);
        self.p.unclip();
        if body_h.is_some() {
            self.p.fill(Rect::new(x + 1.0, y + head - 1.0, w - 2.0, 1.0), 0.0, self.c.divider);
        }
        let mut right = x + w - 16.0;
        if let Some((id, label, icon)) = button {
            let bw = self.button_w(label, Some(icon));
            clicked = self.button(id, label, Some(icon), right - bw, y + 11.0, false, false);
            right -= bw + 12.0;
        }
        if let Some((tone, label)) = status {
            let sw = self.adv_status(tone, label, right, y + 20.0, false);
            right -= sw + 12.0;
        }
        self.p.text(title, x + 16.0, y + 18.0, right - x - 16.0, &ts(16.0, 500, self.c.strong, 20.0), false);
        if let Some(b) = body.as_mut() {
            b(self, y + head + 16.0, true);
        }
        (y + h, clicked)
    }

    /// A code excerpt (dl-code) with its highlighted part (mark). Returns its height.
    fn adv_code_excerpt(&self, e: &Excerpt, kind: Option<bool>, x: f32, y: f32, w: f32, look: &Look, draw: bool) -> f32 {
        let s = ts(12.0, 400, self.c.subtle, 18.0).mono();
        let lead = format!("{}{}", if e.clip_start { "\u{2026}" } else { "" }, e.lead);
        let text = format!("{lead}{}{}{}", e.mark, e.tail, if e.clip_end { "\u{2026}" } else { "" });
        let (layout, _, h) = self.p.layout_box(&text, &s, w - 24.0, 240.0 - 18.0, true);
        let h = h.min(240.0 - 18.0) + 18.0;
        if !draw {
            return h;
        }
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 8.0, look.code);
        self.p.stroke(r, 8.0, 1.0, self.c.divider);
        let start = lead.encode_utf16().count() as u32;
        let len = e.mark.encode_utf16().count() as u32;
        let bg = match kind {
            Some(false) => self.c.critical.alpha(0.3),
            Some(true) => self.c.positive.alpha(0.3),
            None => look.accent.alpha(0.3),
        };
        let (tx, ty) = (x + 12.0, y + 8.0);
        self.p.clip(Rect::new(x + 1.0, y + 1.0, w - 2.0, h - 2.0));
        unsafe {
            if len == 0 {
                let (mut px, mut py) = (0.0, 0.0);
                let mut m = DWRITE_HIT_TEST_METRICS::default();
                if layout.HitTestTextPosition(start, false, &mut px, &mut py, &mut m).is_ok() {
                    self.p.fill(Rect::new(tx + px, ty + m.top, 2.0, m.height), 0.0, look.accent);
                }
            } else {
                adv_range_rects(&layout, start, len, |r| self.p.fill(Rect::new(tx + r.0, ty + r.1, r.2, r.3), 2.0, bg));
                if let Ok(brush) = self.p.ctx.CreateSolidColorBrush(&rgb(self.c.strong), None) {
                    let range = DWRITE_TEXT_RANGE { startPosition: start, length: len };
                    let _ = layout.SetDrawingEffect(&brush, range);
                    let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT(600), range);
                }
            }
        }
        self.p.draw_layout(&layout, tx, ty, s.colour);
        self.p.unclip();
        h
    }

    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_patch_helper(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let look = self.adv_look();
        let mut y = self.adv_section_head("Patch", "Nothing is applied: this previews a patch against the code Discord's web app runs right now.", x, y, w, 0.0) + 20.0;
        y = self.adv_text_field("ph-find", "Find", "Text that only the target module contains. Write /\u{2026}/flags for a regex.", "Object.defineProperties(this,{isDeveloper", x, y, w) + 20.0;
        y = self.adv_text_field("ph-match", "Match", "What to replace in that module, text or /\u{2026}/flags. \\i matches any identifier.", "/(?<=isDeveloper:\\{[^}]*?get:\\(\\)=>)\\i/", x, y, w) + 20.0;
        y = self.adv_text_field("ph-replace", "Replace with", "$1 inserts a capture group, $& the whole match, $self your plugin.", "true", x, y, w) + 24.0;

        // The draft, and whether it changed since the last check
        let get = |id: &str| self.text.get(id).cloned().unwrap_or_default();
        let q = Query { find: get("ph-find"), matcher: get("ph-match"), replace: get("ph-replace"), preferred: self.tabs.advanced.helper.preferred.clone() };
        {
            let h = &mut self.tabs.advanced.helper;
            if q != h.query {
                h.query = q.clone();
                h.gen += 1;
                h.changed_at = Instant::now();
            }
        }

        y = self.adv_section_head("Results", "", x, y, w, 0.0) + 20.0;
        let s_hint = ts(14.0, 400, self.c.subtle, 18.0);
        if q.find.is_empty() {
            let (h, _) = self.empty_state(
                "beaker",
                "Try a patch against Discord\u{2019}s code",
                "Enter a find above to see which module it hits, what your match catches, and what the code looks like after.",
                None,
                x,
                y,
                w,
            );
            return y + h;
        }
        self.adv_web_start();
        let web = self.tabs.advanced.helper.web.lock().unwrap().clone();
        let (files, modules) = match web {
            Web::Idle | Web::Loading { .. } => {
                let line = match web {
                    Web::Loading { done, total } if total > 0 => format!("Getting Discord\u{2019}s web app ({done} of {total} files)\u{2026}"),
                    _ => "Getting Discord\u{2019}s web app\u{2026}".to_string(),
                };
                y += self.p.text(&line, x, y, w, &s_hint, true).1;
                if let Web::Loading { done, total } = web {
                    if total > 0 {
                        y += 12.0;
                        self.p.fill(Rect::new(x, y, w, 4.0), 2.0, self.c.emphasis);
                        let t = self.ease("ph-progress", done as f32 / total as f32, 0.2);
                        self.p.fill(Rect::new(x, y, w * t, 4.0), 2.0, self.c.brand);
                        y += 4.0;
                    }
                }
                return y;
            }
            Web::Failed(e) => {
                let (h, clicked) = self.notice("ph-retry", &format!("Couldn\u{2019}t get Discord\u{2019}s web app: {e}"), "Try again", x, y, w);
                if clicked {
                    *self.tabs.advanced.helper.web.lock().unwrap() = Web::Idle;
                }
                return y + h;
            }
            Web::Ready { files, modules } => (files, modules),
        };
        self.adv_ph_check(files, modules);
        let h = &self.tabs.advanced.helper;
        let slot = h.slot.lock().unwrap().clone();
        let checking = slot.as_ref().map_or(true, |s| s.0 != h.gen);
        let Some((_, r)) = slot else {
            return y + self.p.text("Checking\u{2026}", x, y, w, &s_hint, false).1;
        };
        let status = if checking {
            "Checking\u{2026}".to_string()
        } else if r.scanned == 1 {
            "Checked 1 module.".into()
        } else {
            format!("Checked {} modules in the scripts Discord\u{2019}s web app loads at start.", group_digits(r.scanned))
        };
        y += self.p.text(&status, x, y, w, &s_hint, true).1 + 20.0;
        let alpha_layer = checking;
        if alpha_layer {
            unsafe {
                self.p.ctx.PushLayer(
                    &windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
                        contentBounds: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: x - 1.0, top: y - 1.0, right: x + w + 1.0, bottom: self.view.bottom() + 2000.0 },
                        opacity: 0.6,
                        maskTransform: windows::Foundation::Numerics::Matrix3x2::identity(),
                        ..Default::default()
                    },
                    None,
                );
            }
        }
        let y_end = self.adv_ph_cards(&r, &q, x, y, w, &look);
        if alpha_layer {
            unsafe {
                self.p.ctx.PopLayer();
            }
        }
        y_end
    }

    fn adv_code_plain(&self, text: &str, x: f32, y: f32, w: f32, look: &Look, draw: bool) -> f32 {
        let s = ts(12.0, 400, self.c.subtle, 18.0).mono();
        let (layout, _, h) = self.p.layout_box(text, &s, w - 24.0, 240.0 - 18.0, true);
        let h = h.min(240.0 - 18.0) + 18.0;
        if draw {
            let r = Rect::new(x, y, w, h);
            self.p.fill(r, 8.0, look.code);
            self.p.stroke(r, 8.0, 1.0, self.c.divider);
            self.p.clip(Rect::new(x + 1.0, y + 1.0, w - 2.0, h - 2.0));
            self.p.draw_layout(&layout, x + 12.0, y + 8.0, s.colour);
            self.p.unclip();
        }
        h
    }

    fn adv_ph_cards(&mut self, r: &PhResult, q: &Query, x: f32, mut y: f32, w: f32, look: &Look) -> f32 {
        let gap = 8.0;
        let bw = w - 32.0;
        let bx = x + 16.0;
        let hint = ts(14.0, 400, self.c.subtle, 18.0);
        let para = |ui: &Ui, t: &str, by: f32, draw: bool| if draw { ui.p.text(t, bx, by, bw, &hint, true).1 } else { ui.p.layout(t, &hint, bw, true).2 };
        let caption = |ui: &Ui, t: &str, cx: f32, by: f32, draw: bool| {
            if draw {
                ui.p.text(t, cx, by, bw, &ts(12.0, 600, ui.c.subtle, 16.0), false);
            }
            16.0 + 6.0
        };

        // Module
        let (tone, label) = if r.find_err.is_some() {
            (Tone::Danger, "Invalid regex".to_string())
        } else if r.candidates.is_empty() {
            (Tone::Danger, "No module matches".into())
        } else if r.candidates.len() == 1 {
            (Tone::Success, "1 module".into())
        } else {
            (Tone::Warning, format!("{} modules", r.candidates.len()))
        };
        let mut module_body = |ui: &mut Ui, by: f32, draw: bool| -> f32 {
            if let Some(e) = &r.find_err {
                return ui.adv_error(e, bx, by, bw, look, draw);
            }
            if r.candidates.is_empty() {
                let t = format!(
                    "None of the modules Discord\u{2019}s web app loads at start contain this ({} checked). Check for typos. Code that loads later, when you open part of Discord, isn\u{2019}t fetched here.",
                    group_digits(r.scanned)
                );
                return para(ui, &t, by, draw);
            }
            if r.candidates.len() == 1 {
                if draw {
                    ui.p.text(&format!("Module {}", r.candidates[0]), bx, by, bw, &ts(14.0, 400, ui.c.subtle, 18.0).mono(), false);
                }
                return 18.0;
            }
            let th = para(ui, "The find should match exactly one module, make it more specific. Showing results for the selected one.", by, draw);
            // The matching modules as chips, wrapping
            let s = ts(14.0, 500, ui.c.default, 18.0).mono();
            let (mut cx, mut cy) = (bx, by + th + 12.0);
            let mut picked = None;
            for id in r.candidates.iter().take(MAX_LISTED) {
                let cw = ui.p.measure(id, &s).ceil() + 26.0;
                if cx + cw > bx + bw {
                    cx = bx;
                    cy += 38.0;
                }
                if draw {
                    let cr = Rect::new(cx, cy, cw, 30.0);
                    let on = r.module.as_deref() == Some(id.as_str());
                    let resp = ui.hit(cr);
                    let hover = ui.ease(&format!("ph-chip:{id}"), (resp.hover && !on) as u8 as f32, 0.15);
                    ui.p.fill(cr, 15.0, if on { ui.c.selected } else { ui.c.hover.mix(ui.c.emphasis, hover) });
                    ui.p.stroke(cr, 15.0, 1.0, if on { ui.c.strong } else { ui.c.control });
                    ui.p.text(id, cx + 13.0, cy + 6.0, cw, &ts(14.0, 500, if on { ui.c.strong } else { ui.c.default }, 18.0).mono(), false);
                    if on && resp.hover {
                        ui.hand = false;
                    }
                    if resp.clicked && !on {
                        picked = Some(id.clone());
                    }
                }
                cx += cw + 8.0;
            }
            if r.candidates.len() > MAX_LISTED {
                let more = format!("and {} more", r.candidates.len() - MAX_LISTED);
                let mw = ui.p.measure(&more, &hint);
                if cx + mw > bx + bw {
                    cx = bx;
                    cy += 38.0;
                }
                if draw {
                    ui.p.text(&more, cx, cy + 6.0, mw + 2.0, &hint, false);
                }
            }
            if let Some(p) = picked {
                ui.tabs.advanced.helper.preferred = Some(p);
                crate::render::wake();
            }
            cy + 30.0 - by
        };
        y = self.adv_ph_card("Module", Some((tone, &label)), None, x, y, w, look, Some(&mut module_body)).0 + gap;

        // Match
        if r.module.is_some() {
            let (tone, label) = if r.match_err.is_some() {
                (Tone::Danger, "Invalid regex".to_string())
            } else if q.matcher.is_empty() {
                (Tone::Muted, "Enter a match".into())
            } else if r.match_count == 0 {
                (Tone::Danger, "Matched nothing".into())
            } else if r.match_count == 1 {
                (Tone::Success, "Matched once".into())
            } else {
                (Tone::Success, format!("Matched {} times", group_digits(r.match_count)))
            };
            let mut body = |ui: &mut Ui, by: f32, draw: bool| -> f32 {
                let mut h = 0.0;
                if let Some(e) = &r.match_err {
                    h += ui.adv_error(e, bx, by, bw, look, draw);
                }
                if let Some(ex) = &r.first {
                    h += caption(ui, if r.match_count > 1 { "First match" } else { "Matched code" }, bx, by + h, draw);
                    h += ui.adv_code_excerpt(ex, None, bx, by + h, bw, look, draw);
                }
                if !r.groups.is_empty() {
                    let s = ts(12.0, 400, ui.c.default, 16.0).mono();
                    let k_s = ts(12.0, 400, ui.c.subtle, 16.0).mono();
                    let (mut gx, mut gy) = (bx, by + h + 12.0);
                    for (i, g) in r.groups.iter().enumerate() {
                        let k = format!("${}", i + 1);
                        let v = g.as_ref().map_or("(no match)".to_string(), |g| serde_json::to_string(g).unwrap_or_default());
                        let v: String = if v.chars().count() > 80 { format!("{}\u{2026}", v.chars().take(80).collect::<String>()) } else { v };
                        let kw = ui.p.measure(&k, &k_s);
                        let gw = kw + 6.0 + ui.p.measure(&v, &s);
                        if gx + gw > bx + bw && gx > bx {
                            gx = bx;
                            gy += 20.0;
                        }
                        if draw {
                            ui.p.text(&k, gx, gy, kw + 2.0, &k_s, false);
                            ui.p.text(&v, gx + kw + 6.0, gy, bx + bw - gx - kw - 6.0, &s, false);
                        }
                        gx += gw + 16.0;
                    }
                    h = gy + 16.0 - by;
                }
                h
            };
            let has_body = r.match_err.is_some() || r.first.is_some();
            y = self.adv_ph_card("Match", Some((tone, &label)), None, x, y, w, look, if has_body { Some(&mut body) } else { None }).0 + gap;
        }

        // Result
        if r.match_count > 0 {
            let mut body = |ui: &mut Ui, by: f32, draw: bool| -> f32 {
                if !r.changed {
                    return para(ui, "The replacement produces the same code. Evi reports this as a failed replacement.", by, draw);
                }
                let (Some(before), Some(after)) = (&r.before, &r.after) else { return 0.0 };
                let side = bw >= 2.0 * 260.0 + 12.0;
                let cw = if side { (bw - 12.0) / 2.0 } else { bw };
                let mut h = caption(ui, "Before", bx, by, draw);
                let bh = ui.adv_code_excerpt(before, Some(false), bx, by + h, cw, look, draw);
                let (ax, ay) = if side { (bx + cw + 12.0, by) } else { (bx, by + h + bh + 12.0) };
                let ah = caption(ui, "After", ax, ay, draw) + ui.adv_code_excerpt(after, Some(true), ax, ay + 22.0, cw, look, draw);
                h = if side { (h + bh).max(ah) } else { ay - by + ah };
                h + 12.0 + para(ui, "Whether it still compiles is checked in Evi\u{2019}s Patch Helper on Discord\u{2019}s desktop app.", by + h + 12.0, draw)
            };
            let status = if r.changed { (Tone::Success, "Changed") } else { (Tone::Danger, "No change") };
            y = self.adv_ph_card("Result", Some(status), None, x, y, w, look, Some(&mut body)).0 + gap;
        }

        // The patch, ready to paste
        if let Some(snippet) = &r.snippet {
            let copied = self.tabs.advanced.helper.copied.is_some_and(|(k, t)| k == "patch" && t.elapsed() < Duration::from_secs(2));
            let button = if copied { ("ph-copy", "Copied", "tick") } else { ("ph-copy", "Copy patch", "copy") };
            let mut body = |ui: &mut Ui, by: f32, draw: bool| -> f32 {
                let h = para(ui, "Add this to your plugin\u{2019}s patches array.", by, draw) + 12.0;
                h + ui.adv_code_plain(snippet, bx, by + h, bw, look, draw)
            };
            let (bottom, clicked) = self.adv_ph_card("Patch", None, Some(button), x, y, w, look, Some(&mut body));
            if clicked && !self.data.read_only && set_clipboard(snippet) {
                self.tabs.advanced.helper.copied = Some(("patch", Instant::now()));
                wake_later(Duration::from_millis(2010));
            }
            y = bottom + gap;
        }
        y - gap
    }
}

fn adv_range_rects(layout: &IDWriteTextLayout, start: u32, len: u32, mut each: impl FnMut((f32, f32, f32, f32))) {
    unsafe {
        let mut n = 0;
        let _ = layout.HitTestTextRange(start, len, 0.0, 0.0, None, &mut n);
        if n == 0 {
            return;
        }
        let mut m = vec![DWRITE_HIT_TEST_METRICS::default(); n as usize];
        if layout.HitTestTextRange(start, len, 0.0, 0.0, Some(&mut m), &mut n).is_ok() {
            for r in &m[..n as usize] {
                each((r.left, r.top, r.width, r.height));
            }
        }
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
const DT_SECTIONS: [&str; 3] = ["Evi\u{2019}s log", "Timings", "What\u{2019}s new in the API"];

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
            1 => self.adv_dt_timings(x, y, w, &look),
            _ => {
                let bw = self.button_w("Open on evi.rest", Some("link"));
                let head = self.adv_section_head("What\u{2019}s new in the API", "Changes to what plugins can use, version by version, on evi.rest.", x, y, w, bw);
                if self.button("dt-changes", "Open on evi.rest", Some("link"), x + w - bw, head - 34.0, false, false) {
                    data::open_url("https://evi.rest/docs/api-changelog");
                }
                head
            }
        };
        y += 24.0;
        y += self.adv_note(
            "The Flux log, Stores, Patch hits and the API reference look inside Discord\u{2019}s web code, so they\u{2019}re in Evi on Discord\u{2019}s desktop app.",
            x,
            y,
            w,
        );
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
        let head = self.adv_section_head("Evi\u{2019}s log", "What Evi did in Phoenix, newest first. It\u{2019}s a text file in your temp folder.", x, y, w, b1 + 8.0 + b2);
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
