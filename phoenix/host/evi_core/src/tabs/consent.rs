//! Plugins > Consent, and the window that also asks right after a plugin is installed.

use std::collections::HashSet;

use crate::data;
use crate::paint::{self, Colour, Rect};
use crate::plugins::services::consent::{self, Need};
use crate::ui::{ts, Dialog, Menu, Ui, SETTINGS_PAD};

const ROW_H: f32 = 60.0;
const HEAD_H: f32 = 40.0;
const LIST_FROM: usize = 3;
const PICKER: &str = "consent-account";

#[derive(Clone)]
pub(crate) struct Account {
    id: u64,
    name: String,
    face: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Standing {
    Free,
    Waiting,
    Allowed,
    Partly,
    Refused,
}

const GROUPS: [(&str, &[Standing]); 4] = [
    ("Not answered", &[Standing::Waiting]),
    ("Allowed", &[Standing::Allowed, Standing::Partly]),
    ("Not allowed", &[Standing::Refused]),
    ("No consent needed", &[Standing::Free]),
];

struct Undo {
    message: String,
    account: u64,
    before: Vec<(String, Need, Option<bool>)>,
}

pub struct State {
    account: Option<u64>,
    about: Option<u64>,
    folded: HashSet<&'static str>,
    filter: usize,
    undo: Option<Undo>,
}

impl Default for State {
    fn default() -> Self {
        State { account: None, about: None, folded: HashSet::from([GROUPS[3].0]), filter: 0, undo: None }
    }
}

fn standing(id: &str, account: u64, needs: &[Need]) -> Standing {
    if needs.is_empty() {
        return Standing::Free;
    }
    let answers: Vec<Option<bool>> = needs.iter().map(|n| n.of.answer_on(id, account, &n.scope)).collect();
    if answers.iter().all(|a| *a == Some(true)) {
        Standing::Allowed
    } else if answers.contains(&Some(true)) {
        Standing::Partly
    } else if answers.contains(&None) {
        Standing::Waiting
    } else {
        Standing::Refused
    }
}

fn needs_of(id: &str) -> Vec<Need> {
    consent::needs(id).unwrap_or_default()
}

/// Previews have no Discord to ask: EVI_CONSENT_PREVIEW sets how many sample accounts they show.
fn accounts(preview: bool) -> Vec<Account> {
    if let Some(n) = std::env::var("EVI_CONSENT_PREVIEW").ok().filter(|_| preview).and_then(|n| n.parse::<u64>().ok()) {
        return (1..=n)
            .map(|id| Account { id, name: if id == 5 { "averylongusernamewith32character".into() } else { format!("account{id}") }, face: super::store::avatar_url(&(id << 22).to_string(), None, 64) })
            .collect();
    }
    crate::discord::signed_in().into_iter().map(|(id, name, picture)| Account { id, name, face: super::store::avatar_url(&id.to_string(), picture.as_deref(), 64) }).collect()
}

impl Ui {
    fn consent_look(&self, s: Standing) -> (&'static str, &'static str, Colour) {
        match s {
            Standing::Allowed => ("Allowed", "circleCheck", self.c.positive),
            Standing::Partly => ("Partly allowed", "circleCheck", self.c.warning),
            Standing::Refused => ("Not allowed", "circleCross", self.c.critical),
            Standing::Waiting => ("Not answered", "circleError", self.c.warning),
            Standing::Free => ("", "", self.c.subtle),
        }
    }

    fn consent_shown_account(&self, all: &[Account]) -> Option<Account> {
        let find = |id: Option<u64>| all.iter().find(|a| Some(a.id) == id).cloned();
        find(self.tabs.consent.account).or_else(|| find(consent::account())).or_else(|| all.first().cloned())
    }

    fn consent_waiting(&self, account: u64) -> usize {
        self.data.plugins.iter().filter(|p| standing(&p.id, account, &needs_of(&p.id)) == Standing::Waiting).count()
    }

    pub(crate) fn consent_count(&self) -> u64 {
        self.consent_shown_account(&accounts(self.data.read_only)).map_or(0, |a| self.consent_waiting(a.id) as u64)
    }

