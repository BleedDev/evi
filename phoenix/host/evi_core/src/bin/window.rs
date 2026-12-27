//! window <discord-phoenix> <folder> [step]...: Evi's own window drawn without a screen, with this
//! Phoenix's fonts and colours. A step is one of tab=themes/editor, move=x,y, click=x,y, wheel=notches
//! (down is over 0), type=text, key=ctrl+a, wait=seconds, size=w,h, scale=n, theme=light, or shot=name,
//! which writes <folder>/<name>.png
#[cfg(target_os = "linux")]
fn main() {
    use evi_core::render::Offscreen;
    use evi_core::surface::{Event, Key};
    use std::time::{Duration, Instant};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let (exe, folder) = (std::path::PathBuf::from(&args[0]), std::path::PathBuf::from(&args[1]));
    let theme = args.iter().find_map(|a| a.strip_prefix("theme=")).unwrap_or("dark");
    let img = unsafe { evi_core::scan::Image::map(&exe) }.expect("map image");
    let mut window = Offscreen::new(img, theme).expect("the page");
    let (mut size, mut scale, mut at) = ((1100.0, 760.0), 1.0, (0.0, 0.0));
    // Draws until nothing moves, for `least` or longer: (the picture, its size, how many frames, their time)
    let settle = |w: &mut Offscreen, (width, height): (f32, f32), scale: f32, least: f32| {
        let (start, mut shot, mut frames, mut spent) = (Instant::now(), (Vec::new(), 0, 0), 0, Duration::ZERO);
        loop {
            let t = Instant::now();
            let moves = w.page().draw(width, height, scale, &mut |b, w, h| shot = (b.to_vec(), w, h));
            (frames, spent) = (frames + 1, spent + t.elapsed());
            let gone = start.elapsed().as_secs_f32();
            if gone > least && (!moves || gone > least + 3.0) {
                return (shot, frames, spent);
            }
            std::thread::sleep(Duration::from_millis(12));
        }
    };
    let pair = |s: &str| s.split_once(',').map(|(a, b)| (a.parse::<f32>().unwrap(), b.parse::<f32>().unwrap())).expect("x,y");
    settle(&mut window, size, scale, 0.3);
    for step in &args[2..] {
        let (what, value) = step.split_once('=').expect("step=value");
        let mut least = 0.25;
        match what {
            "theme" => continue,
            "tab" => assert!(window.go(value), "no tab {value}"),
            "size" => size = pair(value),
            "scale" => scale = value.parse().unwrap(),
            "wait" => least = value.parse().unwrap(),
            "move" | "click" => {
                at = pair(value);
                let (x, y) = at;
                window.page().event(Event::Move { x, y });
                if what == "click" {
                    settle(&mut window, size, scale, 0.0);
                    window.page().event(Event::Down { x, y, button: 1, clicks: 1 });
                    settle(&mut window, size, scale, 0.0);
                    window.page().event(Event::Up { x, y, button: 1 });
                }
            }
            "wheel" => {
                let (x, y) = if at == (0.0, 0.0) { (size.0 * 0.6, size.1 / 2.0) } else { at };
                window.page().event(Event::Wheel { x, y, dx: 0.0, dy: 100.0 * value.parse::<f32>().unwrap() });
            }
            "type" => window.page().event(Event::Text(value.into())),
            "key" => {
                let ctrl = value.starts_with("ctrl+");
                let key = match value.trim_start_matches("ctrl+") {
                    "enter" => Key::Enter,
                    "escape" => Key::Escape,
                    "backspace" => Key::Backspace,
                    "tab" => Key::Tab,
                    k => Key::Letter(k.chars().next().expect("a key")),
                };
                for down in [true, false] {
                    window.page().event(Event::Key { key, ctrl, shift: false, alt: false, down });
                }
            }
            "shot" => {
                let ((pixels, w, h), frames, spent) = settle(&mut window, size, scale, 0.0);
                let rgba = pixels.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
                let size = resvg::tiny_skia::IntSize::from_wh(w, h).expect("a picture");
                let picture = resvg::tiny_skia::Pixmap::from_vec(rgba, size).expect("a picture");
                let out = folder.join(format!("{value}.png"));
                picture.save_png(&out).expect("write it");
                println!("{} ({w} x {h}, {:.1} ms a frame)", out.display(), spent.as_secs_f32() * 1000.0 / frames as f32);
                continue;
            }
            o => panic!("unknown step {o}"),
        }
        settle(&mut window, size, scale, least);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}
