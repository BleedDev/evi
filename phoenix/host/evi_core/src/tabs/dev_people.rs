//! The Developers page's People tab (developers/People.tsx) and its dialogs: one person
//! (PersonDialog.tsx: badges, supporter time, their plugins, bans) and the badges evi.rest gives
//! (BadgesDialog.tsx: make, rename, give an icon, delete).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows::Foundation::Numerics::Matrix3x2;

use crate::paint::Rect;
use crate::tabs::developer::{date, get, json_body, list, n, reload, s, send, take, user_name, Action, Ask, Bit, Body, Confirm, Picked, BADGES};
use crate::tabs::store::time_ago;
use crate::ui::{ts, Ui};

const PAGE_SIZE: usize = 25;
/// Ban lengths in days, "For good" last (PersonDialog DURATIONS)
const DURATIONS: [Option<u32>; 4] = [Some(1), Some(7), Some(30), None];
/// The "badge being made" in State.editing (a badge id can't start with "+")
const NEW: &str = "+new";

/// A badge evi.rest can give (devAdmin.ts AdminBadge)
#[derive(Clone)]
pub(crate) struct Badge {
    id: String,
    name: String,
    description: String,
    icon: String,
    holders: f64,
    supporter: bool,
    automatic: bool,
}

fn catalogue(v: Option<&Value>) -> Vec<Badge> {
    let Some(v) = v else { return Vec::new() };
    list(v, "badges")
        .into_iter()
        .filter(|b| b.get("id").is_some_and(Value::is_string))
        .map(|b| {
            let icon = s(b, "icon");
            let icon_ok = icon.starts_with("https://") || icon.starts_with("http://localhost") || icon.starts_with("http://127.0.0.1") || icon.starts_with("data:image/");
            Badge {
                id: s(b, "id"),
                name: Some(s(b, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| s(b, "id")),
                description: s(b, "description"),
                icon: if icon_ok { icon } else { String::new() },
                holders: n(b, "holders"),
                supporter: b.get("supporter").and_then(Value::as_bool) == Some(true),
                automatic: b.get("automatic").and_then(Value::as_bool) == Some(true),
            }
        })
        .collect()
}

/// components.tsx discordAvatarUrl
fn avatar_url(id: &str, avatar: &str, size: u32) -> String {
    if avatar.is_empty() {
        let n = id.parse::<u64>().map_or(0, |i| (i >> 22) % 6);
        format!("https://cdn.discordapp.com/embed/avatars/{n}.png")
    } else {
        format!("https://cdn.discordapp.com/avatars/{id}/{avatar}.png?size={size}")
    }
}

/// encodeURIComponent
fn encode(q: &str) -> String {
    q.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

pub(crate) fn people_path(page: usize, q: &str) -> String {
    let q = if q.is_empty() { String::new() } else { format!("&q={}", encode(q)) };
    format!("/admin/people?page={}&size={PAGE_SIZE}{q}", page + 1)
}

/// An image file's type, by its first bytes (what evi.rest takes for a badge icon)
fn image_kind(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF8") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn plural(count: f64, one: &str, many: &str) -> String {
    if count == 1.0 {
        one.replace("{count}", "1")
    } else {
        many.replace("{count}", &crate::tabs::developer::count(count))
    }
}

fn duration_label(d: Option<u32>) -> String {
    match d {
        Some(1) => "1 day".into(),
        Some(n) => format!("{n} days"),
        None => "For good".into(),
    }
}

/// The Windows file dialog for a badge icon, on its own thread
fn pick_image(owner: isize) -> Result<Option<std::path::PathBuf>, String> {
    use windows::core::{w, PWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let e = |e: windows::core::Error| e.message();
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(e)?;
        let _ = dialog.SetTitle(w!("Choose an image"));
        let spec = [COMDLG_FILTERSPEC { pszName: w!("Images"), pszSpec: w!("*.png;*.jpg;*.jpeg;*.gif;*.webp") }];
        let _ = dialog.SetFileTypes(&spec);
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);
        let _held = crate::uia::Dialog::open();
        if let Err(err) = dialog.Show(HWND(owner as *mut _)) {
            if err.code().0 as u32 == 0x8007_04C7 {
                return Ok(None);
            }
            return Err(err.message());
        }
        let item = dialog.GetResult().map_err(e)?;
        let name: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(e)?;
        let path = name.to_string().map_err(|e| e.to_string())?;
        CoTaskMemFree(Some(name.0 as *const _));
        Ok(Some(std::path::PathBuf::from(path)))
    }
}

impl Ui {
    // ---- People ---------------------------------------------------------------------------------

    pub(crate) fn dev_people(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        // The search waits for typing to pause (250 ms), then starts from the first page
        let typed = self.text.get("dev:people-search").cloned().unwrap_or_default();
        let d = &mut self.tabs.developer;
        if d.people_typed.as_ref().map_or(typed.trim() != d.people_q, |(t, _)| *t != typed) {
            d.people_typed = Some((typed.clone(), Instant::now()));
        }
        if let Some((t, at)) = d.people_typed.clone() {
            if at.elapsed() >= Duration::from_millis(250) || preview {
                if t.trim() != d.people_q {
                    d.people_q = t.trim().to_string();
                    d.people_page = 0;
                }
            } else {
                self.animating = true;
            }
        }
        let path = people_path(self.tabs.developer.people_page, &self.tabs.developer.people_q.clone());
        self.tabs.developer.people_path = path.clone();
        if self.dev_opened("people") {
            reload(&path);
            reload(BADGES);
        }
        let people = get(&path, preview);
        let badges = catalogue(get(BADGES, preview).value.as_deref());
        let total = people.value.as_ref().map(|v| n(v, "total"));
        let desc = total.map_or("Everyone who logged in to evi.rest, latest first.".to_string(), |t| plural(t, "{count} person", "{count} people"));

        // The head: search and Manage badges at its end
        let sw = 240.0_f32.min(w / 3.0);
        let bw = self.button_w("Manage badges", Some("star"));
        let ((ax, ay), bottom) = self.dev_head("People", &desc, x, y, w, sw + 8.0 + bw, 40.0);
        self.search("dev:people-search", "Search by name or Discord ID", Rect::new(ax, ay, sw, 40.0));
        if self.button("dev-manage-badges", "Manage badges", Some("star"), ax + sw + 8.0, ay + 3.0, false, false) {
            self.dev_open(Ask::Badges);
        }
        let mut y = bottom + 20.0;
        if let Some(e) = people.error.clone() {
            let (h, retry) = self.dev_load_error("dev-people-retry", &e, x, y, w);
            if retry {
                reload(&path);
            }
            y += h + 20.0;
        }
        let Some(v) = people.value.clone() else {
            return if people.error.is_some() { y - 20.0 } else { self.dev_loading("clock", x, y, w) };
        };
        let rows: Vec<Value> = list(&v, "people").into_iter().filter(|p| p.get("user").and_then(|u| u.get("id")).is_some_and(Value::is_string)).cloned().collect();
        if rows.is_empty() {
            y += self.empty_state("search", "Nothing matches", "Try another name, or a Discord ID.", None, x, y, w).0;
        }
        let icons: HashMap<String, Badge> = badges.into_iter().map(|b| (b.id.clone(), b)).collect();
        let mut open = None;
        let r = Rect::new(x, y, w, 0.0);
        y = self.dev_list(&rows, r.x, r.y, r.w, 12.0, |ui, p, x, y, w, at| {
            let u = &p["user"];
            let id = s(u, "id");
            let name = user_name(u);
            let username = s(u, "username");
            let mut names = vec![Bit::Text(name.clone(), ts(16.0, 600, ui.c.strong, 20.0))];
            if !username.is_empty() && username != name {
                names.push(Bit::Text(format!("@{username}"), ts(14.0, 400, ui.c.muted, 18.0)));
            }
            let shown: Vec<String> = p.get("badges").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter_map(|b| icons.get(b)).filter(|b| !b.icon.is_empty()).map(|b| b.icon.clone()).collect()).unwrap_or_default();
            if !shown.is_empty() {
                names.push(Bit::Icons(shown, 18.0));
            }
            if p.get("admin").and_then(Value::as_bool) == Some(true) {
                names.push(Bit::Badge("Developer".into(), false));
            }
            if p.get("banned").is_some_and(Value::is_object) {
                names.push(Bit::Badge("Banned".into(), true));
            }
            let mut meta = Vec::new();
            if n(p, "lastLogin") > 0.0 {
                meta.push(format!("Last logged in {}", time_ago(n(p, "lastLogin"))));
            }
            meta.push(if n(p, "installs") > 0.0 { plural(n(p, "installs"), "{count} Evi linked", "{count} Evis linked") } else { "No Evi linked".into() });
            let lines = [(meta.join(" \u{b7} "), ts(12.0, 400, ui.c.muted, 16.0))];
            let tx = x + 36.0 + 12.0;
            let tw = w - 48.0 - 16.0 - 12.0;
            let th = ui.dev_lines(&names, &lines, tx, 0.0, tw, false);
            let h = th.max(36.0);
            if let Some(row) = at {
                let resp = ui.hit(row);
                let hover = ui.ease(&format!("dev-person:{id}:h"), resp.hover as u8 as f32, 0.15);
                if hover > 0.0 {
                    ui.p.fill(Rect::new(row.x + 1.0, row.y, row.w - 2.0, row.h), 0.0, ui.c.hover.alpha(hover));
                }
                ui.general_avatar(&avatar_url(&id, &s(u, "avatar"), 64), x, y + (h - 36.0) / 2.0, 36.0);
                ui.dev_lines(&names, &lines, tx, y + (h - th) / 2.0, tw, true);
                ui.icon("chevronRight", x + w - 16.0, y + (h - 16.0) / 2.0, 16.0, ui.c.muted.mix(ui.c.default, hover));
                if resp.clicked {
                    open = Some(p.clone());
                }
            }
            h
        });
        if let Some(p) = open {
            self.dev_open(Ask::Person(p));
        }
        let pages = total.map_or(0, |t| (t as usize).div_ceil(PAGE_SIZE));
        if pages > 1 {
            y += 16.0;
            if let Some(p) = self.pagination("dev-people-pages", self.tabs.developer.people_page, pages, x, y, w) {
                self.tabs.developer.people_page = p;
                // Back to the top of the list
                if let Some(s) = self.scroll.get_mut("developers/people") {
                    s.1 = 0.0;
                }
            }
            y += 32.0;
        }
        y
    }

    // ---- shared pieces --------------------------------------------------------------------------

    /// A badge without an icon: a dashed square
    fn dev_empty_badge(&self, x: f32, y: f32, size: f32) {
        let c = self.c.border_group.mix(self.c.muted, 0.5);
        let mut d = 0.0;
        while d < size {
            let l = 3.0f32.min(size - d);
            self.p.fill(Rect::new(x + d, y, l, 1.0), 0.0, c);
            self.p.fill(Rect::new(x + d, y + size - 1.0, l, 1.0), 0.0, c);
            self.p.fill(Rect::new(x, y + d, 1.0, l), 0.0, c);
            self.p.fill(Rect::new(x + size - 1.0, y + d, 1.0, l), 0.0, c);
            d += 6.0;
        }
    }

    /// An icon button that can be off (dimmed, no clicks), or turned upside down (Move up)
    fn dev_icon_button(&mut self, id: &str, icon: &str, x: f32, y: f32, disabled: bool, flip: bool) -> bool {
        if flip {
            let (cx, cy) = (x + 16.0, y + 16.0);
            self.p.set_transform(&Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: -1.0, M31: 0.0, M32: 2.0 * cy });
            let _ = cx;
        }
        let clicked = if disabled {
            self.icon(icon, x + 8.0, y + 8.0, 16.0, self.c.interactive.alpha(0.4));
            false
        } else {
            self.icon_button(id, icon, x, y)
        };
        if flip {
            self.p.set_transform(&Matrix3x2::identity());
        }
        clicked
    }

    /// A Section inside the person dialog: its title (16/20, 600), maybe a description; returns the
    /// content's top
    fn dev_dialog_section(&mut self, title: &str, desc: &str, x: f32, y: f32, w: f32, action_w: f32) -> f32 {
        let tw = if action_w > 0.0 { w - action_w - 16.0 } else { w };
        let mut h = self.p.text(title, x, y, tw, &ts(16.0, 600, self.c.strong, 20.0), false).1.max(20.0);
        if !desc.is_empty() {
            h += 4.0 + self.p.text(desc, x, y + h + 4.0, tw, &ts(14.0, 400, self.c.subtle, 18.0), true).1;
        }
        y + h.max(if action_w > 0.0 { 34.0 } else { 0.0 }) + 12.0
    }

    // ---- the person dialog -------------------------------------------------------------------------

    pub(crate) fn dev_person_body(&mut self, person: &Value, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        let pu = person.get("user").cloned().unwrap_or(Value::Null);
        let id = s(&pu, "id");
        let path = format!("/admin/users/{id}");
        // What a change the dialog made answered
        if let Some(busy) = self.tabs.developer.person_busy {
            if let Some(r) = take(busy) {
                self.tabs.developer.person_busy = None;
                match r {
                    Ok(_) => {
                        self.tabs.developer.person_error = None;
                        reload(&path);
                        reload(&self.tabs.developer.people_path.clone());
                    }
                    Err(e) => self.tabs.developer.person_error = Some(e),
                }
            }
        }
        let busy = self.tabs.developer.person_busy.is_some();
        let detail = get(&path, preview);
        let d = detail.value.clone().filter(|d| d.get("user").and_then(|u| u.get("id")).is_some_and(Value::is_string));
        let user = d.as_ref().map_or(pu.clone(), |d| d["user"].clone());
        let cat = catalogue(get(BADGES, preview).value.as_deref());
        let by_id: HashMap<String, Badge> = cat.iter().map(|b| (b.id.clone(), b.clone())).collect();
        let name = user_name(&user);

        // The head: avatar, names, badges, id
        let mut shown: Vec<String> = match &d {
            Some(d) => list(d, "badges").iter().map(|b| s(b, "id")).collect(),
            None => person.get("badges").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
        };
        if let Some(level) = d.as_ref().and_then(|d| d.get("supporter")).filter(|s| s.is_object()) {
            shown.push(s(level, "level"));
        }
        let icons: Vec<String> = shown.iter().filter_map(|b| by_id.get(b)).filter(|b| !b.icon.is_empty()).map(|b| b.icon.clone()).collect();
        let admin = d.as_ref().map_or(person.get("admin").and_then(Value::as_bool) == Some(true), |d| d.get("admin").and_then(Value::as_bool) == Some(true));
        let banned = d.as_deref().unwrap_or(person).get("banned").is_some_and(Value::is_object);
        let hx = x + 64.0 + 16.0;
        let hw = w - 64.0 - 16.0;
        let mut line1 = vec![Bit::Text(name.clone(), ts(20.0, 600, self.c.strong, 24.0))];
        if !icons.is_empty() {
            line1.push(Bit::Icons(icons, 20.0));
        }
        let mut line2 = Vec::new();
        let username = s(&user, "username");
        if !username.is_empty() {
            line2.push(Bit::Text(format!("@{username}"), ts(14.0, 400, self.c.subtle, 18.0)));
        }
        if admin {
            line2.push(Bit::Badge("Developer".into(), false));
        }
        if banned {
            line2.push(Bit::Badge("Banned".into(), true));
        }
        let h1 = self.dev_flow(&line1, hx, 0.0, hw, 8.0, 4.0, false);
        let h2 = if line2.is_empty() { 0.0 } else { 4.0 + self.dev_flow(&line2, hx, 0.0, hw, 8.0, 4.0, false) };
        let head_h = (h1 + h2 + 4.0 + 16.0).max(64.0);
        let ty = y + (head_h - (h1 + h2 + 4.0 + 16.0)) / 2.0;
        self.general_avatar(&avatar_url(&id, &s(&user, "avatar"), 128), x, y + (head_h - 64.0) / 2.0, 64.0);
        self.dev_flow(&line1, hx, ty, hw, 8.0, 4.0, true);
        if !line2.is_empty() {
            self.dev_flow(&line2, hx, ty + h1 + 4.0, hw, 8.0, 4.0, true);
        }
        let iy = ty + h1 + h2 + 4.0;
        let mono = ts(12.0, 400, self.c.muted, 16.0).mono();
        let idw = self.p.measure(&id, &mono).ceil();
        self.p.text(&id, hx, iy, idw + 2.0, &mono, false);
        let copied = self.tabs.developer.copied.is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
        if self.tabs.developer.copied.is_some() && !copied {
            self.tabs.developer.copied = None;
        }
        if copied {
            self.animating = true;
        }
        let label = if copied { "Copied" } else { "Copy ID" };
        let ls = ts(12.0, 500, self.c.brand, 16.0);
        let lw = self.p.measure(label, &ls).ceil();
        let lr = Rect::new(hx + idw + 8.0, iy, lw, 16.0);
        let resp = self.hit(lr);
        self.p.text(label, lr.x, lr.y, lw + 2.0, &ls, false);
        if resp.hover {
            self.p.fill(Rect::new(lr.x, lr.y + 15.0, lw, 1.0), 0.0, self.c.brand);
        }
        if resp.clicked && crate::tabs::advanced::set_clipboard(&id) {
            self.tabs.developer.copied = Some(Instant::now());
        }
        let mut y2 = y + head_h;

        if let Some(d) = &d {
            let mut meta = Vec::new();
            if n(d, "createdAt") > 0.0 {
                meta.push(format!("Joined {}", date(n(d, "createdAt"))));
            }
            if n(d, "lastLogin") > 0.0 {
                meta.push(format!("Last logged in {}", time_ago(n(d, "lastLogin"))));
            }
            meta.push(plural(n(d, "logins"), "{count} login", "{count} logins"));
            meta.push(if n(d, "installs") > 0.0 { plural(n(d, "installs"), "{count} Evi linked", "{count} Evis linked") } else { "No Evi linked".into() });
            y2 += 16.0 + self.p.text(&meta.join(" \u{b7} "), x, y2 + 16.0, w, &ts(12.0, 400, self.c.muted, 16.0), true).1;
        }
        if let Some(e) = self.tabs.developer.person_error.clone() {
            y2 += 16.0 + self.dev_danger("dev-person-error", &format!("Couldn\u{2019}t load the numbers: {e}"), None, x, y2 + 16.0, w, true).0;
        }
        if let Some(e) = detail.error.clone() {
            let (h, retry) = self.dev_load_error("dev-person-retry", &e, x, y2 + 16.0, w);
            if retry {
                reload(&path);
            }
            y2 += 16.0 + h;
        }
        let Some(d) = d else {
            if detail.error.is_none() {
                y2 = self.dev_loading("clock", x, y2 + 16.0, w);
            }
            return y2 - y;
        };
        y2 += 28.0;
        y2 = self.dev_person_badges(&d, &cat, &by_id, busy, x, y2, w);
        y2 = self.dev_person_supporter(&d, &by_id, busy, &name, x, y2 + 28.0, w);
        if d.get("author").and_then(|a| a.get("slug")).is_some_and(Value::is_string) {
            y2 = self.dev_person_author(&d["author"], x, y2 + 28.0, w);
        }
        y2 = self.dev_person_moderation(&d, &name, x, y2 + 28.0, w);
        y2 - y
    }

    /// Their badges: given by hand, in their order, to move or take away; and one more to give
    #[allow(clippy::too_many_arguments)]
    fn dev_person_badges(&mut self, d: &Value, cat: &[Badge], by_id: &HashMap<String, Badge>, busy: bool, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        let user = s(&d["user"], "id");
        let held: Vec<(String, f64)> = list(d, "badges").iter().map(|b| (s(b, "id"), n(b, "grantedAt"))).collect();
        let mut y = self.dev_dialog_section(
            "Badges",
            "Shown next to their name in Discord, to everyone with Evi. If they arranged their badges themselves, their order comes first.",
            x,
            y,
            w,
            0.0,
        );
        let mut reqs: Option<Vec<(&'static str, String, Body)>> = None;
        if held.is_empty() {
            y += self.p.text("No badges yet.", x, y, w, &ts(14.0, 400, self.c.muted, 18.0), true).1;
        } else {
            let row_h = 8.0 + 34.0 + 8.0;
            let total = held.len() as f32 * row_h + (held.len() - 1) as f32;
            let r = Rect::new(x, y, w, total + 2.0);
            self.p.fill(r, 8.0, self.c.group);
            self.p.stroke(r, 8.0, 1.0, self.c.border_group);
            let last = held.len() - 1;
            for (i, (bid, granted)) in held.iter().enumerate() {
                let ry = y + 1.0 + i as f32 * (row_h + 1.0);
                if i > 0 {
                    self.p.fill(Rect::new(x + 1.0, ry - 1.0, w - 2.0, 1.0), 0.0, self.c.divider);
                }
                let badge = by_id.get(bid);
                let cy = ry + row_h / 2.0;
                match badge.filter(|b| !b.icon.is_empty()) {
                    Some(b) => self.general_picture(&b.icon, x + 12.0, cy - 12.0, 24.0),
                    None => self.dev_empty_badge(x + 12.0, cy - 12.0, 24.0),
                }
                let tx = x + 12.0 + 24.0 + 12.0;
                let name = badge.map_or("?".to_string(), |b| b.name.clone());
                let given = if *granted > 0.0 { format!("Given {}", time_ago(*granted)) } else { String::new() };
                self.p.text(&name, tx, cy - 17.0, w - 160.0, &ts(14.0, 600, self.c.strong, 18.0), false);
                self.p.text(&given, tx, cy + 1.0, w - 160.0, &ts(12.0, 400, self.c.muted, 16.0), false);
                let bx = x + w - 8.0 - 3.0 * 32.0 - 2.0 * 4.0;
                let order: Vec<String> = held.iter().map(|h| h.0.clone()).collect();
                let mut moved = None;
                if self.dev_icon_button(&format!("dev-badge-up:{bid}"), "chevronDown", bx, cy - 16.0, i == 0 || busy, true) {
                    moved = Some(i - 1);
                }
                if self.dev_icon_button(&format!("dev-badge-down:{bid}"), "chevronDown", bx + 36.0, cy - 16.0, i == last || busy, false) {
                    moved = Some(i + 1);
                }
                if let Some(to) = moved {
                    // Positions are written for every badge, so a move is always exact
                    let mut order = order;
                    let b = order.remove(i);
                    order.insert(to, b);
                    reqs = Some(order.iter().enumerate().map(|(p, b)| ("PUT", format!("/admin/users/{user}/badges/{b}"), json_body(json!({ "position": p })))).collect());
                }
                if self.dev_icon_button(&format!("dev-badge-take:{bid}"), "trash", bx + 72.0, cy - 16.0, busy, false) {
                    reqs = Some(vec![("DELETE", format!("/admin/users/{user}/badges/{bid}"), json_body(json!({})))]);
                }
            }
            y += total + 2.0;
        }
        // Supporter levels follow supporter time, so they're given in Supporter, not here
        let givable: Vec<&Badge> = cat.iter().filter(|b| !b.supporter && !held.iter().any(|h| h.0 == b.id)).collect();
        if !givable.is_empty() {
            y += 12.0;
            let chosen = givable.iter().position(|b| b.id == self.tabs.developer.give).unwrap_or(0);
            let gw = self.button_w("Give", None);
            let options = givable.iter().map(|b| if b.icon.is_empty() { format!("{} (no icon yet)", b.name) } else { b.name.clone() }).collect();
            let (bottom, picked) = self.dev_dropdown("dev-give-badge", "Give a badge", options, chosen, x, y, w - gw - 8.0);
            if let Some(p) = picked {
                self.tabs.developer.give = givable[p].id.clone();
            }
            let chosen = givable[picked.unwrap_or(chosen)].id.clone();
            if self.button("dev-give", "Give", None, x + w - gw, bottom - 37.0, true, busy) {
                reqs = Some(vec![("PUT", format!("/admin/users/{user}/badges/{chosen}"), json_body(json!({ "position": held.len() })))]);
            }
            y = bottom;
        }
        if let Some(r) = reqs.filter(|_| !busy) {
            self.tabs.developer.person_busy = Some(send(r, preview));
        }
        y
    }

    /// Supporter time: make them one, add or take days, or stop
    fn dev_person_supporter(&mut self, d: &Value, by_id: &HashMap<String, Badge>, busy: bool, _name: &str, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        let user = s(&d["user"], "id");
        let mut y = self.dev_dialog_section("Supporter", "", x, y, w, 0.0);
        let mut reqs = None;
        let Some(sup) = d.get("supporter").filter(|s| s.is_object()) else {
            let bw = self.button_w("Make a supporter", None);
            self.p.text("Not supporting Evi.", x, y + 8.0, w - bw - 8.0, &ts(14.0, 400, self.c.muted, 18.0), true);
            if self.button("dev-make-supporter", "Make a supporter", None, x + w - bw, y, false, busy) && !busy {
                self.tabs.developer.person_busy = Some(send(vec![("PUT", format!("/admin/supporters/{user}"), json_body(json!({})))], preview));
            }
            return y + 34.0;
        };
        let level = s(sup, "level");
        let badge = by_id.get(&level);
        let mut tx = x;
        if let Some(b) = badge.filter(|b| !b.icon.is_empty()) {
            self.general_picture(&b.icon, x, y, 32.0);
            tx += 32.0 + 12.0;
        }
        let mut lines = vec![
            (badge.map_or(level.clone(), |b| b.name.clone()), ts(14.0, 600, self.c.strong, 18.0)),
            (format!("Supporting for {} days, since {}", n(sup, "days"), date(n(sup, "since"))), ts(12.0, 400, self.c.muted, 16.0)),
        ];
        if let Some(next) = sup.get("next").filter(|n| n.get("level").is_some_and(Value::is_string)) {
            let nl = s(next, "level");
            lines.push((format!("{} on {}", by_id.get(&nl).map_or(nl.clone(), |b| b.name.clone()), date(n(next, "at"))), ts(12.0, 400, self.c.muted, 16.0)));
        }
        let mut ly = y;
        for (t, st) in &lines {
            ly += self.p.text(t, tx, ly, w - (tx - x), st, true).1;
        }
        y = ly.max(y + 32.0) + 12.0;
        // Days, and what to do with them (flex-end)
        let days_text = self.text.get("dev:days").cloned().unwrap_or_default();
        let days = days_text.trim().parse::<i64>().ok().filter(|n| (1..=36_500).contains(n));
        let bottom = self.dev_field("dev:days", "Days", "", "", x, y, 100.0);
        let by = bottom - 37.0;
        let mut bx = x + 100.0 + 8.0;
        for (i, label) in ["Add time", "Take time away"].iter().enumerate() {
            if self.button(&format!("dev-time:{i}"), label, None, bx, by, false, busy || days.is_none()) {
                if let Some(n) = days {
                    reqs = Some(vec![("POST", format!("/admin/supporters/{user}/time"), json_body(json!({ "days": if i == 0 { n } else { -n } })))]);
                }
            }
            bx += self.button_w(label, None) + 8.0;
        }
        if self.danger_button("dev-stop-supporter", "Stop supporting", bx, by) && !busy {
            self.dev_ask(Confirm::new("Stop supporting".into(), "Their supporter badge and perks go away now.", "Stop supporting", true, Action::StopSupporter { user: user.clone() }));
        }
        if let Some(r) = reqs.filter(|_| !busy) {
            self.tabs.developer.person_busy = Some(send(r, preview));
        }
        bottom
    }

    /// The plugins they publish, and their author page
    fn dev_person_author(&mut self, a: &Value, x: f32, y: f32, w: f32) -> f32 {
        let slug = s(a, "slug");
        let name = Some(s(a, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| slug.clone());
        let desc = if name == slug { name.clone() } else { format!("{name} \u{b7} {slug}") };
        let bw = self.button_w("Open author page", Some("link"));
        let top = self.dev_dialog_section("Author", &desc, x, y, w, bw);
        if self.button("dev-author-page", "Open author page", Some("link"), x + w - bw, y, false, false) && !self.data.read_only {
            crate::data::open_url(&format!("https://evi.rest/author?u={}", encode(&slug)));
        }
        let plugins: Vec<Bit> = list(a, "plugins")
            .iter()
            .filter(|p| p.get("id").is_some_and(Value::is_string))
            .map(|p| Bit::Badge(Some(s(p, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| s(p, "id")), false))
            .collect();
        if plugins.is_empty() {
            return top + self.p.text("No plugins in the store yet.", x, top, w, &ts(14.0, 400, self.c.muted, 18.0), true).1;
        }
        top + self.dev_flow(&plugins, x, top, w, 8.0, 8.0, true)
    }

    /// Bans: lift one, or ban (not Evi's developers), and the history
    fn dev_person_moderation(&mut self, d: &Value, name: &str, x: f32, y: f32, w: f32) -> f32 {
        let user = s(&d["user"], "id");
        let mut y = self.dev_dialog_section(
            "Moderation",
            "A banned account can\u{2019}t log in to evi.rest or use account features from Evi: no reviews, reports, stars or uploads. Its reviews and badges are hidden while the ban lasts. Evi itself keeps working.",
            x,
            y,
            w,
            0.0,
        );
        let banned = d.get("banned").filter(|b| b.is_object());
        let by_name = |b: &Value| match b.get("by") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(u @ Value::Object(_)) if u.get("id").is_some_and(Value::is_string) => Some(user_name(u)),
            _ => None,
        };
        if let Some(b) = banned {
            let reason = s(b, "reason");
            let line = match b.get("until").and_then(Value::as_f64) {
                Some(until) => format!("Banned until {}: {reason}", date(until)),
                None => format!("Banned for good: {reason}"),
            };
            let sub = by_name(b).map(|who| format!("By {who}, {}", time_ago(n(b, "at"))));
            let (h, lift) = self.dev_notice_two("dev-unban", &line, sub.as_deref(), "Lift the ban", x, y, w);
            if lift {
                self.dev_ask(Confirm::new(format!("Lift {name}\u{2019}s ban?"), "They can log in again, and their reviews and badges show again.", "Lift the ban", false, Action::Unban { user: user.clone() }));
            }
            y += h;
        } else if d.get("admin").and_then(Value::as_bool) == Some(true) {
            y += self.p.text("Evi\u{2019}s developers can\u{2019}t be banned.", x, y, w, &ts(14.0, 400, self.c.muted, 18.0), true).1;
        } else {
            y = self.dev_field("dev:ban-reason", "Reason", "", "", x, y, w) + 12.0;
            let bw = self.self_ban_w();
            let options = DURATIONS.iter().map(|d| duration_label(*d)).collect();
            let (bottom, picked) = self.dev_dropdown("dev-ban-duration", "How long", options, self.tabs.developer.duration, x, y, w - bw - 8.0);
            if let Some(p) = picked {
                self.tabs.developer.duration = p;
            }
            if self.danger_button("dev-ban", "Ban", x + w - bw, bottom - 37.0) {
                let reason = self.text.get("dev:ban-reason").map_or(String::new(), |r| r.trim().to_string());
                if reason.is_empty() {
                    self.tabs.developer.ban_error = Some("Give a reason.".into());
                } else {
                    self.tabs.developer.ban_error = None;
                    let days = DURATIONS[self.tabs.developer.duration.min(3)];
                    let body = format!("{} \u{b7} {reason}. They\u{2019}re logged out of evi.rest now.", duration_label(days));
                    self.dev_ask(Confirm::new(format!("Ban {name}?"), &body, "Ban them", true, Action::Ban { user: user.clone(), reason, days }));
                }
            }
            y = bottom;
            if let Some(e) = self.tabs.developer.ban_error.clone() {
                y += 12.0 + self.dev_danger("dev-ban-error", &e, None, x, y + 12.0, w, true).0;
            }
        }
        let log = list(d, "banLog");
        let log: Vec<&Value> = log.into_iter().filter(|l| matches!(s(l, "action").as_str(), "ban" | "unban")).take(50).collect();
        if !log.is_empty() {
            y += 12.0;
            let small = ts(12.0, 400, self.c.subtle, 16.0);
            let muted = ts(12.0, 400, self.c.muted, 16.0);
            for (i, l) in log.iter().enumerate() {
                if i > 0 {
                    y += 4.0;
                }
                let what = if s(l, "action") == "ban" { format!("Banned: {}", s(l, "reason")) } else { "Ban lifted".into() };
                let when = [by_name(l), Some(time_ago(n(l, "at")))].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
                let ww = self.p.measure(&when, &muted).ceil();
                self.p.text(&when, x + w - ww, y, ww + 2.0, &muted, false);
                y += self.p.text(&what, x, y, w - ww - 12.0, &small, true).1.max(16.0);
            }
        }
        y
    }

    fn self_ban_w(&self) -> f32 {
        self.button_w("Ban", None)
    }

    /// Notice tone="danger" with a second, quieter line and an action
    #[allow(clippy::too_many_arguments)]
    fn dev_notice_two(&mut self, id: &str, line: &str, sub: Option<&str>, action: &str, x: f32, y: f32, w: f32) -> (f32, bool) {
        let bw = self.button_w(action, None);
        let tx = x + 16.0 + 20.0 + 12.0;
        let tw = x + w - 16.0 - bw - 12.0 - tx;
        let s1 = ts(14.0, 400, self.c.default, 18.0);
        let s2 = ts(12.0, 400, self.c.muted, 16.0);
        let h1 = self.p.layout(line, &s1, tw, true).2;
        let h2 = sub.map_or(0.0, |t| 2.0 + self.p.layout(t, &s2, tw, true).2);
        let h = (h1 + h2 + 24.0).max(50.0);
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 8.0, self.c.critical.alpha(0.1));
        self.p.stroke(r, 8.0, 1.0, self.c.critical);
        self.icon("circleError", x + 16.0, y + (h - 20.0) / 2.0, 20.0, self.c.critical);
        let ty = y + (h - h1 - h2) / 2.0;
        self.p.text(line, tx, ty, tw, &s1, true);
        if let Some(t) = sub {
            self.p.text(t, tx, ty + h1 + 2.0, tw, &s2, true);
        }
        let clicked = self.button(id, action, None, x + w - 16.0 - bw, y + (h - 34.0) / 2.0, false, false);
        (h, clicked)
    }

    // ---- the badges dialog ---------------------------------------------------------------------------

    pub(crate) fn dev_badges_body(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        self.dev_badge_results();
        let got = get(BADGES, preview);
        let cat = catalogue(got.value.as_deref());
        let editing = self.tabs.developer.editing.clone();
        // The hint, and New badge at its end
        let mut y2 = y;
        let nb = if editing.as_deref() == Some(NEW) { 0.0 } else { self.button_w("New badge", Some("star")) };
        let hint_w = if nb > 0.0 { w - nb - 12.0 } else { w };
        let hh = self.p.text("Badges evi.rest gives. One without an icon isn\u{2019}t shown to anyone yet.", x, y2, hint_w, &ts(14.0, 400, self.c.subtle, 18.0), true).1;
        if nb > 0.0 && self.button("dev-new-badge", "New badge", Some("star"), x + w - nb, y2 + (hh - 34.0).min(0.0) / 2.0, true, false) {
            self.dev_badge_edit(None);
        }
        y2 += hh.max(if nb > 0.0 { 34.0 } else { 0.0 }) + 16.0;
        if let Some(e) = got.error.clone() {
            let (h, retry) = self.dev_load_error("dev-badges-retry", &e, x, y2, w);
            if retry {
                reload(BADGES);
            }
            y2 += h + 16.0;
        }
        if editing.as_deref() == Some(NEW) {
            y2 = self.dev_badge_card(None, x, y2, w) + 8.0;
        }
        for b in &cat {
            y2 = self.dev_badge_card(Some(b), x, y2, w) + 8.0;
        }
        y2 - 8.0 - y
    }

    /// Starts editing a badge (None: a new one), its fields as it is
    fn dev_badge_edit(&mut self, b: Option<&Badge>) {
        let d = &mut self.tabs.developer;
        d.editing = Some(b.map_or(NEW.to_string(), |b| b.id.clone()));
        d.icon = None;
        d.badge_error = None;
        self.text.insert("dev:badge-id".into(), String::new());
        self.text.insert("dev:badge-name".into(), b.map_or(String::new(), |b| b.name.clone()));
        self.text.insert("dev:badge-desc".into(), b.map_or(String::new(), |b| b.description.clone()));
        self.focus = None;
    }

    /// Answers from the file dialog and evi.rest
    fn dev_badge_results(&mut self) {
        let picked = self.tabs.developer.picked.lock().unwrap().take();
        match picked {
            Some(Ok(Some(path))) => match std::fs::read(&path) {
                Ok(bytes) if bytes.len() > 1024 * 1024 => self.tabs.developer.badge_error = Some("That image is over 1 MB.".into()),
                Ok(bytes) => {
                    let kind = image_kind(&bytes).unwrap_or("application/octet-stream");
                    self.tabs.developer.badge_error = None;
                    self.tabs.developer.icon = Some((bytes, format!("file:{}", path.display()), kind));
                }
                Err(e) => self.tabs.developer.badge_error = Some(e.to_string()),
            },
            Some(Err(e)) => self.tabs.developer.badge_error = Some(e),
            _ => {}
        }
        if let Some(id) = self.tabs.developer.badge_busy {
            if let Some(r) = take(id) {
                self.tabs.developer.badge_busy = None;
                match r {
                    Ok(_) => {
                        self.tabs.developer.editing = None;
                        self.tabs.developer.icon = None;
                        reload(BADGES);
                        reload(&self.tabs.developer.people_path.clone());
                    }
                    Err(e) => self.tabs.developer.badge_error = Some(e),
                }
            }
        }
    }

    /// One badge's card (or the new one's): its head, and the form when it's being edited
    fn dev_badge_card(&mut self, b: Option<&Badge>, x: f32, y: f32, w: f32) -> f32 {
        let editing = self.tabs.developer.editing.clone();
        let open = match b {
            Some(b) => editing.as_deref() == Some(b.id.as_str()),
            None => true,
        };
        // Measure first: the card's box goes under what's in it
        let key = format!("dev-badge-card:{}", b.map_or(NEW, |b| b.id.as_str()));
        let last_h = self.anim.get(&key).copied().unwrap_or(60.0);
        let card = Rect::new(x, y, w, last_h);
        self.p.fill(card, 8.0, self.c.group);
        self.p.stroke(card, 8.0, 1.0, self.c.border_group);
        let (ix, iw) = (x + 12.0, w - 24.0);
        let mut cy = y + 12.0;
        if let Some(b) = b {
            if b.icon.is_empty() {
                self.dev_empty_badge(ix, cy, 32.0);
            } else {
                self.general_picture(&b.icon, ix, cy, 32.0);
            }
            let tx = ix + 32.0 + 12.0;
            let aw = if b.supporter { 32.0 } else { 32.0 * 2.0 + 4.0 };
            let tw = iw - 44.0 - aw - 8.0;
            let mut names = vec![Bit::Text(b.name.clone(), ts(14.0, 600, self.c.strong, 18.0)), Bit::Text(b.id.clone(), ts(12.0, 400, self.c.muted, 16.0).mono())];
            if b.supporter {
                names.push(Bit::Badge("Supporter level".into(), false));
            }
            if b.automatic {
                names.push(Bit::Badge("Given by evi.rest".into(), false));
            }
            if b.icon.is_empty() {
                names.push(Bit::Badge("No icon yet".into(), true));
            }
            let holders = plural(b.holders, "{count} person has it", "{count} people have it");
            let meta = [b.description.clone(), holders].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
            let th = self.dev_lines(&names, &[(meta, ts(12.0, 400, self.c.muted, 16.0))], tx, cy, tw, true);
            let hh = th.max(32.0);
            let ax = ix + iw - aw;
            let ay = cy + (hh - 32.0) / 2.0;
            if self.icon_button(&format!("dev-badge-edit:{}", b.id), "pencil", ax, ay) {
                if open {
                    self.tabs.developer.editing = None;
                } else {
                    self.dev_badge_edit(Some(b));
                }
            }
            if !b.supporter && self.icon_button(&format!("dev-badge-delete:{}", b.id), "trash", ax + 36.0, ay) {
                self.dev_ask(Confirm::new(format!("Delete {}?", b.name), "Everyone who has it loses it. This can\u{2019}t be undone.", "Delete badge", true, Action::DeleteBadge { id: b.id.clone() }));
            }
            cy += hh;
            if open {
                cy += 12.0;
            }
        }
        if open {
            cy = self.dev_badge_form(b, ix, cy, iw);
        }
        let h = cy + 12.0 - y;
        if (h - last_h).abs() > 0.5 {
            self.anim.insert(key, h);
            self.animating = true;
        }
        y + h
    }

    /// Name, description and icon (BadgeForm); returns the bottom
    fn dev_badge_form(&mut self, b: Option<&Badge>, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        let busy = self.tabs.developer.badge_busy.is_some();
        let mut y = y;
        if b.is_none() {
            y = self.dev_field("dev:badge-id", "ID", "Lowercase letters, numbers and dashes. It can\u{2019}t be changed later.", "", x, y, w) + 16.0;
            if let Some(t) = self.text.get_mut("dev:badge-id") {
                let lower = t.to_lowercase();
                if *t != lower {
                    *t = lower;
                }
            }
        }
        y = self.dev_field("dev:badge-name", "Name", "", "", x, y, w) + 16.0;
        y = self.dev_field("dev:badge-desc", "Description", "", "", x, y, w) + 16.0;
        // The icon row
        let picked = self.tabs.developer.icon.as_ref().map(|i| i.1.clone());
        let shown = picked.or_else(|| b.map(|b| b.icon.clone()).filter(|i| !i.is_empty()));
        match &shown {
            Some(url) => self.general_picture(url, x, y, 40.0),
            None => self.dev_empty_badge(x, y, 40.0),
        }
        let label = if shown.is_some() { "Replace icon" } else { "Choose an image" };
        let bw = self.button_w(label, Some("image"));
        let tx = x + 40.0 + 12.0;
        let tw = w - 52.0 - bw - 12.0;
        let th = self.dev_lines(&[Bit::Text("Icon".into(), ts(14.0, 600, self.c.strong, 18.0))], &[("PNG, JPEG, GIF or WebP, up to 1 MB. Animated is fine.".into(), ts(12.0, 400, self.c.muted, 16.0))], tx, y, tw, true);
        let rh = th.max(40.0);
        if self.button("dev-badge-icon", label, Some("image"), x + w - bw, y + (rh - 34.0) / 2.0, false, false) && !preview {
            let slot: Picked = self.tabs.developer.picked.clone();
            let owner = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize };
            std::thread::spawn(move || {
                *slot.lock().unwrap() = Some(pick_image(owner));
                crate::render::wake();
            });
        }
        y += rh + 16.0;
        if let Some(e) = self.tabs.developer.badge_error.clone() {
            y += self.dev_danger("dev-badge-error", &e, None, x, y, w, true).0 + 16.0;
        }
        let save = if b.is_some() { "Save" } else { "Create badge" };
        if self.button("dev-badge-save", save, None, x, y, true, busy) && !busy {
            let id = b.map_or_else(|| self.text.get("dev:badge-id").cloned().unwrap_or_default(), |b| b.id.clone());
            let name = self.text.get("dev:badge-name").map_or(String::new(), |t| t.trim().to_string());
            let desc = self.text.get("dev:badge-desc").map_or(String::new(), |t| t.trim().to_string());
            if b.is_none() && !badge_id_ok(&id) {
                self.tabs.developer.badge_error = Some("Use lowercase letters, numbers and dashes for the ID.".into());
            } else if name.is_empty() {
                self.tabs.developer.badge_error = Some("Give it a name.".into());
            } else {
                self.tabs.developer.badge_error = None;
                let mut reqs = vec![("PUT", format!("/admin/badges/{id}"), json_body(json!({ "name": name, "description": desc })))];
                if let Some((bytes, _, kind)) = self.tabs.developer.icon.clone() {
                    reqs.push(("PUT", format!("/admin/badges/{id}/icon"), Body::Image(bytes, kind)));
                }
                self.tabs.developer.badge_busy = Some(send(reqs, preview));
            }
        }
        let sw = self.button_w(save, None);
        if self.button("dev-badge-cancel", "Cancel", None, x + sw + 8.0, y, false, false) {
            self.tabs.developer.editing = None;
            self.tabs.developer.icon = None;
            self.tabs.developer.badge_error = None;
        }
        y + 34.0
    }
}

