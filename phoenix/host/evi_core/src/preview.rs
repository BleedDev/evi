//! Draws Evi's native pages offscreen to a PNG, with Phoenix's fonts and colours read from its
//! Discord.exe, so they can be looked at without restarting Phoenix.

mod people;
pub mod window;

use std::path::Path;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use crate::in_frame::Which;
use crate::paint::{Painter, Rect};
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
pub(crate) struct Canvas {
    pub dev: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub tex: ID3D11Texture2D,
    pub desc: D3D11_TEXTURE2D_DESC,
    pub surface: IDXGISurface,
}

impl Canvas {
    pub unsafe fn new(w: u32, h: u32) -> windows::core::Result<Self> {
        let mut dev = None;
        let mut ctx = None;
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, None, D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
        let (dev, ctx): (ID3D11Device, ID3D11DeviceContext) = (dev.unwrap(), ctx.unwrap());
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let mut tex = None;
        dev.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.unwrap();
        let surface: IDXGISurface = tex.cast()?;
        Ok(Self { dev, ctx, tex, desc, surface })
    }

    /// BGRA
    pub unsafe fn pixels(&self) -> windows::core::Result<Vec<u8>> {
        read_back(&self.dev, &self.ctx, &self.tex, self.desc)
    }
}

fn save(out: &Path, w: u32, h: u32, bgra: &[u8]) -> Result<(), String> {
    let rgba: Vec<u8> = bgra.chunks(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
    std::fs::write(out, png(w, h, &rgba)).map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn render(img: &Image, theme: &str, page: &'static str, tab: usize, steps: &[Step], window: (f32, f32), pane: Rect, scale: f32, out: &Path) -> Result<(), String> {
    let e = |e: windows::core::Error| e.to_string();
    let (pw, ph) = ((window.0 * scale).round() as u32, (window.1 * scale).round() as u32);
    let Canvas { dev, ctx, tex, desc, surface } = Canvas::new(pw, ph).map_err(e)?;
    let painter = Painter::new(img, &dev.cast::<IDXGIDevice>().map_err(e)?).map_err(e)?;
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
    } else if page == "notices" {
        ui.preview_notices();
    } else if page == "toast" {
        ui.preview_status(tab);
    } else if page != "popup" {
        ui.show_tab(page, tab);
    }
    // EVI_IN_FRAME: the page into a texture of its own, put in its place after, as GPUI does (in_frame.rs)
    let mut canvas = match std::env::var_os("EVI_IN_FRAME") {
        Some(_) => {
            let c = crate::in_frame::Canvas::new(&dev, ((pane.w * scale).round() as u32, (pane.h * scale).round() as u32), Which::Page).map_err(e)?;
            ui.canvas = Some(ui.painter().bitmap_of(&c.texture, 96.0 * scale).map_err(e)?);
            Some(c)
        }
        None => None,
    };
    // ... and a dialog into another, over all of it
    let over = match canvas {
        Some(_) => {
            let c = crate::in_frame::Canvas::new(&dev, (pw, ph), Which::Over).map_err(e)?;
            ui.over = Some(ui.painter().bitmap_of(&c.texture, 96.0 * scale).map_err(e)?);
            ui.over_apart = true;
            Some(c)
        }
        None => None,
    };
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
            ui.painter().begin_surface(&surface, 96.0 * scale).map_err(e)?;
            // Phoenix's sidebar, roughly, so the page sits where it does
            ui.painter().fill(Rect::new(0.0, 0.0, pane.x, window.1), 0.0, crate::paint::Colour::hex("#000000"));
            if page == "people" {
                people::draw(&ui, win, step.mouse)?;
            } else if page == "popup" {
                preview_popup(&mut ui, win, &Input { mouse: step.mouse, ..input })?;
            } else if page == "chat" {
                // A plugin's drawing over a stand-in for Phoenix's chat
                preview_chat(&mut ui, step.mouse, if f == 0 && i > 0 { 0.0 } else { 1.0 });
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
            ui.painter().end().map_err(e)?;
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
            ui.painter().begin_surface(&surface, 96.0 * scale).map_err(e)?;
            ui.frame(page, pane, win, &input, 1.0 / 60.0);
            ui.painter().end().map_err(e)?;
            ctx.Flush();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("frames {n}: median {:.2} ms, p90 {:.2} ms, max {:.2} ms", times[n / 2], times[n * 9 / 10], times[n - 1]);
    }
    // EVI_BENCH_SWITCH=n: every page opened n times in turn, timed as the live renderer opens one
    if let Some(n) = std::env::var("EVI_BENCH_SWITCH").ok().and_then(|v| v.parse::<usize>().ok()) {
        let mut times = vec![Vec::new(); crate::pages::PAGES.len()];
        for _ in 0..n {
            for (i, (_, page)) in crate::pages::PAGES.iter().enumerate() {
                // (as long after the last one as a quick click)
                std::thread::sleep(std::time::Duration::from_millis(60));
                let t = std::time::Instant::now();
                ui.painter().begin_surface(&surface, 96.0 * scale).map_err(e)?;
                ui.frame(page, pane, win, &Input::new(), 1.0 / 60.0);
                ui.painter().end().map_err(e)?;
                match canvas.as_mut() {
                    Some(c) => drop(c.publish(page)),
                    None => ctx.Flush(),
                }
                times[i].push(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        for (t, (_, page)) in times.iter_mut().zip(crate::pages::PAGES) {
            let first = t[0];
            t.sort_by(f64::total_cmp);
            println!("{page}: first {first:.1} ms, median {:.1} ms, worst {:.1} ms", t[n / 2], t[n - 1]);
        }
    }
    if let Some(c) = canvas {
        ctx.CopySubresourceRegion(&tex, 0, (pane.x * scale).round() as u32, (pane.y * scale).round() as u32, 0, &c.texture, 0, None);
    }
    let mut px = read_back(&dev, &ctx, &tex, desc).map_err(e)?;
    if let Some(c) = over.filter(|_| ui.modal()) {
        // As GPUI's shader and blending do it: premultiplied, over what's there
        for (under, over) in px.chunks_mut(4).zip(read_back(&dev, &ctx, &c.texture, desc).map_err(e)?.chunks(4)) {
            for i in 0..3 {
                under[i] = (over[i] as f32 + under[i] as f32 * (1.0 - over[3] as f32 / 255.0)).round().min(255.0) as u8;
            }
        }
    }
    save(out, pw, ph, &px)
}

/// A texture's pixels, BGRA
pub(crate) unsafe fn read_back(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D, mut sd: D3D11_TEXTURE2D_DESC) -> windows::core::Result<Vec<u8>> {
    (sd.Usage, sd.BindFlags, sd.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
    let mut staging = None;
    dev.CreateTexture2D(&sd, None, Some(&mut staging))?;
    let staging = staging.unwrap();
    ctx.CopyResource(&staging, tex);
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
    let mut out = Vec::with_capacity((sd.Width * sd.Height * 4) as usize);
    for y in 0..sd.Height {
        out.extend_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), (sd.Width * 4) as usize));
    }
    ctx.Unmap(&staging, 0);
    Ok(out)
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
            let (mut px, mut py) = (0f32, 0f32);
            let mut hm = windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS::default();
            unsafe {
                let _ = lay.HitTestTextPosition(text.encode_utf16().count() as u32 - 1, true, &mut px, &mut py, &mut hm);
            }
            ui.p.text("(edited)", content.x + px + 4.0, content.y + hm.top + 4.0, 60.0, &ts(10.0, 400, ui.c.muted, 16.0), false);
        }
        if watched.iter().any(|w| w == id) {
            list.push(crate::plugins::ChatMessage { id: id.to_string(), row, content: Some((Rect::new(content.x, content.y, content.w, h), text.to_string())) });
        }
        y += row.h + 14.0;
    }
    crate::plugins::draw_chat(ui, &list, clip, mouse);
}
