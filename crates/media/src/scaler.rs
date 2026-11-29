//! While the window's size changes, the frames still come at the old size until the decoder's
//! output is fitted again (it waits until the size holds, so dragging a border does not
//! renegotiate on every pixel). Stretched to the window by the swapchain they were distorted
//! and then jumped into place. Instead the swapchain takes the window's size at once and the
//! video part of each old-size frame is drawn into it with the stream's aspect, where the
//! fitted frame will put it.

use windows::core::{Interface, Result};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};

pub struct Scaler {
    dc: ID2D1DeviceContext,
}

/// The largest rectangle of `aspect` (width / height) centred in `w`×`h`.
pub fn fit(aspect: f32, w: f32, h: f32) -> D2D_RECT_F {
    let (fw, fh) = if w / h > aspect { (h * aspect, h) } else { (w, w / aspect) };
    let (l, t) = ((w - fw) / 2.0, (h - fh) / 2.0);
    D2D_RECT_F { left: l, top: t, right: l + fw, bottom: t + fh }
}

impl Scaler {
    pub unsafe fn new(device: &ID3D11Device) -> Result<Self> {
        let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let d2d = factory.CreateDevice(&device.cast::<IDXGIDevice>()?)?;
        let dc = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        Ok(Self { dc })
    }

    /// `src` (`from` pixels, the video `aspect` fitted inside it with black around) into
    /// `back` (`size` pixels): black, and the video part where a frame of `size` has it.
    pub unsafe fn draw(&mut self, back: &ID3D11Texture2D, size: (u32, u32), src: &ID3D11Texture2D, from: (u32, u32), aspect: f32) -> Result<()> {
        let pf = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE };
        let target = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: pf,
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let source = D2D1_BITMAP_PROPERTIES1 { pixelFormat: pf, dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_NONE, colorContext: std::mem::ManuallyDrop::new(None) };
        let out = self.dc.CreateBitmapFromDxgiSurface(&back.cast::<IDXGISurface>()?, Some(&target))?;
        let input = self.dc.CreateBitmapFromDxgiSurface(&src.cast::<IDXGISurface>()?, Some(&source))?;
        let from_rect = fit(aspect, from.0 as f32, from.1 as f32);
        let to_rect = fit(aspect, size.0 as f32, size.1 as f32);
        self.dc.SetTarget(&out);
        self.dc.BeginDraw();
        self.dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }));
        self.dc.DrawBitmap(&input, Some(&to_rect), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, Some(&from_rect), None);
        let r = self.dc.EndDraw(None, None);
        self.dc.SetTarget(None);
        r
    }

    /// The zoomed view `z` over the whole of `back` (`size` pixels, the window). The zoom is in
    /// the window's shares; the video sits in the window at `fit(aspect, size)`. `src` (`from`
    /// pixels) holds the video at `fit(aspect, from)`: the stream's own frame (no borders) while
    /// zoomed, or a frame fitted to the window (borders) for a moment around the switch. The
    /// view is cut to the video's part, mapped into `src` and drawn with `mode`; the rest
    /// (borders) is black. (Cut from the fitted frame and enlarged linearly, the zoom was a
    /// blurred enlargement of an already scaled picture.)
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn draw_zoom(&mut self, back: &ID3D11Texture2D, size: (u32, u32), src: &ID3D11Texture2D, from: (u32, u32), aspect: f32, z: Zoom, mode: D2D1_INTERPOLATION_MODE) -> Result<()> {
        let pf = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE };
        let target = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: pf,
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let source = D2D1_BITMAP_PROPERTIES1 { pixelFormat: pf, dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_NONE, colorContext: std::mem::ManuallyDrop::new(None) };
        let out = self.dc.CreateBitmapFromDxgiSurface(&back.cast::<IDXGISurface>()?, Some(&target))?;
        let input = self.dc.CreateBitmapFromDxgiSurface(&src.cast::<IDXGISurface>()?, Some(&source))?;
        self.dc.SetTarget(&out);
        self.dc.BeginDraw();
        self.dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }));
        if let Some((to, from_rect)) = zoom_rects(size, from, aspect, z) {
            // The high-quality cubic differs from the plain one only by its pre-downscale: when
            // enlarging, the same picture for three times the CPU time (210-240 against 70-90 us
            // a frame, measured 2026-11-29), so only when shrinking.
            let enlarging = to.bottom - to.top >= from_rect.bottom - from_rect.top && to.right - to.left >= from_rect.right - from_rect.left;
            let mode = if mode == D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC && enlarging { D2D1_INTERPOLATION_MODE_CUBIC } else { mode };
            self.dc.DrawBitmap(&input, Some(&to), 1.0, mode, Some(&from_rect), None);
        }
        let r = self.dc.EndDraw(None, None);
        self.dc.SetTarget(None);
        r
    }
}

