//! Themes > Installed, drawn natively (see ui.rs for the widgets and how a frame works).
//!
//! Evi's InstalledThemes (src/renderer/ui/ThemesTab.tsx, src/renderer/themes.ts, src/main/themes.ts):
//! add a theme from a link, the count and the themes folder, and one row per .css file in
//! %APPDATA%\Evi\themes with its edit, delete and on/off switch. One theme is on at a time.
//!
//! Also the helpers the Quick CSS and Wallpaper tabs share (all prefixed `themes_`): a section
//! head, a switch row, a status line, a calm note, a 40-tall button and a dialog over the pane.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1;

use windows::core::w;
use windows::Win32::Graphics::DirectWrite::{IDWriteTextLayout, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE};

use crate::data;
use crate::paint::{Colour, Rect, TextStyle};
use crate::ui::{ts, Ui, SWITCH_W};

/// Largest theme Evi downloads (MAX_THEME_BYTES)
const MAX_THEME_BYTES: usize = 2 * 1024 * 1024;

/// A theme as Evi lists it: parseThemeMeta of its header
#[derive(Clone, Debug, Default)]
pub(crate) struct ThemeInfo {
    pub(crate) file: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) description: String,
    pub(crate) author: String,
}

#[derive(Clone, PartialEq)]
enum Add {
    Idle,
    Busy,
    Done(String),
    Error(String),
}

/// What a download thread hands back: Ok((file, name)) or the error to show
type AddResult = Arc<Mutex<Option<Result<(String, String), String>>>>;

pub struct State {
    themes: Vec<ThemeInfo>,
    /// Theme files the store installed (store-themes.json): their trash uninstalls, no confirm
    store_files: HashMap<String, String>,
    /// When the list was last read, and the last frame this tab drew
    loaded: Option<Instant>,
    last_frame: Option<Instant>,
    add: Add,
    add_result: AddResult,
    url_seen: String,
    /// The theme whose delete is being confirmed (kept while the dialog animates out)
    confirm: Option<ThemeInfo>,
    confirm_open: bool,
    /// The page's scroll target while a dialog is open
    frozen: Option<f32>,
    /// A delete that failed, under its row
    row_error: HashMap<String, String>,
    /// A dialog's X was clicked this frame
    dialog_x: bool,
}

