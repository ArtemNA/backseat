//! The sound and "leave fullscreen" over the video, in fullscreen and in a popped-out window:
//! there the app's own buttons are out of reach. A see-through pill low in the middle, shown
//! only while the mouse is near the bottom (`ZONE`); a video inside the app has none (its bar
//! has the same buttons). Drawn with Direct2D straight onto the frame, as the badge. The
//! window procedure hit-tests the same layout.

use windows::core::{w, Interface, Result};
use windows_numerics::Vector2;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};

/// Panel size and parts, in pixels at 100% scale.
const W: f32 = 300.0;
const H: f32 = 44.0;
const BOTTOM: f32 = 28.0;
const MUTE: (f32, f32) = (6.0, 46.0);
const BAR: (f32, f32) = (58.0, 190.0);
const PCT: (f32, f32) = (198.0, 246.0);
const LINE: f32 = 250.0;
const FS: (f32, f32) = (254.0, 294.0);
/// How far from the window's bottom the mouse brings the panel up.
const ZONE: f32 = 120.0;
/// The bar's right end: 200 % (100 % in its middle, 0.5 since the user's ask 2026-12-08).
pub const MAX_VOLUME: f32 = crate::viewer::MAX_VOLUME;

/// What a point in the window is over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Mute,
    /// The volume bar, at this volume (0..`MAX_VOLUME`).
    Bar(f32),
    Fullscreen,
    /// The panel, between its parts.
    Panel,
    Outside,
}

/// Where the panel is in a client area of `size` pixels: left, top, scale.
fn origin(size: (u32, u32), scale: f32) -> (f32, f32) {
    ((size.0 as f32 - W * scale) / 2.0, size.1 as f32 - (H + BOTTOM) * scale)
}

/// The part of the panel at (x, y) in a client area of `size` pixels.
pub fn hit(size: (u32, u32), scale: f32, x: i32, y: i32) -> Hit {
    let (l, t) = origin(size, scale);
    let (px, py) = ((x as f32 - l) / scale, (y as f32 - t) / scale);
    if px < 0.0 || py < 0.0 || px > W || py > H {
        return Hit::Outside;
    }
    if px < MUTE.1 {
        Hit::Mute
    } else if px >= BAR.0 - 6.0 && px <= BAR.1 + 6.0 {
        Hit::Bar(((px - BAR.0) / (BAR.1 - BAR.0)).clamp(0.0, 1.0) * MAX_VOLUME)
    } else if px >= FS.0 {
        Hit::Fullscreen
    } else {
        Hit::Panel
    }
}

/// Whether a point this far down is near enough to the bottom for the panel.
pub fn near(size: (u32, u32), scale: f32, y: i32) -> bool {
    y as f32 >= size.1 as f32 - ZONE * scale && (y as f32) < size.1 as f32
}

/// The bar's volume (0..`MAX_VOLUME`) for a point left or right of it, while dragging.
pub fn bar_level(size: (u32, u32), scale: f32, x: i32) -> f32 {
    let (l, _) = origin(size, scale);
    (((x as f32 - l) / scale - BAR.0) / (BAR.1 - BAR.0)).clamp(0.0, 1.0) * MAX_VOLUME
}

/// What the panel shows.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub muted: bool,
    pub volume: f32,
    pub fullscreen: bool,
    /// The button under the mouse is lit.
    pub over: Lit,
}

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Lit {
    #[default]
    None,
    Mute,
    Fullscreen,
}

pub struct Controls {
    dc: ID2D1DeviceContext,
    icons: IDWriteTextFormat,
    text: IDWriteTextFormat,
    brush: ID2D1SolidColorBrush,
    scale: f32,
}

fn white(a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a }
}

