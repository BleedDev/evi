//! Keep a single image per plugin. Closing it also retires any download still in flight.
use super::*;
use resvg::tiny_skia::{IntSize, Pixmap};

#[derive(Clone, Debug)]
pub struct Viewer { pub token: u64, pub pixels: Option<Arc<Pixmap>> }

impl PartialEq for Viewer {
    fn eq(&self, other: &Self) -> bool {
        self.token == other.token && self.pixels.is_some() == other.pixels.is_some()
    }
}

/// `edge`: the longest side it may have
pub(crate) fn decode(bytes: &[u8], edge: u32) -> Option<Pixmap> {
    if !(bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")))
    {
        return None;
    }
    let (w, h, mut pixels) = crate::util::wic_decode_bounded(bytes, 16_777_216, edge)?;
    for p in pixels.chunks_exact_mut(4) { p.swap(0, 2); }
    Pixmap::from_vec(pixels, IntSize::from_wh(w, h)?)
}

pub(super) fn start(ctx: &Arc<HostCtx>, tag: u32, token: u64, url: String) -> Result<(), Error> {
    let ticket = Ticket::capture(ctx)?;
    {
        let state = ctx.people.lock().map_err(|_| Error::Refused)?;
        let mut shown = crate::lock(&ctx.viewer);
        if !state.current() || ticket.0 != state.scope || shown.is_some() { return Err(Error::Refused); }
        *shown = Some(Viewer { token, pixels: None });
    }
    let worker = ctx.clone();
    if std::thread::Builder::new().name("evi image".into()).spawn(move || {
        let image = crate::host::image_bytes(&worker, &url).and_then(|bytes| decode(&bytes, 1024));
        let result = {
            let Ok(s) = worker.people.lock() else { return };
            if !s.current() || ticket.0 != s.scope { return; }
            let mut shown = crate::lock(&worker.viewer);
            match shown.as_mut().filter(|v| v.token == token) {
                None => Err(Error::Refused),
                Some(v) => match image {
                    Some(px) => { v.pixels = Some(Arc::new(px)); Ok(Value::Null) }
                    None => { *shown = None; Err(Error::Failed("Couldn't load this image".into())) }
                },
            }
        };
        crate::render::wake();
        complete(&worker, ticket, tag, result);
    }).is_err() {
        clear(ctx, token);
        return Err(Error::Failed("Couldn't start the image viewer".into()));
    }
    Ok(())
}

fn clear(ctx: &HostCtx, token: u64) {
    let closed = crate::lock(&ctx.viewer).take_if(|v| v.token == token);
    if closed.is_some() {
        crate::ui::people::evict_large_bitmaps();
        crate::render::wake();
    }
}

pub(crate) fn close(id: &str, token: u64) {
    if let Some(l) = try_by_id(id) { clear(&l.ctx, token); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_image_and_stale_close() {
        let _alone = crate::discord::fixture_alone();
        let mut p = Pixmap::new(40, 20).unwrap();
        p.fill(resvg::tiny_skia::Color::from_rgba8(255, 0, 50, 255));
        let bytes = p.encode_png().unwrap();
        assert!(decode(b"<svg/>", 1024).is_none() && decode(&bytes[..12], 1024).is_none());
        assert!(crate::util::wic_decode_bounded(&bytes, 799, 1024).is_none());
        let (w, h, _) = crate::util::wic_decode_bounded(&bytes, 800, 10).unwrap();
        assert_eq!((w, h), (10, 5));
        let px = decode(&bytes, 1024).unwrap();
        assert_eq!(px.data(), p.data());
        let ctx = HostCtx::new("test");
        *ctx.viewer.lock().unwrap() = Some(Viewer { token: 3, pixels: Some(Arc::new(px)) });
        clear(&ctx, 2);
        assert!(ctx.viewer.lock().unwrap().is_some());
        clear(&ctx, 3);
        assert!(ctx.viewer.lock().unwrap().is_none());
    }
}
