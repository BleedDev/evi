import os
os.chdir(r'C:/Users/Public/evi-phoenix/evi_core/src')


def edit(path, pairs):
    s = open(path, encoding='utf-8').read()
    for a, b in pairs:
        assert a in s, (path, a[:70])
        s = s.replace(a, b, 1)
    open(path, 'w', encoding='utf-8').write(s)


edit('lib.rs', [
    ('mod logger;\n', 'mod gateway;\npub mod plugins;\n'),
    ('''            // Plugins Evi runs inside Phoenix, first (the gateway connects early, and READY says who
            // you are): their settings, then their hooks
            data::Data::load();
            if let Ok(img) = unsafe { Image::current() } {
                if let Err(e) = unsafe { logger::install(&img) } {
                    log(&format!("message logger: not running: {e}"));
                }
            }''', '''            // Plugins first (the gateway connects early, and READY says who you are): loading Evi's
            // settings starts the ones switched on, then the gateway reaches them
            data::Data::load();
            if let Ok(img) = unsafe { Image::current() } {
                if let Err(e) = unsafe { gateway::install(&img) } {
                    log(&format!("plugins: no gateway events: {e}"));
                }
            }'''),
])

s = open('data.rs', encoding='utf-8').read()
i = s.index('/// Plugins Evi runs inside Phoenix (built into evi_core)')
j = s.index('#[derive(Clone, Debug)]\npub struct Plugin {')
s = s[:i] + s[j:]
open('data.rs', 'w', encoding='utf-8').write(s)
edit('data.rs', [
    ('''        // Only what runs in Phoenix: its built-in plugins, with the desktop copy's name, default and
        // settings when it's installed
        let desktop = std::mem::take(&mut plugins);
        for &(id, name, description, version) in PHOENIX_PLUGINS {
            let d = desktop.iter().find(|p| p.id == id);
            plugins.push(Plugin {
                id: id.to_string(),
                name: d.map_or(name.to_string(), |p| p.name.clone()),
                description: description.to_string(),
                version: version.to_string(),
                authors: vec!["Evi".to_string()],
                native: false,
                enabled_by_default: d.is_some_and(|p| p.enabled_by_default),
                has_settings: d.is_some_and(|p| p.has_settings),
                store: false,
                changelog: Vec::new(),
            });
        }''', '''        // Only what runs in Phoenix: the plugins installed for it (phoenix-plugins), with the settings
        // of the desktop copy when there is one (they share settings)
        let desktop = std::mem::take(&mut plugins);
        for p in crate::plugins::installed() {
            let d = desktop.iter().find(|d| d.id == p.id);
            plugins.push(Plugin {
                id: p.id,
                name: p.name,
                description: p.description,
                version: p.version,
                authors: p.authors,
                native: false,
                enabled_by_default: p.enabled_by_default,
                has_settings: d.is_some_and(|d| d.has_settings),
                store: false,
                changelog: p.changelog,
            });
        }'''),
    ('''    /// Tells the plugins Evi runs inside Phoenix (logger.rs) whether they're on and their options
    pub fn sync_plugins(&self) {
        if self.read_only {
            return;
        }
        let on = self.plugins.iter().find(|p| p.id == crate::logger::PLUGIN).is_some_and(|p| self.enabled(p));
        crate::logger::sync(&self.settings, on);
    }''', '''    /// Starts plugins switched on and stops ones switched off, right away (plugins.rs)
    pub fn sync_plugins(&self) {
        if self.read_only {
            return;
        }
        crate::plugins::sync(&self.settings);
    }'''),
])

edit('uia.rs', [
    ('''            let kept = if crate::logger::KEPT.load(std::sync::atomic::Ordering::Relaxed) > 0 { crate::logger::watched() } else { Vec::new() };''',
     '''            let kept = if crate::plugins::any() { crate::plugins::watched() } else { Vec::new() };'''),
    ('''            // Message Logger: marked messages in the chat''', '''            // Plugins: chat messages they asked to have found'''),
])

