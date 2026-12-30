//! Evi's pages, drawn natively: the same layout, sizes and colours as Evi's settings in Discord's
//! desktop app (src/renderer/ui/styles.css), in Phoenix's own colour tokens and Discord's fonts.
//!
//! Immediate mode: every frame lays the page out from Evi's data and draws it, and each control
//! checks the mouse against where it was just drawn. Only what has to outlive a frame (the tab
//! each page is on, scroll positions, text typed, animations) is kept between frames.

use std::collections::HashMap;
use std::time::{Duration, Instant};


use crate::data::{self, Data};
use crate::plugins::UiItem;
use crate::paint::{self, Colour, Painter, Rect, TextStyle, Tokens};

#[derive(Clone, Debug)]
pub struct Input {
    /// Over Evi's page, in CSS px from the pane's top-left
    pub mouse: Option<(f32, f32)>,
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    /// The right button was let go
    pub right: bool,
    pub press_at: (f32, f32),
    /// WM_MOUSEWHEEL units (120 a notch), down is negative
    pub wheel: f32,
    pub chars: Vec<char>,
    pub keys: Vec<u32>,
    /// The last of `chars` comes from a key held down
    pub held: bool,
}

pub(crate) mod boxes;
pub(crate) mod cards;
pub(crate) mod corners;
pub(crate) mod dialogs;
mod drops;
mod extensions;
mod field;
mod layout;
pub(crate) mod panels;
pub(crate) mod people;
pub(crate) mod pictures;
pub(crate) mod plugin_windows;
pub(crate) mod tips;
#[cfg(all(test, windows))]
mod window_tests;
#[cfg(all(test, not(windows)))]
#[path = "ui/memory_tests.rs"]
mod window_tests;

impl Input {
    pub const fn new() -> Input {
        Input { mouse: None, down: false, pressed: false, released: false, right: false, press_at: (0.0, 0.0), wheel: 0.0, chars: Vec::new(), keys: Vec::new(), held: false }
    }
}

impl Default for Input {
    fn default() -> Input {
        Input::new()
    }
}

/// Evi's --dl-* variables (styles.css), resolved against Phoenix's tokens.
pub(crate) struct Dl {
    pub(crate) strong: Colour,
    pub(crate) default: Colour,
    pub(crate) subtle: Colour,
    pub(crate) muted: Colour,
    pub(crate) positive: Colour,
    pub(crate) warning: Colour,
    pub(crate) critical: Colour,
    pub(crate) interactive: Colour,
    pub(crate) interactive_hover: Colour,
    pub(crate) interactive_active: Colour,
    pub(crate) pane: Colour,
    /// Phoenix's settings sidebar, under its edge line
    pub(crate) sidebar: Colour,
    pub(crate) group: Colour,
    pub(crate) emphasis: Colour,
    pub(crate) hover: Colour,
    pub(crate) selected: Colour,
    pub(crate) input: Colour,
    pub(crate) border_group: Colour,
    pub(crate) divider: Colour,
    pub(crate) control: Colour,
    pub(crate) brand: Colour,
    pub(crate) focus: Colour,
    pub(crate) danger: Colour,
    pub(crate) popout: Colour,
    pub(crate) popout_border: Colour,
    pub(crate) tooltip: Colour,
    /// Evi's dialogs on the desktop
    pub(crate) dialog: Colour,
    pub(crate) thumb: Colour,
    pub(crate) on_accent: Colour,
}

impl Dl {
    pub(crate) fn new(t: &Tokens) -> Dl {
        let hex = |name: &str, fallback: &str| t.maybe(name).unwrap_or_else(|| Colour::hex(fallback));
        // Phoenix's own page is under Evi's, and Evi's page under its menus: a theme or a wallpaper that
        // makes these see-through mustn't show it
        let solid = |c: Colour| Colour([c.0[0], c.0[1], c.0[2], 1.0]);
        Dl {
            strong: t.get("text-strong"),
            default: t.get("text-default"),
            subtle: t.get("text-subtle"),
            muted: t.get("text-muted"),
            positive: t.get("text-feedback-positive"),
            warning: t.get("text-feedback-warning"),
            critical: t.get("text-feedback-critical"),
            interactive: t.get("interactive-text-default"),
            interactive_hover: t.get("interactive-text-hover"),
            interactive_active: t.get("interactive-text-active"),
            pane: solid(t.get("background-base-low")),
            sidebar: t.get("background-base-lowest"),
            group: t.get("background-mod-subtle"),
            emphasis: t.get("background-mod-normal"),
            hover: t.get("interactive-background-hover"),
            selected: t.get("interactive-background-selected"),
            input: t.get("input-background-default"),
            border_group: t.get("border-muted"),
            divider: t.get("border-subtle"),
            control: t.get("border-normal"),
            brand: hex("brand-500", "#5865f2"),
            focus: t.get("border-focus"),
            danger: hex("status-danger", "#da373c"),
            popout: solid(t.maybe("background-surface-higher").unwrap_or_else(|| t.get("background-surface-high"))),
            popout_border: t.get("border-subtle"),
            tooltip: solid(t.get("background-surface-high")),
            dialog: solid(t.get("background-base-lower")),
            thumb: hex("scrollbar-thin-thumb", "#595a63"),
            on_accent: hex("text-on-accent", "#ffffff"),
        }
    }
}

pub(crate) fn ts(size: f32, weight: u16, colour: Colour, line: f32) -> TextStyle {
    TextStyle::new(size, weight, colour).line(line)
}

/// A page's tabs. (Developers, evi.rest's admins' page, is only in the sidebar for them: lib.rs)
pub(crate) fn tabs_of(page: &str) -> &'static [Tab] {
    PAGES.iter().find(|p| p.0 == page).map_or(&[][..], |p| p.1)
}

