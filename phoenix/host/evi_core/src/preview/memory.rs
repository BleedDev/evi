//! Where the painter draws into memory anyway: the same as windows.rs.

use crate::paint::Painter;
use crate::scan::Image;

pub struct Stage {
    size: (u32, u32),
    scale: f32,
}

impl Stage {
    pub unsafe fn new(img: &Image, width: u32, height: u32, scale: f32) -> Result<(Stage, Painter), String> {
        Ok((Stage { size: (width, height), scale }, Painter::new(img)?))
    }

    pub unsafe fn begin(&self, p: &Painter) -> Result<(), String> {
        p.begin(self.size.0, self.size.1, self.scale);
        Ok(())
    }

    pub unsafe fn end(&self, p: &Painter) -> Result<(), String> {
        p.end();
        Ok(())
    }

    pub unsafe fn flush(&self) {}

    pub unsafe fn apart(&mut self, _ui: &mut crate::ui::Ui, _pane: crate::paint::Rect) -> Result<(), String> {
        Err("Evi's pages are a window here, not a part of Phoenix's frame".into())
    }

    pub unsafe fn publish(&mut self, _page: &'static str) {}

    /// What was drawn: rows of RGBA, opaque
    pub unsafe fn rgba(&self, p: &Painter, _modal: bool) -> Result<Vec<u8>, String> {
        let mut rgba = Vec::new();
        p.pixels(&mut |bgra, _, _| rgba = bgra.chunks_exact(4).flat_map(|px| [px[2], px[1], px[0], 255]).collect());
        Ok(rgba)
    }
}