impl Controls {
    pub unsafe fn new(device: &ID3D11Device, scale: f32) -> Result<Self> {
        let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let d2d = factory.CreateDevice(&device.cast::<IDXGIDevice>()?)?;
        let dc = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let format = |family, size: f32| -> Result<IDWriteTextFormat> {
            let f = dwrite.CreateTextFormat(family, None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size * scale, w!("en-us"))?;
            f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            Ok(f)
        };
        // Segoe MDL2 Assets ships with Windows 10 and 11.
        let icons = format(w!("Segoe MDL2 Assets"), 16.0)?;
        let text = format(w!("Segoe UI"), 13.0)?;
        let brush = dc.CreateSolidColorBrush(&white(1.0), None)?;
        Ok(Self { dc, icons, text, brush, scale })
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The panel onto `back` (`size` pixels), low in the middle; none where there is no room.
    pub unsafe fn draw(&mut self, back: &ID3D11Texture2D, size: (u32, u32), look: Look) -> Result<()> {
        let s = self.scale;
        let (l, t) = origin(size, s);
        if l < 0.0 || t < 0.0 {
            return Ok(());
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let bitmap = self.dc.CreateBitmapFromDxgiSurface(&back.cast::<IDXGISurface>()?, Some(&props))?;
        let (dc, brush) = (&self.dc, &self.brush);
        let rect = |x0: f32, y0: f32, x1: f32, y1: f32| D2D_RECT_F { left: l + x0 * s, top: t + y0 * s, right: l + x1 * s, bottom: t + y1 * s };
        let round = |r: D2D_RECT_F, radius: f32| D2D1_ROUNDED_RECT { rect: r, radiusX: radius * s, radiusY: radius * s };
        let fill = |r: D2D_RECT_F, radius: f32, c: D2D1_COLOR_F| {
            brush.SetColor(&c);
            dc.FillRoundedRectangle(&round(r, radius), brush);
        };
        let put = |text: &str, fmt: &IDWriteTextFormat, (x0, x1): (f32, f32), a: f32| {
            let wide: Vec<u16> = text.encode_utf16().collect();
            brush.SetColor(&white(a));
            dc.DrawText(&wide, fmt, &rect(x0, 0.0, x1, H), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        };
        dc.SetTarget(&bitmap);
        dc.BeginDraw();
        fill(rect(0.0, 0.0, W, H), H / 2.0, D2D1_COLOR_F { r: 0.06, g: 0.065, b: 0.09, a: 0.82 });
        match look.over {
            Lit::Mute => fill(rect(MUTE.0, 4.0, MUTE.1, H - 4.0), 18.0, white(0.14)),
            Lit::Fullscreen => fill(rect(FS.0, 4.0, FS.1, H - 4.0), 18.0, white(0.14)),
            Lit::None => {}
        }
        // Volume E767, Mute E74F; FullScreen E740, BackToWindow E73F.
        put(if look.muted { "\u{E74F}" } else { "\u{E767}" }, &self.icons, MUTE, 0.95);
        let mid = H / 2.0;
        let level = if look.muted { 0.0 } else { look.volume };
        let x = BAR.0 + (BAR.1 - BAR.0) * (level / MAX_VOLUME).clamp(0.0, 1.0);
        fill(rect(BAR.0, mid - 2.0, BAR.1, mid + 2.0), 2.0, white(0.28));
        // 100 %: a mark in the middle.
        let m100 = BAR.0 + (BAR.1 - BAR.0) / MAX_VOLUME;
        fill(rect(m100 - 1.0, mid - 5.0, m100 + 1.0, mid + 5.0), 1.0, white(0.35));
        fill(rect(BAR.0, mid - 2.0, x, mid + 2.0), 2.0, white(0.95));
        brush.SetColor(&white(1.0));
        dc.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: l + x * s, Y: t + mid * s }, radiusX: 7.0 * s, radiusY: 7.0 * s }, brush);
        put(&format!("{}%", (level * 100.0).round()), &self.text, PCT, 0.95);
        fill(rect(LINE, 13.0, LINE + 1.0, H - 13.0), 0.0, white(0.18));
        put(if look.fullscreen { "\u{E73F}" } else { "\u{E740}" }, &self.icons, FS, 0.95);
        let done = dc.EndDraw(None, None);
        dc.SetTarget(None);
        done
    }
}