    fn check_mark(&mut self, on: bool, partly: bool, x: f32, y: f32) {
        let r = Rect::new(x, y, 24.0, 24.0);
        if on || partly {
            self.p.fill(r, 6.0, self.c.brand);
            if partly {
                self.p.fill(Rect::new(x + 6.0, y + 11.0, 12.0, 2.0), 1.0, self.c.on_accent);
            } else {
                self.icon("tick", x + 4.0, y + 4.0, 16.0, self.c.on_accent);
            }
        } else {
            self.p.fill(r, 6.0, self.c.input);
            self.p.stroke(r, 6.0, 1.0, self.c.muted);
        }
    }

    pub(crate) fn tab_consent(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let mut cy = y;
        let intro = "Manage which permissions your plugins have on each account. Click a plugin to see what it does and what it has access to.";
        cy += self.p.text(intro, x, cy, w, &ts(14.0, 400, self.c.subtle, 18.0), true).1 + 16.0;

        let all = accounts(self.data.read_only);
        let Some(account) = self.consent_shown_account(&all) else {
            let (h, _) = self.empty_state("people", "No account yet", "Your accounts show up here once Discord has signed in to them.", None, x, cy, w);
            return cy + h;
        };
        cy = self.consent_accounts(&all, &account, x, cy, w) + 16.0;

        self.search("consent-search", "Search plugins", Rect::new(x, cy, w - 8.0 - 190.0, 40.0));
        let options = ["All plugins", "Not answered", "Allowed", "Not allowed"].map(String::from).to_vec();
        if let Some(i) = self.dropdown("consent-filter", options, self.tabs.consent.filter, Rect::new(x + w - 190.0, cy, 190.0, 40.0)) {
            self.tabs.consent.filter = i;
        }
        cy += 40.0 + 24.0;

        let list: Vec<(data::Plugin, Vec<Need>, Standing)> = self
            .data
            .plugins
            .iter()
            .map(|p| {
                let needs = needs_of(&p.id);
                let s = standing(&p.id, account.id, &needs);
                (p.clone(), needs, s)
            })
            .collect();
        let asking = list.iter().filter(|p| p.2 != Standing::Free).count();
        let allowed: Vec<&(data::Plugin, Vec<Need>, Standing)> = list.iter().filter(|p| matches!(p.2, Standing::Allowed | Standing::Partly)).collect();
        let status = format!("{} {}, {asking} ask for consent, {} allowed", list.len(), if list.len() == 1 { "plugin" } else { "plugins" }, allowed.len());
        let bw = self.button_w("Withdraw all", None);
        self.p.text(&status, x, cy + 8.0, w - bw - 16.0, &ts(14.0, 500, self.c.subtle, 18.0), false);
        if self.button("consent-withdraw-all", "Withdraw all", None, x + w - bw, cy, false, allowed.is_empty()) {
            let n = allowed.len();
            let every = allowed.iter().map(|p| (p.0.id.clone(), p.1.clone())).collect();
            self.consent_change(account.id, every, false, format!("Consent withdrawn from {n} {}.", if n == 1 { "plugin" } else { "plugins" }));
        }
        cy += 34.0 + 8.0;
        if let Some(message) = self.tabs.consent.undo.as_ref().filter(|u| u.account == account.id).map(|u| u.message.clone()) {
            let (h, clicked) = self.notice("consent-undo", &message, "Undo", x, cy, w);
            if clicked {
                if let Some(u) = self.tabs.consent.undo.take() {
                    for (id, need, answer) in &u.before {
                        consent::choose(id, u.account, need, *answer);
                    }
                }
            }
            cy += h + 8.0;
        }

        let q = self.text.get("consent-search").map_or(String::new(), |s| s.trim().to_lowercase());
        let filter = self.tabs.consent.filter;
        let narrowed = filter != 0 || !q.is_empty();
        let mut any = false;
        for (g, (title, of)) in GROUPS.into_iter().enumerate() {
            let rows: Vec<&(data::Plugin, Vec<Need>, Standing)> = list
                .iter()
                .filter(|p| of.contains(&p.2) && (filter == 0 || filter == g + 1))
                .filter(|p| q.is_empty() || p.0.name.to_lowercase().contains(&q) || p.0.description.to_lowercase().contains(&q))
                .collect();
            if rows.is_empty() {
                continue;
            }
            any = true;
            let open = narrowed || !self.tabs.consent.folded.contains(title);
            let r = Rect::new(x, cy, w, HEAD_H);
            let resp = self.hit(r);
            let hover = self.ease(&format!("consent-head:{title}"), resp.hover as u8 as f32, 0.15);
            if hover > 0.0 {
                self.p.fill(r, 8.0, self.c.hover.alpha(hover));
            }
            let turn = self.ease(&format!("consent-turn:{title}"), open as u8 as f32, 0.15);
            self.icon_turned("chevronRight", x + 8.0, cy + 12.0, 16.0, self.c.subtle, turn * 0.5);
            let s = ts(14.0, 600, self.c.default, 18.0);
            self.p.text(title, x + 32.0, cy + 11.0, w, &s, false);
            let tw = self.p.measure(title, &s);
            self.p.text(&rows.len().to_string(), x + 32.0 + tw + 8.0, cy + 11.0, 60.0, &ts(14.0, 500, self.c.muted, 18.0), false);
            if resp.clicked && !narrowed && !self.tabs.consent.folded.remove(title) {
                self.tabs.consent.folded.insert(title);
            }
            cy += HEAD_H;
            if open {
                cy += 4.0;
                let card = Rect::new(x, cy, w, rows.len() as f32 * ROW_H);
                self.p.fill(card, 12.0, self.c.group);
                self.p.stroke(card, 12.0, 1.0, self.c.border_group);
                for (i, (p, needs, s)) in rows.into_iter().enumerate() {
                    let r = Rect::new(x, cy + i as f32 * ROW_H, w, ROW_H);
                    if r.bottom() >= self.view.y && r.y <= self.view.bottom() {
                        self.consent_row(p, needs, *s, account.id, r, i > 0);
                    }
                }
                cy = card.bottom();
            }
            cy += 16.0;
        }
        if !any {
            let (h, clicked) = self.empty_state("search", "No plugins here", "Try another search or filter.", Some(("Show all plugins", "")), x, cy, w);
            if clicked {
                self.text.insert("consent-search".into(), String::new());
                self.tabs.consent.filter = 0;
            }
            cy += h;
        }
        cy
    }

