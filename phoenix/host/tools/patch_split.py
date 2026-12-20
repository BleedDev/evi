import os, re
os.chdir(r'C:/Users/Public/evi-phoenix/evi_core')

def edit(path, pairs):
    s = open(path, encoding='utf-8').read()
    for a, b in pairs:
        assert a in s, (path, a[:80])
        s = s.replace(a, b, 1)
    open(path, 'w', encoding='utf-8').write(s)

s = open('src/ui.rs', encoding='utf-8').read()
# Everything a tab file needs, visible crate-wide
s = re.sub(r'^    fn ', '    pub(crate) fn ', s, flags=re.M)
s = s.replace('struct Dl {', 'pub(crate) struct Dl {')
s = re.sub(r'^(    )(\w+): Colour,$', r'\1pub(crate) \2: Colour,', s, flags=re.M)
s = s.replace('fn ts(size', 'pub(crate) fn ts(size')
s = s.replace('type Tab =', 'pub(crate) type Tab =')
s = s.replace('const PAGES:', 'pub(crate) const PAGES:')
s = s.replace('struct Resp {\n    hover: bool,\n    down: bool,\n    clicked: bool,\n}', 'pub(crate) struct Resp {\n    pub(crate) hover: bool,\n    pub(crate) down: bool,\n    pub(crate) clicked: bool,\n}')
i = s.index('pub struct Ui {')
j = s.index('\n}', i)
body = re.sub(r'^    (\w+):', r'    pub(crate) \1:', s[i:j], flags=re.M)
s = s[:i] + body + s[j:]
open('src/ui.rs', 'w', encoding='utf-8').write(s)

TABS = [
    ('store', 'Store (plugins and themes)', ['store']),
    ('inbox', 'Inbox', ['inbox']),
    ('themes', 'Themes > Installed', ['themes_installed']),
    ('quickcss', 'Themes > Quick CSS', ['quickcss']),
    ('editor', 'Themes > Editor', ['theme_editor']),
    ('wallpaper', 'Themes > Wallpaper', ['wallpaper']),
    ('general', 'General > Updates, Account, Backup', ['updates', 'account', 'backup']),
    ('advanced', 'Advanced > Patches, Performance, Patch Helper, DevTools', ['patches', 'performance', 'patch_helper', 'devtools']),
]
os.makedirs('src/tabs', exist_ok=True)
mod = ['//! One file per tab group; each keeps its own state in Ui (ui.rs `tabs` field).', '']
for name, _, _ in TABS:
    mod.append(f'pub mod {name};')
mod += ['', '#[derive(Default)]', 'pub struct Tabs {']
for name, _, _ in TABS:
    mod.append(f'    pub {name}: {name}::State,')
mod.append('}')
open('src/tabs/mod.rs', 'w', encoding='utf-8').write('\n'.join(mod) + '\n')
for name, title, fns in TABS:
    out = [f'//! {title}, drawn natively (see ui.rs for the widgets and how a frame works).', '',
           'use crate::ui::Ui;', '', '#[derive(Default)]', 'pub struct State {}', '', 'impl Ui {']
    for f in fns:
        extra = ', theme: bool' if f == 'store' else ''
        out += [f'    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom',
                f'    pub(crate) fn tab_{f}(&mut self, x: f32, y: f32, w: f32{extra}) -> f32 {{',
                f'        self.coming_soon("{f}", x, y, w)', '    }', '']
    out[-1:] = ['}']
    open(f'src/tabs/{name}.rs', 'w', encoding='utf-8').write('\n'.join(out) + '\n')

edit('src/ui.rs', [
    ('''    pub(crate) view: Rect,''', '''    pub(crate) view: Rect,
    /// This frame's raw input (window CSS px are in `mouse`/`press_at`): keys and chars for editors
    pub(crate) input: Input,
    /// Each tab group's own state (tabs/*.rs)
    pub(crate) tabs: crate::tabs::Tabs,'''),
    ('''            view: Rect::default(),''', '''            view: Rect::default(),
            input: Input::new(),
            tabs: Default::default(),'''),
    ('''        self.down = input.down;
        self.view = pane;''', '''        self.down = input.down;
        self.view = pane;
        self.input = input.clone();'''),
    ('''        let Some(id) = self.focus.clone() else { return };''', '''        let Some(id) = self.focus.clone() else { return };
        // Editors (ids starting "code:") read self.input themselves
        if id.starts_with("code:") {
            self.caret_t += self.dt;
            return;
        }'''),
    ('''            ("plugins", "installed") => self.plugins_installed(x, top, w),
            (_, tab) => {''', '''            ("plugins", "installed") => self.plugins_installed(x, top, w),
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
            ("advanced", "patches") => self.tab_patches(x, top, w),
            ("advanced", "performance") => self.tab_performance(x, top, w),
            ("advanced", "patchhelper") => self.tab_patch_helper(x, top, w),
            ("advanced", "devtools") => self.tab_devtools(x, top, w),
            (_, tab) => {'''),
    # A plain text field; the search field is one with a magnifier
    ('''    pub(crate) fn search(&mut self, id: &str, placeholder: &str, r: Rect) {''', '''    /// Placeholder for a tab not drawn yet
    pub(crate) fn coming_soon(&mut self, what: &str, x: f32, y: f32, w: f32) -> f32 {
        let (h, _) = self.empty_state("info", &format!("{what} is coming to Evi for Phoenix"), "Until it arrives, it's in Evi on Discord's desktop app.", None, x, y, w);
        y + h
    }

    pub(crate) fn search(&mut self, id: &str, placeholder: &str, r: Rect) {
        self.field(id, placeholder, r, Some("search"));
    }

    /// A one-line text field (Evi's dl-input, 40 tall); with an icon it's the search field.
    /// The text lives in `self.text[id]`.
    pub(crate) fn field(&mut self, id: &str, placeholder: &str, r: Rect, icon: Option<&str>) {'''),
    ('''        self.icon("search", r.x + 12.0, r.y + 12.0, 16.0, self.c.muted);
        let value = self.text.get(id).cloned().unwrap_or_default();
        let tx = r.x + 36.0;
        let tw = r.w - 36.0 - 12.0;''', '''        if let Some(icon) = icon {
            self.icon(icon, r.x + 12.0, r.y + 12.0, 16.0, self.c.muted);
        }
        let value = self.text.get(id).cloned().unwrap_or_default();
        let tx = r.x + if icon.is_some() { 36.0 } else { 13.0 };
        let tw = r.right() - 12.0 - tx;'''),
])
edit('src/lib.rs', [('mod data;\n', 'mod data;\nmod net;\nmod tabs;\n')])
c = open('Cargo.toml', encoding='utf-8').read()
if 'ureq' not in c:
    c = c.replace('[dependencies]', '[dependencies]\nureq = { version = "2", features = ["json"] }', 1)
open('Cargo.toml', 'w', encoding='utf-8').write(c)
print('split')