impl Default for State {
    fn default() -> State {
        State {
            themes: Vec::new(),
            store_files: HashMap::new(),
            loaded: None,
            last_frame: None,
            add: Add::Idle,
            add_result: Arc::new(Mutex::new(None)),
            url_seen: String::new(),
            confirm: None,
            confirm_open: false,
            frozen: None,
            row_error: HashMap::new(),
            dialog_x: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Tone {
    Success,
    Danger,
    Muted,
    /// Quiet: something to know, not a problem
    Info,
}

// ---- parsing, as Evi does it ------------------------------------------------------------------

/// parseThemeMeta (src/shared/themes.ts): the tags of the first comment, `@name Midnight`, which may
/// share a line. A tag starts after whitespace and runs to the next tag or the line's end.
pub(crate) fn themes_meta(css: &str, file: &str) -> ThemeInfo {
    let trimmed = css.trim_start();
    let header = if let Some(rest) = trimmed.strip_prefix("/*") { rest.find("*/").map_or("", |e| &rest[..e]) } else { "" };
    let h: Vec<char> = header.chars().collect();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut tags: HashMap<String, String> = HashMap::new();
    let mut i = 0;
    while i < h.len() {
        if h[i] != '@' || (i > 0 && !h[i - 1].is_whitespace()) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < h.len() && word(h[j]) {
            j += 1;
        }
        let key: String = h[i + 1..j].iter().collect::<String>().to_lowercase();
        if key.is_empty() {
            i += 1;
            continue;
        }
        let mut lang = false;
        if j < h.len() && h[j] == ':' {
            let mut k = j + 1;
            while k < h.len() && (word(h[k]) || h[k] == '-') {
                k += 1;
            }
            lang = k > j + 1;
            j = k;
        }
        if j >= h.len() || !(h[j] == ' ' || h[j] == '\t') {
            i = j.max(i + 1);
            continue;
        }
        while j < h.len() && (h[j] == ' ' || h[j] == '\t') {
            j += 1;
        }
        // The value: up to the line's end, or a space before the next @tag and a space after it
        let start = j;
        let mut end = j;
        while end < h.len() && h[end] != '\n' && h[end] != '\r' {
            if h[end] == ' ' || h[end] == '\t' {
                let mut k = end;
                while k < h.len() && (h[k] == ' ' || h[k] == '\t') {
                    k += 1;
                }
                if k < h.len() && h[k] == '@' {
                    let mut m = k + 1;
                    while m < h.len() && (word(h[m]) || h[m] == ':' || h[m] == '-') {
                        m += 1;
                    }
                    if m > k + 1 && m < h.len() && (h[m] == ' ' || h[m] == '\t') {
                        break;
                    }
                }
            }
            end += 1;
        }
        let value: String = h[start..end].iter().collect::<String>().trim().to_string();
        if !lang && !value.is_empty() && !tags.contains_key(&key) {
            tags.insert(key, value);
        }
        i = end;
    }
    let tag = |k: &str| tags.get(k).cloned().unwrap_or_default();
    let name = tags.get("name").cloned().unwrap_or_else(|| strip_css(file).to_string());
    ThemeInfo { file: file.to_string(), name, version: tag("version"), description: tag("description"), author: tag("author") }
}

fn strip_css(file: &str) -> &str {
    if is_theme_file(file) {
        &file[..file.len() - 4]
    } else {
        file
    }
}

fn is_theme_file(file: &str) -> bool {
    // `get`: four bytes from the end can be inside a letter (a Chinese or Korean name)
    file.len().checked_sub(4).and_then(|at| file.get(at..)).is_some_and(|end| end.eq_ignore_ascii_case(".css"))
}

/// isPlainThemeFileName: no folders, no "..", no hidden files, ends in .css
fn plain_theme_file(file: &str) -> bool {
    is_theme_file(file)
        && file.len() > 4
        && !file.chars().any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || (c as u32) < 0x20)
        && !file.starts_with('.')
        && !file.contains("..")
        && file == file.trim()
}

/// The store's own record of the themes it installed: file -> id, for files still there
fn store_themes(dir: &Path) -> HashMap<String, String> {
    let id_ok = |id: &str| {
        let b = id.as_bytes();
        let ok = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
        !b.is_empty() && b.len() <= 64 && ok(&b[0]) && ok(&b[b.len() - 1]) && b.iter().all(|c| ok(c) || *c == b'-')
    };
    let record: Value = std::fs::read_to_string(dir.join("store-themes.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
    let mut out = HashMap::new();
    if let Some(map) = record.as_object() {
        for (id, t) in map {
            let file = t.get("file").and_then(|f| f.as_str()).unwrap_or("");
            if id_ok(id) && t.get("version").is_some_and(|v| v.is_string()) && file == format!("{id}.css") && dir.join("themes").join(file).exists() {
                out.insert(file.to_string(), id.clone());
            }
        }
    }
    out
}

/// whyNotCss: why a downloaded body isn't a usable theme
fn why_not_css(text: &str, content_type: &str) -> Option<String> {
    let ty = content_type.split(';').next().unwrap_or("").trim().to_lowercase();
    if ["html", "json", "javascript", "image", "video", "audio", "octet-stream", "zip"].iter().any(|k| ty.contains(k)) {
        return Some(format!("The server sent {ty}, not CSS"));
    }
    if text.contains('\0') {
        return Some("That file is binary, not CSS".into());
    }
    if text.trim_start().starts_with('<') {
        return Some("That link points to a web page, not a CSS file. For GitHub, use the Raw link".into());
    }
    if !text.contains(['{', '}']) && !text.contains("@import") {
        return Some("That file doesn't contain any CSS rules".into());
    }
    None
}

/// A link split the way `new URL()` would accept it: (scheme, host, path)
fn parse_url(input: &str) -> Option<(String, String, String)> {
    let s = input.trim();
    let (scheme, rest) = s.split_once("://")?;
    if scheme.is_empty() || !scheme.chars().next()?.is_ascii_alphabetic() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit('@').next().unwrap_or("").split(':').next().unwrap_or("").to_lowercase();
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    let tail = &rest[end..];
    let path = tail.split(['?', '#']).next().unwrap_or("");
    Some((scheme.to_lowercase(), host, if path.is_empty() { "/".into() } else { path.to_string() }))
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// themeFileName: a safe file name from the link's last segment, or the theme's name, or the host
fn theme_file_name(host: &str, path: &str, meta_name: Option<&str>) -> String {
    let segment = path.rsplit('/').next().unwrap_or("");
    let last = percent_decode(segment).unwrap_or_else(|| segment.to_string());
    let base = if is_theme_file(&last) { strip_css(&last).to_string() } else { meta_name.filter(|n| !n.is_empty()).unwrap_or(host).to_string() };
    let mut safe = String::new();
    let mut in_bad = false;
    for c in base.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' {
            safe.push(c);
            in_bad = false;
        } else if !in_bad {
            safe.push('-');
            in_bad = true;
        }
    }
    while safe.contains("..") {
        safe = safe.replace("..", ".");
    }
    let safe: String = safe.chars().take(80).collect();
    let safe = safe.trim_matches(['-', '.']);
    format!("{}.css", if safe.is_empty() { "theme" } else { safe })
}

/// pickFile: a free name, unless the same theme is already there
fn pick_file(themes: &Path, wanted: &str, css: &str) -> String {
    let base = strip_css(wanted).to_string();
    for i in 1.. {
        let file = if i == 1 { wanted.to_string() } else { format!("{base}-{i}.css") };
        let p = themes.join(&file);
        if !p.exists() || std::fs::read_to_string(&p).is_ok_and(|c| c == css) {
            return file;
        }
    }
    unreachable!()
}

/// addThemeFromUrl, on its own thread: download (https only, 2 MB at most), check, write
fn download_theme(url: String) -> Result<(String, String), String> {
    let Some((scheme, host, path)) = parse_url(&url) else { return Err("That isn't a valid URL".into()) };
    if scheme != "https" {
        return Err("Only https:// links are allowed".into());
    }
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).user_agent("Evi-Phoenix").build();
    let resp = match agent.get(url.trim()).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => return Err(format!("The server answered {}", format!("{code} {}", r.status_text()).trim())),
        Err(ureq::Error::Transport(t)) => {
            let msg = t.to_string();
            if msg.to_lowercase().contains("redirect") && msg.contains("http:") {
                return Err("The link redirected away from https".into());
            }
            return Err(format!("Couldn't download it: {msg}"));
        }
    };
    if !resp.get_url().starts_with("https://") {
        return Err("The link redirected away from https".into());
    }
    let too_large = || "That file is larger than 2 MB".to_string();
    if resp.header("content-length").and_then(|v| v.trim().parse::<usize>().ok()).is_some_and(|n| n > MAX_THEME_BYTES) {
        return Err(too_large());
    }
    let content_type = resp.header("content-type").unwrap_or("").to_string();
    let mut body = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(resp.into_reader(), MAX_THEME_BYTES as u64 + 1), &mut body).map_err(|_| "The download was interrupted".to_string())?;
    if body.len() > MAX_THEME_BYTES {
        return Err(too_large());
    }
    let css = String::from_utf8(body).map_err(|_| "That file isn't text".to_string())?;
    if let Some(problem) = why_not_css(&css, &content_type) {
        return Err(problem);
    }
    let meta = themes_meta(&css, "");
    let has_name = !meta.name.is_empty();
    let wanted = theme_file_name(&host, &path, has_name.then_some(meta.name.as_str()));
    let dir = data::dir().join("themes");
    let _ = std::fs::create_dir_all(&dir);
    let file = pick_file(&dir, &wanted, &css);
    std::fs::write(dir.join(&file), &css).map_err(|e| e.to_string())?;
    crate::log(&format!("pages: added theme {file} from {}", url.trim()));
    let name = if has_name { meta.name } else { strip_css(&file).to_string() };
    Ok((file, name))
}