    fn consent_accounts(&mut self, all: &[Account], on: &Account, x: f32, y: f32, w: f32) -> f32 {
        const H: f32 = 56.0;
        let name_s = ts(16.0, 600, self.c.strong, 20.0);
        let note_s = ts(12.0, 400, self.c.subtle, 16.0);
        if all.len() >= LIST_FROM {
            let r = Rect::new(x, y, w, H);
            let resp = self.hit(r);
            let open = self.menu.as_ref().is_some_and(|m| m.id == PICKER);
            let selected = all.iter().position(|a| a.id == on.id).unwrap_or(0);
            if resp.clicked {
                self.menu = (!open).then(|| Menu { id: PICKER.into(), anchor: r, options: vec![], selected, faces: vec![] });
            }
            if self.menu.as_ref().is_some_and(|m| m.id == PICKER) {
                let faces = all.iter().map(|a| (a.face.clone(), self.consent_waiting(a.id))).collect();
                if let Some(m) = self.menu.as_mut() {
                    (m.anchor, m.selected, m.faces) = (r, selected, faces);
                    m.options = all.iter().map(|a| a.name.clone()).collect();
                }
            }
            let open = self.menu.as_ref().is_some_and(|m| m.id == PICKER);
            self.p.fill(r, 12.0, self.c.group);
            self.p.stroke(r, 12.0, 1.0, if open { self.c.brand } else { self.c.control });
            self.general_avatar(&on.face, x + 15.0, y + 12.0, 32.0);
            let turn = self.ease("consent-account:turn", open as u8 as f32, 0.15);
            self.icon_turned("chevronDown", r.right() - 15.0 - 16.0, y + 20.0, 16.0, self.c.subtle, turn);

            let others: Vec<&Account> = all.iter().filter(|a| a.id != on.id).collect();
            let more = others.len().saturating_sub(3);
            let mut right = r.right() - 15.0 - 16.0 - 12.0;
            if more > 0 {
                let label = format!("+{more}");
                let s = ts(12.0, 600, self.c.strong, 16.0);
                let tw = self.p.measure(&label, &s).ceil();
                let pw = (tw + 12.0).max(24.0);
                let pill = Rect::new(right - pw, y + 16.0, pw, 24.0);
                self.p.fill(pill, 12.0, self.c.emphasis);
                self.p.text(&label, pill.x + (pw - tw) / 2.0, pill.y + 4.0, pw, &s, false);
                right = pill.x - 4.0;
            }
            for a in others.into_iter().take(3).rev() {
                self.p.circle(right - 12.0, y + 28.0, 14.0, self.c.pane);
                self.p.circle(right - 12.0, y + 28.0, 14.0, self.c.group);
                self.general_avatar(&a.face, right - 24.0, y + 16.0, 24.0);
                right -= 16.0;
            }
            let tw = right - 24.0 - (x + 59.0);
            self.p.text_lines(&on.name, x + 59.0, y + 10.0, tw, &name_s, 1);
            self.p.text(&format!("{} not answered", self.consent_waiting(on.id)), x + 59.0, y + 30.0, tw, &note_s, false);
            match self.menu_pick.take() {
                Some((id, i)) if id == PICKER => self.tabs.consent.account = all.get(i).map(|a| a.id),
                other => self.menu_pick = other,
            }
            return r.bottom();
        }
        let cw = (w - 8.0 * (all.len() - 1) as f32) / all.len() as f32;
        for (i, a) in all.iter().enumerate() {
            let r = Rect::new(x + i as f32 * (cw + 8.0), y, cw, H);
            let picked = a.id == on.id;
            let resp = self.hit(r);
            self.p.fill(r, 12.0, self.c.group);
            self.p.stroke(r, 12.0, 1.0, if picked { self.c.brand } else { self.c.border_group });
            self.general_avatar(&a.face, r.x + 15.0, y + 12.0, 32.0);
            let tw = cw - 59.0 - if picked { 47.0 } else { 15.0 };
            self.p.text_lines(&a.name, r.x + 59.0, y + 10.0, tw, &name_s, 1);
            let here = if consent::account() == Some(a.id) { "Using now" } else { "Signed in" };
            let note = match self.consent_waiting(a.id) {
                0 => here.to_string(),
                n => format!("{here} \u{b7} {n} not answered"),
            };
            self.p.text_lines(&note, r.x + 59.0, y + 30.0, tw, &note_s, 1);
            if picked {
                self.icon("circleCheck", r.right() - 15.0 - 20.0, y + 18.0, 20.0, self.c.brand);
            }
            if resp.clicked {
                self.tabs.consent.account = Some(a.id);
            }
        }
        y + H
    }

