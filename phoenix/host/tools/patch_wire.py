import os, re
os.chdir(r'C:/Users/Public/evi-phoenix/evi_core')

def edit(path, pairs):
    s = open(path, encoding='utf-8').read()
    for a, b in pairs:
        assert a in s, (path, a[:80])
        s = s.replace(a, b, 1)
    open(path, 'w', encoding='utf-8').write(s)

edit('src/render.rs', [
    ('''static HAND: AtomicBool = AtomicBool::new(false);''', '''static HAND: AtomicBool = AtomicBool::new(false);
/// A dialog is open: Evi takes the mouse over the whole window
static MODAL: AtomicBool = AtomicBool::new(false);'''),
    ('''            let inside = |x: i32, y: i32| x >= r.left && y >= r.top && x < r.right && y < r.bottom;''',
     '''            let modal = MODAL.load(Ordering::Relaxed);
            let inside = |x: i32, y: i32| modal || (x >= r.left && y >= r.top && x < r.right && y < r.bottom);'''),
    ('''                        let cursor = if TYPING.load(Ordering::Relaxed) && HAND.load(Ordering::Relaxed) == false {
                            IDC_ARROW
                        } else if HAND.load(Ordering::Relaxed) {
                            IDC_HAND
                        } else {
                            IDC_ARROW
                        };''', '''                        let cursor = if HAND.load(Ordering::Relaxed) { IDC_HAND } else { IDC_ARROW };'''),
    ('''            let wait = if ui.animating() { Duration::from_millis(8) } else { Duration::from_millis(1000) };''',
     '''            let wait = ui.next_frame().unwrap_or(Duration::from_secs(3600));'''),
    ('''                ui.frame(o.page, pane, &input, dt);
                HAND.store(ui.hand(), Ordering::Relaxed);
                TYPING.store(ui.typing(), Ordering::Relaxed);''', '''                let window = Rect::new(0.0, 0.0, size.0 as f32 / scale, size.1 as f32 / scale);
                ui.frame(o.page, pane, window, &input, dt);
                HAND.store(ui.hand(), Ordering::Relaxed);
                TYPING.store(ui.typing(), Ordering::Relaxed);
                MODAL.store(ui.modal(), Ordering::Relaxed);'''),
    ('''                *PANE.lock().unwrap() = None;
                TYPING.store(false, Ordering::Relaxed);
                shown_on = None;''', '''                *PANE.lock().unwrap() = None;
                TYPING.store(false, Ordering::Relaxed);
                MODAL.store(false, Ordering::Relaxed);
                shown_on = None;'''),
])

edit('src/comp.rs', [
    ('''unsafe impl Send for SendD3d {}
struct SendD3d;

''', ''),
    ('''    // Transparent until Evi has something to show
    {
        let buf: ID3D11Texture2D = swapchain.GetBuffer(0).map_err(|e| e.to_string())?;
        let mut rtv = None;
        d3d.CreateRenderTargetView(&buf, None, Some(&mut rtv)).map_err(|e| e.to_string())?;
        d3d.GetImmediateContext().map_err(|e| e.to_string())?.ClearRenderTargetView(rtv.as_ref().unwrap(), &[0.0; 4]);
        let _ = swapchain.Present(0, DXGI_PRESENT(0));
    }
''', '''    // Nothing is presented yet, so the layer shows nothing until Evi draws a page
'''),
    ('''        let dev = dev.unwrap();
        let dxgi: IDXGIDevice = dev.cast()?;''', '''        let dev: ID3D11Device = dev.unwrap();
        // Phoenix's UI thread makes swap chains on it, Evi's render thread draws with it
        if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let dxgi: IDXGIDevice = dev.cast()?;'''),
])

edit('src/scan.rs', [
    ('''    pub fn contains(&self, a: usize) -> bool {''', '''    /// (start, len) of each read-only data section
    pub fn data_sections(&self) -> Vec<(usize, usize)> {
        self.data.clone()
    }

    pub fn contains(&self, a: usize) -> bool {'''),
])

edit('src/lib.rs', [
    ('''pub mod scan;
''', '''pub mod scan;
mod comp;
mod data;
mod icons;
mod paint;
mod render;
mod svgpath;
mod ui;
mod uia;
'''),
    ('''    if reason == 1 {
        std::thread::spawn(|| {''', '''    if reason == 1 {
        // Before Phoenix runs any of its own code (the launcher loads Evi first): watch it set up
        // its windows' composition, so Evi's pages can draw inside them
        let base = unsafe { Image::current() }.map(|img| {
            if let Err(e) = unsafe { comp::hook_imports(&img) } {
                log(&format!("pages: can't draw in Phoenix's windows: {e}"));
            }
            img.base
        });
        if let Ok(base) = base {
            uia::start();
            render::start(base);
        }
        std::thread::spawn(|| {'''),
])

c = open('Cargo.toml', encoding='utf-8').read()
if 'serde_json' not in c:
    c = c.replace('[dependencies]', '[dependencies]\nserde_json = "1"', 1)
for feat in ['Win32_System_DataExchange', 'Win32_UI_Shell', 'Win32_UI_HiDpi']:
    if feat not in c:
        c = c.replace('"Win32_Foundation",', '"Win32_Foundation",\n    "%s",' % feat, 1)
open('Cargo.toml', 'w', encoding='utf-8').write(c)
print('wired')