/// BadgesDialog BADGE_ID
fn badge_id_ok(id: &str) -> bool {
    let b = id.as_bytes();
    (1..=64).contains(&b.len()) && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_paths_like_evi() {
        assert_eq!(people_path(0, ""), "/admin/people?page=1&size=25");
        assert_eq!(people_path(2, "al ice&co"), "/admin/people?page=3&size=25&q=al%20ice%26co");
    }

    #[test]
    fn badge_ids_and_images() {
        assert!(badge_id_ok("early-supporter") && badge_id_ok("0day"));
        assert!(!badge_id_ok("-x") && !badge_id_ok("Big") && !badge_id_ok("") && !badge_id_ok(&"a".repeat(65)) && !badge_id_ok(NEW));
        assert_eq!(image_kind(b"\x89PNG\r\n"), Some("image/png"));
        assert_eq!(image_kind(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_kind(b"GIF89a"), Some("image/gif"));
        assert_eq!(image_kind(b"<svg"), None);
    }

    #[test]
    fn avatars() {
        assert_eq!(avatar_url("80351110224678912", "abc", 64), "https://cdn.discordapp.com/avatars/80351110224678912/abc.png?size=64");
        assert!(avatar_url("80351110224678912", "", 64).starts_with("https://cdn.discordapp.com/embed/avatars/"));
        assert_eq!(plural(1.0, "{count} login", "{count} logins"), "1 login");
        assert_eq!(plural(1200.0, "{count} login", "{count} logins"), "1,200 logins");
    }
}
