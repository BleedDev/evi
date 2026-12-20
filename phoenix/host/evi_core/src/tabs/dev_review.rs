//! The Developers page's Review and Announcements tabs (developers/Review.tsx, Announcements.tsx):
//! uploads to publish or turn down, reports about plugins, reported reviews, and announcements to
//! everyone using Evi. Each change asks first (developer.rs, Confirm).

use serde_json::Value;

use crate::paint::{Colour, Rect};
use crate::tabs::developer::{get, list, n, reload, s, user_name, Action, Ask, Bit, Confirm, Kind, Tone, ANNOUNCEMENTS, REVIEW_PATHS};
use crate::tabs::store::time_ago;
use crate::ui::{ts, Ui};

/// shared/announcements.ts
const MAX_TITLE: usize = 120;
const MAX_BODY: usize = 600;

/// What reading a plugin's code found (devAdmin.ts ScanSummary)
struct Scan {
    patches: f64,
    domains: Vec<String>,
    dynamic: Vec<String>,
    clipboard: bool,
}

struct Upload {
    id: i64,
    theme: bool,
    name: String,
    version: String,
    published: String,
    beta: bool,
    author: String,
    at: f64,
    code: String,
    truncated: bool,
    native: Option<String>,
    scan: Option<Scan>,
    /// Themes: hosts their CSS loads from that a theme may not
    blocked: Vec<String>,
}

fn strings(v: Option<&Value>, max: usize) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).take(max).map(str::to_string).collect()).unwrap_or_default()
}

fn scan(v: Option<&Value>) -> Option<Scan> {
    let v = v.filter(|v| v.is_object())?;
    let patches = match n(v, "patchCount") {
        0.0 => v.get("patchFinds").and_then(Value::as_array).map_or(0.0, |a| a.len() as f64),
        p => p,
    };
    Some(Scan { patches, domains: strings(v.get("domains"), 20), dynamic: strings(v.get("dynamicCode"), 10), clipboard: v.get("clipboardRead").and_then(Value::as_bool) == Some(true) })
}

/// devAdmin.ts parseSubmissions
fn uploads(raw: Option<&Value>, theme: bool) -> Vec<Upload> {
    let Some(raw) = raw else { return Vec::new() };
    list(raw, "submissions")
        .into_iter()
        .filter(|r| r.get("id").is_some_and(Value::is_i64) && s(r, "status") == "pending")
        .map(|r| {
            let item = s(r, if theme { "theme" } else { "plugin" });
            let author = r.get("author").cloned().unwrap_or(Value::Null);
            Upload {
                id: r["id"].as_i64().unwrap_or(0),
                theme,
                name: Some(s(r, "name")).filter(|n| !n.is_empty()).unwrap_or(item),
                version: s(r, "version"),
                published: s(r, "published"),
                beta: s(r, "channel") == "beta",
                author: Some(s(&author, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| s(&author, "slug")),
                at: n(r, "createdAt"),
                code: s(r, if theme { "css" } else { "code" }),
                truncated: r.get("codeTruncated").and_then(Value::as_bool) == Some(true),
                native: if theme { None } else { r.get("nativeCode").and_then(Value::as_str).map(str::to_string) },
                scan: if theme { None } else { scan(r.get("scan")) },
                blocked: if theme {
                    r.get("scan")
                        .and_then(|s| s.get("hosts"))
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter(|h| h.get("allowed").and_then(Value::as_bool) != Some(true)).filter_map(|h| h.get("host").and_then(Value::as_str)).take(30).map(str::to_string).collect())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                },
            }
        })
        .collect()
}

/// A user as devAdmin.ts reads one: none without an id
fn who(v: Option<&Value>) -> Option<String> {
    v.filter(|u| u.get("id").is_some_and(Value::is_string)).map(user_name)
}

/// shared/announcements.ts clean: control characters out, trimmed
pub(crate) fn clean(v: &str) -> String {
    v.chars().filter(|c| !matches!(*c as u32, 0..=8 | 0x0b | 0x0c | 0x0e..=0x1f | 0x7f)).collect::<String>().trim().to_string()
}