    fn consent_row(&mut self, p: &data::Plugin, needs: &[Need], s: Standing, account: u64, r: Rect, line: bool) {
        let asks = !needs.is_empty();
        let check = Rect::new(r.right() - 54.0, r.y, 54.0, r.h);
        let main = Rect::new(r.x, r.y, r.w - if asks { check.w } else { 0.0 }, r.h);
        let resp = self.hit(main);
        let hover = self.ease(&format!("consent:{}:h", p.id), resp.hover as u8 as f32, 0.15);
        if hover > 0.0 {
            self.p.fill(r.inset(4.0, 4.0), 8.0, self.c.hover.alpha(hover));
        }
        if line {
            self.p.fill(Rect::new(r.x + 1.0, r.y, r.w - 2.0, 1.0), 0.0, self.c.divider);
        }
        self.glyph(&p.name, r.x + 15.0, r.y + 12.0, 36.0);
        let mut right = main.right() - if asks { 0.0 } else { 15.0 } - 16.0;
        self.icon("chevronRight", right, r.y + 22.0, 16.0, self.c.muted);
        let (word, icon, colour) = self.consent_look(s);
        if asks {
            let ws = ts(14.0, 500, colour, 18.0);
            let ww = self.p.measure(word, &ws).ceil();
            right -= 12.0 + ww;
            self.p.text(word, right, r.y + 21.0, ww + 2.0, &ws, false);
            right -= 6.0 + 16.0;
            self.icon(icon, right, r.y + 22.0, 16.0, colour);
        }
        let tx = r.x + 15.0 + 36.0 + 12.0;
        let tw = right - 12.0 - tx;
        self.p.text_lines(&p.name, tx, r.y + 11.0, tw, &ts(16.0, 600, self.c.strong, 20.0), 1);
        let summary = if asks {
            needs.iter().enumerate().map(|(i, n)| if i == 0 { n.summary() } else { consent::uncapital(&n.summary()) }).collect::<Vec<_>>().join(", ")
        } else if consent::needs(&p.id).is_none() {
            "Turn it on to see what it asks for".into()
        } else {
            p.description.clone()
        };
        self.p.text_lines(&summary, tx, r.y + 31.0, tw, &ts(14.0, 400, self.c.subtle, 18.0), 1);
        if asks {
            let on = s == Standing::Allowed;
            let pressed = self.hit(check).clicked;
            self.check_mark(on, s == Standing::Partly, check.x + 15.0, r.y + 18.0);
            if pressed {
                let message = if on { format!("Consent withdrawn from {}.", p.name) } else { format!("{} is allowed.", p.name) };
                self.consent_change(account, vec![(p.id.clone(), needs.to_vec())], !on, message);
            }
        }
        if resp.clicked {
            self.tabs.consent.about = Some(account);
            self.open_dialog(Dialog::Consent(p.id.clone()));
        }
    }

