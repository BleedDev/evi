//! Keep a single image per plugin. Closing it also retires any download still in flight.
use super::*;
use resvg::tiny_skia::{IntSize, Pixmap};

#[derive(Clone, Debug)]
pub struct Viewer {
    pub token: u64,
    pub pixels: Option<Arc<Pixmap>>,
}
impl PartialEq for Viewer {
    fn eq(&self, other: &Self) -> bool {
        self.token == other.token
            && self.pixels.is_some() == other.pixels.is_some()
    }
}

fn decode(bytes: &[u8]) -> Option<Pixmap> {
    if !(bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"GIF89a")
        || bytes.starts_with(b"GIF87a")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")))
    {
        return None;
    }
    let (w, h, mut pixels) = crate::tabs::store::wic_decode_bounded(bytes, 16_777_216, 1024)?;
    for p in pixels.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Pixmap::from_vec(pixels, IntSize::from_wh(w, h)?)
}

pub(super) fn start(ctx: &Arc<HostCtx>, tag: u32, token: u64, url: String) -> Result<(), Error> {
    let ticket = Ticket::capture(ctx)?;
    {
        let mut state = ctx.people.lock().map_err(|_| Error::Refused)?;
        if !state.current() || ticket.0 != state.scope || state.viewer.is_some() {
            return Err(Error::Refused);
        }
        state.viewer = Some(Viewer {
            token,
            pixels: None,
        });
    }
    let worker = ctx.clone();
    let started = std::thread::Builder::new()
        .name("evi image".into())
        .spawn(move || {
            let image = crate::host::image_bytes(&worker, &url).and_then(|bytes| decode(&bytes));
            let result = {
                let Ok(mut s) = worker.people.lock() else {
                    return;
                };
                match s.viewer.as_mut().filter(|v| v.token == token) {
                    None => Err(Error::Refused),
                    Some(v) => match image {
                        Some(px) => {
                            v.pixels = Some(Arc::new(px));
                            Ok(Value::Null)
                        }
                        None => {
                            s.viewer = None;
                            Err(Error::Failed("Couldn't load this image".into()))
                        }
                    },
                }
            };
            crate::render::wake();
            complete(&worker, ticket, tag, result);
        });
    if started.is_err() {
        clear(ctx, token);
        return Err(Error::Failed("Couldn't start the image viewer".into()));
    }
    Ok(())
}
fn clear(ctx: &HostCtx, token: u64) {
    if let Ok(mut s) = ctx.people.lock() {
        if s.viewer.take_if(|v| v.token == token).is_some() {
            crate::render::wake();
        }
    }
}
pub(crate) fn close(id: &str, token: u64) {
    let Ok(g) = LOADED.try_read() else { return };
    if let Some(l) = g.iter().find(|l| l.id == id) {
        clear(&l.ctx, token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_image_and_stale_close() {
        let mut p = Pixmap::new(40, 20).unwrap();
        p.fill(resvg::tiny_skia::Color::from_rgba8(255, 0, 50, 255));
        let bytes = p.encode_png().unwrap();
        assert!(decode(b"<svg/>").is_none());
        assert!(decode(&bytes[..12]).is_none());
        assert!(crate::tabs::store::wic_decode_bounded(&bytes, 799, 1024).is_none());
        let (w, h, _) = crate::tabs::store::wic_decode_bounded(&bytes, 800, 10).unwrap();
        assert_eq!((w, h), (10, 5));
        let px = decode(&bytes).unwrap();
        assert_eq!(px.data(), p.data());
        let ctx = HostCtx::new("test");
        ctx.people.lock().unwrap().viewer = Some(Viewer {
            token: 3,
            pixels: Some(Arc::new(px)),
        });
        clear(&ctx, 2);
        assert!(ctx.people.lock().unwrap().viewer.is_some());
        clear(&ctx, 3);
        assert!(ctx.people.lock().unwrap().viewer.is_none());
    }
}