/// What's wrong with an announcement, in Evi's words (Announcements.tsx send)
pub(crate) fn announcement_problem(title: &str, body: &str, link: &str) -> Option<&'static str> {
    let (title, body, link) = (clean(title), clean(body), clean(link));
    if title.is_empty() {
        return Some("Write a title first.");
    }
    if title.chars().count() > MAX_TITLE || body.chars().count() > MAX_BODY {
        return Some("That\u{2019}s too long: titles are up to 120 characters and text up to 600.");
    }
    let ok_link = link.strip_prefix("https://").is_some_and(|rest| (1..=2000).contains(&rest.chars().count()) && !rest.chars().any(char::is_whitespace));
    if !link.is_empty() && !ok_link {
        return Some("The link has to be a full https:// address.");
    }
    None
}

impl Ui {
    // ---- Review ---------------------------------------------------------------------------------

    pub(crate) fn dev_review(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        if self.dev_opened("review") {
            for p in REVIEW_PATHS {
                reload(p);
            }
        }
        let all: Vec<_> = REVIEW_PATHS.iter().map(|p| get(p, preview)).collect();
        let failed = all.iter().find_map(|g| g.error.clone());
        let loading = all.iter().any(|g| g.loading && g.value.is_none());
        let mut ups = uploads(all[0].value.as_deref(), false);
        ups.extend(uploads(all[1].value.as_deref(), true));
        ups.sort_by(|a, b| a.at.total_cmp(&b.at));
        let reports: Vec<Value> = all[2]
            .value
            .as_deref()
            .map(|r| list(r, "reports").into_iter().filter(|r| s(r, "status") == "open" && r.get("id").is_some_and(|i| i.is_i64() || i.as_str().is_some_and(|s| s.parse::<i64>().is_ok()))).cloned().collect())
            .unwrap_or_default();
        let reviews: Vec<Value> = all[3].value.as_deref().map(|r| list(r, "reviews").into_iter().filter(|r| r.get("id").is_some_and(Value::is_i64)).cloned().collect()).unwrap_or_default();
        let nothing = !loading && failed.is_none() && ups.is_empty() && reports.is_empty() && reviews.is_empty();
        let mut y = y;
        let mut gap = 0.0;
        if let Some(e) = failed {
            let (h, retry) = self.dev_load_error("dev-review-retry", &e, x, y, w);
            if retry {
                for p in REVIEW_PATHS {
                    reload(p);
                }
            }
            y += h;
            gap = 40.0;
        }
        if loading {
            y = self.dev_loading("clock", x, y + gap, w);
            gap = 40.0;
        }
        if nothing {
            y += gap + self.empty_state("circleCheck", "Nothing waiting", "Uploads, reports and reported reviews show up here.", None, x, y + gap, w).0;
            gap = 40.0;
        }
        let mut ask: Option<Ask> = None;
        let mut confirm: Option<Confirm> = None;

        if !ups.is_empty() {
            y = self.adv_section_head("Uploads", "Plugin and theme versions waiting to be published, oldest first.", x, y + gap, w, 0.0) + 20.0;
            gap = 40.0;
            y = self.dev_list(&ups, x, y, w, 12.0, |ui, u, x, y, w, at| {
                let draw = at.is_some();
                let mut title = vec![
                    Bit::Text(u.name.clone(), ts(16.0, 600, ui.c.strong, 20.0)),
                    Bit::Text(if u.published.is_empty() { u.version.clone() } else { format!("{} \u{2192} {}", u.published, u.version) }, ts(14.0, 400, ui.c.muted, 18.0)),
                ];
                if u.published.is_empty() {
                    title.push(Bit::Badge("New".into(), false));
                }
                if u.beta {
                    title.push(Bit::Badge("Beta".into(), false));
                }
                let lines = [(format!("By {}, {}", u.author, time_ago(u.at)), ts(14.0, 400, ui.c.subtle, 18.0))];
                let buttons = [(if u.theme { "View CSS" } else { "View code" }, Kind::Secondary), ("Reject", Kind::Secondary), ("Approve", Kind::Accent)];
                let id = format!("dev-up:{}:{}", u.theme, u.id);
                let (mut h, clicked) = ui.dev_row_head(&id, &buttons, true, x, y, w, draw, |ui, x, y, w, draw| ui.dev_lines(&title, &lines, x, y, w, draw));
                // What reading its code found (ScanLine)
                let mut meta = Vec::new();
                if u.theme {
                    if u.blocked.is_empty() {
                        meta.push(Bit::Status(Tone::Success, "Nothing outside the theme".into(), true));
                    } else {
                        meta.push(Bit::Status(Tone::Warning, format!("Loads from {}, which isn\u{2019}t allowed", u.blocked.join(", ")), false));
                    }
                } else {
                    if u.native.is_some() {
                        meta.push(Bit::Status(Tone::Warning, "Runs with full access".into(), false));
                    }
                    if let Some(sc) = &u.scan {
                        if !sc.dynamic.is_empty() {
                            meta.push(Bit::Status(Tone::Warning, format!("Builds code as it runs: {}", sc.dynamic.join(", ")), false));
                        }
                        if sc.clipboard {
                            meta.push(Bit::Status(Tone::Warning, "Reads the clipboard".into(), false));
                        }
                        let mut facts = vec![format!("Patches: {}", sc.patches)];
                        if !sc.domains.is_empty() {
                            let more = if sc.domains.len() > 4 { "\u{2026}" } else { "" };
                            facts.push(format!("Talks to {}{more}", sc.domains[..sc.domains.len().min(4)].join(", ")));
                        }
                        meta.push(Bit::Text(facts.join(" \u{b7} "), ts(12.0, 400, ui.c.muted, 16.0)));
                    }
                }
                if !meta.is_empty() {
                    h += 10.0 + ui.dev_flow(&meta, x, y + h + 10.0, w, 12.0, 4.0, draw);
                }
                match clicked {
                    Some(0) => {
                        let parts = match (&u.native, u.theme) {
                            (Some(native), _) => vec![(Some("index.js"), u.code.clone()), (Some("native.js (full access)"), native.clone())],
                            _ => vec![(None, u.code.clone())],
                        };
                        ask = Some(Ask::Code { title: format!("{} {}", u.name, u.version), parts, truncated: u.truncated });
                    }
                    Some(k) => {
                        let approve = k == 2;
                        let base = if u.theme { "theme-submissions" } else { "submissions" };
                        let action = Action::Upload { base, id: u.id, approve };
                        confirm = Some(if approve {
                            Confirm::new(
                                format!("Publish {} {}?", u.name, u.version),
                                "It goes to the store right away, and Evis with it installed update to it.",
                                "Publish to the store",
                                false,
                                action,
                            )
                        } else {
                            Confirm::new(format!("Reject {} {}?", u.name, u.version), "The author gets your note and can upload again.", "Reject upload", true, action).note("Note for the author")
                        });
                    }
                    None => {}
                }
                h
            });
        }

        if !reports.is_empty() {
            y = self.adv_section_head("Plugin reports", "", x, y + gap, w, 0.0) + 20.0;
            gap = 40.0;
            y = self.dev_list(&reports, x, y, w, 12.0, |ui, r, x, y, w, at| {
                let id = r.get("id").and_then(|i| i.as_i64().or_else(|| i.as_str().and_then(|s| s.parse().ok()))).unwrap_or(0);
                let plugin = s(r, "plugin");
                let mut title = vec![Bit::Text(plugin.clone(), ts(16.0, 600, ui.c.strong, 20.0))];
                let version = s(r, "version");
                if !version.is_empty() {
                    title.push(Bit::Text(version, ts(14.0, 400, ui.c.muted, 18.0)));
                }
                title.push(Bit::Badge(s(r, "reason"), true));
                if n(r, "openForPlugin") > 1.0 {
                    title.push(Bit::Text(format!("Open about it: {}", n(r, "openForPlugin")), ts(12.0, 500, ui.c.muted, 16.0)));
                }
                let reporter = who(r.get("reporter")).unwrap_or_else(|| "Someone".into());
                let lines = [(s(r, "details"), ts(14.0, 400, ui.c.default, 18.0)), (format!("Reported by {reporter}, {}", time_ago(n(r, "createdAt"))), ts(12.0, 400, ui.c.muted, 16.0))];
                let buttons = [("Dismiss", Kind::Secondary), ("Resolve", Kind::Accent)];
                let (h, clicked) = ui.dev_row_head(&format!("dev-report:{id}"), &buttons, true, x, y, w, at.is_some(), |ui, x, y, w, draw| ui.dev_lines(&title, &lines, x, y, w, draw));
                if let Some(k) = clicked {
                    let resolve = k == 1;
                    let action = Action::Report { id, resolve };
                    confirm = Some(if resolve {
                        Confirm::new(format!("Resolve this report about {plugin}?"), "Say what was done. The reporter sees your note.", "Resolve report", false, action)
                    } else {
                        Confirm::new(format!("Dismiss this report about {plugin}?"), "Nothing needed doing. The reporter sees your note.", "Dismiss report", false, action)
                    }
                    .note("Note for the reporter"));
                }
                h
            });
        }

        if !reviews.is_empty() {
            y = self.adv_section_head("Reported reviews", "", x, y + gap, w, 0.0) + 20.0;
            y = self.dev_list(&reviews, x, y, w, 12.0, |ui, r, x, y, w, at| {
                let id = r["id"].as_i64().unwrap_or(0);
                let rating = n(r, "rating").round().min(5.0) as usize;
                let hidden = s(r, "status") != "visible";
                let mut title = vec![
                    Bit::Text(who(r.get("user")).unwrap_or_else(|| "Someone".into()), ts(16.0, 600, ui.c.strong, 20.0)),
                    Bit::Text(format!("{}{}", "\u{2605}".repeat(rating), "\u{2606}".repeat(5 - rating)), ts(14.0, 400, ui.c.muted, 18.0)),
                    Bit::Text(s(r, "plugin"), ts(14.0, 400, ui.c.muted, 18.0)),
                ];
                if hidden {
                    title.push(Bit::Badge("Hidden".into(), false));
                }
                let lines = [(s(r, "body"), ts(14.0, 400, ui.c.default, 18.0)), (format!("Reports: {}", n(r, "reports")), ts(12.0, 400, ui.c.muted, 16.0))];
                let buttons: &[(&str, Kind)] = if hidden { &[("Keep review", Kind::Secondary)] } else { &[("Keep review", Kind::Secondary), ("Hide review", Kind::Danger)] };
                let (h, clicked) = ui.dev_row_head(&format!("dev-review:{id}"), buttons, true, x, y, w, at.is_some(), |ui, x, y, w, draw| ui.dev_lines(&title, &lines, x, y, w, draw));
                if let Some(k) = clicked {
                    let hide = k == 1;
                    let action = Action::Review { id, hide };
                    confirm = Some(if hide {
                        Confirm::new("Hide this review?".into(), "It disappears from the store page. You can show it again later.", "Hide review", true, action)
                    } else {
                        Confirm::new("Keep this review?".into(), "It stays on the store page and its reports are cleared.", "Keep review", false, action)
                    }
                    .note("Note (only admins see it)"));
                }
                h
            });
        }

        if let Some(a) = ask {
            self.dev_open(a);
        } else if let Some(c) = confirm {
            self.dev_ask(c);
        }
        y
    }

