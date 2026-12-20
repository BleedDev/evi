import os
os.chdir(r'C:/Users/Public/evi-phoenix/evi_core/src')

def edit(path, pairs):
    s = open(path, encoding='utf-8').read()
    for a, b in pairs:
        assert a in s, (path, a[:80])
        s = s.replace(a, b, 1)
    open(path, 'w', encoding='utf-8').write(s)

s = open('ui.rs', encoding='utf-8').read().rstrip() + '\n\n' + open('ui_tail.rs.txt', encoding='utf-8').read()
open('ui.rs', 'w', encoding='utf-8').write(s)

edit('ui.rs', [
    ('''    clicked_any: bool,
}

#[derive(Clone, Copy, Default)]''', '''    clicked_any: bool,
    /// The pane, where the page is
    view: Rect,
    dialog: Option<Dialog>,
    dialog_open: bool,
}

#[derive(Clone, Copy, Default)]'''),
    ('''            clicked_any: false,
        }''', '''            clicked_any: false,
            view: Rect::default(),
            dialog: None,
            dialog_open: false,
        }'''),
    ('''    pub fn typing(&self) -> bool {
        self.focus.is_some()
    }''', '''    /// Evi has the keyboard: a text field or a dialog
    pub fn typing(&self) -> bool {
        self.focus.is_some() || self.dialog.is_some()
    }'''),
    ("pub fn frame(&mut self, page: &'static str, pane: Rect, input: &Input, dt: f32) {",
     "pub fn frame(&mut self, page: &'static str, pane: Rect, window: Rect, input: &Input, dt: f32) {"),
    ('''        self.down = input.down;
        // The open menu''', '''        self.down = input.down;
        self.view = pane;
        // An open dialog takes the mouse from the page
        let dialog_mouse = self.mouse;
        if self.dialog.is_some() {
            self.mouse = None;
        }
        // The open menu'''),
    ('''        if self.menu.is_none() {
            target -= input.wheel / 120.0 * 100.0;''', '''        if self.menu.is_none() && self.dialog.is_none() {
            target -= input.wheel / 120.0 * 100.0;'''),
    ('''        self.draw_menu();
        self.p.unclip();

        if self.released && !self.clicked_any && self.focus.is_some() {
            // A click anywhere else leaves the text field
            if !self.focus_hit() {
                self.focus = None;
            }
        }
    }

    fn focus_hit(&self) -> bool {
        false
    }
''', '''        self.draw_menu();
        self.p.unclip();

        if self.dialog.is_some() {
            self.mouse = dialog_mouse;
            self.draw_dialog(window);
        }

        if self.released && !self.clicked_any && self.focus.is_some() {
            // A click anywhere else leaves the text field
            self.focus = None;
        }
    }
'''),
    ('''    fn typing_input(&mut self, input: &Input) {
        let Some(id) = self.focus.clone() else { return };''', '''    fn typing_input(&mut self, input: &Input) {
        if self.focus.is_none() && self.dialog.is_some() && input.chars.contains(&'\\u{1b}') {
            self.close_dialog();
            return;
        }
        let Some(id) = self.focus.clone() else { return };'''),
])

edit('paint.rs', [
    ('''    pub fn or(&self, name: &str, fallback: &str) -> Colour {''', '''    pub fn maybe(&self, name: &str) -> Option<Colour> {
        self.0.get(name).copied()
    }

    pub fn or(&self, name: &str, fallback: &str) -> Colour {'''),
    ('''    pub fn fill(&self, r: Rect''', '''    pub fn draw_layout(&self, layout: &IDWriteTextLayout, x: f32, y: f32, c: Colour) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.ctx.DrawTextLayout(D2D_POINT_2F { x, y }, layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    pub fn fill(&self, r: Rect'''),
])

edit('data.rs', [
    ('''    pub store: bool,
}''', '''    pub store: bool,
    /// (version, notes), newest first
    pub changelog: Vec<(String, Vec<String>)>,
}'''),
    ('''                    store: p.join(".store").exists(),
                });''', '''                    store: p.join(".store").exists(),
                    changelog: m.get("changelog").and_then(|c| c.as_array()).map_or(Vec::new(), |c| {
                        c.iter()
                            .filter_map(|e| {
                                let v = e.get("version")?.as_str()?.to_string();
                                let notes = e.get("notes")?.as_array()?.iter().filter_map(|n| n.as_str().map(String::from)).collect();
                                Some((v, notes))
                            })
                            .collect()
                    }),
                });'''),
    ('''pub fn open_path(p: &Path) {''', '''pub fn open_url(url: &str) {
    if url.starts_with("https://") {
        open_path(Path::new(url));
    }
}

pub fn open_path(p: &Path) {'''),
])
os.remove('ui_tail.rs.txt')
print('patched')