impl Ui {
    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_themes_installed(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let now = Instant::now();
        // Opened again (or after a while): what's on disk now, Evi on Discord may have changed it
        let stale = self.tabs.themes.last_frame.map_or(true, |t| now.duration_since(t) > Duration::from_millis(1500));
        self.tabs.themes.last_frame = Some(now);
        if stale || self.tabs.themes.loaded.is_none() {
            self.themes_load();
        }
        self.themes_take_add_result();

        // A dialog takes the mouse and the wheel from the page under it
        let dialog = self.tabs.themes.confirm.is_some();
        let page_mouse = self.mouse;
        if dialog {
            self.mouse = None;
            self.themes_freeze_scroll("themes/installed", true);
        } else {
            self.themes_freeze_scroll("themes/installed", false);
        }

        let mut y = y;
        // Add from URL: the link and the button, then a line for what happened
        let bw = self.themes_button_md_w("Add from URL", Some("link"));
        let field = Rect::new(x, y, w - 8.0 - bw, 40.0);
        self.field("theme-url", "https://example.com/theme.css", field, None);
        let url = self.text.get("theme-url").cloned().unwrap_or_default();
        if url != self.tabs.themes.url_seen {
            self.tabs.themes.url_seen = url.clone();
            if matches!(self.tabs.themes.add, Add::Error(_)) {
                self.tabs.themes.add = Add::Idle;
            }
        }
        let enter = self.focus.as_deref() == Some("theme-url") && self.input.chars.contains(&'\r');
        let busy = self.tabs.themes.add == Add::Busy;
        if self.themes_button_md("theme-add", "Add from URL", Some("link"), x + w - bw, y, true, busy) || (enter && !busy) {
            self.themes_add_from_url(&url);
        }
        y += 40.0 + 8.0;
        match self.tabs.themes.add.clone() {
            Add::Busy => {
                self.themes_status(Tone::Muted, "Downloading\u{2026}", x, y, w);
            }
            Add::Done(name) => {
                self.themes_status(Tone::Success, &format!("Added and turned on {name}"), x, y, w);
            }
            Add::Error(e) => {
                self.themes_status(Tone::Danger, &e, x, y, w);
            }
            Add::Idle => {}
        }
        // The status line keeps its place, so the list doesn't jump
        y += 18.0 + 24.0;

        // The count, and the folder
        let themes = self.tabs.themes.themes.clone();
        let enabled = themes.iter().filter(|t| self.data.theme_enabled(&t.file)).count();
        let count = if themes.is_empty() {
            "Installed themes".to_string()
        } else {
            format!("{} {}, {enabled} on", themes.len(), if themes.len() == 1 { "theme" } else { "themes" })
        };
        let fw = self.button_w("Open themes folder", Some("folder"));
        self.p.text(&count, x, y + 8.0, w - fw - 8.0, &ts(14.0, 500, self.c.subtle, 18.0), false);
        if self.button("theme-folder", "Open themes folder", Some("folder"), x + w - fw, y, false, false) {
            let dir = data::dir().join("themes");
            if !self.data.read_only {
                let _ = std::fs::create_dir_all(&dir);
            }
            data::open_path(&dir);
        }
        y += 34.0 + 8.0;

        if themes.is_empty() {
            let (h, _) = self.empty_state(
                "palette",
                "No themes yet",
                "Drop a .css file into your themes folder or add one from a link above. It shows up here right away.",
                None,
                x,
                y,
                w,
            );
            y += h;
        } else {
            y = self.themes_list(&themes, x, y, w);
        }

        // What a theme does on Phoenix: said once, here
        y += 16.0;
        self.icon("info", x, y + 1.0, 16.0, self.c.muted);
        let (_, nh) = self.p.text(
            "On Phoenix, a theme\u{2019}s colours apply as you switch it on: the --background, --text and other colour variables it sets. Styles for Discord\u{2019}s web pages have nothing to apply to.",
            x + 22.0,
            y,
            w - 22.0,
            &ts(14.0, 400, self.c.subtle, 18.0),
            true,
        );
        y += nh;

        self.mouse = page_mouse;
        if dialog {
            self.themes_confirm_dialog();
        }
        y
    }

