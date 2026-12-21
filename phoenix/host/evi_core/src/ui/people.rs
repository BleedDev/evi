//! Draw in logical pixels. The PNG size has nothing to do with the row height.
use super::{ts, Rect, Ui};
use crate::plugins::{self, people::Mark};
use evi_plugin::{extensions::ui::Person, Slot};
use windows::Win32::Graphics::{
    Direct2D::{Common::*, *},
    Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
};

use resvg::tiny_skia::Pixmap;
use std::{cell::RefCell, sync::Arc};

// Direct2D bitmaps belong to the painter's device, not the DLL that supplied the icon.
#[derive(Default)]
pub(super) struct Bitmaps(RefCell<Vec<(Arc<Pixmap>, ID2D1Bitmap1)>>);
impl Bitmaps {
    fn get(&self, ui: &Ui, px: &Arc<Pixmap>) -> windows::core::Result<ID2D1Bitmap1> {
        let mut cache = self.0.borrow_mut();
        if let Some((_, bitmap)) = cache.iter().find(|(pixels, _)| Arc::ptr_eq(pixels, px)) {
            return Ok(bitmap.clone());
        }
        let bitmap = upload(ui, px)?;
        if px.width().max(px.height()) > 128 {
            cache.retain(|(p, _)| p.width().max(p.height()) <= 128);
        }
        if cache.len() >= 64 {
            cache.remove(0);
        }
        cache.push((Arc::clone(px), bitmap.clone()));
        Ok(bitmap)
    }
}

pub(super) fn draw_icon(ui: &Ui, mark: &Mark, r: Rect) -> windows::core::Result<()> {
    draw_photo(ui, &mark.pixels, r)
}

pub(super) fn draw_photo(ui: &Ui, pixels: &Arc<Pixmap>, r: Rect) -> windows::core::Result<()> {
    let bmp = ui.mark_bitmaps.get(ui, pixels)?;
    let dst = D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    };
    unsafe {
        ui.p.ctx.DrawBitmap(
            &bmp,
            Some(&dst),
            1.0,
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            None,
            None,
        );
    }
    Ok(())
}

fn upload(ui: &Ui, px: &Pixmap) -> windows::core::Result<ID2D1Bitmap1> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_R8G8B8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    unsafe {
        ui.p.ctx.CreateBitmap(
            D2D_SIZE_U {
                width: px.width(),
                height: px.height(),
            },
            Some(px.data().as_ptr().cast()),
            px.width() * 4,
            &props,
        )
    }
}

pub(super) type Hover = Option<(Rect, String)>;
impl Ui {
    pub(crate) fn discord_icons(
        &self,
        icons: &[crate::uia::people::Icon],
        scale: f32,
    ) -> windows::core::Result<()> {
        for icon in icons {
            let r = icon.rect;
            let dst = Rect::new(
                r.left as f32 / scale,
                r.top as f32 / scale,
                (r.right - r.left) as f32 / scale,
                (r.bottom - r.top) as f32 / scale,
            );
            draw_icon(self, &icon.mark, dst)?;
        }
        Ok(())
    }

    pub(crate) fn person(
        &self,
        person: &Person,
        r: Rect,
        mouse: Option<(f32, f32)>,
    ) -> windows::core::Result<(usize, Hover)> {
        let p = &self.p;
        let name = ts(16., 600, self.c.strong, 24.);
        let time = ts(12., 400, self.c.muted, 24.);
        let tag = ts(12., 600, self.c.default, 18.);
        let mut x = r.x;
        let y = r.y + (r.h - 24.) / 2.;
        let min_name = r.w.min(64.);
        let time_w = person
            .timestamp
            .as_ref()
            .map_or(0., |t| p.measure(t, &time).ceil() + 8.)
            .min(r.w - min_name);
        let tag_w = person
            .badge
            .as_ref()
            .map_or(0., |b| (p.measure(b, &tag).ceil() + 17.).max(42.))
            .min(r.w - min_name - time_w);
        let mut room = r.w - tag_w - time_w - min_name;
        let row = plugins::people::row(person.user, person.place);
        let slots = [
            Slot::AfterName,
            Slot::AfterBadges,
            Slot::BeforeTimestamp,
            Slot::AfterTimestamp,
            Slot::ProfileBadges,
        ];
        let mut icons = Vec::new();
        for slot in slots {
            if time_w <= 8. && matches!(slot, Slot::BeforeTimestamp | Slot::AfterTimestamp) {
                continue;
            }
            row.insert(slot, &mut room, 18., 4., |m| icons.push((slot, m)));
        }
        let nw = p.measure(&person.name, &name).ceil().min(room + min_name);
        p.text(&person.name, x, y, nw, &name, false);
        x += nw;
        let mut hover = None;
        for slot in slots {
            if slot == Slot::AfterBadges && tag_w > 17. {
                p.fill(
                    Rect::new(x + 5., y + 3., tag_w - 5., 18.),
                    4.,
                    self.c.emphasis,
                );
                p.text(
                    person.badge.as_deref().unwrap_or_default(),
                    x + 11.,
                    y + 3.,
                    tag_w - 15.,
                    &tag,
                    false,
                );
                x += tag_w;
            }
            if slot == Slot::AfterTimestamp && time_w > 8. {
                p.text(
                    person.timestamp.as_deref().unwrap_or_default(),
                    x + 8.,
                    y,
                    time_w - 8.,
                    &time,
                    false,
                );
                x += time_w;
            }
            for (_, mark) in icons.iter().filter(|(s, _)| *s == slot) {
                let rect = Rect::new(x + 4., y + 3., 18., 18.);
                draw_icon(self, mark, rect)?;
                if mouse.is_some_and(|(mx, my)| rect.contains(mx, my)) && !mark.tip.is_empty() {
                    hover = Some((rect, mark.tip.clone()));
                }
                x += 22.;
            }
        }
        Ok((icons.len(), hover))
    }
    pub(crate) fn mark_tooltip(&self, win: Rect, r: Rect, tip: &str) {
        let label = ts(14., 500, self.c.subtle, 24.);
        let w = self
            .p
            .measure(tip, &label)
            .min(220.)
            .min((win.w - 24.).max(1.));
        let x = (r.x - w / 2.).min(win.right() - w - 24.).max(win.x);
        let y = if r.y >= win.y + 34. {
            r.y - 34.
        } else {
            r.bottom() + 4.
        };
        self.p
            .fill(Rect::new(x, y, w + 18., 30.), 6., self.c.popout);
        self.p.text(tip, x + 9., y + 3., w + 1., &label, false);
    }
}
