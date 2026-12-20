import os
os.chdir(r'C:/Users/Public/evi-phoenix/evi_core/src')
p = 'render.rs'
s = open(p, encoding='utf-8').read()
def rep(a, b):
    global s
    assert a in s, a[:70]
    s = s.replace(a, b, 1)

rep('''    let mut last_frame = Instant::now();
    loop {
        {
            let mut w = WAKE.lock().unwrap();
            let wait = ui.next_frame().unwrap_or(Duration::from_secs(3600));''', '''    let mut last_frame = Instant::now();
    // Settings closing with an Evi page open, played on Evi's own clock (see CLOSE)
    let mut closing: Option<Closing> = None;
    // The last pane scale seen (1 at rest), to tell a close (shrinking) from an open (growing)
    let mut last_s = 1.0f32;
    loop {
        {
            let mut w = WAKE.lock().unwrap();
            let wait = if closing.is_some() { Duration::ZERO } else { ui.next_frame().unwrap_or(Duration::from_secs(3600)) };''')

rep('''        let target = open.map(|o| o.hwnd).or(marks.as_ref().map(|m| m.0)).or(shown_on);''',
    '''        let target = open.map(|o| o.hwnd).or(closing.as_ref().map(|c| c.hwnd)).or(marks.as_ref().map(|m| m.0)).or(shown_on);''')

rep('''        ui.painter().begin(&layer.swapchain, dpi * zoom)?;
        match open {
            Some(o) => {''', '''        ui.painter().begin(&layer.swapchain, dpi * zoom)?;
        let window = Rect::new(0.0, 0.0, size.0 as f32 / scale, size.1 as f32 / scale);
        // Settings closed while a page was shown at rest, without UI Automation seeing it shrink:
        // finish the close from halfway rather than vanish
        if open.is_none() && closing.is_none() && last_s >= 0.999 {
            if let (Some(h), Some((page, lay))) = (shown_on, ui_page(&ui)) {
                closing = Some(Closing { page, hwnd: h, lay, start: now - Duration::from_secs_f32(CLOSE * 0.5) });
            }
        }
        if open.is_none() {
            last_s = 1.0;
        }
        match open {
            Some(o) if closing.is_none() || o.page != closing.as_ref().unwrap().page || closing_cancelled(&o, scale, &mut last_s) => {
                closing = None;''')

rep('''                let window = Rect::new(0.0, 0.0, size.0 as f32 / scale, size.1 as f32 / scale);
                // Phoenix scales''', '''                // Phoenix scales''')

rep('''                let moving = s < 0.999;
                if moving {''', '''                let moving = s < 0.999;
                // A close has begun (the pane shrinks): from here Evi plays it on its own clock,
                // joined where Phoenix is, since the samples come too rarely to follow smoothly
                if moving && s < last_s - 0.002 {
                    let p = ((1.0 - s) / 0.1).clamp(0.0, 1.0);
                    let x = 1.0 - (1.0 - p).cbrt();
                    closing = Some(Closing { page: o.page, hwnd: o.hwnd, lay, start: now - Duration::from_secs_f32(CLOSE * x) });
                }
                last_s = s;
                if closing.is_some() {
                    *PANE.lock().unwrap() = None;
                    shown_on = Some(o.hwnd);
                    draw_closing(&mut ui, &mut closing, window, now, dt);
                } else {
                if moving {''')

rep('''                HAND.store(ui.hand(), Ordering::Relaxed);
                TYPING.store(ui.typing(), Ordering::Relaxed);
                MODAL.store(ui.modal(), Ordering::Relaxed);
                shown_on = Some(o.hwnd);
            }
            None => {''', '''                HAND.store(ui.hand(), Ordering::Relaxed);
                TYPING.store(ui.typing(), Ordering::Relaxed);
                MODAL.store(ui.modal(), Ordering::Relaxed);
                shown_on = Some(o.hwnd);
                SHOWN.lock().unwrap().replace((o.page, lay));
                }
            }
            _ if closing.is_some() => {
                // Mid-close (UI Automation may still report the shrinking pane, or nothing)
                *PANE.lock().unwrap() = None;
                TYPING.store(false, Ordering::Relaxed);
                MODAL.store(false, Ordering::Relaxed);
                shown_on = closing.as_ref().map(|c| c.hwnd);
                draw_closing(&mut ui, &mut closing, window, now, dt);
                if closing.is_none() {
                    *SHOWN.lock().unwrap() = None;
                }
            }
            None => {
                *SHOWN.lock().unwrap() = None;''')

s += '''
/// How long Phoenix takes to close its settings: scale 1 -> 0.9 and fade out, easing out (cubic).
/// Measured from its pane on close: 12% of the way after ~8 ms, 85% after ~90 ms, done by ~200 ms.
const CLOSE: f32 = 0.2;

struct Closing {
    page: &'static str,
    hwnd: isize,
    /// The page's layout at rest, in window CSS px
    lay: Rect,
    /// When the close began (on Evi's clock, back-dated to where Phoenix was when it was seen)
    start: Instant,
}

/// The Evi page last drawn at rest and its layout (for a close UI Automation didn't see shrink)
static SHOWN: Mutex<Option<(&'static str, Rect)>> = Mutex::new(None);

fn ui_page(_ui: &Ui) -> Option<(&'static str, Rect)> {
    *SHOWN.lock().unwrap()
}

/// A close that turns out not to be one: the pane is back at rest, or growing again (reopened)
fn closing_cancelled(o: &uia::Open, scale: f32, last_s: &mut f32) -> bool {
    let SHOWN_LAY = SHOWN.lock().unwrap().map(|(_, l)| l);
    let Some(rest) = SHOWN_LAY else { return true };
    let w = (o.pane.right - o.pane.left) as f32 / scale;
    let s = (w / rest.w).min(1.0);
    let back = s >= 0.999 || s > *last_s + 0.002;
    if back {
        *last_s = s;
    }
    back
}

/// One frame of the close: the page scaled about its centre and faded, untouchable
unsafe fn draw_closing(ui: &mut Ui, closing: &mut Option<Closing>, window: Rect, now: Instant, dt: f32) {
    use windows::Foundation::Numerics::Matrix3x2;
    let Some(c) = closing.as_ref() else { return };
    let x = (now - c.start).as_secs_f32() / CLOSE;
    if x >= 1.0 {
        *closing = None;
        return;
    }
    let p = 1.0 - (1.0 - x).powi(3);
    let s = 1.0 - 0.1 * p;
    let lay = c.lay;
    let (cx, cy) = (lay.x + lay.w / 2.0, lay.y + lay.h / 2.0);
    ui.p.base.set(Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * cx, M32: cy - s * cy });
    ui.p.set_transform(&Matrix3x2::identity());
    ui.p.ctx.PushLayer(
        &windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
            contentBounds: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: lay.x, top: lay.y, right: lay.right(), bottom: lay.y + lay.h },
            opacity: 1.0 - p,
            maskTransform: Matrix3x2::identity(),
            ..Default::default()
        },
        None,
    );
    ui.frame(c.page, lay, window, &Input::new(), dt);
    ui.p.ctx.PopLayer();
    ui.p.base.set(Matrix3x2::identity());
    ui.p.set_transform(&Matrix3x2::identity());
}
'''
open(p, 'w', encoding='utf-8').write(s)
print('ok')
