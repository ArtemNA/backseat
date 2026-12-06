//! The room's newest messages over the video (the stream-first layout, 2026-12-06): a few at
//! the bottom left, as dark see-through bubbles, the author's name bold, then the text (two
//! lines at most, cut with "…"). The app says which and drops them after a while; this only
//! draws them. Drawn with Direct2D straight onto the back buffer, like the badge; each text's
//! layout is kept while it shows.

use windows::core::{w, Interface, Result};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};

const MARGIN: f32 = 16.0;
/// Kept clear at the bottom: the video's own controls show there.
const BOTTOM: f32 = 64.0;
const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 6.0;
const GAP: f32 = 6.0;
const MAX_W: f32 = 420.0;
const FONT: f32 = 13.0;

fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a }
}

pub struct ChatOver {
    dc: ID2D1DeviceContext,
    dwrite: IDWriteFactory,
    format: IDWriteTextFormat,
    brush: ID2D1SolidColorBrush,
    scale: f32,
    /// Each line's text (name, text), the widest it was laid out for, its layout and size.
    laid: Vec<((String, String), f32, IDWriteTextLayout, f32, f32)>,
}

impl ChatOver {
    pub unsafe fn new(device: &ID3D11Device, scale: f32) -> Result<Self> {
        let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let d2d = factory.CreateDevice(&device.cast::<IDXGIDevice>()?)?;
        let dc = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let format = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, FONT * scale, w!("en-us"))?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
        let sign = dwrite.CreateEllipsisTrimmingSign(&format)?;
        format.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_WORD, delimiter: 0, delimiterCount: 0 }, &sign)?;
        let brush = dc.CreateSolidColorBrush(&rgba(0xd9, 0xdb, 0xe6, 1.0), None)?;
        Ok(Self { dc, dwrite, format, brush, scale, laid: vec![] })
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// "Name: text" laid out at most `max_w` wide and two lines high, the name bold.
    unsafe fn layout(&mut self, line: &(String, String), max_w: f32) -> Result<(IDWriteTextLayout, f32, f32)> {
        if let Some((_, _, l, w, h)) = self.laid.iter().find(|(t, mw, ..)| t == line && *mw == max_w) {
            return Ok((l.clone(), *w, *h));
        }
        let text = format!("{}: {}", line.0, line.1.replace(['\r', '\n'], " "));
        let wide: Vec<u16> = text.encode_utf16().collect();
        let two = FONT * self.scale * 2.7;
        let layout = self.dwrite.CreateTextLayout(&wide, &self.format, max_w, two)?;
        let name_len = line.0.encode_utf16().count() as u32 + 1;
        layout.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_RANGE { startPosition: 0, length: name_len })?;
        let mut m = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut m)?;
        let (w, h) = (m.widthIncludingTrailingWhitespace.min(max_w), m.height.min(two));
        self.laid.push((line.clone(), max_w, layout.clone(), w, h));
        Ok((layout, w, h))
    }

    /// `lines`, oldest first, from the bottom left of `back` (`size` pixels) upwards; none in a
    /// window too small for them.
    pub unsafe fn draw(&mut self, back: &ID3D11Texture2D, size: (u32, u32), lines: &[(String, String)]) -> Result<()> {
        let s = self.scale;
        let max_w = (MAX_W * s).min(size.0 as f32 * 0.5 - 2.0 * PAD_X * s).floor();
        // Layouts of lines no longer shown go, and those for another width (a window being
        // resized laid them out anew at each size).
        self.laid.retain(|(t, mw, ..)| *mw == max_w && lines.contains(t));
        if lines.is_empty() || max_w < 80.0 * s || size.1 as f32 <= (BOTTOM + MARGIN) * s {
            return Ok(());
        }
        let mut laid = vec![];
        for l in lines {
            laid.push(self.layout(l, max_w)?);
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let bitmap = self.dc.CreateBitmapFromDxgiSurface(&back.cast::<IDXGISurface>()?, Some(&props))?;
        self.dc.SetTarget(&bitmap);
        self.dc.BeginDraw();
        let base = self.brush.GetColor();
        let mut bottom = size.1 as f32 - BOTTOM * s;
        // The newest at the bottom.
        for (layout, tw, th) in laid.iter().rev() {
            let (bw, bh) = (tw + 2.0 * PAD_X * s, th + 2.0 * PAD_Y * s);
            let top = bottom - bh;
            if top < MARGIN * s {
                break;
            }
            let left = MARGIN * s;
            let r = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left, top, right: left + bw, bottom }, radiusX: 8.0 * s, radiusY: 8.0 * s };
            self.brush.SetColor(&rgba(0x12, 0x13, 0x19, 0.78));
            self.dc.FillRoundedRectangle(&r, &self.brush);
            self.brush.SetColor(&base);
            self.dc.DrawTextLayout(windows_numerics::Vector2 { X: left + PAD_X * s, Y: top + PAD_Y * s }, layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            bottom = top - GAP * s;
        }
        let r = self.dc.EndDraw(None, None);
        self.dc.SetTarget(None);
        r.map(|_| ())
    }
}