/// One tab of a page: (id, label, icon)
pub(crate) type Tab = (&'static str, &'static str, &'static str);

pub(crate) const PAGES: [(&str, &[Tab]); 5] = [
    ("plugins", &[("installed", "Installed", "circleCheck"), ("consent", "Consent", "shield"), ("store", "Store", "store"), ("inbox", "Inbox", "bell")]),
    (
        "themes",
        &[
            ("installed", "Installed", "circleCheck"),
            ("store", "Store", "store"),
            ("editor", "Editor", "pencil"),
            ("wallpaper", "Wallpaper", "image"),
            ("quickcss", "Quick CSS", "code"),
        ],
    ),
    ("general", &[("updates", "Updates", "download"), ("account", "Account", "people"), ("backup", "Backup", "folder")]),
    (
        "advanced",
        &[("patches", "Patches", "wrench"), ("performance", "Performance", "clock"), ("devtools", "DevTools", "terminal")],
    ),
    // Evi's Developers page (src/renderer/ui/developers): evi.rest's admins only. Plugins is about
    // their Phoenix parts (tabs/developer.rs dev_plugins)
    (
        "developers",
        &[
            ("overview", "Overview", "analytics"),
            ("plugins", "Plugins", "puzzle"),
            ("review", "Review", "circleCheck"),
            ("announcements", "Announcements", "bell"),
            ("people", "People", "people"),
        ],
    ),
];

const PAGE_SIZE: usize = 12;
/// Discord's switch
pub(crate) const SWITCH_W: f32 = 48.0;
/// The space in a plugin's settings dialog: the desktop's 24px start inside its border
pub(crate) const SETTINGS_PAD: f32 = 25.0;

/// How large a plugin's settings dialog gets, as the desktop's: its scrim keeps 24px on each side
fn settings_room(window: Rect) -> (f32, f32) {
    const MOST: (f32, f32) = (560.0, 720.0);
    const SCRIM: f32 = 2.0 * 24.0;
    (MOST.0.min(window.w - SCRIM), MOST.1.min(window.h - SCRIM))
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Filter {
    All,
    Enabled,
    Disabled,
    Settings,
}

pub(crate) struct Undo {
    message: String,
    previous: Vec<(String, Option<bool>)>,
}

/// A dropdown's list, drawn above everything at the end of the frame.
/// `faces` is for a list of accounts: each one's picture and its unanswered plugins.
#[derive(Clone)]
pub(crate) struct Menu {
    pub(crate) id: String,
    pub(crate) anchor: Rect,
    pub(crate) options: Vec<String>,
    pub(crate) selected: usize,
    pub(crate) faces: Vec<(String, usize)>,
}

impl Menu {
    fn row(&self) -> f32 {
        if self.faces.is_empty() { MENU_ROW } else { 48.0 }
    }
}

const MENU_ROW: f32 = 36.0;
/// Between a menu's edge and its rows
const MENU_PAD: f32 = 7.0;

/// Where a dropdown's list goes in `room`, and how far it scrolls: under its button, or over it when it
/// doesn't fit there and there's more space above
fn menu_layout(anchor: Rect, options: usize, room: Rect, row: f32) -> (Rect, f32) {
    const GAP: f32 = 4.0;
    const MARGIN: f32 = 8.0;
    const MOST: f32 = 320.0;
    const LEAST: f32 = MENU_ROW + 2.0 * MENU_PAD;
    let full = 2.0 * MENU_PAD + row * options as f32;
    let under = anchor.bottom() + GAP;
    if room.w <= 0.0 || room.h <= 0.0 {
        return (Rect::new(anchor.x, under, anchor.w, full), 0.0);
    }
    let most = (room.h - 2.0 * MARGIN).clamp(LEAST, MOST);
    let below = room.bottom() - MARGIN - under;
    let above = anchor.y - GAP - room.y - MARGIN;
    let up = full.min(most) > below && above > below;
    let h = full.min(if up { above } else { below }.clamp(LEAST, most));
    let y = if up { anchor.y - GAP - h } else { under.min(room.bottom() - MARGIN - h) };
    let x = anchor.x.min(room.right() - MARGIN - anchor.w);
    (Rect::new(x.max(room.x + MARGIN), y.max(room.y + MARGIN), anchor.w, h), full - h)
}

/// How far a menu `h` high is scrolled when it opens: its selected row in the middle
fn menu_scroll_to(selected: usize, h: f32, max_scroll: f32, row: f32) -> f32 {
    ((selected as f32 + 0.5) * row + MENU_PAD - h / 2.0).clamp(0.0, max_scroll)
}

pub struct Ui {
    pub(crate) p: Painter,
    /// The page goes here, its corner in this corner; what's over it (dialogs, pop-ups) stays on the layer
    pub(crate) canvas: Option<crate::paint::Canvas>,
    pub(crate) c: Dl,
    pub(crate) data: Data,
    pub(crate) tab: HashMap<&'static str, usize>,
    /// ... and what's over the page here, the whole window's size, when `over_apart` says it has a
    /// picture of its own. (One that's only just opened waits a frame for this)
    pub(crate) over: Option<crate::paint::Canvas>,
    pub(crate) over_apart: bool,
    /// Evi's files being read again, for a page just opened
    reading: Option<data::Reading>,
    /// (current, target) scroll offset per page tab
    pub(crate) scroll: HashMap<String, (f32, f32)>,
    pub(crate) content_h: f32,
    pub(crate) anim: HashMap<String, f32>,
    pub(crate) animating: bool,
    pub(crate) hand: bool,
    /// The mouse is over a text field
    pub(crate) beam: bool,
    /// Another of Evi's pages to show, and its tab, where they're all in Evi's own window (Phoenix
    /// switches its settings' pages itself)
    pub(crate) go: Option<(&'static str, Option<usize>)>,
    pub(crate) focus: Option<String>,
    pub(crate) text: HashMap<String, String>,
    mark_hover: people::Hover,
    mark_bitmaps: people::Bitmaps,
    image_clock: extensions::ImageClock,
    question: extensions::Question,
    settled: extensions::Settled,
    /// Seconds, which go on while nothing is drawn; `dt` is for what moves
    pub(crate) clock: f64,
    /// `clock` when the corner cards were last drawn
    cards_seen: f64,
    pub(crate) corners: corners::Corners,
    /// Plugins' own designs; out while they're drawn
    pub(crate) boxes: Option<Box<boxes::Boxes>>,
    /// The tooltip of what's pointed at in one, drawn over all of them
    box_tip: Option<(Rect, String)>,
    /// The plugin whose settings its popouts lie over, and while those are drawn, what they hear
    under: Option<String>,
    beneath: Option<panels::Beneath>,
    /// How much of its time the card being drawn has left (`Motion::RunOut`)
    running_out: f32,
    pub(crate) filter: Filter,
    pub(crate) plugin_page: usize,
    pub(crate) undo: Option<Undo>,
    pub(crate) menu: Option<Menu>,
    pub(crate) menu_rect: Option<Rect>,
    pub(crate) menu_pick: Option<(String, usize)>,
    pub(crate) page: &'static str,
    // This frame's input, in window CSS px
    pub(crate) mouse: Option<(f32, f32)>,
    pub(crate) menu_mouse: Option<(f32, f32)>,
    pub(crate) press_at: (f32, f32),
    pub(crate) pressed: bool,
    pub(crate) released: bool,
    pub(crate) down: bool,
    pub(crate) dt: f32,
    pub(crate) caret_t: f32,
    pub(crate) clicked_any: bool,
    /// The pane, where the page is
    pub(crate) view: Rect,
    /// The whole window: where a dialog's menus can go
    pub(crate) window_rect: Rect,
    /// (plugin, dialog) of the plugin dialog last drawn, whose focus and scroll position these are
    pub(crate) plugin_dialog_key: Option<(String, String)>,
    /// Where the focused text field was drawn this frame (editors set it too)
    pub(crate) focus_rect: Option<Rect>,
    /// This frame's raw input (window CSS px are in `mouse`/`press_at`): keys and chars for editors
    pub(crate) input: Input,
    /// Each tab group's own state (tabs/*.rs)
    pub(crate) tabs: crate::tabs::Tabs,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) dialog_open: bool,
    /// The menu last shown, so it can fade out after it closes
    pub(crate) menu_last: Option<Menu>,
    /// Announcements, turned-off plugins and new notifications over Discord (notices.rs)
    pub(crate) notices: crate::notices::Shown,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Resp {
    pub(crate) hover: bool,
    pub(crate) down: bool,
    pub(crate) clicked: bool,
}

impl Ui {
    pub fn new(p: Painter, tokens: Tokens) -> Ui {
        Self::with_data(p, tokens, Data::load())
    }

    pub(crate) fn with_data(p: Painter, tokens: Tokens, data: Data) -> Ui {
        Ui {
            p,
            canvas: None,
            over: None,
            over_apart: false,
            reading: None,
            c: Dl::new(&tokens),
            data,
            tab: HashMap::new(),
            scroll: HashMap::new(),
            content_h: 0.0,
            anim: HashMap::new(),
            animating: false,
            hand: false,
            beam: false,
            go: None,
            focus: None,
            text: HashMap::new(),
            mark_hover: None,
            mark_bitmaps: people::Bitmaps::default(),
            image_clock: extensions::ImageClock::default(),
            question: extensions::Question::default(),
            settled: extensions::Settled::default(),
            clock: 0.0,
            cards_seen: 0.0,
            corners: corners::Corners::new(),
            boxes: Some(boxes::Boxes::new(tokens)),
            box_tip: None,
            under: None,
            beneath: None,
            running_out: 1.0,
            filter: Filter::All,
            plugin_page: 0,
            undo: None,
            menu: None,
            menu_rect: None,
            menu_pick: None,
            page: "",
            mouse: None,
            menu_mouse: None,
            press_at: (0.0, 0.0),
            pressed: false,
            released: false,
            down: false,
            dt: 0.0,
            caret_t: 0.0,
            clicked_any: false,
            view: Rect::default(),
            window_rect: Rect::default(),
            plugin_dialog_key: None,
            focus_rect: None,
            input: Input::new(),
            tabs: Default::default(),
            menu_last: None,
            dialog: None,
            dialog_open: false,
            notices: Default::default(),
        }
    }

    /// Phoenix's theme or colours changed
    pub(crate) fn set_tokens(&mut self, tokens: &Tokens) {
        self.c = Dl::new(tokens);
        self.boxes.iter_mut().for_each(|b| b.set_tokens(tokens));
    }

    pub(crate) fn show_plugins_tab(&mut self, id: &str) {
        let at = tabs_of("plugins").iter().position(|t| t.0 == id);
        self.tab.insert("plugins", at.unwrap_or(0));
    }

    /// For previews: opens `page` on its `tab`, and never writes Evi's settings
    pub fn show_tab(&mut self, page: &'static str, tab: usize) {
        if let Some(&(p, _)) = PAGES.iter().find(|p| p.0 == page) {
            self.tab.insert(p, tab);
        }
        self.data.read_only = true;
        // Its fetches (the tab list asks /link) block once instead of loading in the background
        crate::net::set_preview(true);
    }

    pub fn painter(&self) -> &Painter {
        &self.p
    }

    /// How soon the next frame is needed without any input: soon while something moves, at the
    /// caret's blink while typing, otherwise not at all.
    pub fn next_frame(&self) -> Option<Duration> {
        // A click or key changes state the frame that saw it drew before the change: draw again now
        // (a toggle would otherwise wait for the next mouse move to show it flipped)
        if self.clicked_any || self.released || self.pressed || !self.input.chars.is_empty() || !self.input.keys.is_empty() {
            return Some(Duration::ZERO);
        }
        if self.animating {
            Some(Duration::from_millis(8))
        } else if self.focus.is_some() {
            Some(Duration::from_millis(530))
        } else {
            None
        }
    }

    /// For when nothing of Evi's is drawn: no frame uses up this input, and `next_frame` would ask for one forever
    pub(crate) fn rest(&mut self) {
        (self.clicked_any, self.released, self.pressed, self.animating) = (false, false, false, false);
        self.input.chars.clear();
        self.input.keys.clear();
    }

    pub fn hand(&self) -> bool {
        self.hand
    }

    /// Evi has the keyboard: a text field or a dialog, but no popout without one
    pub fn typing(&self) -> bool {
        self.focus.is_some() || self.dialog.is_some() && !plugin_windows::leaves_keys()
    }

    // ---- frame ------------------------------------------------------------------------------

    pub fn frame(&mut self, page: &'static str, pane: Rect, window: Rect, input: &Input, dt: f32) {
        self.frame_with_dialog(Some(page), pane, window, input, dt);
    }

    pub(crate) fn chat_dialog(&mut self, window: Rect, input: &Input, dt: f32) {
        self.frame_with_dialog(None, window, window, input, dt);
    }

    fn frame_with_dialog(&mut self, page: Option<&'static str>, pane: Rect, window: Rect, input: &Input, dt: f32) {
        self.dt = dt;
        self.settled.next_frame();
        self.animating = false;
        self.hand = false;
        self.beam = false;
        self.clicked_any = false;
        if self.reading.as_mut().is_some_and(|r| r.done(&mut self.data)) {
            self.reading = None;
        }
        if let Some(page) = page.filter(|page| *page != self.page) {
            if !self.page.is_empty() {
                // A page opens with what Evi has, and shows what's on disk a moment later (Evi on
                // Discord may have changed it)
                self.data.error = None;
                self.reading.get_or_insert_with(|| data::Reading::start(&self.data));
            }
            self.page = page;
            self.focus = None;
            self.menu = None;
        }
        let at = |(x, y): (f32, f32)| (x + pane.x, y + pane.y);
        self.mouse = input.mouse.map(at);
        self.press_at = at(input.press_at);
        self.pressed = input.pressed;
        self.released = input.released;
        self.down = input.down;
        self.view = pane;
        self.window_rect = window;
        self.input = input.clone();
        if page.is_some() {
            self.consent_next();
        }
        // An open dialog takes the mouse from the page
        let mut dialog_mouse = self.mouse;
        if self.dialog.is_some() {
            self.mouse = None;
        }
        // The open menu takes the mouse from what's under it (a dialog's menu, from the dialog)
        self.menu_mouse = None;
        if let (Some(r), Some(m)) = (self.menu_rect, if self.dialog.is_some() { dialog_mouse } else { self.mouse }) {
            if r.contains(m.0, m.1) {
                self.menu_mouse = Some(m);
                self.mouse = None;
                dialog_mouse = None;
            }
        }
        if self.pressed && self.menu.is_some() && self.menu_mouse.is_none() {
            // A press outside an open menu only closes it
            self.menu = None;
            self.pressed = false;
            self.released = false;
            self.mouse = None;
        }
        self.typing_input(input);
        if let Some(page) = page {
            let turned = self.canvas.as_ref().map(|c| self.p.turn_to(c, pane.x, pane.y));
            self.draw_page(page, pane, input);
            if let Some(t) = turned {
                self.p.turn_back(t);
            }
        }
        self.finish_frame(window, dialog_mouse);
    }

    fn draw_page(&mut self, page: &'static str, pane: Rect, input: &Input) {
        let c = &self.c;
        self.p.fill(pane, 0.0, c.pane);
        self.p.clip(pane);

        let tab_index = *self.tab.get(page).unwrap_or(&0);
        let tabs = tabs_of(page);
        let key = format!("{page}/{}", tabs.get(tab_index).map_or("", |t| t.0));
        let max_scroll = (self.content_h - pane.h).max(0.0);
        let (mut cur, mut target) = *self.scroll.get(&key).unwrap_or(&(0.0, 0.0));
        if self.menu.is_none() && self.dialog.is_none() {
            target -= input.wheel / 120.0 * 100.0;
        }
        target = target.clamp(0.0, max_scroll);
        cur = self.approach(cur, target, 0.12);
        cur = cur.clamp(0.0, max_scroll);
        self.scroll.insert(key.clone(), (cur, target));

        let col_w = (pane.w - 80.0).clamp(240.0, 696.0);
        let x = (pane.x + (pane.w - col_w) / 2.0).round();
        let top = pane.y + 64.0 - cur;
        let bottom = self.page_view(page, tabs, tab_index, x, top, col_w);
        self.content_h = bottom - top + 64.0 + 40.0;

        // Discord's thin scrollbar, only while there's more to see
        if max_scroll > 0.5 {
            let track = pane.inset(0.0, 4.0);
            let h = (track.h * pane.h / self.content_h).max(32.0);
            let y = track.y + (track.h - h) * (cur / max_scroll);
            self.p.fill(Rect::new(pane.right() - 4.0 - 8.0 + 2.0, y, 4.0, h), 2.0, self.c.thumb);
        }

        // With a dialog open, menus are the dialog's: drawn over it
        if self.dialog.is_none() {
            self.draw_menu();
        }
        self.p.unclip();
    }

    fn finish_frame(&mut self, window: Rect, dialog_mouse: Option<(f32, f32)>) {
        if self.dialog.is_some() && self.over_apart && self.over.is_none() {
            self.animating = true;
        } else if self.dialog.is_some() {
            let turned = self.over.as_ref().filter(|_| self.over_apart).map(|c| self.p.turn_to(c, 0.0, 0.0));
            self.mouse = dialog_mouse;
            self.draw_dialog(window);
            if let Some((rect, tip)) = self.mark_hover.take().filter(|_| self.menu.is_none()) {
                self.mark_tooltip(window, rect, &tip);
            }
            self.draw_menu();
            if let Some(t) = turned {
                self.p.turn_back(t);
            }
        }

        // A press anywhere but the focused field leaves it (a button's click included)
        // (editors, ids "code:", handle their own focus)
        if self.pressed && self.focus.as_deref().is_some_and(|f| !f.starts_with("code:")) {
            if !self.focus_rect.is_some_and(|r| r.contains(self.press_at.0, self.press_at.1)) {
                self.focus = None;
            }
        }
        self.focus_rect = None;
    }

    // ---- helpers ----------------------------------------------------------------------------

    /// Eases `v` toward `target` (most of the way in `secs`)
    pub(crate) fn approach(&mut self, v: f32, target: f32, secs: f32) -> f32 {
        if (v - target).abs() < 0.01 {
            return target;
        }
        self.animating = true;
        let k = 1.0 - (-self.dt * 4.6 / secs).exp();
        v + (target - v) * k
    }

    pub(crate) fn ease(&mut self, key: &str, target: f32, secs: f32) -> f32 {
        let v = *self.anim.get(key).unwrap_or(&target);
        let n = self.approach(v, target, secs);
        self.anim.insert(key.to_string(), n);
        n
    }

    pub(crate) fn hit(&mut self, r: Rect) -> Resp {
        let hover = self.mouse.is_some_and(|(x, y)| r.contains(x, y));
        let held = hover && self.down && r.contains(self.press_at.0, self.press_at.1);
        let clicked = hover && self.released && r.contains(self.press_at.0, self.press_at.1);
        if hover {
            self.hand = true;
        }
        if clicked {
            self.clicked_any = true;
        }
        Resp { hover, down: held, clicked }
    }

    pub(crate) fn typing_input(&mut self, input: &Input) {
        if input.chars.contains(&'\u{1b}') && self.escape_window() {
            return;
        }
        if self.focus.is_none() && self.dialog.is_some() && input.chars.contains(&'\u{1b}') {
            self.close_dialog();
            return;
        }
        let Some(id) = self.focus.clone() else { return };
        // Editors (ids starting "code:") read self.input themselves
        if id.starts_with("code:") {
            self.caret_t += self.dt;
            return;
        }
        self.caret_t += self.dt;
        let mut changed = false;
        let multiline = id.starts_with("lines:");
        let text = self.text.entry(id).or_default();
        for &ch in &input.chars {
            match ch {
                '\u{8}' => {
                    text.pop();
                }
                '\u{7f}' => {
                    // Ctrl+Backspace: the last word
                    let t = text.trim_end().to_string();
                    let cut = t.rfind(' ').map_or(0, |i| i + 1);
                    text.truncate(cut);
                }
                '\u{1b}' => {
                    self.focus = None;
                    return;
                }
                '\r' if multiline => text.push('\n'),
                '\u{16}' if multiline => text.push_str(&clipboard().replace("\r\n", "\n")),
                '\u{16}' => text.push_str(&clipboard().replace(['\r', '\n'], " ")),
                '\u{1}' => {}
                c if !c.is_control() => text.push(c),
                _ => {}
            }
            changed = true;
        }
        if changed {
            self.caret_t = 0.0;
            self.plugin_page = 0;
        }
    }

    pub(crate) fn icon(&self, name: &str, x: f32, y: f32, size: f32, c: Colour) {
        self.p.icon(name, x, y, size, c);
    }

    pub(crate) fn icon_turned(&self, name: &str, x: f32, y: f32, size: f32, c: Colour, turn: f32) {
        self.p.set_transform(&paint::turned(turn * 180.0, x + size / 2.0, y + size / 2.0));
        self.p.icon(name, x, y, size, c);
        self.p.set_transform(&paint::IDENTITY);
    }

    // ---- controls ---------------------------------------------------------------------------

    pub(crate) fn button_w(&self, label: &str, icon: Option<&str>) -> f32 {
        let text = self.p.measure(label, &ts(14.0, 500, self.c.strong, 18.0));
        2.0 + 24.0 + text.ceil() + icon.map_or(0.0, |_| 22.0)
    }

    /// How wide a row's text can be with its button to the right
    pub(crate) fn beside_button(&self, w: f32, button: Option<&String>) -> f32 {
        let taken = button.map_or(0.0, |label| self.button_w(label, None)).max(132.0);
        (w - 16.0 - taken).max(80.0)
    }

    /// Evi's Button: secondary (or accent), 34 tall with its border
    pub(crate) fn button(&mut self, id: &str, label: &str, icon: Option<&str>, x: f32, y: f32, accent: bool, disabled: bool) -> bool {
        let w = self.button_w(label, icon);
        let r = Rect::new(x, y, w, 34.0);
        let resp = if disabled { Resp::default() } else { self.hit(r) };
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let press = self.ease(&format!("{id}:p"), resp.down as u8 as f32, 0.2);
        let s = 1.0 - 0.03 * press;
        let r2 = Rect::new(r.x + r.w * (1.0 - s) / 2.0, r.y + r.h * (1.0 - s) / 2.0, r.w * s, r.h * s);
        let alpha = if disabled { 0.5 } else { 1.0 };
        let (bg, fg) = if accent { (self.c.brand.mix(Colour([0.0, 0.0, 0.0, 1.0]), 1.0 - 0.12 * hover), self.c.on_accent) } else { (self.c.hover.mix(self.c.emphasis, hover), self.c.strong) };
        self.p.fill(r2, 8.0, bg.alpha(alpha));
        if !accent {
            self.p.stroke(r2, 8.0, 1.0, self.c.control.alpha(alpha));
        }
        let mut tx = r.x + 13.0;
        if let Some(i) = icon {
            self.icon(i, tx, r.y + 9.0, 16.0, fg.alpha(alpha));
            tx += 22.0;
        }
        self.p.text(label, tx, r.y + 8.0, w, &ts(14.0, 500, fg.alpha(alpha), 18.0), false);
        if disabled {
            self.hand = self.hand && !self.mouse.is_some_and(|(x, y)| r.contains(x, y));
        }
        resp.clicked
    }

    /// A 32x32 icon-only button
    pub(crate) fn icon_button(&mut self, id: &str, icon: &str, x: f32, y: f32) -> bool {
        let r = Rect::new(x, y, 32.0, 32.0);
        let resp = self.hit(r);
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        if hover > 0.0 {
            self.p.fill(r, 8.0, self.c.hover.alpha(hover));
        }
        let fg = self.c.interactive_hover.mix(self.c.interactive, hover);
        self.icon(icon, x + 8.0, y + 8.0, 16.0, fg);
        resp.clicked
    }

    pub(crate) fn switch(&mut self, id: &str, on: bool, x: f32, y: f32) -> bool {
        let r = Rect::new(x, y, SWITCH_W, 24.0);
        let resp = self.hit(r);
        let t = self.ease(&format!("{id}:sw"), on as u8 as f32, 0.15);
        if let Some(boxes) = self.boxes.as_deref() {
            self.draw_switch(boxes, r, t);
        }
        resp.clicked
    }

    pub(crate) fn badge(&self, label: &str, x: f32, y: f32, warning: bool) -> f32 {
        let s = ts(11.0, 600, if warning { self.c.warning } else { self.c.default }, 16.0);
        let label = label.to_uppercase();
        let w = self.p.measure(&label, &s).ceil() + 12.0 + label.chars().count() as f32 * 0.22;
        let bg = if warning { self.c.warning.alpha(0.18) } else { self.c.emphasis };
        self.p.fill(Rect::new(x, y, w, 16.0), 8.0, bg);
        self.p.text(&label, x + 6.0, y, w, &s, false);
        w
    }

    /// A search field (dl-search-fallback): 40 tall, the magnifier inside on the left
    pub(crate) fn search(&mut self, id: &str, placeholder: &str, r: Rect) {
        self.field(id, placeholder, r, Some("search"));
    }

    /// A one-line text field (Evi's dl-input, 40 tall); with an icon it's the search field.
    /// The text lives in `self.text[id]`.
    pub(crate) fn field(&mut self, id: &str, placeholder: &str, r: Rect, icon: Option<&str>) {
        self.field_masked(id, placeholder, r, icon, false);
    }

    /// `field`, with `masked` showing a dot for each character (a plugin's secret setting)
    pub(crate) fn field_masked(&mut self, id: &str, placeholder: &str, r: Rect, icon: Option<&str>, masked: bool) {
        let resp = self.hit(r);
        if resp.clicked {
            self.focus = Some(id.to_string());
            self.caret_t = 0.0;
        }
        let focused = self.focus.as_deref() == Some(id);
        if focused {
            self.focus_rect = Some(r);
        }
        self.p.fill(r, 8.0, self.c.input);
        self.p.stroke(r, 8.0, 1.0, if focused { self.c.focus } else { self.c.control });
        if let Some(icon) = icon {
            self.icon(icon, r.x + 12.0, r.y + 12.0, 16.0, self.c.muted);
        }
        let value = self.text.get(id).cloned().unwrap_or_default();
        let value = if masked { "\u{2022}".repeat(value.chars().count()) } else { value };
        let tx = r.x + if icon.is_some() { 36.0 } else { 13.0 };
        let tw = r.right() - 12.0 - tx;
        // As Discord's light theme has every input
        let weight = if self.boxes.as_ref().is_some_and(|b| b.light()) { 500 } else { 400 };
        let style = ts(16.0, weight, if value.is_empty() { self.c.muted } else { self.c.strong }, 20.0);
        let shown = if value.is_empty() { placeholder } else { &value };
        self.p.clip(Rect::new(tx, r.y, tw, r.h));
        let (w, _) = self.p.text(shown, tx, r.y + 10.0, tw, &style, false);
        self.p.unclip();
        if focused && (self.caret_t % 1.06) < 0.53 {
            let cx = if value.is_empty() { tx } else { tx + w + 1.0 };
            self.p.fill(Rect::new(cx.min(tx + tw), r.y + 10.0, 1.0, 20.0), 0.0, self.c.strong);
        }
        if resp.hover {
            // (in Phoenix's window it's a hand, which at least says it's clickable)
            self.hand = true;
            self.beam = true;
        }
        if focused && !value.is_empty() {
            // Clear button, like the native search fields
            let cr = Rect::new(r.right() - 34.0, r.y + 8.0, 24.0, 24.0);
            let cresp = self.hit(cr);
            self.icon("close", cr.x + 4.0, cr.y + 4.0, 16.0, if cresp.hover { self.c.interactive_hover } else { self.c.muted });
            if cresp.clicked {
                self.text.insert(id.to_string(), String::new());
            }
        }
    }

    /// A dropdown button; its list opens above everything. Returns the option picked this frame.
    pub(crate) fn dropdown(&mut self, id: &str, options: Vec<String>, selected: usize, r: Rect) -> Option<usize> {
        let resp = self.hit(r);
        let open = self.menu.as_ref().is_some_and(|m| m.id == id);
        if resp.clicked {
            self.menu = if open { None } else { Some(Menu { id: id.to_string(), anchor: r, options: options.clone(), selected, faces: vec![] }) };
        }
        if let Some(m) = self.menu.as_mut().filter(|m| m.id == id) {
            // Follows the button as the page scrolls
            m.anchor = r;
            m.options = options.clone();
            m.selected = selected;
        }
        let open = self.menu.as_ref().is_some_and(|m| m.id == id);
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        self.p.fill(r, 8.0, self.c.input);
        self.p.stroke(r, 8.0, 1.0, if open { self.c.focus } else { self.c.control.mix(self.c.control, hover) });
        let label = options.get(selected).cloned().unwrap_or_default();
        self.p.text(&label, r.x + 13.0, r.y + 10.0, r.w - 13.0 - 38.0, &ts(16.0, 400, self.c.strong, 20.0), false);
        let turn = self.ease(&format!("{id}:turn"), open as u8 as f32, 0.15);
        self.icon_turned("chevronDown", r.right() - 13.0 - 18.0, r.y + 11.0, 18.0, self.c.muted, turn);
        match self.menu_pick.take() {
            Some((mid, i)) if mid == id => Some(i),
            other => {
                self.menu_pick = other;
                None
            }
        }
    }

    /// Where menus can go: a dialog's all over the window, a page's on the page, which cuts them off
    fn menu_room(&self) -> Rect {
        if self.dialog.is_some() { self.window_rect } else { self.view }
    }

    pub(crate) fn draw_menu(&mut self) {
        let opening = self.menu.as_ref().map(|m| m.id.clone());
        let Some(menu) = self.menu.take() else {
            // Closed: the last menu fades out where it was, taking no clicks
            self.menu_rect = None;
            let Some(last) = self.menu_last.clone() else { return };
            let t = self.ease("menu:t", 0.0, 0.1);
            if t <= 0.02 {
                self.menu_last = None;
                self.anim.remove("menu:scroll");
                return;
            }
            let (r, max_scroll) = menu_layout(last.anchor, last.options.len(), self.menu_room(), last.row());
            let scroll = self.anim.get("menu:scroll").unwrap_or(&0.0).clamp(0.0, max_scroll);
            self.menu_layer(r, t, r.y < last.anchor.y);
            self.menu_body(&last, r, scroll, max_scroll, false);
            self.menu_layer_end();
            return;
        };
        let (r, max_scroll) = menu_layout(menu.anchor, menu.options.len(), self.menu_room(), menu.row());
        // A menu opening (or a different one) starts from closed: Discord's popouts scale and fade in
        if self.menu_last.as_ref().map(|m| m.id.clone()) != opening || !self.anim.contains_key("menu:t") {
            self.anim.insert("menu:t".into(), 0.0);
            self.anim.insert("menu:scroll".into(), menu_scroll_to(menu.selected, r.h, max_scroll, menu.row()));
        }
        let t = self.ease("menu:t", 1.0, 0.15);
        let mut scroll = *self.anim.get("menu:scroll").unwrap_or(&0.0);
        if self.menu_mouse.is_some() && self.input.wheel != 0.0 {
            scroll -= self.input.wheel / 120.0 * 48.0;
        }
        scroll = scroll.clamp(0.0, max_scroll);
        self.anim.insert("menu:scroll".into(), scroll);
        self.menu_rect = Some(r);
        self.menu_layer(r, t, r.y < menu.anchor.y);
        let picked = self.menu_body(&menu, r, scroll, max_scroll, true);
        self.menu_layer_end();
        self.menu_last = Some(menu.clone());
        if let Some(i) = picked {
            self.menu_pick = Some((menu.id.clone(), i));
            self.menu_rect = None;
            self.clicked_any = true;
            // The pick lands next frame, where the dropdown reads it
            crate::render::wake();
        } else {
            self.menu = Some(menu);
        }
    }

    /// Scales (95% to 100%, from its anchored edge) and fades a menu at `t` of the way open
    fn menu_layer(&self, r: Rect, t: f32, flip_up: bool) {
        let s = 0.95 + 0.05 * t;
        let (cx, cy) = (r.x + r.w / 2.0, if flip_up { r.bottom() } else { r.y });
        self.p.set_transform(&paint::scaled(s, cx, cy));
        self.p.push_layer(Rect::new(r.x - 8.0, r.y - 8.0, r.w + 16.0, r.h + 24.0), t);
    }

    fn menu_layer_end(&self) {
        self.p.pop_layer();
        self.p.set_transform(&paint::IDENTITY);
    }

    /// Draws a menu's card and rows; with `live`, returns the row clicked
    fn menu_body(&mut self, menu: &Menu, r: Rect, scroll: f32, max_scroll: f32, live: bool) -> Option<usize> {
        // Discord's shadow-high, softly
        for i in 0..6 {
            let f = i as f32;
            self.p.fill(Rect::new(r.x - f, r.y - f + 6.0, r.w + 2.0 * f, r.h + 2.0 * f), 8.0 + f, Colour([0.0, 0.0, 0.0, 0.05]));
        }
        self.p.fill(r, 8.0, self.c.popout);
        self.p.stroke(r, 8.0, 1.0, self.c.popout_border);
        let list_clip = Rect::new(r.x + 1.0, r.y + MENU_PAD, (r.w - 2.0).max(0.0), (r.h - 2.0 * MENU_PAD).max(0.0));
        let row_w = r.w - if max_scroll > 0.5 { 20.0 } else { 14.0 };
        self.p.clip(list_clip);
        let mut picked = None;
        let row = menu.row();
        for (i, label) in menu.options.iter().enumerate() {
            let o = Rect::new(r.x + MENU_PAD, r.y + MENU_PAD + i as f32 * row - scroll, row_w, row);
            if o.bottom() <= list_clip.y || o.y >= list_clip.bottom() {
                continue;
            }
            let hover = live && self.menu_mouse.is_some_and(|(x, y)| list_clip.contains(x, y) && o.contains(x, y));
            if hover {
                self.hand = true;
            }
            let sel = i == menu.selected;
            if hover {
                self.p.fill(o, 6.0, self.c.hover);
            } else if sel {
                self.p.fill(o, 6.0, self.c.selected);
            }
            let colour = if hover || sel { self.c.strong } else { self.c.default };
            let s = ts(15.0, if sel { 500 } else { 400 }, colour, 20.0);
            let ty = o.y + (row - 20.0) / 2.0;
            if let Some((face, waiting)) = menu.faces.get(i) {
                self.general_avatar(face, o.x + 9.0, o.y + 8.0, 32.0);
                let mut right = o.right() - 44.0;
                if *waiting > 0 {
                    let note = format!("{waiting} not answered");
                    let ns = ts(14.0, 500, self.c.warning, 18.0);
                    let nw = self.p.measure(&note, &ns).ceil();
                    self.p.text(&note, right - nw, o.y + 15.0, nw + 2.0, &ns, false);
                    self.icon("circleError", right - nw - 22.0, o.y + 16.0, 16.0, self.c.warning);
                    right -= nw + 22.0;
                }
                let tx = o.x + 9.0 + 32.0 + 12.0;
                self.p.text_lines(label, tx, ty, (right - 12.0 - tx).max(0.0), &s, 1);
            } else {
                self.p.text(label, o.x + 10.0, ty, (o.w - 44.0).max(0.0), &s, false);
            }
            if sel {
                self.icon("tick", o.right() - 10.0 - 18.0, o.y + (row - 18.0) / 2.0, 18.0, self.c.brand);
            }
            if hover && self.released && list_clip.contains(self.press_at.0, self.press_at.1) && o.contains(self.press_at.0, self.press_at.1) {
                picked = Some(i);
            }
        }
        self.p.unclip();
        if max_scroll > 0.5 {
            let track = Rect::new(r.right() - 7.0, list_clip.y + 2.0, 4.0, (list_clip.h - 4.0).max(8.0));
            let thumb_h = (track.h * r.h / (r.h + max_scroll)).max(24.0).min(track.h);
            let thumb_y = track.y + (track.h - thumb_h) * (scroll / max_scroll);
            self.p.fill(Rect::new(track.x, thumb_y, track.w, thumb_h), 2.0, self.c.thumb);
        }
        picked
    }

    /// Evi's Notice: a message with an action at its end
    pub(crate) fn notice(&mut self, id: &str, message: &str, action: &str, x: f32, y: f32, w: f32) -> (f32, bool) {
        let bw = self.button_w(action, None);
        let tw = w - 32.0 - 12.0 - bw;
        let s = ts(14.0, 400, self.c.default, 18.0);
        let th = self.p.layout(message, &s, tw, true).2.max(18.0);
        let h = (th + 24.0).max(50.0);
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 8.0, self.c.group);
        self.p.stroke(r, 8.0, 1.0, self.c.border_group);
        self.p.text(message, x + 16.0, y + (h - th) / 2.0, tw, &s, true);
        let clicked = self.button(id, action, None, x + w - 16.0 - bw, y + (h - 34.0) / 2.0, false, false);
        (h, clicked)
    }

    /// Evi's EmptyState: an icon in a circle, a title, a line or two, maybe an action
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn empty_state(&mut self, icon: &str, title: &str, body: &str, action: Option<(&str, &str)>, x: f32, y: f32, w: f32) -> (f32, bool) {
        let title_s = ts(16.0, 600, self.c.strong, 20.0);
        let body_s = ts(14.0, 400, self.c.subtle, 18.0);
        let body_w = (w - 48.0).min(380.0);
        let (layout, _, bh) = self.p.layout(body, &body_s, body_w, true);
        let ah = if action.is_some() { 34.0 + 8.0 } else { 0.0 };
        let h = 40.0 + 48.0 + 4.0 + 8.0 + 20.0 + 8.0 + bh + ah + 40.0;
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 12.0, self.c.group);
        self.p.stroke(r, 12.0, 1.0, self.c.border_group);
        let cx = x + w / 2.0;
        let mut cy = y + 40.0;
        self.p.circle(cx, cy + 24.0, 24.0, self.c.emphasis);
        self.icon(icon, cx - 12.0, cy + 12.0, 24.0, self.c.subtle);
        cy += 48.0 + 4.0 + 8.0;
        let tw = self.p.measure(title, &title_s).min(w - 48.0);
        self.p.text(title, cx - tw / 2.0, cy, w - 48.0, &title_s, false);
        cy += 20.0 + 8.0;
        layout.centre();
        self.p.draw_layout(&layout, cx - body_w / 2.0, cy, body_s.colour);
        cy += bh + 8.0;
        let mut clicked = false;
        if let Some((label, icon)) = action {
            let icon = if icon.is_empty() { None } else { Some(icon) };
            let bw = self.button_w(label, icon);
            clicked = self.button("empty-action", label, icon, cx - bw / 2.0, cy, false, false);
        }
        (h, clicked)
    }

    // ---- pages ------------------------------------------------------------------------------

    /// The tab bar (with the page's action at its right end) and the tab it's on. Returns the bottom.
    pub(crate) fn page_view(&mut self, page: &'static str, tabs: &[Tab], sel: usize, x: f32, y: f32, w: f32) -> f32 {
        let action = if page == "plugins" { Some(("Publish your own", "code")) } else { None };
        let mut tx = x;
        let mut picked = None;
        let mut underline = None;
        for (i, &(id, label, icon)) in tabs.iter().enumerate() {
            let selected = i == sel;
            let lw = self.p.measure(label, &ts(16.0, 500, self.c.interactive, 20.0)).ceil();
            let count = self.tab_count(page, id);
            let pill = if count > 0 { self.pill_w(count) + 8.0 } else { 0.0 };
            let iw = 18.0 + 6.0 + lw + pill;
            let r = Rect::new(tx, y, iw, 38.0);
            let resp = self.hit(r);
            if selected && resp.hover {
                // The tab you're on isn't a link
                self.hand = false;
            }
            let hover = self.ease(&format!("tab:{page}:{id}"), resp.hover as u8 as f32, 0.15);
            let on = self.ease(&format!("tab:{page}:{id}:on"), selected as u8 as f32, 0.15);
            let colour = self.c.interactive_active.mix(self.c.interactive_hover.mix(self.c.interactive, hover), on);
            self.icon(icon, tx, y + 9.0, 18.0, colour);
            self.p.text(label, tx + 24.0, y + 8.0, lw + 4.0, &ts(16.0, 500, colour, 20.0), false);
            if count > 0 {
                self.pill(count, tx + 24.0 + lw + 8.0, y + 10.0);
            }
            if on > 0.0 {
                underline = Some((Rect::new(tx, y + 36.0, iw, 2.0), on));
            }
            if resp.clicked && !selected {
                picked = Some(i);
            }
            tx += iw + 24.0;
        }
        self.p.fill(Rect::new(x, y + 37.0, w, 1.0), 0.0, self.c.divider);
        if let Some((r, on)) = underline {
            self.p.fill(r, 0.0, self.c.brand.alpha(on));
        }
        if let Some((label, icon)) = action {
            let aw = self.button_w(label, Some(icon));
            if self.button("page-action", label, Some(icon), x + w - aw, y + 1.0, false, false) {
                data::open_url("https://evi.rest/authors");
            }
        }
        if let Some(i) = picked {
            self.tab.insert(page, i);
            self.focus = None;
            self.menu = None;
            crate::render::wake();
        }
        let mut top = y + 38.0 + 20.0;
        let tab = tabs.get(sel).map_or("", |t| t.0);
        if cfg!(not(windows)) && (page, tab) == ("themes", "wallpaper") {
            top += self.themes_note(&format!("Wallpapers don\u{2019}t show in Discord on {} yet. What you set here is kept for when they do.", crate::sys::NAME), x, top, w) + 20.0;
        }
        match (page, tab) {
            ("plugins", "installed") => self.plugins_installed(x, top, w),
            ("plugins", "consent") => self.tab_consent(x, top, w),
            ("plugins", "store") => self.tab_store(x, top, w, false),
            ("plugins", "inbox") => self.tab_inbox(x, top, w),
            ("themes", "installed") => self.tab_themes_installed(x, top, w),
            ("themes", "store") => self.tab_store(x, top, w, true),
            ("themes", "editor") => self.tab_theme_editor(x, top, w),
            ("themes", "wallpaper") => self.tab_wallpaper(x, top, w),
            ("themes", "quickcss") => self.tab_quickcss(x, top, w),
            ("general", "updates") => self.tab_updates(x, top, w),
            ("general", "account") => self.tab_account(x, top, w),
            ("general", "backup") => self.tab_backup(x, top, w),
            ("developers", "overview") => self.dev_overview(x, top, w),
            ("developers", "plugins") => self.dev_plugins(x, top, w),
            ("developers", "review") => self.dev_review(x, top, w),
            ("developers", "announcements") => self.dev_announcements(x, top, w),
            ("developers", "people") => self.dev_people(x, top, w),
            ("advanced", "patches") => self.tab_patches(x, top, w),
            ("advanced", "performance") => self.tab_performance(x, top, w),
            ("advanced", "devtools") => self.tab_devtools(x, top, w),
            (_, tab) => {
                let (_, label, icon) = tabs.iter().find(|t| t.0 == tab).copied().unwrap_or(("", "This tab", "info"));
                let (h, _) = self.empty_state(
                    icon,
                    &format!("{label} is coming to Evi for Phoenix"),
                    "It isn't in this version of Evi yet.",
                    None,
                    x,
                    top,
                    w,
                );
                top + h
            }
        }
    }

    pub(crate) fn plugins_installed(&mut self, x: f32, mut y: f32, w: f32) -> f32 {
        let n = self.data.plugins.len();
        let q = self.text.get("plugin-search").map_or(String::new(), |s| s.trim().to_lowercase());
        let enabled: Vec<bool> = self.data.plugins.iter().map(|p| self.data.enabled(p)).collect();
        let enabled_count = enabled.iter().filter(|e| **e).count();
        let settings_count = self.data.plugins.iter().filter(|p| p.has_settings).count();
        let filter = self.filter;
        let visible: Vec<usize> = (0..n)
            .filter(|&i| {
                let p = &self.data.plugins[i];
                let pass = match filter {
                    Filter::All => true,
                    Filter::Enabled => enabled[i],
                    Filter::Disabled => !enabled[i],
                    Filter::Settings => p.has_settings,
                };
                pass && (q.is_empty()
                    || p.name.to_lowercase().contains(&q)
                    || p.description.to_lowercase().contains(&q)
                    || p.id.contains(&q)
                    || p.authors.iter().any(|a| a.to_lowercase().contains(&q)))
            })
            .collect();

        // Toolbar: search, filter, plugins folder
        let search_w = w - 8.0 - 190.0 - 8.0 - 32.0;
        self.search("plugin-search", "Search plugins", Rect::new(x, y, search_w, 40.0));
        let options = vec![
            format!("All plugins ({n})"),
            format!("Enabled ({enabled_count})"),
            format!("Disabled ({})", n - enabled_count),
            format!("Has settings ({settings_count})"),
        ];
        let current = match filter {
            Filter::All => 0,
            Filter::Enabled => 1,
            Filter::Disabled => 2,
            Filter::Settings => 3,
        };
        if let Some(i) = self.dropdown("plugin-filter", options, current, Rect::new(x + search_w + 8.0, y, 190.0, 40.0)) {
            self.filter = [Filter::All, Filter::Enabled, Filter::Disabled, Filter::Settings][i];
            self.plugin_page = 0;
        }
        if self.icon_button("plugin-folder", "folder", x + w - 32.0, y + 4.0) {
            data::open_path(&data::dir().join("plugins"));
        }
        y += 40.0 + 24.0;

        // What's shown, and everything at once
        let filtered = filter != Filter::All || !q.is_empty();
        let plural = |k: usize| if k == 1 { "plugin" } else { "plugins" };
        let status = if n == 0 {
            "No plugins installed yet".to_string()
        } else if filtered {
            format!("Showing {} of {n} {}", visible.len(), plural(n))
        } else {
            format!("{n} {}, {enabled_count} enabled", plural(n))
        };
        self.p.text(&status, x, y + 8.0, w - 280.0, &ts(14.0, 500, self.c.subtle, 18.0), false);
        if n > 0 {
            let reset_w = self.button_w("Reset to defaults", None);
            let off_w = self.button_w("Turn all off", None);
            let off_default = (0..n).filter(|&i| enabled[i] != self.data.plugins[i].enabled_by_default).count();
            let rx = x + w - reset_w;
            if self.button("bulk-reset", "Reset to defaults", None, rx, y, false, off_default == 0) {
                let previous = self.snapshot();
                self.data.reset_enabled();
                self.data.save();
                let k = off_default;
                let message = if k == 1 { "Reset 1 plugin to its default.".to_string() } else { format!("Reset {k} plugins to their defaults.") };
                self.undo = Some(Undo { message, previous });
            }
            if self.button("bulk-off", "Turn all off", None, rx - 8.0 - off_w, y, false, enabled_count == 0) {
                let previous = self.snapshot();
                for i in 0..n {
                    if enabled[i] {
                        let id = self.data.plugins[i].id.clone();
                        self.data.set_enabled(&id, false);
                    }
                }
                self.data.save();
                self.undo = Some(Undo { message: format!("Turned off {enabled_count} {}.", plural(enabled_count)), previous });
            }
        }
        y += 34.0 + 8.0;
        if let Some(err) = self.data.error.clone() {
            self.p.text(&err, x, y, w, &ts(14.0, 400, self.c.critical, 18.0), true);
            y += 18.0 + 8.0;
        }
        if let Some(message) = self.undo.as_ref().map(|u| u.message.clone()) {
            let (h, clicked) = self.notice("bulk-undo", &message, "Undo", x, y, w);
            if clicked {
                if let Some(u) = self.undo.take() {
                    self.restore(u.previous);
                }
            }
            y += h + 8.0;
        }

        if visible.is_empty() {
            let raw = self.text.get("plugin-search").cloned().unwrap_or_default();
            let (h, clicked) = if n == 0 {
                self.empty_state(
                    "puzzle",
                    "No plugins installed yet",
                    "Drop a plugin folder into your plugins folder and it shows up here right away.",
                    Some(("Open plugins folder", "folder")),
                    x,
                    y,
                    w,
                )
            } else if !q.is_empty() {
                self.empty_state(
                    "search",
                    &format!("No plugins match \u{201c}{}\u{201d}", raw.trim()),
                    "Try part of a plugin\u{2019}s name, its description or one of its settings.",
                    Some(("Show all plugins", "")),
                    x,
                    y,
                    w,
                )
            } else {
                self.empty_state("search", "No plugins in this filter", "Pick another filter to see the rest.", Some(("Show all plugins", "")), x, y, w)
            };
            if clicked {
                if n == 0 {
                    data::open_path(&data::dir().join("plugins"));
                } else {
                    self.text.insert("plugin-search".into(), String::new());
                    self.filter = Filter::All;
                }
            }
            return y + h;
        }

        let pages = visible.len().div_ceil(PAGE_SIZE);
        self.plugin_page = self.plugin_page.min(pages - 1);
        let items: Vec<usize> = visible[self.plugin_page * PAGE_SIZE..((self.plugin_page + 1) * PAGE_SIZE).min(visible.len())].to_vec();
        let cols = (((w + 10.0) / 290.0).floor() as usize).max(1);
        let cw = (w - 10.0 * (cols - 1) as f32) / cols as f32;
        let card_h = 157.0;
        for (k, &i) in items.iter().enumerate() {
            let r = Rect::new(x + (k % cols) as f32 * (cw + 10.0), y + (k / cols) as f32 * (card_h + 10.0), cw, card_h);
            if r.bottom() >= self.view.y && r.y <= self.view.bottom() {
                self.plugin_card(i, enabled[i], r);
            }
        }
        let rows = items.len().div_ceil(cols);
        y += rows as f32 * card_h + rows.saturating_sub(1) as f32 * 10.0;
        if pages > 1 {
            y += 8.0;
            if let Some(p) = self.pagination("plugin-pages", self.plugin_page, pages, x, y, w) {
                self.plugin_page = p;
                // Back to the top of the list
                if let Some(s) = self.scroll.get_mut("plugins/installed") {
                    s.1 = 0.0;
                }
            }
            y += 32.0;
        }
        y
    }

    pub(crate) fn snapshot(&self) -> Vec<(String, Option<bool>)> {
        self.data
            .plugins
            .iter()
            .map(|p| (p.id.clone(), self.data.settings.pointer(&format!("/plugins/{}/enabled", p.id)).and_then(|v| v.as_bool())))
            .collect()
    }

    pub(crate) fn restore(&mut self, previous: Vec<(String, Option<bool>)>) {
        for (id, v) in previous {
            match v {
                Some(on) => self.data.set_enabled(&id, on),
                None => {
                    if let Some(o) = self.data.settings.pointer_mut(&format!("/plugins/{id}")).and_then(|v| v.as_object_mut()) {
                        o.remove("enabled");
                    }
                }
            }
        }
        self.data.save();
    }

    pub(crate) fn glyph(&self, name: &str, x: f32, y: f32, size: f32) {
        let g = Rect::new(x, y, size, size);
        self.p.fill(g, 8.0, self.c.emphasis);
        let letter: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        let fs = if size > 38.0 { 18.0 } else { 16.0 };
        let ls = ts(fs, 700, self.c.strong, 20.0);
        let lw = self.p.measure(&letter, &ls);
        self.p.text(&letter, g.x + (size - lw) / 2.0, g.y + (size - 20.0) / 2.0, size, &ls, false);
    }

    pub(crate) fn byline(p: &data::Plugin) -> String {
        let mut parts = Vec::new();
        if !p.version.is_empty() {
            parts.push(format!("v{}", p.version));
        }
        if !p.authors.is_empty() {
            parts.push(format!("By {}", p.authors.join(", ")));
        }
        parts.join(" \u{b7} ")
    }

    pub(crate) fn plugin_card(&mut self, i: usize, on: bool, r: Rect) {
        let pl = self.data.plugins[i].clone();
        self.p.fill(r, 12.0, self.c.group);
        self.p.stroke(r, 12.0, 1.0, self.c.border_group);
        let ix = r.x + 15.0;
        let iw = r.w - 30.0;
        let mut y = r.y + 13.0;

        self.glyph(&pl.name, ix, y + 1.0, 36.0);

        // Name, badges, byline
        let tx = ix + 48.0;
        let title_w = iw - 48.0 - 12.0 - SWITCH_W;
        let name_s = ts(16.0, 600, self.c.strong, 20.0);
        // Pulled by Evi (pulls.rs): it doesn't run, and the card says why instead of what it does
        let pull = crate::pulls::pull_for(&pl.id, &pl.version);
        let mut badges: Vec<(&str, bool)> = Vec::new();
        if pull.is_some() {
            badges.push(("Turned off by Evi", true));
        }
        if pl.store {
            badges.push(("Store", false));
        }
        if pl.native {
            badges.push(("Native", true));
        }
        let badges_w: f32 = badges.iter().map(|(b, _)| self.p.measure(&b.to_uppercase(), &ts(11.0, 600, self.c.default, 16.0)) + 12.0 + 8.0).sum();
        let (nw, _) = self.p.text(&pl.name, tx, y, (title_w - badges_w).max(40.0), &name_s, false);
        let mut bx = tx + nw + 8.0;
        for (b, warn) in badges {
            bx += self.badge(b, bx, y + 2.0, warn) + 8.0;
        }
        self.p.text(&Self::byline(&pl), tx, y + 22.0, title_w, &ts(12.0, 400, self.c.muted, 16.0), false);
        if self.switch(&format!("pl:{}", pl.id), on, r.right() - 15.0 - SWITCH_W, y + 7.0) {
            self.data.set_enabled(&pl.id, !on);
            self.data.save();
            self.undo = None;
        }
        y += 38.0 + 8.0;

        // Description, two lines at most
        let crashed = on && pull.is_none() && crate::plugins::crashed(&pl.id);
        match &pull {
            Some(p) => self.p.text_lines(&p.reason, ix, y, iw, &ts(14.0, 400, self.c.critical, 18.0), 2),
            None if crashed => self.p.text_lines("Stopped after a crash. Discord and your other plugins keep working.", ix, y, iw, &ts(14.0, 400, self.c.subtle, 18.0), 2),
            None => self.p.text_lines(&pl.description, ix, y, iw, &ts(14.0, 400, self.c.subtle, 18.0), 2),
        };
        y += 36.0 + 8.0;

        // Foot: actions at the right end
        self.p.fill(Rect::new(ix, y, iw, 1.0), 0.0, self.c.divider);
        y += 1.0 + 8.0;
        if crashed && self.button(&format!("pl:{}:restart", pl.id), "Restart", None, ix, y - 1.0, false, false) {
            crate::plugins::restart(&pl.id);
        }
        let mut bx = ix + iw - 32.0;
        if self.icon_button(&format!("pl:{}:rm", pl.id), "trash", bx, y) {
            self.open_dialog(Dialog::Remove(pl.id.clone()));
        }
        bx -= 36.0;
        if self.icon_button(&format!("pl:{}:info", pl.id), "info", bx, y) {
            self.open_dialog(Dialog::Details(pl.id.clone()));
        }
        bx -= 36.0;
        if (pl.has_settings || crate::plugins::has_options(&pl.id)) && self.icon_button(&format!("pl:{}:set", pl.id), "settings", bx, y) {
            let own = !crate::plugins::ui(&pl.id).is_empty();
            self.open_dialog(if own { Dialog::Settings(pl.id.clone()) } else { Dialog::Details(pl.id.clone()) });
        }
    }

    /// Evi's Pagination: previous, the page numbers (gaps for long runs), next
    pub(crate) fn pagination(&mut self, id: &str, page: usize, count: usize, x: f32, y: f32, w: f32) -> Option<usize> {
        let mut items: Vec<Option<usize>> = Vec::new();
        for p in 0..count {
            if p == 0 || p + 1 == count || p.abs_diff(page) <= 1 {
                items.push(Some(p));
            } else if items.last().is_some_and(|l| l.is_some()) {
                items.push(None);
            }
        }
        let s = ts(14.0, 600, self.c.interactive, 18.0);
        let widths: Vec<f32> = items
            .iter()
            .map(|i| match i {
                Some(p) => (self.p.measure(&(p + 1).to_string(), &s) + 16.0).max(32.0),
                None => 20.0,
            })
            .collect();
        let total = 32.0 * 2.0 + widths.iter().sum::<f32>() + 4.0 * (items.len() + 1) as f32;
        let mut cx = x + (w - total) / 2.0;
        let mut out = None;
        if page > 0 {
            if self.icon_button(&format!("{id}:prev"), "chevronLeft", cx, y) {
                out = Some(page - 1);
            }
        } else {
            self.icon("chevronLeft", cx + 8.0, y + 8.0, 16.0, self.c.interactive.alpha(0.4));
        }
        cx += 36.0;
        for (k, item) in items.iter().enumerate() {
            let bw = widths[k];
            match item {
                Some(p) => {
                    let r = Rect::new(cx, y, bw, 32.0);
                    let current = *p == page;
                    let resp = self.hit(r);
                    let hover = self.ease(&format!("{id}:{p}"), resp.hover as u8 as f32, 0.15);
                    let label = (p + 1).to_string();
                    let lw = self.p.measure(&label, &s);
                    let (bg, fg) = if current {
                        (self.c.brand, self.c.on_accent)
                    } else {
                        (self.c.hover.alpha(hover), self.c.interactive_hover.mix(self.c.interactive, hover))
                    };
                    self.p.fill(r, 8.0, bg);
                    self.p.text(&label, r.x + (bw - lw) / 2.0, y + 7.0, bw, &ts(14.0, 600, fg, 18.0), false);
                    if resp.clicked && !current {
                        out = Some(*p);
                    }
                }
                None => {
                    let gw = self.p.measure("\u{2026}", &s);
                    self.p.text("\u{2026}", cx + (bw - gw) / 2.0, y + 7.0, bw, &ts(14.0, 600, self.c.muted, 18.0), false);
                }
            }
            cx += bw + 4.0;
        }
        if page + 1 < count {
            if self.icon_button(&format!("{id}:next"), "chevronRight", cx, y) {
                out = Some(page + 1);
            }
        } else {
            self.icon("chevronRight", cx + 8.0, y + 8.0, 16.0, self.c.interactive.alpha(0.4));
        }
        out
    }

    // ---- dialogs ----------------------------------------------------------------------------

    pub(crate) fn open_dialog(&mut self, d: Dialog) {
        // It grows in from nothing (ease starts a new key at its target, so without this the
        // dialog appeared at once); opened again while closing, it turns back from where it is
        self.anim.entry("dialog".into()).or_insert(0.0);
        if d == Dialog::Plugin {
            dialogs::hand_over();
        }
        let over_settings = matches!(&self.dialog, Some(Dialog::Settings(id)) if d == Dialog::Plugin && plugin_windows::popouts_of(id));
        if over_settings {
            self.under = self.dialog.take().and_then(|d| if let Dialog::Settings(id) = d { Some(id) } else { None });
            self.boxes.iter_mut().for_each(|b| b.cards.clear());
        } else {
            self.under = None;
            self.forget_panels();
        }
        if self.dialog.as_ref() != Some(&d) && !over_settings {
            self.anim.remove("dialog:scroll");
        }
        self.dialog = Some(d);
        self.dialog_open = true;
        self.question = Default::default();
        // It can be drawn in this same frame, where the click that opened it isn't one on it
        (self.pressed, self.released) = (false, false);
        self.focus = None;
        self.menu = None;
    }

    pub(crate) fn close_dialog(&mut self) {
        if matches!(self.dialog, Some(Dialog::Plugin)) {
            dialogs::close_from_ui();
        }
        if let Some(Dialog::Consent(id)) = &self.dialog {
            crate::plugins::services::consent::closed(id);
        }
        self.under = None;
        self.forget_panels();
        self.dialog_open = false;
        self.focus = None;
        self.menu = None;
        self.plugin_dialog_key = None;
        self.mark_bitmaps.sweep();
        self.anim
            .retain(|k, _| !k.starts_with("review:") && !k.starts_with("close-image:"));
    }

    pub fn modal(&self) -> bool {
        self.dialog.is_some()
    }

    /// The open dialog over the whole window, in and out the way Discord's modals move: the
    /// backdrop fades, the dialog fades and grows from 95%.
    pub(crate) fn draw_dialog(&mut self, window: Rect) {
        self.mark_bitmaps.sweep();
        let Some(d) = self.dialog.clone() else { return };
        let t = self.ease("dialog", self.dialog_open as u8 as f32, 0.2);
        if !self.dialog_open && t <= 0.01 {
            self.dialog = None;
            self.anim.remove("dialog");
            return;
        }
        if d == Dialog::Plugin && self.own_windows(window) {
            return;
        }
        self.p.fill(window, 0.0, Colour([0.0, 0.0, 0.0, 0.7 * t]));
        if let Dialog::Settings(id) = &d {
            self.settings_dialog(window, id, t);
            return;
        }
        if let Dialog::Consent(id) = &d {
            self.consent_dialog(window, id, t);
            return;
        }
        if let Dialog::Dev = &d {
            self.dev_dialog(window, t);
            return;
        }
        if let Dialog::Plugin = &d {
            if !self.plugin_dialog(window, t) {
                self.dialog = None;
            }
            return;
        }
        let w = 440.0_f32.min(window.w - 32.0);
        let (title, body, confirm): (String, Vec<(String, TextStyle, f32)>, Option<&str>) = match &d {
            Dialog::Details(id) => {
                let Some(p) = self.data.plugins.iter().find(|p| &p.id == id).cloned() else {
                    self.dialog = None;
                    return;
                };
                let mut body = vec![
                    (Self::byline(&p), ts(12.0, 400, self.c.muted, 16.0), 12.0),
                    (p.description.clone(), ts(14.0, 400, self.c.default, 18.0), 16.0),
                ];
                if let Some((version, notes)) = p.changelog.first() {
                    body.push((format!("What's new in {version}"), ts(12.0, 600, self.c.subtle, 16.0), 8.0));
                    for n in notes {
                        body.push((format!("\u{2022}  {n}"), ts(14.0, 400, self.c.default, 18.0), 6.0));
                    }
                }
                if p.has_settings && crate::plugins::ui(&p.id).is_empty() {
                    body.push(("Its settings aren't on Phoenix yet.".into(), ts(14.0, 400, self.c.subtle, 18.0), 0.0));
                }
                (p.name.clone(), body, None)
            }
            Dialog::Settings(_) | Dialog::Consent(_) | Dialog::Dev | Dialog::Plugin => return,
            Dialog::Remove(id) => {
                let name = self.data.plugins.iter().find(|p| &p.id == id).map_or(id.clone(), |p| p.name.clone());
                (
                    format!("Remove {name}?"),
                    vec![(
                        "Its folder is deleted from your plugins folder. You can install it again from the store.".into(),
                        ts(16.0, 400, self.c.default, 20.0),
                        0.0,
                    )],
                    Some("Remove"),
                )
            }
        };
        let inner = w - 32.0;
        let title_s = ts(20.0, 600, self.c.strong, 24.0);
        let mut body_h = 0.0;
        for (text, s, gap) in &body {
            body_h += self.p.layout(text, s, inner, true).2 + gap;
        }
        let h = 16.0 + 24.0 + 12.0 + body_h + 24.0 + 34.0 + 16.0;
        let x = window.x + (window.w - w) / 2.0;
        let y = window.y + (window.h - h) / 2.0;
        let s = 0.95 + 0.05 * t;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        self.p.set_transform(&paint::scaled(s, cx, cy));
        self.p.push_layer(Rect::new(x - 1.0, y - 1.0, w + 2.0, h + 2.0), t);
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 12.0, self.c.popout);
        self.p.stroke(r, 12.0, 1.0, self.c.popout_border);
        self.p.text(&title, x + 16.0, y + 16.0, inner - 40.0, &title_s, false);
        if self.icon_button("dialog-close", "close", x + w - 16.0 - 32.0 + 6.0, y + 12.0) {
            self.close_dialog();
        }
        let mut by = y + 16.0 + 24.0 + 12.0;
        for (text, s, gap) in &body {
            by += self.p.text(text, x + 16.0, by, inner, s, true).1 + gap;
        }
        let fy = y + h - 16.0 - 34.0;
        match confirm {
            Some(label) => {
                let lw = self.button_w(label, None);
                if self.danger_button("dialog-confirm", label, x + w - 16.0 - lw, fy) {
                    if let Dialog::Remove(id) = &d {
                        self.remove_plugin(id);
                    }
                    self.close_dialog();
                }
                let cw = self.button_w("Cancel", None);
                if self.button("dialog-cancel", "Cancel", None, x + w - 16.0 - lw - 8.0 - cw, fy, false, false) {
                    self.close_dialog();
                }
            }
            None => {
                let cw = self.button_w("Close", None);
                if self.button("dialog-done", "Close", None, x + w - 16.0 - cw, fy, false, false) {
                    self.close_dialog();
                }
            }
        }
        self.p.pop_layer();
        self.p.set_transform(&paint::IDENTITY);
        // A click on the backdrop closes it
        if self.released && !self.clicked_any && !r.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some_and(|(mx, my)| !r.contains(mx, my)) {
            self.close_dialog();
        }
    }

    /// A Phoenix plugin's settings (switches, numbers) and rows (a title, a line, a button), in a
    /// dialog that moves as the others do; scrolls when it's taller than the window
    fn settings_dialog(&mut self, window: Rect, id: &str, t: f32) {
        let Some(p) = self.data.plugins.iter().find(|p| p.id == id).cloned() else {
            self.dialog = None;
            return;
        };
        let items = crate::plugins::shown(crate::plugins::ui(id));
        let running = crate::plugins::any_running(id);
        let mouse = self.begin_panels(&items);
        // Cards and rows of Evi's own controls come as `Styled` items too, without a style
        let designs = items.iter().any(|i| matches!(i, UiItem::Styled { root, .. } if root.widget.style().is_some()));
        if !designs && self.beneath.is_none() {
            self.forget_panels();
        }
        let (w, most_h) = settings_room(window);
        let inner = w - 2.0 * SETTINGS_PAD;
        let label_s = ts(16.0, 500, self.c.strong, 20.0);
        let desc_s = ts(14.0, 400, self.c.subtle, 18.0);
        let note_s = ts(14.0, 400, self.c.subtle, 18.0);
        // Heights first, to size the dialog
        let tw = inner - 16.0 - 132.0;
        let mut heights = Vec::new();
        for it in &items {
            // As each is drawn: a switch row by general_switch_row, the others beside their controls
            let h = match it {
                UiItem::Styled { key, root, .. } if root.widget.style().is_some() => {
                    heights.push(self.panel_height(*key, root, inner));
                    continue;
                }
                // As high as they are: the 34 below is for rows with a control
                UiItem::Styled { .. } | UiItem::Widget { widget: evi_plugin::extensions::ui::Widget::Text { .. }, .. } => {
                    heights.push(self.extension_height(it, inner));
                    continue;
                }
                UiItem::Viewer(_) | UiItem::Review(_) | UiItem::Field(_) | UiItem::Widget { .. } => self.extension_height(it, inner),
                UiItem::Hidden(_) => 0.0,
                UiItem::Switch { label, description, .. } => self.switch_row_h(label, description, inner),
                UiItem::Number { label, description, .. } | UiItem::Row { title: label, text: description, .. } => {
                    let tw = if let UiItem::Row { button, .. } = it { self.beside_button(inner, button.as_ref()) } else { tw };
                    let lh = self.p.layout(label, &label_s, tw, true).2.max(20.0);
                    lh + if description.is_empty() { 0.0 } else { 4.0 + self.p.layout(description, &desc_s, tw, true).2 }
                }
                // The label and description, then the field or the dropdown under them, full width
                UiItem::Text { label, description, .. } | UiItem::Select { label, description, .. } => {
                    let lh = self.p.layout(label, &label_s, inner, true).2.max(20.0);
                    lh + if description.is_empty() { 0.0 } else { 4.0 + self.p.layout(description, &desc_s, inner, true).2 } + 8.0 + 40.0
                }
            };
            heights.push(h.max(34.0));
        }
        let off = if running { 0.0 } else { 18.0 + 12.0 };
        let content_h: f32 = heights.iter().sum::<f32>() + 20.0 * heights.len().saturating_sub(1) as f32 + off;
        let head = 16.0 + 24.0 + 16.0;
        let foot = 16.0 + 34.0 + 16.0;
        let h = (head + content_h + 24.0 + foot).min(most_h);
        let body_h = h - head - foot;
        let x = window.x + (window.w - w) / 2.0;
        let y = window.y + (window.h - h) / 2.0;
        let s = 0.95 + 0.05 * t;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let transform = paint::scaled(s, cx, cy);
        self.p.set_transform(&transform);
        self.p.push_layer(Rect::new(x - 1.0, y - 1.0, w + 2.0, h + 2.0), t);
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 16.0, self.c.dialog);
        self.p.stroke(r, 16.0, 1.0, self.c.popout_border);
        self.p.text(&p.name, x + SETTINGS_PAD, y + 16.0, inner - 40.0, &ts(20.0, 600, self.c.strong, 24.0), false);
        if self.icon_button("dialog-close", "close", x + w - 16.0 - 32.0 + 6.0, y + 12.0) {
            self.close_dialog();
        }
        // The body, scrolled when it doesn't fit
        let body = Rect::new(x, y + head, w, body_h);
        let max_scroll = (content_h + 24.0 - body_h).max(0.0);
        let mut scroll = *self.anim.get("dialog:scroll").unwrap_or(&0.0);
        let scrolls_inside = self.boxes.as_ref().is_some_and(|b| b.scrolls_here && !b.panels.is_empty());
        if !scrolls_inside && self.menu.is_none() && self.menu_mouse.is_none() && self.mouse.is_some_and(|(mx, my)| body.contains(mx, my)) {
            scroll -= self.input.wheel / 120.0 * 60.0;
        }
        scroll = scroll.clamp(0.0, max_scroll);
        self.anim.insert("dialog:scroll".into(), scroll);
        let saved_view = self.view;
        self.view = body;
        self.p.clip(body);
        let mut by = body.y - scroll;
        if !running {
            self.p.text("Turn it on to use these. Changes are kept for then.", x + SETTINGS_PAD, by, inner, &note_s, true);
            by += off;
        }
        let mut changed = false;
        for (it, ih) in items.iter().zip(&heights) {
            match it {
                UiItem::Styled { key, scope, root } if root.widget.style().is_some() => {
                    self.draw_panel(id, (*scope, *key, root), Rect::new(x + SETTINGS_PAD, by, inner, *ih), body, transform);
                }
                UiItem::Viewer(_) | UiItem::Review(_) | UiItem::Field(_) | UiItem::Widget { .. } | UiItem::Styled { .. } => {
                    changed |= self.extension_item(id, it, Rect::new(x + SETTINGS_PAD, by, inner, *ih));
                }
                UiItem::Hidden(_) => {}
                UiItem::Switch { key, label, description, default } => {
                    let on = self.data.plugin_setting(id, key).and_then(|v| v.as_bool()).unwrap_or(*default);
                    let (_, clicked) = self.general_switch_row(&format!("ps:{id}:{key}"), label, description, on, x + SETTINGS_PAD, by + (ih - self.switch_row_h(label, description, inner)) / 2.0, inner);
                    if clicked && body.contains(self.press_at.0, self.press_at.1) {
                        self.data.set_plugin_setting(id, key, serde_json::json!(!on));
                        changed = true;
                    }
                }
                UiItem::Number { key, label, description, default, min, max, step } => {
                    let v = self.data.plugin_setting(id, key).and_then(|v| v.as_i64()).unwrap_or(*default).clamp(*min, *max);
                    self.p.text(label, x + SETTINGS_PAD, by, tw, &label_s, true);
                    let lh = self.p.layout(label, &label_s, tw, true).2.max(20.0);
                    if !description.is_empty() {
                        self.p.text(description, x + SETTINGS_PAD, by + lh + 4.0, tw, &desc_s, true);
                    }
                    // − value +
                    let bw = self.button_w("+", None);
                    let vw = 56.0;
                    let bx = x + SETTINGS_PAD + inner - bw * 2.0 - vw;
                    let byy = by + (ih - 34.0) / 2.0;
                    let inside = body.contains(self.press_at.0, self.press_at.1);
                    if self.button(&format!("ps:{id}:{key}:-"), "\u{2212}", None, bx, byy, false, v <= *min) && inside {
                        self.data.set_plugin_setting(id, key, serde_json::json!((v - step).max(*min)));
                        changed = true;
                    }
                    let vs = ts(16.0, 600, self.c.strong, 20.0);
                    let txt = v.to_string();
                    let tw2 = self.p.measure(&txt, &vs);
                    self.p.text(&txt, bx + bw + (vw - tw2) / 2.0, byy + 7.0, vw, &vs, false);
                    if self.button(&format!("ps:{id}:{key}:+"), "+", None, bx + bw + vw, byy, false, v >= *max) && inside {
                        self.data.set_plugin_setting(id, key, serde_json::json!((v + step).min(*max)));
                        changed = true;
                    }
                }
                UiItem::Text { key, label, description, default, placeholder, max, secret } => {
                    let fid = format!("ps:{id}:{key}");
                    let stored = self.data.plugin_setting(id, key).cloned();
                    let value = stored.as_ref().and_then(|v| if *secret { crate::secret::reveal(v) } else { v.as_str().map(String::from) }).unwrap_or_else(|| default.clone());
                    let fy = self.option_heading(label, description, x + SETTINGS_PAD, by, inner, &label_s, &desc_s);
                    // The field shows what's saved, except while it's being typed in
                    if self.focus.as_deref() != Some(fid.as_str()) {
                        self.text.insert(fid.clone(), value.clone());
                    }
                    if let Some(t) = self.text.get_mut(&fid) {
                        if t.len() > *max {
                            let mut cut = *max;
                            while !t.is_char_boundary(cut) {
                                cut -= 1;
                            }
                            t.truncate(cut);
                        }
                    }
                    self.field_masked(&fid, placeholder, Rect::new(x + SETTINGS_PAD, fy, inner, 40.0), None, *secret);
                    let now = self.text.get(&fid).cloned().unwrap_or_default();
                    if now != value {
                        let saved = if *secret { crate::secret::protect(&now) } else { Some(serde_json::json!(now)) };
                        match saved {
                            Some(v) => {
                                self.data.set_plugin_setting(id, key, v);
                                changed = true;
                            }
                            None => crate::log(&format!("plugins: {id}'s {key} wasn't saved: this PC couldn't protect it")),
                        }
                    }
                }
                UiItem::Select { key, label, description, default, choices } => {
                    let cur = self.data.plugin_setting(id, key).and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| default.clone());
                    let sel = choices.iter().position(|c| c.0 == cur).unwrap_or(0);
                    let fy = self.option_heading(label, description, x + SETTINGS_PAD, by, inner, &label_s, &desc_s);
                    let labels: Vec<String> = choices.iter().map(|c| c.1.clone()).collect();
                    if let Some(i) = self.dropdown(&format!("ps:{id}:{key}"), labels, sel, Rect::new(x + SETTINGS_PAD, fy, inner, 40.0)) {
                        if let Some(c) = choices.get(i).filter(|c| c.0 != cur) {
                            self.data.set_plugin_setting(id, key, serde_json::json!(c.0));
                            changed = true;
                        }
                    }
                }
                UiItem::Row { id: row, title, text, button, danger, enabled } => {
                    let tw = self.beside_button(inner, button.as_ref());
                    self.p.text(title, x + SETTINGS_PAD, by, tw, &label_s, true);
                    let lh = self.p.layout(title, &label_s, tw, true).2.max(20.0);
                    if !text.is_empty() {
                        self.p.text(text, x + SETTINGS_PAD, by + lh + 4.0, tw, &desc_s, true);
                    }
                    if let Some(b) = button {
                        let bw = self.button_w(b, None);
                        let (bx, byy) = (x + SETTINGS_PAD + inner - bw, by + (ih - 34.0) / 2.0);
                        let usable = *enabled && running;
                        let pressed = if *danger && usable { self.danger_button(&format!("pr:{id}:{row}"), b, bx, byy) } else { self.button(&format!("pr:{id}:{row}"), b, None, bx, byy, false, !usable) };
                        let meant = self.settled.is(&format!("pr:{id}:{row}"), Rect::new(bx, byy, bw, 34.0), Instant::now());
                        if pressed && usable && body.contains(self.press_at.0, self.press_at.1) {
                            crate::plugins::press(id, row, meant);
                        }
                    }
                }
            }
            by += ih + 20.0;
        }
        self.p.unclip();
        self.view = saved_view;
        self.body_scrollbar(body, scroll, max_scroll);
        if changed {
            self.data.save();
        }
        let fy = y + h - 16.0 - 34.0;
        let cw = self.button_w("Done", None);
        if self.button("dialog-done", "Done", None, x + w - SETTINGS_PAD - cw, fy, true, false) {
            self.close_dialog();
        }
        self.p.pop_layer();
        self.p.set_transform(&paint::IDENTITY);
        let shut = self.boxes.as_ref().is_some_and(|b| b.shut.is_some());
        self.end_panels(window, id, &items, mouse);
        if self.released && !self.clicked_any && !shut && !r.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some_and(|(mx, my)| !r.contains(mx, my)) {
            self.close_dialog();
        }
    }

    /// At the right edge of a dialog's `body`, while there's more in it than it shows
    pub(crate) fn body_scrollbar(&self, body: Rect, scroll: f32, max_scroll: f32) {
        if max_scroll <= 0.5 {
            return;
        }
        let track = Rect::new(body.right() - 8.0, body.y + 4.0, 4.0, (body.h - 8.0).max(8.0));
        let h = (track.h * body.h / (body.h + max_scroll)).max(28.0).min(track.h);
        self.p.fill(Rect::new(track.x, track.y + (track.h - h) * (scroll / max_scroll), track.w, h), 2.0, self.c.thumb);
    }

    /// A setting's label and description, full width; where its control goes under them
    #[allow(clippy::too_many_arguments)]
    fn option_heading(&mut self, label: &str, description: &str, x: f32, y: f32, w: f32, label_s: &TextStyle, desc_s: &TextStyle) -> f32 {
        self.p.text(label, x, y, w, label_s, true);
        let mut at = y + self.p.layout(label, label_s, w, true).2.max(20.0);
        if !description.is_empty() {
            self.p.text(description, x, at + 4.0, w, desc_s, true);
            at += 4.0 + self.p.layout(description, desc_s, w, true).2;
        }
        at + 8.0
    }

    /// The height `general_switch_row` takes
    fn switch_row_h(&self, label: &str, desc: &str, w: f32) -> f32 {
        let tw = w - 16.0 - SWITCH_W;
        let lh = self.p.layout(label, &ts(16.0, 500, self.c.strong, 20.0), tw, true).2.max(20.0);
        lh + if desc.is_empty() { 0.0 } else { 4.0 + self.p.layout(desc, &ts(14.0, 400, self.c.subtle, 18.0), tw, true).2 }
    }

    pub(crate) fn danger_button(&mut self, id: &str, label: &str, x: f32, y: f32) -> bool {
        let w = self.button_w(label, None);
        let r = Rect::new(x, y, w, 34.0);
        let resp = self.hit(r);
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let bg = self.c.danger.mix(Colour([0.0, 0.0, 0.0, 1.0]), 1.0 - 0.12 * hover);
        self.p.fill(r, 8.0, bg);
        self.p.text(label, x + 13.0, y + 8.0, w, &ts(14.0, 500, Colour::hex("#ffffff"), 18.0), false);
        resp.clicked
    }

    pub(crate) fn remove_plugin(&mut self, id: &str) {
        if id.is_empty() || id.contains(['/', '\\', '.']) {
            return;
        }
        match crate::plugins::remove(id) {
            Ok(()) => {
                crate::log(&format!("pages: removed plugin {id}"));
                self.data = Data::load();
            }
            Err(e) => self.data.error = Some(format!("Couldn't remove {id}: {e}")),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum Dialog {
    /// One of the Developers page's (tabs/developer.rs keeps which)
    Dev,
    Details(String),
    Remove(String),
    Consent(String),
    /// A Phoenix plugin's own settings and rows (`Plugin::options`, `Plugin::panel`)
    Settings(String),
    /// A plugin-owned modal dialog (`ui/dialogs.rs`)
    Plugin,
}

/// The clipboard's text (Ctrl+V into a text field), at most 4096 characters of it
fn clipboard() -> String {
    crate::sys::read_clipboard().chars().take(4096).collect()
}

#[cfg(test)]
mod menu_tests {
    use super::*;

    const ROOM: Rect = Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 };

    #[test]
    fn a_menu_opens_below_flips_above_and_scrolls() {
        let button = |y| Rect::new(100.0, y, 200.0, 40.0);
        assert_eq!(menu_layout(button(100.0), 3, ROOM, MENU_ROW), (Rect::new(100.0, 144.0, 200.0, 122.0), 0.0), "it fits below");
        assert_eq!(menu_layout(button(540.0), 3, ROOM, MENU_ROW), (Rect::new(100.0, 414.0, 200.0, 122.0), 0.0), "only above");
        let (r, scroll) = menu_layout(button(100.0), 20, ROOM, MENU_ROW);
        assert_eq!((r, scroll), (Rect::new(100.0, 144.0, 200.0, 320.0), 14.0 + 20.0 * 36.0 - 320.0));
        // 600 - 8 - 244 below, which is less than what it takes, but the most there is
        let (r, scroll) = menu_layout(button(200.0), 9, Rect { h: 480.0, ..ROOM }, MENU_ROW);
        assert_eq!((r, scroll), (Rect::new(100.0, 244.0, 200.0, 228.0), 338.0 - 228.0));
        assert_eq!(menu_layout(Rect::new(700.0, 100.0, 200.0, 40.0), 3, ROOM, MENU_ROW).0.x, 592.0, "never past the right edge");
    }

    #[test]
    fn a_menu_has_a_place_in_any_window() {
        let button = Rect::new(10.0, 20.0, 200.0, 40.0);
        assert_eq!(menu_layout(button, 2, Rect::default(), MENU_ROW), (Rect::new(10.0, 64.0, 200.0, 86.0), 0.0), "no window yet");
        for (w, h) in [(1.0, 1.0), (30.0, 40.0), (200.0, 66.0), (5000.0, 20.0)] {
            for options in [0, 1, 2, 500] {
                let (r, scroll) = menu_layout(button, options, Rect::new(0.0, 0.0, w, h), MENU_ROW);
                assert!([r.x, r.y, r.w, r.h, scroll].iter().all(|v| v.is_finite()) && r.h >= 14.0 && scroll >= 0.0);
                assert!(r.x >= 8.0 && r.y >= 8.0 && r.h <= 320.0, "{w}x{h}, {options}: {r:?}");
                assert_eq!(r.h + scroll, 14.0 + 36.0 * options as f32);
            }
        }
    }

    #[test]
    fn a_long_menu_opens_at_what_is_selected() {
        let (r, most) = menu_layout(Rect::new(0.0, 0.0, 200.0, 40.0), 20, ROOM, MENU_ROW);
        assert_eq!(menu_scroll_to(0, r.h, most, MENU_ROW), 0.0);
        assert_eq!(menu_scroll_to(19, r.h, most, MENU_ROW), most);
        assert_eq!(menu_scroll_to(usize::MAX, r.h, most, MENU_ROW), most);
        let top = 7.0 + 10.0 * 36.0 - menu_scroll_to(10, r.h, most, MENU_ROW);
        assert_eq!(top + 18.0, r.h / 2.0);
        assert_eq!(menu_scroll_to(2, 122.0, 0.0, MENU_ROW), 0.0, "a short one doesn't scroll");
    }
}
