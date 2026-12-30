//! Plugins' own windows as they're drawn and pressed, into a picture in memory.
use super::cards::Float;
use super::corners::show_for_tests;
use super::plugin_windows::{open_for_tests, pressed, pressed_at, pressed_icon, pressed_in_card, state_for_tests};
use super::{dialogs, Dialog, Input, Rect, Ui};
use crate::paint::Painter;
use crate::preview::{read_back, window::layers};
pub(crate) use crate::preview::Canvas;
use crate::scan::Image;
use evi_plugin::extensions::{ui::{Node, Shadow, Side}, Input as Said};
use std::num::NonZeroU64;
use std::sync::Arc;
use windows::core::Interface;

const WINDOW: Rect = Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 };

impl Canvas {
    pub(crate) fn begin(&self, ui: &mut Ui) {
        unsafe { ui.painter().begin_surface(&self.surface, 96.0).unwrap() };
    }

    pub(crate) fn end(&self, ui: &mut Ui) {
        unsafe { ui.painter().end().unwrap() };
    }
}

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
        open_for_tests("deep", "deep", false, NonZeroU64::MIN, root);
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

#[test]
fn a_click_beside_a_popout_closes_it_and_still_counts() {
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    dialogs::clear_all();
    let button = |tag| Node::row(tag).size(80.0, 32.0).press();
    let row = Node::row(0).justify(evi_plugin::extensions::ui::Justify::Between).child(button(2)).child(button(3));
    let (left, right) = ((130.0, 180.0), (610.0, 180.0));
    let show = |id: &str, n: u64| open_for_tests("a", id, true, NonZeroU64::new(n).unwrap(), Node::column(1).size(150.0, 100.0));
    open_for_tests("a", "dialog", false, NonZeroU64::MIN, Node::column(1).size(600.0, 300.0).pad(20.0).child(row));
    ui.open_dialog(Dialog::Plugin);
    let mut frame = |input: Input| {
        unsafe { ui.painter().begin_surface(&canvas.surface, 96.0).unwrap() };
        ui.chat_dialog(WINDOW, &input, 0.05);
        unsafe { ui.painter().end().unwrap() };
        // Where the topmost window is
        let place = |id: &str| ui.measured().iter().skip_while(|l| **l != format!("== a/{id}")).nth(1).map(|l| l.split(" | ").nth(1).unwrap().to_string());
        let (ids, pressed) = state_for_tests();
        let at = ids.last().and_then(|id| place(id)).unwrap_or_default();
        (ids.join(" "), pressed, at)
    };
    let down = |at| Input { mouse: Some(at), press_at: at, pressed: true, down: true, ..Input::new() };
    let up = |at| Input { mouse: Some(at), press_at: at, released: true, ..Input::new() };

    assert_eq!(frame(Input::new()).2, "100 150 600 300");
    pressed("a", [600, 0, 632, 32]);
    show("bin", 2);
    assert_eq!(frame(Input::new()).2, "482 40 150 100", "one from the toolbar ends where its icon does");
    pressed_icon("a", [600.0, 0.0, 632.0, 32.0]);
    show("bin", 2);
    assert_eq!(frame(Input::new()).2, "600 40 150 100", "one from an icon by a name starts there");
    frame(down(right));
    assert_eq!(frame(up(right)).0, "dialog", "it was beside it");
    frame(down(right));
    pressed_at("a", Rect::new(600.0, 170.0, 80.0, 32.0));
    show("right", 3);
    assert_eq!(frame(Input::new()).2, "600 210 150 100", "one from a window starts where its button does");

    frame(down(right));
    let (ids, pressed, _) = frame(up(right));
    assert_eq!((ids.as_str(), pressed), ("dialog", false), "its own button only closes it");

    show("right", 3);
    frame(Input::new());
    assert_eq!(frame(down(left)).0, "dialog right", "nothing goes before the button is let go");
    let (ids, pressed, _) = frame(up(left));
    assert_eq!((ids.as_str(), pressed), ("dialog", true), "the other button hears the click that closed it");

    show("right", 3);
    frame(Input::new());
    frame(down(left));
    show("left", 4);
    assert_eq!(frame(up(left)).0, "dialog left", "what opened meanwhile stays");
    dialogs::clear_all();
}

#[test]
fn an_icon_in_a_window_takes_a_click() {
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    dialogs::clear_all();
    let icon = Node::icon(2, evi_plugin::extensions::ui::Image::Named("Clock".into())).size(80.0, 32.0).press();
    open_for_tests("a", "dialog", false, NonZeroU64::MIN, Node::column(1).size(600.0, 300.0).pad(20.0).child(icon));
    ui.open_dialog(Dialog::Plugin);
    let mut frame = |input: Input| {
        canvas.begin(&mut ui);
        ui.chat_dialog(WINDOW, &input, 0.05);
        canvas.end(&mut ui);
        state_for_tests().1
    };
    let at = (130.0, 180.0);
    assert!(!frame(Input::new()));
    assert!(!frame(Input { mouse: Some(at), press_at: at, pressed: true, down: true, ..Input::new() }));
    assert!(frame(Input { mouse: Some(at), press_at: at, released: true, ..Input::new() }));
    dialogs::clear_all();
}