    // ---- Announcements ----------------------------------------------------------------------------

    pub(crate) fn dev_announcements(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        if self.dev_opened("announcements") {
            reload(ANNOUNCEMENTS);
        }
        let sent = get(ANNOUNCEMENTS, preview);
        let mut y = self.adv_section_head("New announcement", "It shows at the top of everyone\u{2019}s screen within seconds, until they close it.", x, y, w, 0.0) + 20.0;

        // The form beside the preview (dl-dev-compose: two columns at least 280 wide, 32 apart)
        let two = w >= 280.0 * 2.0 + 32.0;
        let fw = if two { (w - 32.0) / 2.0 } else { w };
        let mut fy = self.dev_field("dev:ann-title", "Title", "Up to 120 characters", "", x, y, fw) + 20.0;
        fy = self.dev_area("dev:ann-body", "Text", "Up to 600 characters", x, fy, fw) + 20.0;
        fy = self.dev_field("dev:ann-link", "Link", "Optional. A full https:// address, opened from the banner.", "https://", x, fy, fw) + 20.0;
        if let Some(p) = self.tabs.developer.ann_problem {
            fy += self.dev_danger("dev-ann-problem", p, None, x, fy, fw, true).0 + 20.0;
        }
        let text = |ui: &Ui, k: &str| ui.text.get(k).cloned().unwrap_or_default();
        let (title, body, link) = (text(self, "dev:ann-title"), text(self, "dev:ann-body"), text(self, "dev:ann-link"));
        if self.button("dev-ann-send", "Send to everyone", Some("bell"), x, fy, true, false) {
            self.tabs.developer.ann_problem = announcement_problem(&title, &body, &link);
            if self.tabs.developer.ann_problem.is_none() {
                self.dev_ask(Confirm::new(
                    "Send to everyone using Evi?".into(),
                    "Everyone with Discord open sees it within seconds. You can withdraw it later.",
                    "Send to everyone",
                    false,
                    Action::Announce { title: clean(&title), body: clean(&body), link: clean(&link) },
                ));
            }
        }
        fy += 34.0;
        let (px, py, pw) = if two { (x + fw + 32.0, y, fw) } else { (x, fy + 24.0, w) };
        let pb = self.dev_banner(title.trim(), body.trim(), link.trim(), px, py, pw);
        y = fy.max(pb);

        // Sent
        y = self.adv_section_head("Sent", "", x, y + 40.0, w, 0.0) + 20.0;
        if let Some(e) = sent.error.clone() {
            let (h, retry) = self.dev_load_error("dev-ann-retry", &e, x, y, w);
            if retry {
                reload(ANNOUNCEMENTS);
            }
            return y + h;
        }
        let Some(v) = sent.value.clone() else { return self.dev_loading("bell", x, y, w) };
        let items: Vec<Value> = list(&v, "announcements").into_iter().filter(|a| a.get("id").is_some_and(Value::is_i64)).cloned().collect();
        if items.is_empty() {
            return y + self.empty_state("bell", "Nothing sent yet", "Announcements you send show up here.", None, x, y, w).0;
        }
        let mut withdraw = None;
        y = self.dev_list(&items, x, y, w, 12.0, |ui, a, x, y, w, at| {
            let id = a["id"].as_i64().unwrap_or(0);
            let withdrawn = a.get("withdrawnAt").is_some_and(Value::is_number);
            let mut title = vec![Bit::Text(s(a, "title"), ts(16.0, 600, ui.c.strong, 20.0))];
            if withdrawn {
                title.push(Bit::Badge("Withdrawn".into(), false));
            }
            let when = time_ago(n(a, "at"));
            let by = who(a.get("by")).map_or(when.clone(), |b| format!("By {b}, {when}"));
            let lines = [(s(a, "body"), ts(14.0, 400, ui.c.subtle, 18.0)), (by, ts(12.0, 400, ui.c.muted, 16.0))];
            let buttons: &[(&str, Kind)] = if withdrawn { &[] } else { &[("Withdraw", Kind::Secondary)] };
            let (h, clicked) = ui.dev_row_head(&format!("dev-ann:{id}"), buttons, true, x, y, w, at.is_some(), |ui, x, y, w, draw| ui.dev_lines(&title, &lines, x, y, w, draw));
            if clicked.is_some() {
                withdraw = Some((id, s(a, "title")));
            }
            h
        });
        if let Some((id, title)) = withdraw {
            self.dev_ask(Confirm::new(
                format!("Withdraw \u{201c}{title}\u{201d}?"),
                "It leaves every screen it\u{2019}s on and isn\u{2019}t shown again.",
                "Withdraw",
                true,
                Action::Withdraw { id },
            ));
        }
        y
    }

