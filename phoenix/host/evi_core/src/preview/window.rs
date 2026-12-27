//! A plugin's own window offscreen, as Evi draws it over Phoenix: its DLL is loaded as the host loads
//! it, with a made-up account, an empty folder for its files and no Discord around it.
use super::{save, Canvas, Step};
use crate::paint::{Colour, Painter, Rect};
use crate::plugins;
use crate::scan::Image;
use crate::ui::{Dialog, Input, Ui};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::Interface;

const ID: &str = "window-preview";
const ACCOUNT: &str = "111";
const FRAME: f32 = 1.0 / 60.0;
/// Longer than any window or row takes to appear
const SETTLE: usize = 60;
static ON: AtomicBool = AtomicBool::new(false);

/// A preview is running, so parts of Phoenix that aren't there are taken for granted
pub(crate) fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub enum Act {
    Mouse(Step),
    /// The mouse button goes down there and stays down
    Down((f32, f32)),
    /// A key by its Windows number, 9 for Tab
    Key(u32),
    /// Real time, for a plugin's own threads and timers
    Wait(u64),
    /// This many frames, to stop in the middle of a movement
    Frames(usize),
    /// A click on the plugin's icon in Phoenix's toolbar
    Icon,
    /// One gateway event, as Discord sends it
    Event(String),
    Show(String),
    Shot(PathBuf),
    /// Times this many frames, still and with the tree sent again before each
    Bench(usize),
}

pub struct Job<'a> {
    pub dll: &'a Path,
    /// The dialog or popout to open; "settings" is the plugin's settings dialog, "-" opens none
    pub window: &'a str,
    pub settings: &'a str,
    /// The open chat, and whether it's a DM
    pub here: Option<(&'a str, bool)>,
    pub backdrop: Option<Colour>,
    /// Where Phoenix's toolbar would have the icon, in CSS px
    pub icon: Rect,
    /// Print where every box is
    pub measure: bool,
}

const SETTINGS: &str = "settings";

struct Stage<'a> {
    canvas: Canvas,
    ui: Ui,
    window: Rect,
    scale: f32,
    job: &'a Job<'a>,
    /// The first frame of a window: laid out with no text seen before, and drawn
    first: Duration,
    /// Where the mouse button was pressed and is still held
    held: Option<(f32, f32)>,
}

fn said(e: windows::core::Error) -> String {
    e.to_string()
}

/// Milliseconds: the middle one and the slowest
fn summary(mut times: Vec<f64>) -> String {
    times.sort_by(f64::total_cmp);
    format!("{:.2} ms, at most {:.2} ms", times[times.len() / 2], times[times.len() - 1])
}

/// The windows and cards as render.rs draws them, each with the mouse if it's on them
pub(crate) unsafe fn layers(ui: &mut Ui, window: Rect, input: &Input) {
    let on_card = input.mouse.is_some_and(|(x, y)| ui.corners.taken.has(x, y));
    let part = |on: bool| Input { mouse: input.mouse.filter(|_| on), pressed: input.pressed && on, released: input.released && on, ..input.clone() };
    ui.corners.begin(&part(on_card), true);
    if ui.dialog.is_some() {
        ui.chat_dialog(window, &part(!on_card), FRAME);
    }
    ui.dt = FRAME;
    ui.corner_cards(window);
}

impl Stage<'_> {
    unsafe fn frame(&mut self, input: &Input) -> Result<(), String> {
        self.ui.clock += f64::from(FRAME);
        self.ui.painter().begin_surface(&self.canvas.surface, 96.0 * self.scale).map_err(said)?;
        self.ui.painter().fill(self.window, 0.0, self.job.backdrop.unwrap_or(self.ui.c.pane));
        let open = crate::ui::dialogs::is_open();
        if open && self.ui.dialog != Some(Dialog::Plugin) {
            self.ui.open_dialog(Dialog::Plugin);
        } else if !open && self.ui.dialog == Some(Dialog::Plugin) {
            self.ui.windows_gone();
        }
        layers(&mut self.ui, self.window, input);
        self.ui.painter().end().map_err(said)
    }

    unsafe fn frames(&mut self, mouse: Option<(f32, f32)>, count: usize) -> Result<(), String> {
        for _ in 0..count {
            self.frame(&Input { mouse, down: self.held.is_some(), press_at: self.held.unwrap_or_default(), ..Input::new() })?;
        }
        Ok(())
    }

    unsafe fn bench(&mut self, count: usize) -> Result<(), String> {
        let (mut still, mut sent) = (Vec::new(), Vec::new());
        for n in 0..count.max(1) * 2 {
            let mouse = Some((300.0 + (n % 50) as f32 * 8.0, 200.0 + (n % 30) as f32 * 10.0));
            let wheel = if n % 10 < 2 { -120.0 } else { 0.0 };
            let start = Instant::now();
            if n % 2 == 1 {
                crate::ui::plugin_windows::send_again();
            }
            self.frame(&Input { mouse, wheel, ..Input::new() })?;
            self.canvas.ctx.Flush();
            let took = start.elapsed().as_secs_f64() * 1000.0;
            if n % 2 == 1 { sent.push(took) } else { still.push(took) }
        }
        println!("first frame {:.2} ms; a frame {}; with the tree sent again {}", self.first.as_secs_f64() * 1000.0, summary(still), summary(sent));
        Ok(())
    }

    /// Until nothing appears any more, and its pictures are there
    unsafe fn settle(&mut self, mouse: Option<(f32, f32)>) -> Result<(), String> {
        self.frames(mouse, SETTLE)?;
        let until = Instant::now() + Duration::from_secs(12);
        while crate::ui::pictures::loading() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
            self.frames(mouse, 1)?;
        }
        self.frames(mouse, 2)
    }
}