/// For `Scaler::draw_zoom`: where in the window (`size`) the visible part of the video goes,
/// and where that part is in a source frame of `from` pixels. None: the view shows only borders.
pub fn zoom_rects(size: (u32, u32), from: (u32, u32), aspect: f32, z: Zoom) -> Option<(D2D_RECT_F, D2D_RECT_F)> {
    let (w, h) = (size.0 as f32, size.1 as f32);
    let view = z.crop(w, h);
    let vw = fit(aspect, w, h);
    // The view's part that shows video, in window pixels.
    let i = D2D_RECT_F { left: view.left.max(vw.left), top: view.top.max(vw.top), right: view.right.min(vw.right), bottom: view.bottom.min(vw.bottom) };
    if i.right - i.left < 0.01 || i.bottom - i.top < 0.01 {
        return None;
    }
    // Onto the window: the view fills it.
    let (sx, sy) = (w / (view.right - view.left), h / (view.bottom - view.top));
    let to = D2D_RECT_F { left: (i.left - view.left) * sx, top: (i.top - view.top) * sy, right: (i.right - view.left) * sx, bottom: (i.bottom - view.top) * sy };
    // Into the source: the same shares of its video part.
    let vs = fit(aspect, from.0 as f32, from.1 as f32);
    let (kx, ky) = ((vs.right - vs.left) / (vw.right - vw.left), (vs.bottom - vs.top) / (vw.bottom - vw.top));
    let src = D2D_RECT_F { left: vs.left + (i.left - vw.left) * kx, top: vs.top + (i.top - vw.top) * ky, right: vs.left + (i.right - vw.left) * kx, bottom: vs.top + (i.bottom - vw.top) * ky };
    Some((to, src))
}

/// The fullscreen zoom: how much (1 = none) and the view's top left corner, as shares of the
/// frame (0..1). The view is `1 / zoom` of the frame each way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom {
    pub z: f32,
    pub l: f32,
    pub t: f32,
}

impl Default for Zoom {
    fn default() -> Self {
        Self { z: 1.0, l: 0.0, t: 0.0 }
    }
}

/// At most this much zoom.
pub const MAX_ZOOM: f32 = 4.0;

impl Zoom {
    /// `notches` of the wheel (positive: in) at `at`, the cursor as shares of the window (0..1):
    /// the point under the cursor stays there. 1.25 times per notch, from 1 to `MAX_ZOOM`.
    pub fn wheel(self, notches: f32, at: (f32, f32)) -> Self {
        let z = (self.z * 1.25f32.powf(notches)).clamp(1.0, MAX_ZOOM);
        let (px, py) = (self.l + at.0 / self.z, self.t + at.1 / self.z);
        let span = 1.0 / z;
        Self { z, l: (px - at.0 * span).clamp(0.0, 1.0 - span), t: (py - at.1 * span).clamp(0.0, 1.0 - span) }
    }

    /// The picture dragged by `by` (shares of the window; positive: right, down) from `from`, a
    /// view taken when the drag began: the point under the cursor moves with it, the view
    /// stays inside the frame.
    pub fn dragged(from: Self, by: (f32, f32)) -> Self {
        let span = 1.0 / from.z;
        Self { z: from.z, l: (from.l - by.0 * span).clamp(0.0, 1.0 - span), t: (from.t - by.1 * span).clamp(0.0, 1.0 - span) }
    }

    pub fn active(&self) -> bool {
        self.z > 1.0001
    }