#[test]
fn an_icon_in_a_row_shows_its_plugins_design() {
    use crate::{native_rows::tips::Heard, plugins::people::{Click, Popup, Scope, Tree}};
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let icon = Rect::new(400.0, 300.0, 16.0, 16.0);
    let from = Click { scope: Scope::default(), key: NonZeroU64::MIN, piece: 0 };
    let tree = Tree { plugin: "a".into(), root: Arc::new(Node::column(1).size(240.0, 60.0).press()), from };
    let mut frame = |tree: Option<Tree>, input: Input, age: f32| {
        unsafe { ui.painter().begin_surface(&canvas.surface, 96.0).unwrap() };
        ui.clock = age.into();
        let shown = ui.row_tip(WINDOW, icon, &Popup { tip: "In voice".into(), tree, lit: None }, &Heard { input, age });
        unsafe { ui.painter().end().unwrap() };
        (shown.areas.iter().map(|r| [r.x, r.y, r.w, r.h]).collect::<Vec<_>>(), shown.said, shown.hand)
    };
    let on = |pressed: bool| Input { mouse: Some((408.0, 250.0)), press_at: (408.0, 250.0), pressed, down: pressed, released: !pressed, ..Input::new() };
    assert_eq!(frame(None, Input::new(), 0.0), (vec![], vec![], false), "a tooltip takes no mouse");
    assert_eq!(frame(Some(tree.clone()), Input::new(), 0.0).0, [[288.0, 229.0, 240.0, 60.0]]);
    assert!(frame(Some(tree.clone()), on(true), 1.0).2);
    assert_eq!(frame(Some(tree.clone()), on(false), 1.1).1, [(1, Said::Press, true)]);
}

#[test]
fn a_popout_opens_at_what_was_pressed_in_the_card_over_an_icon() {
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    dialogs::clear_all();
    let node = Arc::new(Node::column(1).size(180.0, 100.0).pad(10.0).child(Node::row(2).height(30.0).press()));
    let mut draw = |ui: &mut Ui, input: Input| unsafe {
        ui.painter().begin_surface(&canvas.surface, 96.0).unwrap();
        let shown = ui.float(WINDOW, Float { plugin: "a", key: "k", node: &node, anchor: Rect::new(400.0, 400.0, 16.0, 16.0), side: Side::Above, max_w: 200.0, age: 1.0, input: &input });
        ui.painter().end().unwrap();
        shown.areas[0]
    };
    let card = draw(&mut ui, Input::new());
    let on = (card.x + 50.0, card.y + 20.0);
    let mouse = Input { mouse: Some(on), press_at: on, ..Input::new() };
    draw(&mut ui, Input { pressed: true, down: true, ..mouse.clone() });
    draw(&mut ui, Input { released: true, ..mouse });
    open_for_tests("a", "list", true, NonZeroU64::MIN, Node::column(1).size(150.0, 100.0));
    ui.open_dialog(Dialog::Plugin);
    unsafe {
        ui.painter().begin_surface(&canvas.surface, 96.0).unwrap();
        ui.chat_dialog(WINDOW, &Input::new(), 0.05);
        ui.painter().end().unwrap();
    }
    let list = ui.measured().into_iter().skip_while(|l| l != "== a/list").nth(1).unwrap();
    assert!(list.contains(&format!("| {} {} 150 100 |", card.x + 10.0, card.y + 10.0 + 30.0 + 8.0)), "{list}, the card at {card:?}");
    dialogs::clear_all();
}

