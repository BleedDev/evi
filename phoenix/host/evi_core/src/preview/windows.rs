//! A picture in the graphics card's memory to draw the page into.

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use crate::in_frame::{Canvas as Part, Which};
use crate::paint::{Painter, Rect};
use crate::scan::Image;
use crate::ui::Ui;

pub(crate) struct Canvas {
    pub dev: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub tex: ID3D11Texture2D,
    pub desc: D3D11_TEXTURE2D_DESC,
    pub surface: IDXGISurface,
}

impl Canvas {
    pub unsafe fn new(w: u32, h: u32) -> windows::core::Result<Self> {
        let mut dev = None;
        let mut ctx = None;
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, None, D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
        let (dev, ctx): (ID3D11Device, ID3D11DeviceContext) = (dev.unwrap(), ctx.unwrap());
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let mut tex = None;
        dev.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.unwrap();
        let surface: IDXGISurface = tex.cast()?;
        Ok(Self { dev, ctx, tex, desc, surface })
    }

    /// BGRA
    pub unsafe fn pixels(&self) -> windows::core::Result<Vec<u8>> {
        read_back(&self.dev, &self.ctx, &self.tex, self.desc)
    }
}

/// A texture's pixels, BGRA
pub(crate) unsafe fn read_back(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D, mut sd: D3D11_TEXTURE2D_DESC) -> windows::core::Result<Vec<u8>> {
    (sd.Usage, sd.BindFlags, sd.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
    let mut staging = None;
    dev.CreateTexture2D(&sd, None, Some(&mut staging))?;
    let staging = staging.unwrap();
    ctx.CopyResource(&staging, tex);
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
    let mut out = Vec::with_capacity((sd.Width * sd.Height * 4) as usize);
    for y in 0..sd.Height {
        out.extend_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), (sd.Width * 4) as usize));
    }
    ctx.Unmap(&staging, 0);
    Ok(out)
}

pub struct Stage {
    canvas: Canvas,
    dpi: f32,
    /// The page and where it goes, and what's over it
    apart: Option<(Part, (u32, u32), Part)>,
}

fn e(e: windows::core::Error) -> String {
    e.to_string()
}

impl Stage {
    pub unsafe fn new(img: &Image, width: u32, height: u32, scale: f32) -> Result<(Stage, Painter), String> {
        let canvas = Canvas::new(width, height).map_err(e)?;
        let painter = Painter::new(img, &canvas.dev.cast::<IDXGIDevice>().map_err(e)?).map_err(e)?;
        Ok((Stage { canvas, dpi: 96.0 * scale, apart: None }, painter))
    }

    pub unsafe fn begin(&self, p: &Painter) -> Result<(), String> {
        p.begin_surface(&self.canvas.surface, self.dpi).map_err(e)
    }

    pub unsafe fn end(&self, p: &Painter) -> Result<(), String> {
        p.end().map_err(e)
    }

    pub unsafe fn flush(&self) {
        self.canvas.ctx.Flush();
    }

    /// The page into a texture of its own, and a dialog into another
    pub unsafe fn apart(&mut self, ui: &mut Ui, pane: Rect) -> Result<(), String> {
        let scale = self.dpi / 96.0;
        let page = Part::new(&self.canvas.dev, ((pane.w * scale).round() as u32, (pane.h * scale).round() as u32), Which::Page).map_err(e)?;
        ui.canvas = Some(ui.painter().bitmap_of(&page.texture, self.dpi).map_err(e)?);
        let over = Part::new(&self.canvas.dev, (self.canvas.desc.Width, self.canvas.desc.Height), Which::Over).map_err(e)?;
        ui.over = Some(ui.painter().bitmap_of(&over.texture, self.dpi).map_err(e)?);
        ui.over_apart = true;
        self.apart = Some((page, ((pane.x * scale).round() as u32, (pane.y * scale).round() as u32), over));
        Ok(())
    }

    pub unsafe fn publish(&mut self, page: &'static str) {
        match self.apart.as_mut() {
            Some((c, ..)) => drop(c.publish(page)),
            None => self.canvas.ctx.Flush(),
        }
    }

    /// What was drawn: rows of RGBA, opaque
    pub unsafe fn rgba(&self, _p: &Painter, modal: bool) -> Result<Vec<u8>, String> {
        if let Some((page, (x, y), _)) = &self.apart {
            self.canvas.ctx.CopySubresourceRegion(&self.canvas.tex, 0, *x, *y, 0, &page.texture, 0, None);
        }
        let mut px = self.canvas.pixels().map_err(e)?;
        if let Some((.., over)) = self.apart.as_ref().filter(|_| modal) {
            // As GPUI's shader and blending do it: premultiplied, over what's there
            for (under, over) in px.chunks_mut(4).zip(read_back(&self.canvas.dev, &self.canvas.ctx, &over.texture, self.canvas.desc).map_err(e)?.chunks(4)) {
                for i in 0..3 {
                    under[i] = (over[i] as f32 + under[i] as f32 * (1.0 - over[3] as f32 / 255.0)).round().min(255.0) as u8;
                }
            }
        }
        Ok(px.chunks(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect())
    }
}