    /// The view in a frame of `w`×`h` pixels.
    pub fn crop(&self, w: f32, h: f32) -> D2D_RECT_F {
        let span = 1.0 / self.z;
        D2D_RECT_F { left: self.l * w, top: self.t * h, right: (self.l + span) * w, bottom: (self.t + span) * h }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_stays_in_bounds_and_keeps_the_point_under_the_cursor() {
        let z = Zoom::default().wheel(1.0, (0.25, 0.75));
        assert!((z.z - 1.25).abs() < 1e-4);
        // The frame point under the cursor before (0.25, 0.75) is still under it.
        assert!((z.l + 0.25 / z.z - 0.25).abs() < 1e-4 && (z.t + 0.75 / z.z - 0.75).abs() < 1e-4);
        // Never past 4x, never out of the frame, back to 1 when wheeled out.
        let mut z = Zoom::default();
        for _ in 0..40 {
            z = z.wheel(1.0, (1.0, 1.0));
        }
        assert_eq!(z.z, MAX_ZOOM);
        let c = z.crop(1000.0, 500.0);
        assert!(c.left >= 0.0 && c.right <= 1000.0 + 1e-3 && c.top >= 0.0 && c.bottom <= 500.0 + 1e-3, "{c:?}");
        for _ in 0..40 {
            z = z.wheel(-1.0, (0.3, 0.3));
        }
        assert_eq!(z, Zoom { z: 1.0, l: 0.0, t: 0.0 });
        assert!(!z.active());
    }

    #[test]
    fn drag_moves_the_picture_with_the_cursor_and_stops_at_the_edges() {
        let z = Zoom { z: 4.0, l: 0.5, t: 0.5 };
        // A quarter of the window down at 4x: the view goes up by a sixteenth of the frame.
        let d = Zoom::dragged(z, (0.0, 0.25));
        assert!((d.t - (0.5 - 0.0625)).abs() < 1e-5 && d.l == 0.5 && d.z == 4.0, "{d:?}");
        // Far beyond the frame: at its edges.
        assert_eq!(Zoom::dragged(z, (10.0, -10.0)), Zoom { z: 4.0, l: 0.0, t: 0.75 });
    }

    #[test]
    fn zoom_maps_the_view_into_the_frame_of_any_size() {
        let z = Zoom { z: 4.0, l: 0.25, t: 0.5 };
        // 16:9 video on a 16:9 window, from the stream's 1920x1080: the view's share of it.
        let (to, src) = zoom_rects((2560, 1440), (1920, 1080), 16.0 / 9.0, z).unwrap();
        assert!((to.left, to.top, to.right, to.bottom) == (0.0, 0.0, 2560.0, 1440.0), "{to:?}");
        assert!((src.left - 480.0).abs() < 1e-2 && (src.top - 540.0).abs() < 1e-2 && (src.right - 960.0).abs() < 1e-2 && (src.bottom - 810.0).abs() < 1e-2, "{src:?}");
        // The same 16:9 video on 3440x1440 (borders of 440 each side), from a fitted frame and
        // from the stream's own: the same part of the video.
        let z = Zoom { z: 4.0, l: 0.0, t: 0.0 };
        let (to_a, a) = zoom_rects((3440, 1440), (3440, 1440), 16.0 / 9.0, z).unwrap();
        let (to_b, b) = zoom_rects((3440, 1440), (1920, 1080), 16.0 / 9.0, z).unwrap();
        // The view is 860 wide: 440 of border (black), 420 of video.
        assert!((to_a.left - 1760.0).abs() < 1e-2 && to_a == to_b, "{to_a:?}");
        assert!((a.left - 440.0).abs() < 1e-2 && (a.right - 860.0).abs() < 1e-2, "{a:?}");
        assert!(b.left.abs() < 1e-2 && (b.right - 420.0 * 0.75).abs() < 1e-2 && (b.bottom - 270.0).abs() < 1e-2, "{b:?}");
        // Only border in view: nothing drawn.
        assert!(zoom_rects((3440, 1440), (1920, 1080), 16.0 / 9.0, Zoom { z: 8.0, l: 0.0, t: 0.0 }).is_none());
    }
}