    /// Reads the themes folder and the store's record (on open, and after a change)
    fn themes_load(&mut self) {
        let dir = data::dir();
        let mut list = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir.join("themes")) {
            for e in entries.flatten() {
                let f = e.file_name().to_string_lossy().into_owned();
                if !is_theme_file(&f) || !e.path().is_file() {
                    continue;
                }
                if let Ok(css) = std::fs::read_to_string(e.path()) {
                    list.push(themes_meta(&css, &f));
                }
            }
        }
        list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let st = &mut self.tabs.themes;
        st.themes = list;
        st.store_files = store_themes(&dir);
        st.loaded = Some(Instant::now());
    }

    /// After a change on disk: this tab's list, and Evi's data for every other tab
    pub(crate) fn themes_reload_data(&mut self) {
        let ro = self.data.read_only;
        let settings = self.data.settings.clone();
        self.data = data::Data::load();
        self.data.read_only = ro;
        if ro {
            // A preview keeps what it changed in memory
            self.data.settings = settings;
        }
        self.themes_load();
    }

    /// Themes.setEnabled: one theme at a time, turning one on turns the others off
    fn themes_set_enabled(&mut self, file: &str, on: bool) {
        if on {
            let others: Vec<String> = self.data.settings.get("enabledThemes").and_then(|v| v.as_array()).map_or(Vec::new(), |a| {
                a.iter().filter_map(|v| v.as_str().map(String::from)).filter(|f| f != file).collect()
            });
            for f in others {
                self.data.set_theme(&f, false);
            }
        }
        self.data.set_theme(file, on);
        self.data.save();
    }

    fn themes_add_from_url(&mut self, url: &str) {
        if self.tabs.themes.add == Add::Busy {
            return;
        }
        if url.trim().is_empty() {
            self.tabs.themes.add = Add::Error("Paste a link to a .css file first".into());
            return;
        }
        match parse_url(url) {
            None => {
                self.tabs.themes.add = Add::Error("That isn't a valid URL".into());
                return;
            }
            Some((scheme, _, _)) if scheme != "https" => {
                self.tabs.themes.add = Add::Error("Only https:// links are allowed".into());
                return;
            }
            _ => {}
        }
        self.tabs.themes.add = Add::Busy;
        if self.data.read_only {
            // Previews never write the themes folder
            return;
        }
        let slot = self.tabs.themes.add_result.clone();
        let url = url.to_string();
        std::thread::spawn(move || {
            let r = download_theme(url);
            *slot.lock().unwrap() = Some(r);
            crate::render::wake();
        });
    }

    fn themes_take_add_result(&mut self) {
        let Some(r) = self.tabs.themes.add_result.lock().unwrap().take() else { return };
        match r {
            Ok((file, name)) => {
                self.themes_reload_data();
                self.themes_set_enabled(&file, true);
                self.text.insert("theme-url".into(), String::new());
                self.tabs.themes.url_seen.clear();
                self.tabs.themes.add = Add::Done(name);
            }
            Err(e) => self.tabs.themes.add = Add::Error(e),
        }
    }

    /// Evi's List of ThemeRows; returns the bottom
    fn themes_list(&mut self, themes: &[ThemeInfo], x: f32, y: f32, w: f32) -> f32 {
        let iw = w - 32.0;
        let controls = 32.0 + 12.0 + 32.0 + 12.0 + SWITCH_W;
        let tw = iw - controls - 16.0;
        let desc_s = ts(14.0, 400, self.c.subtle, 18.0);
        // Each row's height first: the group's border goes around all of them
        let mut heights = Vec::with_capacity(themes.len());
        for t in themes {
            let mut th = 20.0 + 2.0 + 16.0;
            if !t.description.is_empty() {
                th += self.p.layout(&t.description, &desc_s, tw.min(560.0), true).2 + 2.0;
            }
            let mut h = 12.0 + th.max(32.0) + 12.0;
            if self.tabs.themes.row_error.contains_key(&t.file) {
                h += 10.0 + 16.0;
            }
            heights.push(h);
        }
        let total: f32 = heights.iter().sum::<f32>() + (themes.len().saturating_sub(1)) as f32 + 2.0;
        let group = Rect::new(x, y, w, total);
        self.p.fill(group, 12.0, self.c.group);
        self.p.stroke(group, 12.0, 1.0, self.c.border_group);
        let mut ry = y + 1.0;
        for (i, t) in themes.iter().enumerate() {
            let h = heights[i];
            if i > 0 {
                self.p.fill(Rect::new(x + 1.0, ry, w - 2.0, 1.0), 0.0, self.c.divider);
                ry += 1.0;
            }
            let r = Rect::new(x, ry, w, h);
            if r.bottom() >= self.view.y && r.y <= self.view.bottom() {
                self.themes_row(t, r, tw);
            }
            ry += h;
        }
        y + total
    }

    fn themes_row(&mut self, t: &ThemeInfo, r: Rect, tw: f32) {
        let ix = r.x + 16.0;
        let iw = r.w - 32.0;
        let on = self.data.theme_enabled(&t.file);
        let store = self.tabs.themes.store_files.contains_key(&t.file);
        let error = self.tabs.themes.row_error.get(&t.file).cloned();
        let head_h = r.h - 24.0 - if error.is_some() { 26.0 } else { 0.0 };
        let desc_s = ts(14.0, 400, self.c.subtle, 18.0);
        let desc_h = if t.description.is_empty() { 0.0 } else { self.p.layout(&t.description, &desc_s, tw.min(560.0), true).2 };
        let text_h = 20.0 + 2.0 + 16.0 + if desc_h > 0.0 { desc_h + 2.0 } else { 0.0 };
        let mut ty = r.y + 12.0 + (head_h - text_h).max(0.0) / 2.0;

        // Title line: name, version, store badge
        let name_s = ts(16.0, 600, self.c.strong, 20.0);
        let ver = if t.version.is_empty() { String::new() } else { format!("v{}", t.version) };
        let ver_s = ts(12.0, 500, self.c.muted, 16.0);
        let ver_w = if ver.is_empty() { 0.0 } else { self.p.measure(&ver, &ver_s).ceil() + 8.0 };
        let badge_w = if store { self.p.measure("STORE", &ts(11.0, 600, self.c.default, 16.0)).ceil() + 14.0 + 8.0 } else { 0.0 };
        let (nw, _) = self.p.text(&t.name, ix, ty, (tw - ver_w - badge_w).max(40.0), &name_s, false);
        let mut bx = ix + nw + 8.0;
        if !ver.is_empty() {
            self.p.text(&ver, bx, ty + 2.0, ver_w, &ver_s, false);
            bx += ver_w;
        }
        if store {
            self.badge("Store", bx, ty + 2.0, false);
        }
        ty += 20.0 + 2.0;
        if desc_h > 0.0 {
            self.p.text(&t.description, ix, ty, tw.min(560.0), &desc_s, true);
            ty += desc_h + 2.0;
        }
        // Meta: the author and the file
        let meta_s = ts(12.0, 400, self.c.muted, 16.0);
        let mut mx = ix;
        if !t.author.is_empty() {
            let (aw, _) = self.p.text(&format!("By {}", t.author), mx, ty, tw, &meta_s, false);
            mx += aw + 12.0;
        }
        self.themes_mono_text(&t.file, mx, ty, (ix + tw - mx).max(40.0), &ts(12.0, 400, self.c.muted, 16.0).mono());

        // Controls: edit, delete, the switch
        let cy = r.y + 12.0 + head_h / 2.0;
        let sx = ix + iw - SWITCH_W;
        if self.switch(&format!("th:{}", t.file), on, sx, cy - 12.0) {
            self.themes_set_enabled(&t.file, !on);
        }
        let trash_x = sx - 12.0 - 32.0;
        if self.icon_button(&format!("th:{}:rm", t.file), "trash", trash_x, cy - 16.0) {
            if store {
                self.themes_uninstall_store(&t.file);
            } else {
                self.tabs.themes.confirm = Some(t.clone());
                self.tabs.themes.confirm_open = true;
                self.focus = None;
            }
        }
        if self.icon_button(&format!("th:{}:edit", t.file), "pencil", trash_x - 12.0 - 32.0, cy - 16.0) {
            self.editor_start_from(&t.file);
            self.tab.insert("themes", 2);
            self.focus = None;
            crate::render::wake();
        }
        if let Some(e) = error {
            self.themes_status(Tone::Danger, &e, ix, r.bottom() - 12.0 - 16.0, iw);
        }
    }

    /// Store.uninstallTheme: the file and its record go, and it's turned off
    fn themes_uninstall_store(&mut self, file: &str) {
        if self.data.read_only {
            return;
        }
        let dir = data::dir();
        let Some(id) = self.tabs.themes.store_files.get(file).cloned() else { return };
        let _ = std::fs::remove_file(dir.join("themes").join(file));
        let record_path = dir.join("store-themes.json");
        let mut record: Value = std::fs::read_to_string(&record_path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
        if let Some(map) = record.as_object_mut() {
            map.remove(&id);
            // Evi writes it with 4 spaces: serde's 2, doubled (JSON strings hold no raw newlines)
            let text = serde_json::to_string_pretty(&record).unwrap_or_default();
            let text: String = text
                .lines()
                .map(|l| {
                    let n = l.len() - l.trim_start_matches(' ').len();
                    format!("{}{}\n", " ".repeat(n * 2), &l[n..])
                })
                .collect();
            let tmp = record_path.with_extension("json.tmp");
            if std::fs::write(&tmp, text.trim_end()).is_ok() {
                let _ = std::fs::rename(&tmp, &record_path);
            }
        }
        crate::log(&format!("pages: uninstalled store theme {id}"));
        if self.data.theme_enabled(file) {
            self.themes_set_enabled(file, false);
        }
        self.themes_reload_data();
    }

    /// deleteTheme: one plain .css file, not the store's
    fn themes_delete(&mut self, file: &str) -> Result<(), String> {
        if !plain_theme_file(file) {
            return Err("That isn't a theme file name".into());
        }
        let path = data::dir().join("themes").join(file);
        match std::fs::metadata(&path) {
            Ok(m) if !m.is_file() => return Err("That isn't a theme file".into()),
            Err(_) => return Err("That theme is already gone".into()),
            _ => {}
        }
        if store_themes(&data::dir()).contains_key(file) {
            return Err("That theme belongs to the store, uninstall it there".into());
        }
        if self.data.read_only {
            return Ok(());
        }
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
        crate::log(&format!("pages: deleted theme {file}"));
        Ok(())
    }

    fn themes_confirm_dialog(&mut self) {
        let Some(t) = self.tabs.themes.confirm.clone() else { return };
        let open = self.tabs.themes.confirm_open;
        let body = format!("This deletes {} from your themes folder. You can\u{2019}t undo it.", t.file);
        let inner = 560.0_f32.min(self.view.w - 48.0) - 48.0;
        let bh = self.p.layout(&body, &ts(14.0, 400, self.c.subtle, 18.0), inner, true).2;
        let Some((card, bx, by)) = self.themes_dialog_begin("theme-delete", open, 560.0, bh + 8.0 + 34.0, &format!("Delete {}?", t.name)) else {
            self.tabs.themes.confirm = None;
            return;
        };
        self.p.text(&body, bx, by, inner, &ts(14.0, 400, self.c.subtle, 18.0), true);
        let fy = by + bh + 8.0;
        let dw = self.button_w("Delete theme", None);
        let mut close = false;
        if self.danger_button("theme-delete-confirm", "Delete theme", bx, fy) {
            close = true;
            match self.themes_delete(&t.file) {
                Ok(()) => {
                    self.tabs.themes.row_error.remove(&t.file);
                    self.themes_set_enabled(&t.file, false);
                    if !self.data.read_only {
                        self.themes_reload_data();
                    }
                }
                Err(e) => {
                    self.tabs.themes.row_error.insert(t.file.clone(), e);
                }
            }
        }
        if self.button("theme-delete-cancel", "Cancel", None, bx + dw + 8.0, fy, false, false) {
            close = true;
        }
        if self.themes_dialog_end(card) || close {
            self.tabs.themes.confirm_open = false;
        }
    }

    // ---- shared by the Themes page's tabs --------------------------------------------------

    /// Text in Discord's code font. paint.rs asks DirectWrite for "gg mono", but the face Phoenix
    /// embeds (PostScript ggmono-Normal) calls its family "gg sans mono": the layout is switched to it.
    pub(crate) fn themes_mono_layout(&self, text: &str, s: &TextStyle, max_w: f32, max_h: f32, wrap: bool) -> (IDWriteTextLayout, f32, f32) {
        let (layout, _, _) = self.p.layout_box(text, s, max_w, max_h, wrap);
        unsafe {
            let n = text.encode_utf16().count() as u32;
            let _ = layout.SetFontFamilyName(w!("gg sans mono"), DWRITE_TEXT_RANGE { startPosition: 0, length: n.max(1) });
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            (layout, m.widthIncludingTrailingWhitespace.min(max_w), m.height.min(max_h))
        }
    }

    /// One line of text in the code font; returns (width, height)
    pub(crate) fn themes_mono_text(&self, text: &str, x: f32, y: f32, max_w: f32, s: &TextStyle) -> (f32, f32) {
        let (layout, w, h) = self.themes_mono_layout(text, s, max_w, 10_000.0, false);
        self.p.draw_layout(&layout, x, y, s.colour);
        (w, h)
    }

    /// While a dialog is open the page doesn't scroll under it: the wheel's change is undone
    pub(crate) fn themes_freeze_scroll(&mut self, key: &str, freeze: bool) {
        let frozen = match key {
            "themes/installed" => &mut self.tabs.themes.frozen,
            _ => &mut self.tabs.wallpaper.frozen,
        };
        if !freeze {
            *frozen = None;
            return;
        }
        if let Some(s) = self.scroll.get_mut(key) {
            match *frozen {
                Some(t) => s.1 = t,
                None => *frozen = Some(s.1),
            }
        }
    }

    /// Evi's Status: an icon in the tone's colour and 12px words
    pub(crate) fn themes_status(&self, tone: Tone, text: &str, x: f32, y: f32, w: f32) -> f32 {
        let (icon, colour) = match tone {
            Tone::Success => ("circleCheck", self.c.positive),
            Tone::Danger => ("circleError", self.c.critical),
            Tone::Muted => ("clock", self.c.subtle),
            Tone::Info => ("info", self.c.subtle),
        };
        self.icon(icon, x, y + 1.0, 14.0, colour);
        let (tw, _) = self.p.text(text, x + 18.0, y, w - 18.0, &ts(12.0, 500, colour, 16.0), false);
        18.0 + tw
    }

    /// A Section's head: the title (heading-xl), its description, and an action at the right end
    /// (aligned to the bottom). Returns (height, action clicked).
    pub(crate) fn themes_section_head(&mut self, title: &str, description: &str, action: Option<(&str, &str, &str, bool)>, x: f32, y: f32, w: f32) -> (f32, bool) {
        let aw = action.map_or(0.0, |(_, label, icon, _)| self.button_w(label, if icon.is_empty() { None } else { Some(icon) }) + 16.0);
        let tw = w - aw;
        let mut h = 0.0;
        if !title.is_empty() {
            self.p.text(title, x, y, tw, &ts(24.0, 400, self.c.strong, 30.0), false);
            h += 30.0;
        }
        if !description.is_empty() {
            if h > 0.0 {
                h += 4.0;
            }
            let s = ts(14.0, 400, self.c.subtle, 18.0);
            h += self.p.text(description, x, y + h, tw.min(600.0), &s, true).1;
        }
        let mut clicked = false;
        if let Some((id, label, icon, accent)) = action {
            let icon = if icon.is_empty() { None } else { Some(icon) };
            let bw = self.button_w(label, icon);
            let by = y + (h - 34.0).max(0.0);
            clicked = self.button(id, label, icon, x + w - bw, by, accent, false);
            h = h.max(34.0);
        }
        (h, clicked)
    }

    /// Evi's SwitchRow: label and description, the switch at the right. Returns (height, clicked).
    pub(crate) fn themes_switch_row(&mut self, id: &str, label: &str, description: &str, on: bool, x: f32, y: f32, w: f32) -> (f32, bool) {
        let tw = w - SWITCH_W - 16.0;
        let mut h = self.p.text(label, x, y, tw, &ts(16.0, 500, self.c.strong, 20.0), true).1;
        if !description.is_empty() {
            h += 4.0;
            h += self.p.text(description, x, y + h, tw, &ts(14.0, 400, self.c.subtle, 18.0), true).1;
        }
        let clicked = self.switch(id, on, x + w - SWITCH_W, y + (h - 24.0) / 2.0);
        (h, clicked)
    }

    /// A calm note in a group box: an info icon and a line or two
    pub(crate) fn themes_note(&self, text: &str, x: f32, y: f32, w: f32) -> f32 {
        let s = ts(14.0, 400, self.c.default, 18.0);
        let tw = w - 32.0 - 20.0 - 12.0;
        let th = self.p.layout(text, &s, tw, true).2;
        let h = th + 24.0;
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 8.0, self.c.group);
        self.p.stroke(r, 8.0, 1.0, self.c.border_group);
        self.icon("info", x + 16.0, y + (h - 20.0) / 2.0, 20.0, self.c.subtle);
        self.p.text(text, x + 16.0 + 20.0 + 12.0, y + 12.0, tw, &s, true);
        h
    }

    pub(crate) fn themes_button_md_w(&self, label: &str, icon: Option<&str>) -> f32 {
        let text = self.p.measure(label, &ts(14.0, 500, self.c.strong, 18.0));
        28.0 + text.ceil() + icon.map_or(0.0, |_| 16.0 + 6.0)
    }

    /// Evi's Button size="md" beside a text field: 42 tall, its bottom on the field's
    pub(crate) fn themes_button_md(&mut self, id: &str, label: &str, icon: Option<&str>, x: f32, y: f32, accent: bool, disabled: bool) -> bool {
        let w = self.themes_button_md_w(label, icon);
        let r = Rect::new(x, y - 2.0, w, 42.0);
        let resp = if disabled { Default::default() } else { self.hit(r) };
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let press = self.ease(&format!("{id}:p"), resp.down as u8 as f32, 0.2);
        let s = 1.0 - 0.03 * press;
        let r2 = Rect::new(r.x + r.w * (1.0 - s) / 2.0, r.y + r.h * (1.0 - s) / 2.0, r.w * s, r.h * s);
        let alpha = if disabled { 0.5 } else { 1.0 };
        let (bg, fg) = if accent {
            (self.c.brand.mix(Colour([0.0, 0.0, 0.0, 1.0]), 1.0 - 0.1 * hover), self.c.on_accent)
        } else {
            (self.c.hover.mix(self.c.emphasis, hover), self.c.strong)
        };
        self.p.fill(r2, 8.0, bg.alpha(alpha));
        if !accent {
            self.p.stroke(r2, 8.0, 1.0, self.c.control.alpha(alpha));
        }
        let mut tx = r.x + 14.0;
        if let Some(i) = icon {
            self.icon(i, tx, r.y + 13.0, 16.0, fg.alpha(alpha));
            tx += 22.0;
        }
        self.p.text(label, tx, r.y + 12.0, w, &ts(14.0, 500, fg.alpha(alpha), 18.0), false);
        if disabled && self.mouse.is_some_and(|(mx, my)| r.contains(mx, my)) {
            self.hand = false;
        }
        resp.clicked
    }

    /// A dialog over the pane, in and out like Discord's: the backdrop fades, the dialog fades and
    /// grows from 95%. `body_h` is the body's height. Returns the card and where the body goes,
    /// or None once it has closed. Every call is followed by `themes_dialog_end`.
    pub(crate) fn themes_dialog_begin(&mut self, key: &str, open: bool, w: f32, body_h: f32, title: &str) -> Option<(Rect, f32, f32)> {
        let t = self.ease(key, open as u8 as f32, 0.2);
        if !open && t <= 0.01 {
            self.anim.remove(key);
            return None;
        }
        let view = self.view;
        self.p.fill(view, 0.0, Colour([0.0, 0.0, 0.0, 0.7 * t]));
        let w = w.min(view.w - 48.0);
        let h = 16.0 + 32.0 + 12.0 + body_h + 24.0;
        let x = (view.x + (view.w - w) / 2.0).round();
        let y = (view.y + (view.h - h) / 2.0).round().max(view.y + 24.0);
        let s = 0.95 + 0.05 * t;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        unsafe {
            self.p.ctx.SetTransform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * cx, M32: cy - s * cy });
            self.p.ctx.PushLayer(
                &D2D1_LAYER_PARAMETERS1 {
                    contentBounds: D2D_RECT_F { left: x - 1.0, top: y - 1.0, right: x + w + 1.0, bottom: y + h + 1.0 },
                    opacity: t,
                    maskTransform: Matrix3x2::identity(),
                    ..Default::default()
                },
                None,
            );
        }
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 16.0, self.c.popout);
        self.p.stroke(r, 16.0, 1.0, self.c.popout_border);
        self.p.text(title, x + 24.0, y + 16.0 + 4.0, w - 24.0 - 16.0 - 32.0 - 12.0, &ts(20.0, 600, self.c.strong, 24.0), false);
        if self.icon_button(&format!("{key}:close"), "close", x + w - 16.0 - 32.0, y + 16.0) {
            self.tabs.themes.dialog_x = true;
        }
        Some((r, x + 24.0, y + 16.0 + 32.0 + 12.0))
    }

    /// Ends the dialog begun with `themes_dialog_begin`; true when it should close (its X, Escape,
    /// or a click on the backdrop)
    pub(crate) fn themes_dialog_end(&mut self, card: Rect) -> bool {
        unsafe {
            self.p.ctx.PopLayer();
            self.p.ctx.SetTransform(&Matrix3x2::identity());
        }
        let mut close = std::mem::take(&mut self.tabs.themes.dialog_x);
        if self.input.chars.contains(&'\u{1b}') {
            close = true;
        }
        let outside = |p: (f32, f32)| !card.contains(p.0, p.1);
        if self.released && !self.clicked_any && outside(self.press_at) && self.mouse.is_some_and(outside) && self.view.contains(self.press_at.0, self.press_at.1) {
            close = true;
            self.clicked_any = true;
        }
        close
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_in_any_language() {
        // Four bytes from the end is inside a letter of the first three
        for name in ["\u{65b0}\u{5efa}\u{6587}\u{4ef6}\u{5939}", "\u{c0c8} \u{d3f4}\u{b354}", "a\u{1f319}\u{fe0f}", "\u{1f319}", "\u{e9}", "css", "", "x.txt"] {
            assert!(!is_theme_file(name), "{name}");
            assert_eq!(strip_css(name), name);
        }
        for (name, bare) in [("\u{65b0}\u{5efa}.css", "\u{65b0}\u{5efa}"), ("\u{d14c}\u{b9c8}.CSS", "\u{d14c}\u{b9c8}"), ("\u{1f319}.css", "\u{1f319}"), (".css", "")] {
            assert!(is_theme_file(name), "{name}");
            assert_eq!(strip_css(name), bare);
        }
        assert_eq!(themes_meta("body{}", "\u{591c}\u{95f4}.css").name, "\u{591c}\u{95f4}");
        assert!(plain_theme_file("\u{591c}\u{95f4}.css") && !plain_theme_file("\u{591c}\u{95f4}"));
    }

    #[test]
    fn meta_like_evi() {
        let t = themes_meta("/**\n * @name Midnight\n * @description True black\n * @author Evi\n * @version 1.1.2\n */\n", "midnight.css");
        assert_eq!((t.name.as_str(), t.version.as_str(), t.author.as_str()), ("Midnight", "1.1.2", "Evi"));
        let t = themes_meta("/* @name A theme @author me @version 2 */", "x.css");
        assert_eq!((t.name.as_str(), t.author.as_str(), t.version.as_str()), ("A theme", "me", "2"));
        let t = themes_meta("/* mail a@b.c */ body{}", "plain.CSS");
        assert_eq!(t.name, "plain");
        let t = themes_meta("/* @name:de Mitternacht\n @name Midnight */", "m.css");
        assert_eq!(t.name, "Midnight");
    }

    #[test]
    fn file_names_like_evi() {
        assert_eq!(theme_file_name("x.com", "/a/My%20Theme.css", None), "My-Theme.css");
        assert_eq!(theme_file_name("x.com", "/raw", Some("Cool")), "Cool.css");
        assert_eq!(theme_file_name("example.com", "/", None), "example.com.css");
        assert_eq!(theme_file_name("x.com", "/..%2E.css", None), "theme.css");
        assert!(parse_url("example.com/x.css").is_none());
        assert_eq!(parse_url("http://a.b/c.css").unwrap().0, "http");
        assert!(why_not_css("<html>", "").is_some());
        assert!(why_not_css("a{b:c}", "text/css").is_none());
        assert!(plain_theme_file("a.css") && !plain_theme_file("../a.css") && !plain_theme_file(".a.css"));
    }

    /// Downloads for real into a scratch data folder: `cargo test -- --ignored live_download`
    #[test]
    #[ignore]
    fn live_download() {
        let dir = std::env::temp_dir().join("evi-theme-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("APPDATA", &dir);
        let (file, name) = download_theme("https://cdn.jsdelivr.net/npm/normalize.css@8.0.1/normalize.css".into()).unwrap();
        assert_eq!((file.as_str(), name.as_str()), ("normalize.css", "normalize"));
        assert!(dir.join("Evi/themes/normalize.css").exists());
        // The same file again is the same name; a page is refused
        assert_eq!(download_theme("https://cdn.jsdelivr.net/npm/normalize.css@8.0.1/normalize.css".into()).unwrap().0, "normalize.css");
        let e = download_theme("https://example.com/".into()).unwrap_err();
        assert!(e.contains("text/html"), "{e}");
        let e = download_theme("https://example.com/nope-404.css".into()).unwrap_err();
        assert!(e.starts_with("The server answered 404"), "{e}");
    }
}
