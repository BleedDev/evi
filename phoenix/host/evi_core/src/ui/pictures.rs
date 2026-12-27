//! Pictures a plugin's settings and dialogs show by address: Discord's own, sites in its `HOSTS`, and
//! files it kept. A frame asks every time it draws; the first ask loads off the render thread.
use super::{Rect, Ui};
use crate::host::{self, HostCtx};
use evi_plugin::extensions::ui::{Image, Node, Widget};
use resvg::tiny_skia::Pixmap;
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::{Common::*, *};

const DISCORD: [&str; 2] = ["cdn.discordapp.com", "media.discordapp.net"];
const MAX_FILE: u64 = 8 << 20;
/// Longest side after decoding: about a window's
const EDGE: u32 = 2048;
const MAX_DECODED: usize = 64 << 20;
const MAX_ENTRIES: usize = 512;
const MAX_QUEUE: usize = 128;
const WORKERS: usize = 4;
const RETRY: Duration = Duration::from_secs(60);
/// What was drawn this recently is on screen; dropping it would load it again every frame
const ON_SCREEN: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq)]
enum Source {
    Web(String),
    File(PathBuf),
    Inline(String),
}

/// Where this plugin, with these `HOSTS`, may read `url` from; None refuses it
fn source(plugin: &str, hosts: &[String], url: &str) -> Option<Source> {
    if let Some(file) = crate::media::kept(plugin, url) {
        return Some(Source::File(file));
    }
    if let Some((_, data)) = url.strip_prefix("data:image/").and_then(|r| r.split_once(";base64,")) {
        return Some(Source::Inline(data.into()));
    }
    let site = host::url_host(url).ok()?;
    (DISCORD.contains(&site.as_str()) || host::allowed(hosts, &site)).then(|| Source::Web(url.into()))
}

/// A plugin's `HOSTS` are read once its `new` returned, so a view registered in there is only checked
/// for them when it's drawn.
pub(crate) fn permitted(ctx: &HostCtx, root: &Node) -> bool {
    let own = match root.widget.plain() {
        Widget::Icon(Image::Url(url)) | Widget::Image { image: Image::Url(url), .. } => match ctx.hosts.get() {
            Some(hosts) => source(&ctx.id, hosts, url).is_some(),
            None => source(&ctx.id, &[], url).is_some() || host::url_host(url).is_ok(),
        },
        _ => true,
    };
    own && root.parts().all(|c| permitted(ctx, c))
}

enum State {
    Loading,
    Ready(Arc<Pixmap>),
    Failed(Instant),
}

struct Entry {
    state: State,
    used: Instant,
}

