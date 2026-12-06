//! The stream's details panel in the video window (Shift+F3). The text is drawn with Direct2D
//! into a small see-through texture of its own, only when it changes (about once a second);
//! every frame then gets a dark see-through rounded box in the corner of the back buffer and
//! that texture over it (2026-12-06: it was an opaque square copy, cut at its bottom). All of it runs on
//! the presentation device, which the decoder never waits for.
//!
//! The text comes as lines (`backseat_core::sampler`), fields apart by tabs: "T" a title and
//! a hint, "L" a label, "V" a big value, "S" the delay's parts as a bar (three numbers, then
//! their three names), "N" a note, "R" a label and a value. Text without tabs is drawn as it
//! is, in a fixed-width font.

use windows::core::{w, Interface, Result};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};

/// The largest box, in pixels at 100% scale; the texture is made this big times the scale.
const MAX_W: f32 = 380.0;
const MAX_H: f32 = 720.0;
/// Kept under the last line, besides the box's padding (at 100% scale).
const BOTTOM_EXTRA: f32 = 4.0;
/// The box's corners and how see-through it is.
const RADIUS: f32 = 8.0;
const BOX_ALPHA: f32 = 0.78;
const PAD: f32 = 14.0;
/// Distance from the window's corner, at 100% scale.
const MARGIN: f32 = 12.0;

/// The bar's colours: the way, the reserve, unpacking and showing.
const PARTS: [(f32, f32, f32); 3] = [(0.35, 0.40, 0.95), (0.94, 0.70, 0.20), (0.25, 0.75, 0.50)];

struct Formats {
    mono: IDWriteTextFormat,
    title: IDWriteTextFormat,
    small: IDWriteTextFormat,
    big: IDWriteTextFormat,
    row: IDWriteTextFormat,
}

pub struct Overlay {
    dc: ID2D1DeviceContext,
    /// The texture as Direct2D draws into it and draws it from (it is kept alive by it).
    bitmap: ID2D1Bitmap1,
    /// The box's background.
    shade: ID2D1SolidColorBrush,
    dwrite: IDWriteFactory,
    fmt: Formats,
    text: ID2D1SolidColorBrush,
    muted: ID2D1SolidColorBrush,
    parts: [ID2D1SolidColorBrush; 3],
    scale: f32,
    /// Version of the text now in the texture, and the size of the box drawn.
    drawn: u64,
    box_size: (u32, u32),
    /// Tests: the frame was saved (`STREAMER_DEBUG_OVERLAY_DUMP`), and since when it is drawn.
    dumped: bool,
    dump_from: Option<std::time::Instant>,
    /// Drawing on the frame failed and was said (once).
    failed_said: bool,
}

/// Tests: the back buffer saved as a 32-bit BMP.
unsafe fn dump(context: &ID3D11DeviceContext, back: &ID3D11Texture2D, size: (u32, u32), path: &std::path::Path) -> Result<()> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    back.GetDesc(&mut desc);
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    desc.MiscFlags = 0;
    let device = context.GetDevice()?;
    let mut staging = None;
    device.CreateTexture2D(&desc, None, Some(&mut staging))?;
    let staging = staging.unwrap();
    context.CopyResource(&staging, back);
    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
    context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
    let (w, h) = (size.0.min(desc.Width), size.1.min(desc.Height));
    let mut out = Vec::with_capacity(54 + (w * h * 4) as usize);
    let file = 54 + w * h * 4;
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in 0..h as usize {
        let row = std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), w as usize * 4);
        out.extend_from_slice(row);
    }
    context.Unmap(&staging, 0);
    std::fs::write(path, out).map_err(|e| windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), e.to_string()))?;
    eprintln!("overlay: frame saved {w}x{h}");
    Ok(())
}

unsafe fn format(dwrite: &IDWriteFactory, family: windows::core::PCWSTR, weight: DWRITE_FONT_WEIGHT, size: f32) -> Result<IDWriteTextFormat> {
    dwrite.CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))
}

