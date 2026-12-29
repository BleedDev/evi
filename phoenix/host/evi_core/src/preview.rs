//! Draws Evi's native pages offscreen to a PNG, with Phoenix's fonts and colours read from its
//! Discord.exe, so they can be looked at without restarting Phoenix.

mod people;
#[cfg(windows)]
#[path = "preview/windows.rs"]
mod stage;
#[cfg(not(windows))]
#[path = "preview/memory.rs"]
mod stage;
#[cfg(windows)]
pub mod window;

/// Whether the preview tool draws a plugin's own window (a header button opens it)
pub(crate) fn shows_windows() -> bool {
    #[cfg(windows)]
    return window::on();
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
pub(crate) use stage::Canvas;
#[cfg(all(test, windows))]
pub(crate) use stage::read_back;

use std::path::Path;

use crate::paint::Rect;
use crate::scan::Image;
use crate::ui::{Input, Ui};

/// One step of a scripted look: where the mouse is, and whether it clicks there
pub struct Step {
    pub mouse: Option<(f32, f32)>,
    pub click: bool,
    pub chars: Vec<char>,
    pub wheel: f32,
}

/// A picture in memory to draw into
#[cfg(windows)]
fn save(out: &Path, w: u32, h: u32, bgra: &[u8]) -> Result<(), String> {
    let rgba: Vec<u8> = bgra.chunks(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
    std::fs::write(out, png(w, h, &rgba)).map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn render(img: &Image, theme: &str, page: &'static str, tab: usize, steps: &[Step], window: (f32, f32), pane: Rect, scale: f32, out: &Path) -> Result<(), String> {
    let (pw, ph) = ((window.0 * scale).round() as u32, (window.1 * scale).round() as u32);
    let (mut stage, painter) = stage::Stage::new(img, pw, ph, scale)?;
    let tokens = crate::paint::tokens(img, theme);
    let _sample = match page {
        "people" | "counter" | "row" | "settings" => Some(people::Sample::load(&tokens, page)?),
        _ => None,
    };
    let mut ui = if _sample.is_some() || page == "popup" {
        // Data::load syncs plugins. The sample isn't installed, so that would unload it.
        let data = crate::data::Data { settings: serde_json::json!({}), plugins: vec![], themes: vec![], error: None, read_only: true };
        Ui::with_data(painter, tokens, data)
    } else {
        Ui::new(painter, tokens)
    };
    if matches!(page, "row" | "counter" | "settings") {
        // "settings": the page of any plugin, its DLL at EVI_PLUGIN, titled EVI_PLUGIN_NAME ("Plugin" without)
        let name = match page {
            "row" => "Row inspector".to_string(),
            "counter" => "Message counter".to_string(),
            _ => std::env::var("EVI_PLUGIN_NAME").unwrap_or_else(|_| "Plugin".into()),
        };
        ui.data.plugins.push(crate::data::Plugin {
            id: people::ID.into(), name, description: String::new(), version: "1".into(),
            authors: vec![], native: false, enabled_by_default: true, has_settings: true, store: false, changelog: vec![],
        });
        ui.open_dialog(crate::ui::Dialog::Settings(people::ID.into()));
    } else if page == "chat" {
        preview_plugin()?;
    } else if page == "card" {
        // Drawn below
    } else if page == "notices" {
        ui.preview_notices();
    } else if page == "toast" {
        ui.preview_status(tab);
    } else if page != "popup" {
        ui.show_tab(page, tab);
    }
    // EVI_IN_FRAME: the page into a texture of its own, put in its place after, as GPUI does (in_frame.rs),
    // and a dialog into another, over all of it
    if std::env::var_os("EVI_IN_FRAME").is_some() {
        stage.apart(&mut ui, pane)?;
    }
    let win = Rect::new(0.0, 0.0, window.0, window.1);
    let settle = Step { mouse: None, click: false, chars: Vec::new(), wheel: 0.0 };
    let mut all: Vec<&Step> = vec![&settle];
    all.extend(steps.iter());
    for (i, step) in all.iter().enumerate() {
        // Each step: the event, then frames enough for animations to finish
        for f in 0..3 {
            let mut input = Input::new();
            input.mouse = step.mouse.map(|(x, y)| (x - pane.x, y - pane.y));
            if f == 0 {
                input.wheel = step.wheel;
                input.chars = step.chars.clone();
            }
            // A click like a real one: down on one frame, up on the next, remembering where it went down
            if step.click && f < 2 {
                input.press_at = input.mouse.unwrap_or((0.0, 0.0));
                if f == 0 {
                    input.pressed = true;
                    input.down = true;
                } else {
                    input.released = true;
                }
            }
            stage.begin(ui.painter())?;
            // Phoenix's sidebar, roughly, so the page sits where it does
            ui.painter().fill(Rect::new(0.0, 0.0, pane.x, window.1), 0.0, crate::paint::Colour::hex("#000000"));
            if page == "people" {
                people::draw(&ui, win, step.mouse)?;
            } else if page == "popup" {
                preview_popup(&mut ui, win, &Input { mouse: step.mouse, ..input })?;
            } else if page == "chat" {
                // A plugin's drawing over a stand-in for Phoenix's chat
                preview_chat(&mut ui, step.mouse, if f == 0 && i > 0 { 0.0 } else { 1.0 });
            } else if page == "card" {
                card(&ui);
            } else if matches!(page, "notices" | "toast") {
                // Evi's pop-ups over a stand-in for Phoenix's chat (window CSS px, not the pane's)
                ui.painter().fill(win, 0.0, ui.c.pane);
                let mut n = input.clone();
                n.mouse = step.mouse;
                n.press_at = if step.click { step.mouse.unwrap_or((0.0, 0.0)) } else { (0.0, 0.0) };
                ui.dt = 1.0 / 60.0;
                ui.notices(win, &n, true);
            } else {
                ui.frame(page, pane, win, &input, if f == 0 && i > 0 { 0.0 } else { 1.0 });
            }
            stage.end(ui.painter())?;
        }
    }
    // EVI_BENCH=n: n more frames with the mouse moving over the page, timed like the live renderer
    if let Some(n) = std::env::var("EVI_BENCH").ok().and_then(|v| v.parse::<usize>().ok()) {
        let mut times = Vec::with_capacity(n);
        for i in 0..n {
            let mut input = Input::new();
            input.mouse = Some((300.0 + (i % 50) as f32 * 8.0, 200.0 + (i % 30) as f32 * 10.0));
            if i % 20 == 0 {
                input.wheel = if (i / 20) % 2 == 0 { -120.0 } else { 120.0 };
            }
            let t = std::time::Instant::now();
            stage.begin(ui.painter())?;
            ui.frame(page, pane, win, &input, 1.0 / 60.0);
            stage.end(ui.painter())?;
            stage.flush();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("frames {n}: median {:.2} ms, p90 {:.2} ms, max {:.2} ms", times[n / 2], times[n * 9 / 10], times[n - 1]);
    }
    // EVI_BENCH_SWITCH=n: every page opened n times in turn, timed as the live renderer opens one
    if let Some(n) = std::env::var("EVI_BENCH_SWITCH").ok().and_then(|v| v.parse::<usize>().ok()).filter(|n| *n > 0) {
        let mut times = vec![Vec::new(); crate::pages::PAGES.len()];
        for _ in 0..n {
            for (i, (_, page)) in crate::pages::PAGES.iter().enumerate() {
                // (as long after the last one as a quick click)
                std::thread::sleep(std::time::Duration::from_millis(60));
                let t = std::time::Instant::now();
                stage.begin(ui.painter())?;
                ui.frame(page, pane, win, &Input::new(), 1.0 / 60.0);
                stage.end(ui.painter())?;
                stage.publish(page);
                times[i].push(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        for (t, (_, page)) in times.iter_mut().zip(crate::pages::PAGES) {
            let first = t[0];
            t.sort_by(f64::total_cmp);
            println!("{page}: first {first:.1} ms, median {:.1} ms, worst {:.1} ms", t[n / 2], t[n - 1]);
        }
    }
    let rgba = stage.rgba(ui.painter(), ui.modal())?;
    std::fs::write(out, png(pw, ph, &rgba)).map_err(|e| e.to_string())
}

/// All that the painter can do, to compare one system's with another's
fn card(ui: &Ui) {
    use crate::paint::{turned, Colour, Gradient, IDENTITY};
    use crate::ui::ts;
    let p = &ui.p;
    p.fill(Rect::new(0.0, 0.0, 1440.0, 900.0), 0.0, ui.c.pane);
    let texts = [
        "Plain text, office fi fl, \u{201c}quotes\u{201d} \u{2014} and 0123456789",
        "Emoji \u{1f600} \u{1f44d}\u{1f3fd} \u{2764}\u{fe0f} \u{1f469}\u{200d}\u{1f4bb} \u{1f1f9}\u{1f1f7} between words",
        "\u{65e5}\u{672c}\u{8a9e} \u{d55c}\u{ad6d}\u{c5b4} \u{4e2d}\u{6587} \u{41f}\u{440}\u{438}\u{432}\u{435}\u{442} \u{3b5}\u{3bb}\u{3bb}\u{3b7}\u{3bd}\u{3b9}\u{3ba}\u{3ac}",
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} (abc) 123 \u{645}\u{631}\u{62d}\u{628}\u{627} \u{e2a}\u{e27}\u{e31}\u{e2a}\u{e14}\u{e35} \u{928}\u{92e}\u{938}\u{94d}\u{924}\u{947}",
    ];
    for (i, text) in texts.iter().enumerate() {
        let y = 20.0 + i as f32 * 90.0;
        for (j, weight) in [400, 700].into_iter().enumerate() {
            p.text(text, 20.0, y + j as f32 * 26.0, 640.0, &ts(16.0, weight, ui.c.strong, 22.0), false);
        }
        p.text(text, 20.0, y + 54.0, 640.0, &ts(16.0, 400, ui.c.subtle, 22.0).mono(), false);
        p.text_lines(text, 700.0, y, 150.0, &ts(14.0, 500, ui.c.default, 0.0), 2);
        p.text(text, 700.0, y + 48.0, 150.0, &ts(14.0, 400, ui.c.default, 18.0), false);
    }
    let (red, blue) = (Colour::hex("#ff4060"), Colour::hex("#4060ff80"));
    p.gradient(Rect::new(900.0, 20.0, 200.0, 80.0), 12.0, &[(0.0, red), (0.6, blue), (1.0, Colour::hex("#ffffff"))], Gradient::Linear(900.0, 20.0, 1100.0, 100.0));
    p.gradient(Rect::new(1120.0, 20.0, 200.0, 80.0), 0.0, &[(0.0, red), (1.0, blue)], Gradient::Radial(1220.0, 60.0, 100.0, 40.0));
    let picture: Vec<u8> = (0..32 * 32).flat_map(|i| if (i % 32 / 8 + i / 32 / 8) % 2 == 0 { [255, 160, 40, 255] } else { [20, (i / 4) as u8, 90, 255] }).collect();
    if let Some(b) = p.bitmap(32, 32, &picture) {
        p.draw_bitmap(&b, Rect::new(900.0, 120.0, 100.0, 100.0));
        p.draw_bitmap(&b, Rect::new(1020.0, 120.0, 13.0, 13.0));
        p.fill_bitmap(Rect::new(1060.0, 120.0, 120.0, 100.0), 30.0, &b, Rect::new(1080.0, 130.0, 60.0, 60.0));
        p.set_transform(&turned(30.0, 1260.0, 170.0));
        p.draw_bitmap(&b, Rect::new(1220.0, 130.0, 80.0, 80.0));
        p.set_transform(&IDENTITY);
    }
    for (i, angle) in [0.0, 15.0, 45.0].into_iter().enumerate() {
        let x = 900.0 + i as f32 * 140.0;
        p.set_transform(&turned(angle, x + 50.0, 300.0));
        p.fill(Rect::new(x, 260.0, 100.0, 80.0), 14.0, red);
        p.stroke(Rect::new(x + 10.0, 270.0, 80.0, 60.0), 8.0, 3.0, ui.c.strong);
        p.icon("settings", x + 34.0, 284.0, 32.0, ui.c.strong);
        p.set_transform(&IDENTITY);
    }
    p.push_layer(Rect::new(900.0, 380.0, 200.0, 100.0), 0.5);
    p.circle(950.0, 430.0, 45.0, red);
    p.circle(1000.0, 430.0, 45.0, blue);
    p.pop_layer();
    p.push_rounded(Rect::new(1120.0, 380.0, 160.0, 100.0), 30.0);
    p.fill(Rect::new(1100.0, 360.0, 300.0, 300.0), 0.0, ui.c.default);
    p.line(1100.0, 380.0, 1300.0, 490.0, 6.0, red);
    p.pop_layer();
    for i in 0..12 {
        let k = i as f32;
        p.circle(910.0 + k * 34.0, 520.0, 1.0 + k, ui.c.strong);
        p.stroke(Rect::new(900.0 + k * 34.0, 550.0, 24.0, 24.0), k, 0.5 + k / 4.0, ui.c.strong);
        p.line(900.0 + k * 34.0, 600.0, 900.0 + k * 38.0, 640.0, 0.5 + k / 4.0, ui.c.strong);
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// A PNG with stored (uncompressed) deflate blocks: big, but needs nothing
fn png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(rgba.len() + h as usize);
    for y in 0..h as usize {
        raw.push(0);
        raw.extend_from_slice(&rgba[y * w as usize * 4..(y + 1) * w as usize * 4]);
    }
    let mut z = vec![0x78, 0x01];
    for (i, chunk) in raw.chunks(65535).enumerate() {
        let last = (i + 1) * 65535 >= raw.len();
        z.push(last as u8);
        z.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

/// The chat preview's plugin: the DLL at EVI_PLUGIN (Message Logger's, say), fed a few gateway
/// events so it has something to mark
fn preview_plugin() -> Result<(), String> {
    let dll = std::env::var_os("EVI_PLUGIN").ok_or("Set EVI_PLUGIN to a plugin's DLL, such as Message Logger's")?;
    crate::plugins::load("preview", Path::new(&dll))?;
    crate::plugins::sync_preview("preview", r#"{}"#);
    for e in [
        r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"111"}}}"#,
        r#"{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{"id":"5003","channel_id":"5","author":{"id":"222"},"content":"see you at 8","timestamp":"2026-12-13T01:38:00+00:00"}}"#,
        r#"{"t":"MESSAGE_UPDATE","s":3,"op":0,"d":{"id":"5003","channel_id":"5","content":"see you at 9","edited_timestamp":"2026-12-13T01:39:00+00:00"}}"#,
        r#"{"t":"MESSAGE_UPDATE","s":4,"op":0,"d":{"id":"5003","channel_id":"5","content":"see you at 9, bring the cables","edited_timestamp":"2026-12-13T01:40:00+00:00"}}"#,
        r#"{"t":"MESSAGE_DELETE","s":5,"op":0,"d":{"id":"5002","channel_id":"5"}}"#,
        r#"{"t":"MESSAGE_CREATE","s":6,"op":0,"d":{"id":"5004","channel_id":"5","author":{"id":"222"},"content":"a long message"}}"#,
        r#"{"t":"MESSAGE_UPDATE","s":7,"op":0,"d":{"id":"5004","channel_id":"5","content":"a longer message that wraps onto a second line so the label has to follow the last line of the text, wherever that ends up being on screen"}}"#,
        r#"{"t":"MESSAGE_DELETE","s":8,"op":0,"d":{"id":"5004","channel_id":"5"}}"#,
    ] {
        crate::plugins::gateway(&mut e.as_bytes().to_vec());
    }
    Ok(())
}

/// The tree in the JSON file at EVI_POPUP, over an icon in the middle
fn preview_popup(ui: &mut Ui, win: Rect, input: &Input) -> Result<(), String> {
    use crate::ui::cards::{room, Float};
    use evi_plugin::extensions::ui::{Node, Side};
    let path = std::env::var("EVI_POPUP").map_err(|_| "EVI_POPUP names no file")?;
    let node = std::sync::Arc::new(serde_json::from_slice::<Node>(&std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?).map_err(|e| format!("{path}: {e}"))?);
    ui.p.fill(win, 0.0, ui.c.pane);
    let anchor = Rect::new(win.w / 2.0 - 8.0, win.h / 2.0 - 8.0, 16.0, 16.0);
    ui.float(win, Float { plugin: "preview", key: "popup", node: &node, anchor, side: Side::Above, max_w: room(&node), input, age: 1.0 });
    Ok(())
}

/// A stand-in for Phoenix's chat (four messages), then the plugin draws over it
fn preview_chat(ui: &mut Ui, mouse: Option<(f32, f32)>, dt: f32) {
    use crate::ui::ts;
    ui.dt = dt;
    ui.animating = false;
    let clip = Rect::new(380.0, 48.0, 1060.0, 852.0);
    ui.p.fill(Rect::new(0.0, 0.0, 1440.0, 900.0), 0.0, ui.c.pane);
    let name = ts(16.0, 500, ui.c.strong, 22.0);
    let time = ts(12.0, 400, ui.c.muted, 22.0);
    let body = ts(16.0, 400, ui.c.default, 22.0);
    let watched = crate::plugins::watched();
    let rows = [
        ("5001", "bleed", "n", false),
        ("5002", "Quila", "poton", false),
        ("5003", "cyxz", "see you at 9, bring the cables", true),
        ("5004", "bleed", "a longer message that wraps onto a second line so the label has to follow the last line of the text, wherever that ends up being on screen", true),
    ];
    let mut list = Vec::new();
    let mut y = 520.0;
    for (id, who, text, edited) in rows {
        let content = Rect::new(450.0, y + 23.0, 980.0, 22.0);
        let (lay, _, h) = ui.p.layout(text, &body, content.w, true);
        let row = Rect::new(380.0, y, 1060.0, 23.0 + h + 6.0);
        ui.p.text(who, 450.0, y + 1.0, 200.0, &name, false);
        let nw = ui.p.measure(who, &name);
        ui.p.text("1:39 AM", 450.0 + nw + 8.0, y + 2.0, 100.0, &time, false);
        ui.p.text(text, content.x, content.y, content.w, &body, true);
        if edited {
            let (px, _, last) = lay.caret(text.encode_utf16().count() as u32 - 1, true);
            ui.p.text("(edited)", content.x + px + 4.0, content.y + last.top + 4.0, 60.0, &ts(10.0, 400, ui.c.muted, 16.0), false);
        }
        if watched.iter().any(|w| w == id) {
            list.push(crate::plugins::ChatMessage { id: id.to_string(), row, content: Some((Rect::new(content.x, content.y, content.w, h), text.to_string())) });
        }
        y += row.h + 14.0;
    }
    crate::plugins::draw_chat(ui, &list, clip, mouse);
}