pub unsafe fn window(img: &Image, theme: &str, job: &Job, acts: &[Act], size: (f32, f32), scale: f32, out: &Path) -> Result<(), String> {
    ON.store(true, Ordering::Relaxed);
    let (w, h) = ((size.0 * scale).round() as u32, (size.1 * scale).round() as u32);
    let canvas = Canvas::new(w, h).map_err(said)?;
    let painter = Painter::new(img, &canvas.dev.cast().map_err(said)?).map_err(said)?;
    let tokens = crate::paint::tokens(img, theme);
    plugins::people::set_theme(&tokens);
    crate::pages::fixture_panel(None, None);
    let send = |event: &str| drop(plugins::gateway(&mut event.as_bytes().to_vec()));
    plugins::load(ID, job.dll)?;
    send(&format!(r#"{{"t":"READY","s":1,"op":0,"d":{{"user":{{"id":"{ACCOUNT}","username":"preview"}},"guilds":[]}}}}"#));
    let ready = Instant::now();
    while crate::discord::me().is_none() && ready.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(5));
    }
    crate::pages::fixture_panel(Some("preview"), job.here);
    plugins::sync_preview(ID, job.settings);

    let data = crate::data::Data { settings: serde_json::json!({}), plugins: vec![], themes: vec![], error: None, read_only: false };
    let mut ui = Ui::with_data(painter, tokens, data);
    ui.data.plugins.push(crate::data::Plugin {
        id: ID.into(), name: "Preview".into(), description: String::new(), version: "1".into(),
        authors: vec![], native: false, enabled_by_default: true, has_settings: true, store: false, changelog: vec![],
    });
    let mut stage = Stage { canvas, ui, window: Rect::new(0.0, 0.0, size.0, size.1), scale, job, first: Duration::ZERO, held: None };
    let icon = [job.icon.x, job.icon.y, job.icon.right(), job.icon.bottom()].map(|v| (v * scale).round() as i32);
    let show = |id: &str| {
        crate::ui::plugin_windows::pressed(ID, icon);
        plugins::ctx_of(ID).iter().for_each(|c| c.pressed());
        if !crate::ui::dialogs::show(ID, id, true) {
            eprintln!("preview: {id} isn't a window's name");
        }
    };
    let mut mouse = None;
    // Shaders and fonts load with the first pixels
    stage.frames(mouse, 2)?;
    if job.window != "-" {
        if job.window == SETTINGS { stage.ui.open_dialog(Dialog::Settings(ID.into())) } else { show(job.window) }
        let start = Instant::now();
        stage.frame(&Input::new())?;
        stage.first = start.elapsed();
    }
    stage.settle(mouse)?;
    if ![SETTINGS, "-"].contains(&job.window) && !crate::ui::dialogs::is_open() && !stage.ui.cards_visible() {
        return Err(format!("the plugin has no dialog or popout \"{}\", or Evi refused it (see the log)", job.window));
    }
    for act in acts {
        match act {
            Act::Mouse(step) => {
                mouse = step.mouse;
                let at = mouse.unwrap_or_default();
                let input = Input { mouse, wheel: step.wheel, chars: step.chars.clone(), press_at: at, pressed: step.click, down: step.click, ..Input::new() };
                stage.frame(&input)?;
                if step.click {
                    stage.frame(&Input { mouse, press_at: at, released: true, ..Input::new() })?;
                }
                stage.settle(mouse)?;
            }
            Act::Down(at) => {
                (mouse, stage.held) = (Some(*at), Some(*at));
                stage.frame(&Input { mouse, press_at: *at, pressed: true, down: true, ..Input::new() })?;
                stage.settle(mouse)?;
            }
            Act::Key(key) => {
                let chars = match key { 9 => vec!['\t'], 13 => vec!['\r'], 27 => vec!['\u{1b}'], 32 => vec![' '], 8 => vec!['\u{8}'], _ => vec![] };
                stage.frame(&Input { mouse, keys: vec![*key], chars, ..Input::new() })?;
                stage.settle(mouse)?;
            }
            Act::Wait(ms) => {
                std::thread::sleep(Duration::from_millis(*ms));
                stage.settle(mouse)?;
            }
            Act::Frames(count) => stage.frames(mouse, *count)?,
            Act::Icon => {
                let icons = plugins::services::header_icons().unwrap_or_default();
                let pressed = icons.first().ok_or("the plugin has no icon in the toolbar")?;
                let [left, top, right, bottom] = icon;
                let anchor = evi_plugin::extensions::HeaderAnchor { window: 0, left, top, right, bottom };
                plugins::services::mount_icon_pressed(evi_plugin::extensions::ui::Mount::HeaderActions, pressed, anchor);
                stage.settle(mouse)?;
            }
            Act::Event(event) => {
                send(event);
                stage.settle(mouse)?;
            }
            Act::Show(id) => {
                show(id);
                stage.settle(mouse)?;
            }
            Act::Shot(path) => save(path, w, h, &stage.canvas.pixels().map_err(said)?)?,
            Act::Bench(count) => stage.bench(*count)?,
        }
    }
    if job.measure {
        for line in stage.ui.measured() {
            println!("{line}");
        }
    }
    save(out, w, h, &stage.canvas.pixels().map_err(said)?)?;
    crate::ui::dialogs::clear_all();
    plugins::unload(ID);
    Ok(())
}