    /// The banner people get (ui/Announcements.tsx), drawn in place in its preview box; returns the bottom
    fn dev_banner(&mut self, title: &str, body: &str, link: &str, x: f32, y: f32, w: f32) -> f32 {
        let bw = (w - 32.0).min(520.0);
        let bx = x + (w - bw) / 2.0;
        let open_w = if link.is_empty() { 0.0 } else { self.p.measure("Learn more", &ts(14.0, 500, self.c.strong, 18.0)).ceil() + 24.0 };
        let tx = bx + 12.0 + 32.0 + 12.0;
        let tw = bx + bw - 8.0 - if open_w > 0.0 { open_w + 12.0 } else { 0.0 } - tx;
        let title = if title.is_empty() { "Your title shows here" } else { title };
        let from_s = ts(12.0, 500, self.c.muted, 16.0);
        let title_s = ts(14.0, 600, self.c.strong, 18.0);
        let body_s = ts(14.0, 400, self.c.subtle, 18.0);
        let th = self.p.layout(title, &title_s, tw, true).2;
        let bh = if body.is_empty() { 0.0 } else { self.p.layout(body, &body_s, tw, true).2 };
        let text_h = 16.0 + th + bh;
        let banner_h = text_h.max(32.0) + 24.0;
        let boxr = Rect::new(x, y, w, banner_h + 48.0);
        self.p.fill(boxr, 12.0, self.c.group);
        let by = y + 24.0;
        let r = Rect::new(bx, by, bw, banner_h);
        for i in 0..4 {
            let f = i as f32;
            self.p.fill(Rect::new(r.x - f, r.y - f + 4.0, r.w + 2.0 * f, r.h + 2.0 * f), 12.0 + f, Colour([0.0, 0.0, 0.0, 0.04]));
        }
        self.p.fill(r, 12.0, self.c.popout);
        self.p.stroke(r, 12.0, 1.0, self.c.divider);
        let cy = by + (banner_h - 32.0) / 2.0;
        self.p.circle(bx + 12.0 + 16.0, cy + 16.0, 16.0, self.c.brand.alpha(0.18));
        self.icon("bell", bx + 12.0 + 7.0, cy + 7.0, 18.0, self.c.brand);
        let ty = by + (banner_h - text_h) / 2.0;
        self.p.text("From Evi\u{2019}s team", tx, ty, tw, &from_s, false);
        self.p.text(title, tx, ty + 16.0, tw, &title_s, true);
        if !body.is_empty() {
            self.p.text(body, tx, ty + 16.0 + th, tw, &body_s, true);
        }
        if open_w > 0.0 {
            let lr = Rect::new(bx + bw - 8.0 - open_w, by + (banner_h - 32.0) / 2.0, open_w, 32.0);
            self.p.fill(lr, 8.0, self.c.brand);
            self.p.text("Learn more", lr.x + 12.0, lr.y + 7.0, open_w, &ts(14.0, 500, Colour::hex("#ffffff"), 18.0), false);
        }
        boxr.bottom()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcements_checked_like_evi_rest() {
        assert_eq!(announcement_problem("  ", "", ""), Some("Write a title first."));
        assert_eq!(announcement_problem(&"a".repeat(121), "", ""), Some("That\u{2019}s too long: titles are up to 120 characters and text up to 600."));
        assert_eq!(announcement_problem("Hi", &"b".repeat(601), ""), Some("That\u{2019}s too long: titles are up to 120 characters and text up to 600."));
        assert_eq!(announcement_problem("Hi", "", "http://evi.rest"), Some("The link has to be a full https:// address."));
        assert_eq!(announcement_problem("Hi", "", "https://evi.rest/a b"), Some("The link has to be a full https:// address."));
        assert_eq!(announcement_problem("Hi\u{7}", "", " https://evi.rest "), None);
        assert_eq!(clean("\u{1}Hi\u{7f} "), "Hi");
    }

    #[test]
    fn uploads_read_like_devadmin() {
        let raw = serde_json::json!({ "submissions": [
            { "id": 3, "status": "pending", "plugin": "x", "version": "1.0.1", "published": "1.0.0", "channel": "beta",
              "author": { "slug": "al" }, "createdAt": 5, "code": "c", "nativeCode": "n", "scan": { "patchFinds": [1, 2], "clipboardRead": true } },
            { "id": "4", "status": "pending" },
            { "id": 5, "status": "approved" }
        ]});
        let u = uploads(Some(&raw), false);
        assert_eq!(u.len(), 1);
        assert_eq!((u[0].name.as_str(), u[0].author.as_str(), u[0].beta), ("x", "al", true));
        assert_eq!(u[0].native.as_deref(), Some("n"));
        let sc = u[0].scan.as_ref().unwrap();
        assert_eq!((sc.patches, sc.clipboard), (2.0, true));
        let t = uploads(Some(&serde_json::json!({ "submissions": [{ "id": 1, "status": "pending", "theme": "t", "css": "a{}", "scan": { "hosts": [{ "host": "a.com", "allowed": true }, { "host": "b.com" }] } }] })), true);
        assert_eq!(t[0].blocked, ["b.com"]);
        assert_eq!(t[0].code, "a{}");
    }
}