    fn consent_change(&mut self, account: u64, plugins: Vec<(String, Vec<Need>)>, allow: bool, message: String) {
        let mut before = Vec::new();
        for (id, needs) in plugins {
            for need in needs {
                before.push((id.clone(), need.clone(), need.of.answer_on(&id, account, &need.scope)));
                consent::choose(&id, account, &need, Some(allow));
            }
        }
        self.tabs.consent.undo = Some(Undo { message, account, before });
    }

    /// Returns whether it opened a window.
    pub(crate) fn consent_next(&mut self) -> bool {
        if self.dialog.is_some() || self.data.read_only {
            return false;
        }
        let Some(id) = consent::wanted() else { return false };
        if !self.data.plugins.iter().any(|p| p.id == id) {
            self.data.reread();
        }
        if !self.data.plugins.iter().any(|p| p.id == id) {
            consent::closed(&id);
            return false;
        }
        self.tabs.consent.about = consent::account();
        self.open_dialog(Dialog::Consent(id));
        true
    }

    pub(crate) fn consent_dialog(&mut self, window: Rect, id: &str, t: f32) {
        let all = accounts(self.data.read_only);
        let about = self.tabs.consent.about;
        let plugin = self.data.plugins.iter().find(|p| p.id == id).cloned();
        let (Some(p), Some(account)) = (plugin, all.iter().find(|a| Some(a.id) == about).cloned()) else {
            consent::closed(id);
            self.dialog = None;
            return;
        };
        let asking = consent::is_wanted(id);
        if asking {
            consent::shown(id);
        }
        let needs = needs_of(id);
        let access = crate::plugins::other_access(id);
        let w = 560.0_f32.min(window.w - 48.0);
        let inner = w - 2.0 * SETTINGS_PAD;
        const HEAD: f32 = 76.0;
        const FOOT: f32 = 67.0;
        let content = self.consent_body(&p, &needs, &access, account.id, None, 0.0, 0.0, inner);
        let h = (HEAD + content + 24.0 + FOOT).min(780.0_f32.min(window.h - 48.0));
        let r = Rect::new(window.x + (window.w - w) / 2.0, window.y + (window.h - h) / 2.0, w, h);
        self.p.set_transform(&paint::scaled(0.95 + 0.05 * t, r.x + w / 2.0, r.y + h / 2.0));
        self.p.push_layer(Rect::new(r.x - 1.0, r.y - 1.0, w + 2.0, h + 2.0), t);
        self.p.fill(r, 16.0, self.c.dialog);
        self.p.stroke(r, 16.0, 1.0, self.c.popout_border);
        let ix = r.x + SETTINGS_PAD;
        self.glyph(&p.name, ix, r.y + 18.0, 40.0);
        self.p.text_lines(&p.name, ix + 52.0, r.y + 18.0, inner - 52.0 - 44.0, &ts(20.0, 600, self.c.strong, 24.0), 1);
        self.p.text_lines(&Self::byline(&p), ix + 52.0, r.y + 42.0, inner - 52.0 - 44.0, &ts(12.0, 400, self.c.muted, 16.0), 1);
        if self.icon_button("dialog-close", "close", r.right() - 42.0, r.y + 12.0) {
            self.close_dialog();
        }

        let body = Rect::new(r.x, r.y + HEAD, w, h - HEAD - FOOT);
        let max_scroll = (content + 24.0 - body.h).max(0.0);
        let mut scroll = *self.anim.get("dialog:scroll").unwrap_or(&0.0);
        if self.mouse.is_some_and(|(x, y)| body.contains(x, y)) {
            scroll -= self.input.wheel / 120.0 * 60.0;
        }
        scroll = scroll.clamp(0.0, max_scroll);
        self.anim.insert("dialog:scroll".into(), scroll);
        self.p.clip(body);
        self.consent_body(&p, &needs, &access, account.id, Some(body), ix, body.y - scroll, inner);
        self.p.unclip();
        self.body_scrollbar(body, scroll, max_scroll);

        let fy = r.bottom() - FOOT;
        self.p.fill(Rect::new(r.x + 1.0, fy, w - 2.0, 1.0), 0.0, self.c.divider);
        let by = fy + 16.0;
        let s = standing(id, account.id, &needs);
        let mut right = r.right() - SETTINGS_PAD;
        let unanswered: Vec<Need> = needs.iter().filter(|n| n.of.answer_on(id, account.id, &n.scope).is_none()).cloned().collect();
        let mut answer = None;
        if s == Standing::Waiting {
            let label = if needs.len() > 1 { "Allow all" } else { "Allow" };
            right -= self.button_w(label, None);
            if self.button("consent-allow", label, None, right, by, true, false) {
                answer = Some((needs.clone(), true));
            }
            right -= 8.0 + self.button_w("Don\u{2019}t allow", None);
            if self.button("consent-refuse", "Don\u{2019}t allow", None, right, by, false, false) {
                answer = Some((unanswered, false));
            }
        } else {
            right -= self.button_w("Done", None);
            if self.button("dialog-done", "Done", None, right, by, false, false) {
                self.close_dialog();
            }
            if matches!(s, Standing::Refused | Standing::Partly) {
                let label = if needs.len() > 1 { "Allow all" } else { "Allow" };
                right -= 8.0 + self.button_w(label, None);
                if self.button("consent-allow", label, None, right, by, true, false) {
                    answer = Some((needs.clone(), true));
                }
            }
            if matches!(s, Standing::Allowed | Standing::Partly) {
                right -= 8.0 + self.button_w("Withdraw consent", None);
                if self.danger_button("consent-withdraw", "Withdraw consent", right, by) {
                    answer = Some((needs.clone(), false));
                }
            }
        }
        if s != Standing::Free {
            let (word, icon, colour) = self.consent_look(s);
            let ws = ts(14.0, 500, colour, 18.0);
            let ww = self.p.measure(word, &ws).ceil();
            self.icon(icon, ix, by + 9.0, 16.0, colour);
            self.p.text(word, ix + 22.0, by + 8.0, ww + 2.0, &ws, false);
            let on_s = ts(14.0, 400, self.c.subtle, 18.0);
            let mut tx = ix + 22.0 + ww + 5.0;
            self.p.text("on", tx, by + 8.0, 24.0, &on_s, false);
            tx += self.p.measure("on", &on_s).ceil() + 7.0;
            self.general_avatar(&account.face, tx, by + 5.0, 24.0);
            tx += 30.0;
            self.p.text_lines(&account.name, tx, by + 8.0, (right - 12.0 - tx).max(0.0), &ts(14.0, 600, self.c.strong, 18.0), 1);
        }
        self.p.pop_layer();
        self.p.set_transform(&paint::IDENTITY);
        if let Some((needs, allow)) = answer {
            for need in &needs {
                consent::choose(id, account.id, need, Some(allow));
            }
            self.tabs.consent.undo = None;
            if asking {
                self.close_dialog();
            }
        }
        if self.released && !self.clicked_any && !r.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some_and(|(x, y)| !r.contains(x, y)) {
            self.close_dialog();
        }
    }