struct Job {
    key: String,
    plugin: String,
    source: Source,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, Entry>,
    queue: VecDeque<Job>,
    workers: usize,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

fn cache() -> MutexGuard<'static, Cache> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

impl Cache {
    fn trim(&mut self, now: Instant, max_decoded: usize, max_entries: usize) {
        let size = |e: &Entry| if let State::Ready(px) = &e.state { px.data().len() } else { 0 };
        let mut decoded: usize = self.entries.values().map(size).sum();
        while decoded > max_decoded || self.entries.len() > max_entries {
            let idle = |e: &Entry| !matches!(e.state, State::Loading) && now.duration_since(e.used) > ON_SCREEN;
            let Some(key) = self.entries.iter().filter(|(_, e)| idle(e)).min_by_key(|(_, e)| e.used).map(|(k, _)| k.clone()) else { return };
            decoded -= self.entries.remove(&key).map_or(0, |e| size(&e));
        }
    }
}

/// The picture if it's here. Otherwise None, and the renderer is woken once it is.
pub(crate) fn get(plugin: &str, url: &str) -> Option<Arc<Pixmap>> {
    // One written out in its address, asked for in every frame: not copied again
    if url.starts_with("data:") {
        if let Some(Entry { state: State::Ready(px), used }) = cache().entries.get_mut(url) {
            *used = Instant::now();
            return Some(px.clone());
        }
    }
    let source = source(plugin, &[], url).or_else(|| source(plugin, crate::plugins::ctx_of(plugin)?.hosts.get()?, url))?;
    let key = match &source {
        Source::File(path) => path.to_string_lossy().into_owned(),
        _ => url.to_owned(),
    };
    let now = Instant::now();
    let mut c = cache();
    if let Some(e) = c.entries.get_mut(&key) {
        e.used = now;
        match &e.state {
            State::Ready(px) => return Some(px.clone()),
            State::Failed(at) if now.duration_since(*at) >= RETRY => {}
            _ => return None,
        }
    }
    if c.queue.len() >= MAX_QUEUE {
        return None;
    }
    c.entries.insert(key.clone(), Entry { state: State::Loading, used: now });
    c.queue.push_back(Job { key, plugin: plugin.into(), source });
    if c.workers < WORKERS && std::thread::Builder::new().name("evi pictures".into()).spawn(work).is_ok() {
        c.workers += 1;
    }
    None
}

/// A plugin kept this file again or let go of it: what's shown of it is read anew
pub(crate) fn forget(file: &Path) {
    let shown = cache().entries.remove(&*file.to_string_lossy()).is_some();
    if shown {
        crate::render::wake();
    }
}

/// Whether any is still on its way (for the preview)
pub(crate) fn loading() -> bool {
    cache().entries.values().any(|e| matches!(e.state, State::Loading))
}

fn work() {
    loop {
        let job = {
            let mut c = cache();
            let Some(job) = c.queue.pop_front() else {
                c.workers -= 1;
                return;
            };
            job
        };
        let state = match load(&job.source) {
            Ok(px) => State::Ready(Arc::new(px)),
            Err(why) => {
                let from = match &job.source {
                    Source::Web(url) => host::url_host(url).unwrap_or_default(),
                    Source::File(_) => "its files".into(),
                    Source::Inline(_) => "its data".into(),
                };
                crate::log(&format!("{}: a picture from {from} didn't load: {why}", job.plugin));
                State::Failed(Instant::now())
            }
        };
        let mut c = cache();
        if let Some(e) = c.entries.get_mut(&job.key) {
            e.state = state;
        }
        c.trim(Instant::now(), MAX_DECODED, MAX_ENTRIES);
        drop(c);
        crate::render::wake();
    }
}

/// One of Discord's own pictures, now: for a thread that may wait
pub(crate) fn fetch(url: &str) -> Result<Pixmap, String> {
    load(&source("", &[], url).filter(|s| matches!(s, Source::Web(_))).ok_or("not Discord's")?)
}

fn load(source: &Source) -> Result<Pixmap, String> {
    let bytes = match source {
        Source::Inline(data) => crate::secret::unb64(data).ok_or("not base64")?,
        Source::File(path) => bounded(std::fs::File::open(path).map_err(|e| e.kind().to_string())?)?,
        Source::Web(url) => {
            let answer = host::agent().get(url).call().map_err(|e| match e {
                ureq::Error::Status(code, _) => code.to_string(),
                ureq::Error::Transport(t) => t.kind().to_string(),
            })?;
            if answer.status() != 200 {
                return Err(answer.status().to_string());
            }
            bounded(answer.into_reader())?
        }
    };
    crate::plugins::services::viewer::decode(&bytes, EDGE).ok_or_else(|| "not a picture Evi reads, or over 16 megapixels".into())
}

fn bounded(from: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    from.take(MAX_FILE + 1).read_to_end(&mut bytes).map_err(|e| e.kind().to_string())?;
    if bytes.len() as u64 > MAX_FILE { Err("over 8 MB".into()) } else { Ok(bytes) }
}

/// Discord draws people's pictures as circles
fn is_face(url: &str) -> bool {
    host::url_host(url).is_ok_and(|h| DISCORD.contains(&h.as_str()))
        && url.split('?').next().is_some_and(|path| path.contains("/avatars/"))
}

/// `w` by `h` as large as fits in `r`: on the left, centred top to bottom
fn fit(w: f32, h: f32, r: Rect) -> Rect {
    let scale = (r.w / w).min(r.h / h);
    let (w, h) = (w * scale, h * scale);
    Rect::new(r.x, r.y + (r.h - h) * 0.5, w, h)
}

impl Ui {
    /// The picture in `widget`'s own size, or a plain plate while it loads and when it can't
    pub(super) fn picture(&self, plugin: &str, url: &str, widget: &Widget, r: Rect) {
        let (w, h) = match widget {
            Widget::Image { width, height, .. } => (*width as f32, *height as f32),
            _ => (24.0, 24.0),
        };
        let k = (r.w / w).min(r.h / h).min(1.0);
        let area = Rect::new(r.x, r.y + (r.h - h * k) * 0.5, w * k, h * k);
        let drawn = get(plugin, url).is_some_and(|px| self.draw_picture(&px, area, is_face(url)).is_ok());
        if !drawn {
            self.p.fill(area, if is_face(url) { area.h * 0.5 } else { corner(area) }, self.c.emphasis);
        }
    }