#[test]
fn a_popout_lies_over_the_card_it_came_from() {
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    dialogs::clear_all();
    let key = |n| NonZeroU64::new(n).unwrap();
    let block = |w: f32, h: f32, colour: u32| Node::column(1).size(w, h).background(colour);
    let (red, green, blue) = (0xffff_0000, 0xff00_ff00, 0xff00_00ff);
    open_for_tests("a", "dialog", false, key(1), block(700.0, 500.0, blue));
    show_for_tests("a", "card", key(2), block(300.0, 120.0, red).pad(20.0).child(Node::row(2).size(80.0, 32.0).press()));
    ui.open_dialog(Dialog::Plugin);
    let mut after = |input: Input| unsafe {
        ui.painter().begin_surface(&canvas.surface, 96.0).unwrap();
        layers(&mut ui, WINDOW, &input);
        ui.painter().end().unwrap();
        let px = canvas.pixels().unwrap();
        let at = move |x: usize, y: usize| px[(y * 800 + x) * 4..][..3].iter().rfold(0xff, |c, v| c << 8 | u32::from(*v));
        let (ids, pressed) = state_for_tests();
        (at, ids.join(" "), pressed)
    };
    let mut click = |x: f32, y: f32| {
        let mouse = Input { mouse: Some((x, y)), press_at: (x, y), ..Input::new() };
        drop(after(mouse.clone()));
        drop(after(Input { pressed: true, down: true, ..mouse.clone() }));
        let (_, _, pressed) = after(Input { released: true, ..mouse });
        if pressed {
            pressed_in_card("a", Rect::new(504.0, 476.0, 80.0, 32.0));
            open_for_tests("a", "list", true, key(3), block(150.0, 100.0, green));
        }
        (0..10).for_each(|_| drop(after(Input::new())));
        let (at, ids, _) = after(Input::new());
        ([at(600, 440), at(600, 460), at(600, 500), at(700, 500)], ids, pressed)
    };
    assert_eq!(click(100.0, 100.0), ([blue, red, red, red], "dialog".into(), false), "a card lies over a dialog");
    assert_eq!(click(520.0, 490.0), ([green, green, red, red], "dialog list".into(), true), "its popout over it");
    assert_eq!(click(520.0, 460.0), ([green, green, red, red], "dialog list".into(), false), "what's on top hears the click");
    assert_eq!(click(520.0, 490.0), ([blue, red, red, red], "dialog".into(), false), "its own button only closes it");
    dialogs::clear_all();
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
            open_for_tests(id, "w", false, NonZeroU64::MIN, Node::column(1).size(300.0, 200.0));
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
    open_for_tests("a", "w", false, NonZeroU64::MIN, root);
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
    open_for_tests("a", "odd", false, NonZeroU64::MIN, Node::column(1).size(601.0, 301.0));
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

/// `Node::options`: a list picked from while its search field keeps the focus
#[test]
fn options_are_picked_from_the_search_field() {
    use evi_plugin::extensions::ui::{Change, Node};
    let Some((canvas, mut ui)) = (unsafe { bare() }) else { return eprintln!("no graphics here") };
    let _guard = dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    dialogs::clear_all();
    let row = |tag| Node::row(tag).height(40.0).rigid().press().hover(Change::fill(0xff00_ff00u32));
    let list = Node::column(3).height(100.0).scroll().options().children((10..20).map(row));
    let root = Node::column(1).size(300.0, 140.0).child(Node::field(2, "", "").height(40.0)).child(list);
    root.validate().unwrap();
    open_for_tests("a", "pick", false, NonZeroU64::MIN, root);
    ui.open_dialog(Dialog::Plugin);
    let mut frame = |input: Input| {
        unsafe { ui.painter().begin_surface(&canvas.surface, 96.0).unwrap() };
        ui.chat_dialog(WINDOW, &input, 0.05);
        unsafe { ui.painter().end().unwrap() };
        let picked = (10..20).find(|tag| ui.boxes.as_ref().is_some_and(|b| b.lit("a/pick", *tag)));
        let first = ui.measured().iter().find(|l| l.starts_with("#10 ")).and_then(|l| l.split(" | ").nth(1)?.split(' ').nth(1)?.parse::<f32>().ok()).unwrap();
        (picked, 270.0 - first)
    };
    let key = |code: u32| Input { keys: vec![code], mouse: Some((260.0, 240.0)), ..Input::new() };
    let (up, down) = (0x26, 0x28);
    let click = |at| Input { mouse: Some(at), press_at: at, pressed: true, down: true, ..Input::new() };
    assert_eq!(frame(Input::new()), (Some(10), 0.0), "the first from the start");
    frame(click((260.0, 240.0)));
    frame(key(down));
    assert_eq!(frame(Input::new()), (Some(11), 0.0));
    frame(key(down));
    assert_eq!(frame(Input::new()), (Some(12), 20.0), "just far enough to show it");
    for _ in 0..3 { frame(key(up)); }
    assert_eq!(frame(Input::new()), (Some(19), 300.0), "around");
    let over = |y| Input { mouse: Some((300.0, y)), ..Input::new() };
    frame(over(275.0));
    assert_eq!(frame(over(275.0)).0, Some(17), "the mouse picks too");
    frame(Input { keys: vec![down], ..over(275.0) });
    assert_eq!(frame(over(275.0)).0, Some(18), "but not by standing there");
    frame(Input { chars: vec!['x'], ..over(275.0) });
    assert_eq!(frame(over(275.0)), (Some(10), 0.0), "typing starts over");
    dialogs::clear_all();
}