    /// Returns the height. With `body` None it only measures.
    #[allow(clippy::too_many_arguments)]
    fn consent_body(&mut self, p: &data::Plugin, needs: &[Need], access: &[String], account: u64, body: Option<Rect>, x: f32, y: f32, w: f32) -> f32 {
        let head_s = ts(14.0, 600, self.c.strong, 18.0);
        let line_s = ts(14.0, 400, self.c.default, 18.0);
        let quiet_s = ts(14.0, 400, self.c.subtle, 18.0);
        let mut cy = y;
        macro_rules! say {
            ($text:expr, $x:expr, $w:expr, $s:expr) => {{
                let (laid, _, h) = self.p.layout($text, $s, $w, true);
                if body.is_some() {
                    self.p.draw_layout(&laid, $x, cy, $s.colour);
                }
                cy += h;
            }};
        }
        say!("What it does", x, w, &head_s);
        cy += 6.0;
        say!(&p.description, x, w, &ts(16.0, 400, self.c.default, 22.0));
        cy += 20.0;
        say!("What you consent to", x, w, &head_s);
        cy += 8.0;
        if needs.is_empty() {
            let none = if consent::needs(&p.id).is_none() { "Turn it on to see what it asks for." } else { "No consent needed." };
            say!(none, x, w, &quiet_s);
        }
        for (i, need) in needs.iter().enumerate() {
            if i > 0 {
                cy += 8.0;
            }
            let (tx, tw) = (x + 15.0 + 32.0, w - 15.0 - 32.0 - 15.0);
            let bullets: Vec<_> = (need.of.can)(&need.scope).iter().map(|c| self.p.layout(c, &line_s, tw - 16.0, true)).collect();
            let without = format!("Without it, {}", consent::uncapital(need.of.refused));
            let (without, _, without_h) = self.p.layout(&without, &quiet_s, tw, true);
            let why = (!need.why.is_empty()).then(|| self.p.layout(&format!("Why: {}", need.why), &line_s, tw, true));
            let why_h = why.as_ref().map_or(0.0, |w| w.2 + 4.0);
            let h = 14.0 + 24.0 + 8.0 + bullets.iter().map(|b| b.2 + 4.0).sum::<f32>() + 4.0 + why_h + without_h + 14.0;
            if let Some(body) = body {
                let card = Rect::new(x, cy, w, h);
                self.p.fill(card, 12.0, self.c.group);
                self.p.stroke(card, 12.0, 1.0, self.c.border_group);
                self.icon(need.of.icon, x + 15.0, cy + 16.0, 20.0, self.c.default);
                self.p.text_lines(need.of.title, tx, cy + 16.0, tw - 40.0, &ts(16.0, 600, self.c.strong, 20.0), 1);
                let on = need.of.answer_on(&p.id, account, &need.scope) == Some(true);
                let hit = Rect::new(card.right() - 15.0 - 34.0, cy + 4.0, 44.0, 44.0);
                let pressed = self.hit(hit).clicked && body.contains(self.press_at.0, self.press_at.1);
                self.check_mark(on, false, card.right() - 15.0 - 24.0, cy + 14.0);
                if pressed {
                    consent::choose(&p.id, account, need, Some(!on));
                    self.tabs.consent.undo = None;
                }
                let mut ty = cy + 14.0 + 24.0 + 8.0;
                for (text, _, h) in &bullets {
                    self.p.circle(tx + 5.0, ty + 9.0, 2.0, self.c.default);
                    self.p.draw_layout(text, tx + 16.0, ty, line_s.colour);
                    ty += h + 4.0;
                }
                if let Some((why, ..)) = &why {
                    self.p.draw_layout(why, tx, ty + 4.0, line_s.colour);
                }
                self.p.draw_layout(&without, tx, ty + 4.0 + why_h, quiet_s.colour);
            }
            cy += h;
        }
        if !access.is_empty() {
            cy += 20.0;
            say!("Other access", x, w, &head_s);
            cy += 6.0;
            for a in access {
                if body.is_some() {
                    self.p.circle(x + 5.0, cy + 9.0, 2.0, self.c.subtle);
                }
                say!(a, x + 16.0, w - 16.0, &quiet_s);
                cy += 4.0;
            }
        }
        cy - y
    }
}