impl Overlay {
    pub unsafe fn new(device: &ID3D11Device, scale: f32) -> Result<Self> {
        let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let d2d = factory.CreateDevice(&device.cast::<IDXGIDevice>()?)?;
        let dc = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: (MAX_W * scale).ceil() as u32,
            Height: (MAX_H * scale).ceil() as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex = None;
        device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.unwrap();
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            // Drawn into and then drawn from: no CANNOT_DRAW.
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let bitmap = dc.CreateBitmapFromDxgiSurface(&tex.cast::<IDXGISurface>()?, Some(&props))?;
        // Over a see-through texture ClearType has nothing to blend with.
        dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let s = scale;
        let fmt = Formats {
            mono: format(&dwrite, w!("Consolas"), DWRITE_FONT_WEIGHT_NORMAL, 14.0 * s)?,
            title: format(&dwrite, w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 15.0 * s)?,
            small: format(&dwrite, w!("Segoe UI"), DWRITE_FONT_WEIGHT_NORMAL, 12.0 * s)?,
            big: format(&dwrite, w!("Segoe UI"), DWRITE_FONT_WEIGHT_BOLD, 26.0 * s)?,
            row: format(&dwrite, w!("Segoe UI"), DWRITE_FONT_WEIGHT_NORMAL, 13.0 * s)?,
        };
        let brush = |r: f32, g: f32, b: f32| dc.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a: 1.0 }, None);
        let text = brush(0.95, 0.96, 0.97)?;
        let muted = brush(0.62, 0.64, 0.70)?;
        let parts = [brush(PARTS[0].0, PARTS[0].1, PARTS[0].2)?, brush(PARTS[1].0, PARTS[1].1, PARTS[1].2)?, brush(PARTS[2].0, PARTS[2].1, PARTS[2].2)?];
        let shade = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.07, g: 0.08, b: 0.09, a: BOX_ALPHA }, None)?;
        Ok(Self { dc, bitmap, shade, dwrite, fmt, text, muted, parts, scale, drawn: u64::MAX, box_size: (0, 0), dumped: false, dump_from: None, failed_said: false })
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    unsafe fn layout(&self, text: &str, f: &IDWriteTextFormat, width: f32) -> Result<(IDWriteTextLayout, f32, f32)> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let l = self.dwrite.CreateTextLayout(&wide, f, width, MAX_H * self.scale)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        l.GetMetrics(&mut m)?;
        Ok((l, m.widthIncludingTrailingWhitespace, m.height))
    }

    unsafe fn put(&self, l: &IDWriteTextLayout, x: f32, y: f32, brush: &ID2D1SolidColorBrush) {
        self.dc.DrawTextLayout(windows_numerics::Vector2 { X: x, Y: y }, l, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
    }

    /// Redraws the texture when `version` differs from the one drawn.
    unsafe fn redraw(&mut self, version: u64, text: &str) -> Result<()> {
        if version == self.drawn {
            return Ok(());
        }
        let s = self.scale;
        self.dc.SetTarget(&self.bitmap);
        self.dc.BeginDraw();
        // See-through: the box under it is drawn over the video at each frame.
        self.dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
        // EndDraw whatever the drawing did: a BeginDraw left open broke every later one.
        let drawn = if text.contains('\t') { self.panel(text) } else { self.plain(text) };
        let end = self.dc.EndDraw(None, None);
        self.dc.SetTarget(None);
        end?;
        let (bw, bh) = drawn?;
        self.drawn = version;
        self.box_size = ((bw + 2.0 * PAD * s).min(MAX_W * s).ceil() as u32, (bh + (2.0 * PAD + BOTTOM_EXTRA) * s).min(MAX_H * s).ceil() as u32);
        Ok(())
    }

    /// Text without fields: as it is. Returns the size drawn.
    unsafe fn plain(&self, text: &str) -> Result<(f32, f32)> {
        let s = self.scale;
        let (l, w, h) = self.layout(text, &self.fmt.mono, (MAX_W - 2.0 * PAD) * s)?;
        self.put(&l, PAD * s, PAD * s, &self.text);
        Ok((w, h))
    }

    /// The details' lines (see the module's note). Returns the size drawn.
    unsafe fn panel(&self, text: &str) -> Result<(f32, f32)> {
        let s = self.scale;
        let inner = (MAX_W - 2.0 * PAD) * s;
        let (x, mut y) = (PAD * s, PAD * s);
        let gap = 6.0 * s;
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["T", title, hint] => {
                    let (l, _, h) = self.layout(title, &self.fmt.title, inner)?;
                    self.put(&l, x, y, &self.text);
                    let (hl, hw, hh) = self.layout(hint, &self.fmt.small, inner)?;
                    self.put(&hl, x + inner - hw, y + (h - hh) / 2.0, &self.muted);
                    y += h + 2.0 * gap;
                }
                ["L", label] => {
                    let (l, _, h) = self.layout(label, &self.fmt.small, inner)?;
                    self.put(&l, x, y, &self.muted);
                    y += h + 2.0 * s;
                }
                ["V", value] => {
                    let (l, _, h) = self.layout(value, &self.fmt.big, inner)?;
                    self.put(&l, x, y, &self.text);
                    y += h + gap;
                }
                ["S", a, b, c, names @ ..] if names.len() == 3 => {
                    let v: Vec<f32> = [a, b, c].iter().map(|v| v.parse::<f32>().unwrap_or(0.0).max(0.0)).collect();
                    let total: f32 = v.iter().sum::<f32>().max(1.0);
                    let bar_h = 8.0 * s;
                    let mut bx = x;
                    for (i, part) in v.iter().enumerate() {
                        let pw = inner * part / total;
                        if pw > 0.5 {
                            let r = D2D_RECT_F { left: bx, top: y, right: bx + pw, bottom: y + bar_h };
                            self.dc.FillRectangle(&r, &self.parts[i]);
                        }
                        bx += pw;
                    }
                    y += bar_h + gap;
                    for (i, name) in names.iter().enumerate() {
                        let sq = 8.0 * s;
                        let (l, _, h) = self.layout(name, &self.fmt.row, inner - sq - gap)?;
                        let r = D2D_RECT_F { left: x, top: y + (h - sq) / 2.0, right: x + sq, bottom: y + (h + sq) / 2.0 };
                        self.dc.FillRectangle(&r, &self.parts[i]);
                        self.put(&l, x + sq + gap, y, &self.text);
                        y += h + 2.0 * s;
                    }
                    y += gap;
                }
                ["N", note] => {
                    let (l, _, h) = self.layout(note, &self.fmt.small, inner)?;
                    self.put(&l, x, y, &self.muted);
                    y += h + 2.0 * gap;
                }
                ["R", label, value] => {
                    let (l, _, h) = self.layout(label, &self.fmt.small, inner)?;
                    self.put(&l, x, y, &self.muted);
                    y += h;
                    let (v, _, vh) = self.layout(value, &self.fmt.row, inner)?;
                    self.put(&v, x, y, &self.text);
                    y += vh + gap;
                }
                _ => {
                    let (l, _, h) = self.layout(line, &self.fmt.row, inner)?;
                    self.put(&l, x, y, &self.text);
                    y += h + gap;
                }
            }
        }
        Ok((inner, y - PAD * s))
    }

    /// Puts the box into the top left corner of `back` (`size` pixels): a dark see-through
    /// rounded box, the text over it.
    pub unsafe fn draw(&mut self, context: &ID3D11DeviceContext, back: &ID3D11Texture2D, size: (u32, u32), version: u64, text: &str) {
        if self.redraw(version, text).is_err() {
            return;
        }
        let m = MARGIN * self.scale;
        let w = (self.box_size.0 as f32).min(size.0 as f32 - 2.0 * m);
        let h = (self.box_size.1 as f32).min(size.1 as f32 - 2.0 * m);
        if w < 1.0 || h < 1.0 {
            return;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let target = back.cast::<IDXGISurface>().and_then(|surface| self.dc.CreateBitmapFromDxgiSurface(&surface, Some(&props)));
        let target = match target {
            Ok(t) => t,
            Err(e) => {
                // Said once (each frame would fill the log): the panel is not drawn then.
                if !self.failed_said {
                    self.failed_said = true;
                    eprintln!("overlay: cannot draw on this frame's buffer: {e}");
                }
                return;
            }
        };
        self.dc.SetTarget(&target);
        self.dc.BeginDraw();
        let dest = D2D_RECT_F { left: m, top: m, right: m + w, bottom: m + h };
        let r = self.scale * RADIUS;
        self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: dest, radiusX: r, radiusY: r }, &self.shade);
        let src = D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h };
        self.dc.DrawBitmap(&self.bitmap, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, Some(&src), None);
        let _ = self.dc.EndDraw(None, None);
        self.dc.SetTarget(None);
        // Tests: STREAMER_DEBUG_OVERLAY_DUMP=<file.bmp>, the frame with the panel, once it has
        // its text for 3 s (a picture of the window itself is black: the GPU draws it).
        if let Some(path) = std::env::var_os("STREAMER_DEBUG_OVERLAY_DUMP") {
            let since = *self.dump_from.get_or_insert_with(std::time::Instant::now);
            if !self.dumped && since.elapsed() > std::time::Duration::from_secs(3) {
                self.dumped = true;
                if let Err(e) = dump(context, back, size, std::path::Path::new(&path)) {
                    eprintln!("overlay: dump failed: {e}");
                }
            }
        }
    }
}