    fn draw_picture(&self, px: &Arc<Pixmap>, area: Rect, circle: bool) -> windows::core::Result<()> {
        let bitmap = self.mark_bitmaps.get(self, px)?;
        let at = fit(px.width() as f32, px.height() as f32, area);
        let k = at.w / px.width() as f32;
        let props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
            extendModeX: D2D1_EXTEND_MODE_CLAMP,
            extendModeY: D2D1_EXTEND_MODE_CLAMP,
            interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
        };
        let radius = if circle { at.w.min(at.h) * 0.5 } else { corner(at) };
        unsafe {
            let brush = self.p.ctx.CreateBitmapBrush(&bitmap, Some(&props), None)?;
            brush.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: at.x, M32: at.y });
            let rect = D2D_RECT_F { left: at.x, top: at.y, right: at.right(), bottom: at.bottom() };
            self.p.ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius }, &brush);
        }
        Ok(())
    }
}

fn corner(r: Rect) -> f32 {
    (r.w.min(r.h) * 0.25).min(8.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut p = Pixmap::new(w, h).unwrap();
        p.fill(resvg::tiny_skia::Color::from_rgba8(255, 0, 50, 255));
        p.encode_png().unwrap()
    }

    #[test]
    fn only_discord_declared_sites_and_own_files() {
        let hosts = vec!["*.example.org".to_string()];
        let ok = |url: &str| source("sample", &hosts, url).is_some();
        assert!(ok("https://cdn.discordapp.com/avatars/1/a.png?size=64"));
        assert!(ok("https://media.discordapp.net/attachments/1/2/a.png"));
        assert!(ok("https://img.example.org/a.png"));
        assert!(ok("data:image/png;base64,iVBO"));
        assert!(ok("http://127.0.0.1:50123/evi/sample/a.png"));
        for url in [
            "https://example.com/a.png",
            "http://cdn.discordapp.com/a.png",
            "https://cdn.discordapp.com.example.com/a.png",
            "https://cdn.discordapp.com@example.com/a.png",
            "https://discord.com/api/users/@me",
            "http://127.0.0.1:50123/evi/other/a.png",
            "http://127.0.0.1:50123/evi/sample/../other/a.png",
            "http://127.0.0.1:50123/other/sample/a.png",
            "file:///C:/a.png",
        ] {
            assert!(!ok(url), "{url}");
        }
        let ctx = HostCtx::new("sample");
        let stack = |url: &str| Node {
            tag: 1,
            widget: Widget::Stack { horizontal: true, gap: 8, align: evi_plugin::extensions::ui::Align::Center, wrap: false },
            children: vec![Node::new(2, Widget::Image { image: Image::Url(url.into()), width: 32, height: 32 })],
        };
        assert!(permitted(&ctx, &stack("https://img.example.org/a.png")), "its sites aren't known yet");
        assert!(!permitted(&ctx, &stack("http://127.0.0.1:50123/evi/other/a.png")));
        ctx.hosts.set(vec![]).unwrap();
        assert!(permitted(&ctx, &stack("https://cdn.discordapp.com/icons/1/a.png")));
        assert!(!permitted(&ctx, &stack("https://img.example.org/a.png")));
    }

    #[test]
    fn pictures_keep_within_limits() {
        assert_eq!(bounded(&vec![0u8; MAX_FILE as usize + 1][..]).unwrap_err(), "over 8 MB");
        let inline = |bytes: &[u8]| load(&Source::Inline(crate::badges::base64(bytes)));
        let px = inline(&png(4096, 256)).unwrap();
        assert_eq!((px.width(), px.height()), (2048, 128));
        assert_eq!(inline(&png(8, 8)).unwrap().width(), 8);
        assert!(inline(b"<svg/>").is_err());
    }

    #[test]
    fn a_kept_file_is_read_again_once_its_kept_again() {
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os("APPDATA");
        let root = std::env::temp_dir().join(format!("evi-pictures-{}", std::process::id()));
        std::env::set_var("APPDATA", &root);
        let url = "http://127.0.0.1:50123/evi/pictures-test/a.png";
        let width = || {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(px) = get("pictures-test", url) {
                    return px.width();
                }
                assert!(Instant::now() < until, "never loaded");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        for side in [8, 9] {
            crate::media::keep("pictures-test", "a.png", Some(&png(side, side))).unwrap();
            assert_eq!(width(), side);
        }
        crate::media::keep("pictures-test", "a.png", None).unwrap();
        assert!(get("pictures-test", url).is_none(), "gone with its file");
        let large = root.join("large.png");
        std::fs::write(&large, vec![0u8; MAX_FILE as usize + 1]).unwrap();
        assert_eq!(load(&Source::File(large)).unwrap_err(), "over 8 MB");
        match old { Some(v) => std::env::set_var("APPDATA", v), None => std::env::remove_var("APPDATA") }
        let _ = std::fs::remove_dir_all(root);
    }

    /// Drawn as a dialog over Evi's page is: into the picture that Phoenix's frame takes (in_frame.rs)
    #[test]
    fn a_picture_that_comes_later_is_in_the_next_frame() {
        use crate::paint::{tests::{pixels, target}, Painter};
        use windows::core::Interface;
        let url = format!("data:image/png;base64,{}", crate::badges::base64(&png(9, 9)));
        let widget = Widget::Image { image: Image::Url(url.clone()), width: 40, height: 40 };
        unsafe {
            let (dev, _) = crate::comp::new_device().unwrap();
            let painter = Painter::new(&crate::scan::Image::current().unwrap(), &dev.cast().unwrap()).unwrap();
            let ui = Ui::with_data(painter, Default::default(), crate::data::Data { settings: serde_json::json!({}), plugins: vec![], themes: vec![], error: None, read_only: true });
            let (layer, over) = (target(&dev), target(&dev));
            let onto = ui.p.bitmap_of(&over, 96.0).unwrap();
            let red = || {
                ui.p.begin_surface(&layer.cast().unwrap(), 96.0).unwrap();
                let turned = ui.p.turn_to(&onto, 0.0, 0.0);
                ui.picture("sample", &url, &widget, Rect::new(100.0, 100.0, 200.0, 40.0));
                ui.p.turn_back(turned);
                ui.p.end().unwrap();
                let at = (120 * 640 + 120) * 4;
                let px = pixels(&dev, &over)[at..at + 4].to_vec();
                px[2] > 240 && px[0] < 80 && px[3] == 255
            };
            assert!(!red(), "nothing is there yet");
            let until = Instant::now() + Duration::from_secs(10);
            while get("sample", &url).is_none() {
                assert!(Instant::now() < until, "never loaded");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(red());
            assert!(pixels(&dev, &layer).iter().all(|b| *b == 0));
        }
    }

    /// No cookie, token or referrer goes out, a redirect isn't followed, and only a picture comes back
    #[test]
    fn web_pictures_are_anonymous() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/a.png", server.local_addr().unwrap());
        let body = png(4, 4);
        let served = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for answer in [
                format!("HTTP/1.1 200 OK\r\nSet-Cookie: id=1\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len()),
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/x\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".into(),
            ] {
                use std::io::{BufRead, BufReader, Write};
                let (mut s, _) = server.accept().unwrap();
                asked.extend(BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).map(|l| l.to_ascii_lowercase()));
                s.write_all(answer.as_bytes()).unwrap();
                if answer.contains(" 200 ") { s.write_all(&body).unwrap(); }
            }
            asked
        });
        assert_eq!(load(&Source::Web(at.clone())).unwrap().width(), 4);
        assert_eq!(load(&Source::Web(at)).unwrap_err(), "302");
        let asked = served.join().unwrap();
        assert!(asked.iter().any(|l| l == "get /a.png http/1.1"), "{asked:?}");
        for secret in ["cookie", "authorization", "referer", "x-super-properties"] {
            assert!(!asked.iter().any(|l| l.starts_with(secret)), "{asked:?}");
        }
    }

    #[test]
    fn trimming_spares_what_is_on_screen() {
        let now = Instant::now();
        let ready = |ago: u64| Entry { state: State::Ready(Arc::new(Pixmap::new(10, 10).unwrap())), used: now - Duration::from_secs(ago) };
        let mut c = Cache::default();
        c.entries.insert("old".into(), ready(60));
        c.entries.insert("older".into(), ready(90));
        c.entries.insert("shown".into(), ready(0));
        c.trim(now, 800, 512);
        assert!(!c.entries.contains_key("older") && c.entries.len() == 2);
        c.trim(now, 0, 0);
        assert_eq!(c.entries.keys().collect::<Vec<_>>(), ["shown"]);
    }

    #[test]
    fn faces_are_round_and_pictures_keep_their_shape() {
        assert!(is_face("https://cdn.discordapp.com/guilds/1/users/2/avatars/a.png"));
        assert!(is_face("https://cdn.discordapp.com/embed/avatars/0.png"));
        assert!(!is_face("https://cdn.discordapp.com/icons/1/a.png?x=/avatars/"));
        assert!(!is_face("https://example.org/avatars/1.png"));
        let r = fit(200.0, 100.0, Rect::new(10.0, 10.0, 40.0, 40.0));
        assert_eq!((r.x, r.y, r.w, r.h), (10.0, 20.0, 40.0, 20.0));
    }
}
