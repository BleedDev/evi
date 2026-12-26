//! Plugins' own windows as they're drawn and pressed, into a picture in memory.
use super::cards::Float;
use super::plugin_windows::open_for_tests;
use super::{dialogs, Dialog, Input, Rect, Ui};
use crate::paint::Painter;
use crate::preview::{read_back, Canvas};
use crate::scan::Image;
use evi_plugin::extensions::{ui::{Node, Shadow, Side}, Input as Said};
use std::num::NonZeroU64;
use std::sync::Arc;
use windows::core::Interface;

const WINDOW: Rect = Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 };

/// None without a graphics device
pub(crate) unsafe fn bare() -> Option<(Canvas, Ui)> {
    let canvas = Canvas::new(800, 600).ok()?;
    let img = Image::at(windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap().0 as usize).unwrap();
    let painter = Painter::new(&img, &canvas.dev.cast().unwrap()).unwrap();
    let data = crate::data::Data { settings: serde_json::json!({}), plugins: vec![], themes: vec![], error: None, read_only: true };
    let ui = Ui::with_data(painter, crate::paint::tokens(&img, "dark"), data);
    Some((canvas, ui))
}

/// The render thread has the standard stack. Every level here takes all that drawing one can.
#[test]
fn the_deepest_tree_fits_the_render_thread() {
    let level = |n: u32| Node::column(n).pad(1.0).border(0x20ff_ffffu32).radius(8.0).clip().scroll().opacity(0.99).shadow(Shadow::High).tell_size();
    let deep = |levels: u32| (1..levels).rev().fold(level(levels).child(Node::text(0, "deep")), |inner, n| level(n).child(inner));
    assert!(deep(32).validate().is_err(), "the text would be the 33rd");
    let root = deep(31);
    root.validate().unwrap();
    let drawn = std::thread::spawn(move || unsafe {
        let (canvas, mut ui) = bare()?;
        let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        dialogs::clear_all();
        open_for_tests("deep", "deep", NonZeroU64::MIN, root);
        ui.open_dialog(Dialog::Plugin);
        for n in 0..30 {
            ui.painter().begin_surface(&canvas.surface, 96.0).unwrap();
            let input = Input { mouse: Some((400.0, 300.0)), wheel: if n == 5 { -120.0 } else { 0.0 }, ..Input::new() };
            ui.chat_dialog(WINDOW, &input, 0.05);
            ui.painter().end().unwrap();
        }
        let lines = ui.measured();
        dialogs::clear_all();
        Some(lines)
    });
    let Some(lines) = drawn.join().unwrap() else { return eprintln!("no graphics here") };
    let boxes: Vec<_> = lines.iter().filter(|l| l.starts_with('#')).collect();
    assert_eq!(boxes.len(), 32);
    assert!(boxes[31].ends_with("| deep") && lines.last().unwrap().contains("Plugin: deep"));
}

/// Evi's question about a plugin lies over that plugin's window, and a click answers it
#[test]
fn a_question_over_a_window_takes_a_click() {
    use crate::plugins::{services::review, tests::with_plugin};
    use evi_plugin::{Evi, Plugin};
    struct Quiet;
    impl Plugin for Quiet {
        fn new(_: Evi) -> Self { Self }
    }
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    dialogs::clear_all();
    let id = "asks-over";
    ui.data.read_only = false;
    ui.data.plugins.push(crate::data::Plugin {
        id: id.into(), name: "Asks".into(), description: String::new(), version: "1".into(),
        authors: vec![], native: false, enabled_by_default: true, has_settings: true, store: false, changelog: vec![],
    });
    let mut frame = |input: Input| unsafe {
        ui.painter().begin_surface(&canvas.surface, 96.0).unwrap();
        if ui.dialog.is_none() {
            ui.open_dialog(Dialog::Plugin);
        }
        ui.chat_dialog(WINDOW, &input, 0.05);
        ui.painter().end().unwrap();
    };
    let ms = std::time::Duration::from_millis;
    unsafe {
        with_plugin::<Quiet>(id, "", |ctx| {
            open_for_tests(id, "w", NonZeroU64::MIN, Node::column(1).size(300.0, 200.0));
            let question = review::confirm(ctx, "Let it?".into(), "It can then.".into(), "Allow", false).unwrap();
            frame(Input::new());
            std::thread::sleep(ms(650));
            // Down the left edge of the question's buttons, the first of which allows it
            let answer = (200..420).step_by(10).find_map(|y| {
                let at = (165.0, y as f32);
                frame(Input { mouse: Some(at), press_at: at, pressed: true, down: true, ..Input::new() });
                frame(Input { mouse: Some(at), press_at: at, released: true, ..Input::new() });
                question.answer(ms(1), || true)
            });
            assert_eq!(answer, Some(true));
            assert!(super::plugin_windows::any(), "the window under it is still there");
        });
    }
    dialogs::clear_all();
}

