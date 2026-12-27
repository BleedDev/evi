//! Not for users: Evi's window with a test page, without Phoenix. It says what happens to it, a line
//! each. Ctrl+C copies "copied čau", Ctrl+L a very long text, Ctrl+V says what's on the clipboard, M
//! moves the square until M is pressed again, Ctrl+W closes the window.
//! With arguments it's `evi`: `window settings plugins` asks the one that's running.
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if !words.is_empty() {
        return println!("{:?}", evi_core::surface::control::ask(&words.join(" ")));
    }
    evi_core::surface::start(|| Ok(Box::new(test::Test::default())));
    evi_core::surface::control::listen();
    evi_core::surface::open(Some("first"));
    loop {
        std::thread::park();
    }
}

#[cfg(target_os = "linux")]
mod test {
    use evi_core::surface::{self, Cursor, Event, Key, Page};

    #[derive(Default)]
    pub struct Test {
        at: (f32, f32),
        moving: bool,
        frames: u32,
        pixels: Vec<u8>,
        size: (f32, f32, f32),
    }

    impl Page for Test {
        fn draw(&mut self, w: f32, h: f32, scale: f32, show: &mut dyn FnMut(&[u8], u32, u32)) -> bool {
            self.frames += 1;
            if let Some(tab) = surface::asked_tab() {
                println!("tab {tab}");
            }
            if (w, h, scale) != self.size {
                self.size = (w, h, scale);
                println!("size {w} {h} at {scale}");
            }
            let (pw, ph) = ((w * scale).round() as usize, (h * scale).round() as usize);
            self.pixels.clear();
            self.pixels.resize(pw * ph * 4, 0);
            // Blue on the left, green on the right, a red frame at the edges, a white square at the pointer
            for (i, p) in self.pixels.chunks_exact_mut(4).enumerate() {
                let (x, y) = (i % pw, i / pw);
                let edge = x == 0 || y == 0 || x == pw - 1 || y == ph - 1;
                p.copy_from_slice(if edge { &[0, 0, 255, 255] } else if x < pw / 2 { &[200, 60, 0, 255] } else { &[0, 120, 0, 255] });
            }
            if self.moving {
                self.at.0 = (self.at.0 + 5.0) % w;
            }
            let (cx, cy) = ((self.at.0 * scale) as usize, (self.at.1 * scale) as usize);
            for y in cy..(cy + 20).min(ph) {
                for x in cx..(cx + 20).min(pw) {
                    self.pixels[(y * pw + x) * 4..][..4].fill(255);
                }
            }
            show(&self.pixels, pw as u32, ph as u32);
            self.moving
        }

        fn event(&mut self, e: Event) {
            println!("{e:?}");
            match e {
                Event::Move { x, y } => self.at = (x, y),
                Event::Key { key: Key::Letter(c), ctrl, down: true, .. } => match (c, ctrl) {
                    ('c', true) => surface::clipboard_set("copied čau"),
                    ('l', true) => surface::clipboard_set(&"0123456789".repeat(300_000)),
                    ('v', true) => match surface::clipboard_get() {
                        Some(t) if t.len() > 100 => println!("clipboard: {} long", t.len()),
                        t => println!("clipboard: {t:?}"),
                    },
                    ('w', true) => surface::close(),
                    ('m', false) => {
                        self.moving = !self.moving;
                        println!("frames {}", self.frames);
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        fn cursor(&self) -> Cursor {
            if self.at.0 < self.size.0 / 2.0 { Cursor::Text } else { Cursor::Hand }
        }
    }
}