edit('render.rs', [
    ('''                let mut hover_rows = Vec::new();
                if let Some((h, rows, clip)) = &marks {
                    let css = |r: &windows::Win32::Foundation::RECT| Rect::new(r.left as f32 / scale, r.top as f32 / scale, (r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
                    let list: Vec<crate::logger::Mark> = rows
                        .iter()
                        .filter_map(|m| {
                            let e = crate::logger::entry(&m.id)?;
                            if !e.edits.is_empty() {
                                hover_rows.push(m.row);
                            }
                            Some(crate::logger::Mark { id: m.id.clone(), row: css(&m.row), content: m.content.as_ref().map(|(r, t)| (css(r), t.clone())), deleted: e.deleted, edits: e.edits })
                        })
                        .collect();
                    // The mouse, for edited messages' cards (marks never take it: Phoenix keeps it)
                    let mut p = POINT::default();
                    let mouse = (GetCursorPos(&mut p).is_ok() && ScreenToClient(HWND(*h as _), &mut p).as_bool()).then(|| (p.x as f32 / scale, p.y as f32 / scale));
                    ui.logger_marks(&list, css(clip), mouse, dt);
                    shown_on = Some(*h);
                }
                *HOVER_ROWS.lock().unwrap() = hover_rows;''', '''                let mut hover_rows = Vec::new();
                ui.dt = dt;
                ui.animating = false;
                if let Some((h, rows, clip)) = &marks {
                    let css = |r: &windows::Win32::Foundation::RECT| Rect::new(r.left as f32 / scale, r.top as f32 / scale, (r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
                    let list: Vec<crate::plugins::ChatMessage> = rows
                        .iter()
                        .map(|m| {
                            hover_rows.push(m.row);
                            crate::plugins::ChatMessage { id: m.id.clone(), row: css(&m.row), content: m.content.as_ref().map(|(r, t)| (css(r), t.clone())) }
                        })
                        .collect();
                    // The mouse, for plugins' hover cards (they never take it: Phoenix keeps it)
                    let mut p = POINT::default();
                    let mouse = (GetCursorPos(&mut p).is_ok() && ScreenToClient(HWND(*h as _), &mut p).as_bool()).then(|| (p.x as f32 / scale, p.y as f32 / scale));
                    crate::plugins::draw_chat(&mut ui, &list, css(clip), mouse);
                    shown_on = Some(*h);
                }
                *HOVER_ROWS.lock().unwrap() = hover_rows;'''),
    ('''        // Over the chat: redraw when the mouse moves onto or off an edited message (its card)''',
     '''        // Over the chat: redraw when the mouse moves onto or off a message a plugin marks (hover cards)'''),
    ('''/// Edited messages on screen (client px), and which one the mouse is over (-1 for none)''',
     '''/// Messages plugins mark on screen (client px), and which one the mouse is over (-1 for none)'''),
])

edit('tabs/store.rs', [
    ('''    plugins.retain(|e| crate::data::PHOENIX_PLUGINS.iter().any(|p| p.0 == e.id));''',
     '''    let installed = crate::plugins::installed_ids();
    plugins.retain(|e| installed.contains_key(&e.id));'''),
])

# preview: the chat mode loads a plugin DLL (EVI_PLUGIN), feeds it gateway events, draws stand-in messages
edit('preview.rs', [
    ('''            if page == "chat" {
                // Message Logger's marks over a stand-in for Phoenix's chat
                ui.preview_chat(step.mouse, if f == 0 && i > 0 { 0.0 } else { 1.0 });
            } else {''', '''            if page == "chat" {
                // A plugin's drawing over a stand-in for Phoenix's chat
                preview_chat(&mut ui, step.mouse, if f == 0 && i > 0 { 0.0 } else { 1.0 });
            } else {'''),
    ('''    ui.show_tab(page, tab);''', '''    if page == "chat" {
        preview_plugin();
    } else {
        ui.show_tab(page, tab);
    }'''),
])
s = open('preview.rs', encoding='utf-8').read()
s += r'''
/// The chat preview's plugin: the DLL at EVI_PLUGIN (message_logger.dll by default), fed a few
/// gateway events so it has something to mark
fn preview_plugin() {
    let dll = std::env::var("EVI_PLUGIN").unwrap_or_else(|_| r"C:\Users\Public\evi-phoenix\plugins\tgt\release\message_logger.dll".into());
    crate::plugins::load("preview", std::path::Path::new(&dll)).expect("plugin");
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
'''
open('preview.rs', 'w', encoding='utf-8').write(s)

# plugins.rs: settings for the preview's plugin (sync reads settings.json; previews never do)
edit('plugins.rs', [
    ('''/// A gateway payload (JSON) on its way to Phoenix''', '''/// Passes settings to one loaded plugin (previews, which don't read settings.json)
pub fn sync_preview(id: &str, json: &str) {
    if let Some(l) = LOADED.read().unwrap().iter().find(|l| l.id == id) {
        unsafe { ((*l.vt).settings)((*l.vt).state, Str::new(json)) };
    }
}

/// A gateway payload (JSON) on its way to Phoenix'''),
])
os.remove('logger.rs')
print('ok')