/// Over Evi's page it goes into the picture that Phoenix's frame takes (in_frame.rs)
#[test]
fn a_window_over_evis_page_looks_as_over_a_chat() {
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    dialogs::clear_all();
    let row = Node::row(2).pad(9.5).radius((12.0, 4.0, 0.0, 12.0)).border(0xff80_8080).background(0x80ff_0000).child(Node::text(0, "A row of words").font(15.5, 600, 19.0));
    let root = Node::column(1).size(301.0, 201.0).pad(20.0).radius(16.0).background(0xff20_2024).shadow(Shadow::High).child(row);
    open_for_tests("a", "w", NonZeroU64::MIN, root);
    ui.open_dialog(Dialog::Plugin);
    ui.show_tab("plugins", 0);
    unsafe {
        for _ in 0..20 {
            ui.painter().begin_surface(&canvas.surface, 96.0).unwrap();
            ui.chat_dialog(WINDOW, &Input::new(), 0.05);
            ui.painter().end().unwrap();
        }
        let over_a_chat = canvas.pixels().unwrap();
        let mut pictures = [None, None];
        pictures.iter_mut().for_each(|p| canvas.dev.CreateTexture2D(&canvas.desc, None, Some(p)).unwrap());
        let [page, over] = pictures.map(|p| ui.painter().bitmap_of(p.as_ref().unwrap(), 96.0).map(|b| (p, b)).unwrap());
        (ui.canvas, ui.over, ui.over_apart) = (Some(page.1), Some(over.1), true);
        ui.painter().begin_surface(&canvas.surface, 96.0).unwrap();
        ui.frame("plugins", Rect::new(200.0, 40.0, 600.0, 560.0), WINDOW, &Input::new(), 0.05);
        ui.painter().end().unwrap();
        assert!(read_back(&canvas.dev, &canvas.ctx, over.0.as_ref().unwrap(), canvas.desc).unwrap() == over_a_chat);
        assert!(canvas.pixels().unwrap().iter().all(|b| *b == 0), "nothing on Evi's own layer");
    }
    dialogs::clear_all();
}

/// As in Chromium, where halves inside it round from there
#[test]
fn a_window_keeps_its_half_pixel() {
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    dialogs::clear_all();
    open_for_tests("a", "odd", NonZeroU64::MIN, Node::column(1).size(601.0, 301.0));
    ui.open_dialog(Dialog::Plugin);
    unsafe { ui.painter().begin_surface(&canvas.surface, 96.0).unwrap() };
    ui.chat_dialog(WINDOW, &Input::new(), 0.05);
    unsafe { ui.painter().end().unwrap() };
    assert!(ui.measured()[1].contains("| 99.5 149.5 601 301 |"), "{:?}", ui.measured());
    dialogs::clear_all();
}

/// Nothing is drawn between two frames here, as in Phoenix while nothing moves.
#[test]
fn a_press_counts_once_it_can_have_been_meant() {
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let button = |above: f32| Arc::new(Node::column(1).size(300.0, 200.0).child(Node::row(0).height(above)).child(Node::row(2).height(40.0).press()));
    let mut after = |seconds: f64, node: &Arc<Node>, input: Input| {
        ui.clock += seconds;
        unsafe { ui.painter().begin_surface(&canvas.surface, 96.0).unwrap() };
        let shown = ui.float(WINDOW, Float { plugin: "a", key: "k", node, anchor: Rect::new(400.0, 400.0, 16.0, 16.0), side: Side::Above, max_w: 300.0, age: 1.0, input: &input });
        unsafe { ui.painter().end().unwrap() };
        (shown.said, shown.areas[0])
    };
    let key = |code: u32, c: char| Input { keys: vec![code], chars: vec![c], ..Input::new() };
    let (tab, enter) = (|| key(9, '\t'), || key(13, '\r'));
    let pressed = |meant: bool| vec![(2, Said::Press, meant)];

    let (low, high) = (button(100.0), button(20.0));
    after(0.0, &low, Input::new());
    after(5.0, &low, tab());
    assert_eq!(after(0.2, &low, enter()).0, pressed(false), "both may have been for the chat it opened over");
    assert_eq!(after(0.4, &low, enter()).0, pressed(true), "they went there and stayed");
    assert_eq!(after(1.0, &low, Input { held: true, ..enter() }).0, [], "a key held down presses once");
    after(1.0, &high, Input::new());
    assert_eq!(after(0.2, &high, enter()).0, pressed(false), "it moved");
    assert_eq!(after(0.4, &high, enter()).0, pressed(true));

    let mut click = |seconds: f64, node: &Arc<Node>, above: f32| {
        let at = after(seconds, node, Input::new()).1;
        let on = (at.x + 20.0, at.y + above + 20.0);
        let mouse = Input { mouse: Some(on), press_at: on, ..Input::new() };
        after(0.0, node, Input { pressed: true, down: true, ..mouse.clone() });
        after(0.0, node, Input { released: true, ..mouse }).0
    };
    assert_eq!(click(0.0, &low, 100.0), pressed(false), "it only just moved there");
    assert_eq!(click(3.0, &low, 100.0), pressed(true), "a calm click");
}
