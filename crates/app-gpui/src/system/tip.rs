//! The one small window tooltips show in (`crate::tip`), a text or a picture with its caption:
//! above the videos and the menus, never above other programs.

use crate::color;
use backseat_core::stills::Picture;
use std::sync::{Arc, Mutex};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// A text wider than this (logical pixels) takes more lines.
pub const MAX_W: f32 = 300.;

/// A picture's size (logical pixels), and with what is around it.
const PICTURE: (f32, f32) = (320., 180.);
pub const WITH_PICTURE: (f32, f32) = (PICTURE.0 + 16., PICTURE.1 + 36.);

#[derive(Clone)]
struct Content {
    /// Above the text.
    picture: Option<Arc<Picture>>,
    text: Vec<u16>,
    scale: f32,
}

/// The window, once made; what is in it.
static WINDOW: Mutex<isize> = Mutex::new(0);
static CONTENT: Mutex<Content> = Mutex::new(Content { picture: None, text: Vec::new(), scale: 1. });

fn font(scale: f32) -> HFONT {
    unsafe { CreateFontW(-(12. * scale).round() as i32, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI")) }
}

/// Shows `text` at `at` (logical pixels in the client area of `owner`), under a picture if there is
/// one; that one ends at the height given with it instead, where the monitor has no room below. `ready` runs once it is sure to show. False: no window.
pub fn show(owner: isize, picture: Option<(Arc<Picture>, f32)>, text: &str, at: (f32, f32), scale: f32, ready: impl FnOnce()) -> bool {
    let text: Vec<u16> = text.encode_utf16().collect();
    let owner = HWND(owner as *mut _);
    let mut slot = WINDOW.lock().unwrap();
    unsafe {
        if *slot == 0 || !IsWindow(Some(HWND(*slot as *mut _))).as_bool() {
            let Some(h) = make(owner) else { return false };
            *slot = h.0 as isize;
        }
        let h = HWND(*slot as *mut _);
        drop(slot);
        // The text's own size, then its place: kept on the owner's monitor.
        let dc = GetDC(Some(h));
        let f = font(scale);
        let old = SelectObject(dc, f.into());
        let mut r = RECT { left: 0, top: 0, right: (MAX_W * scale) as i32, bottom: 0 };
        DrawTextW(dc, &mut text.clone(), &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        SelectObject(dc, old);
        let _ = DeleteObject(f.into());
        ReleaseDC(Some(h), dc);
        let (px, py) = pad(scale);
        let (w, hh) = match &picture {
            Some(_) => ((WITH_PICTURE.0 * scale) as i32, (WITH_PICTURE.1 * scale) as i32),
            None => (r.right + 2 * px, r.bottom + 2 * py),
        };
        let mut p = POINT { x: (at.0 * scale) as i32, y: (at.1 * scale) as i32 };
        let _ = ClientToScreen(owner, &mut p);
        let over = picture.as_ref().map(|(_, end)| p.y - ((at.1 - end) * scale) as i32 - hh);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            p.x = p.x.min(mi.rcWork.right - w).max(mi.rcWork.left);
            if let Some(y) = over.filter(|y| p.y + hh > mi.rcWork.bottom && *y >= mi.rcWork.top) {
                p.y = y;
            }
            p.y = p.y.min(mi.rcWork.bottom - hh).max(mi.rcWork.top);
        }
        let kind = if picture.is_some() { "picture " } else { "" };
        *CONTENT.lock().unwrap() = Content { picture: picture.map(|(p, _)| p), text, scale };
        // Owned by the window it is said in: above it and its videos, under what is above it.
        SetWindowLongPtrW(h, GWLP_HWNDPARENT, owner.0 as isize);
        ready();
        let ok = SetWindowPos(h, Some(HWND_TOP), p.x, p.y, w, hh, SWP_NOACTIVATE | SWP_SHOWWINDOW).is_ok();
        let _ = InvalidateRect(Some(h), None, true);
        if backseat_core::testing() {
            eprintln!("tip: shown {kind}{w}x{hh} at {},{}", p.x, p.y);
        }
        ok
    }
}

pub fn hide() {
    let h = *WINDOW.lock().unwrap();
    CONTENT.lock().unwrap().picture = None;
    unsafe {
        let _ = ShowWindow(HWND(h as *mut _), SW_HIDE);
    }
}

fn pad(scale: f32) -> (i32, i32) {
    ((8. * scale) as i32, (5. * scale) as i32)
}

unsafe fn make(owner: HWND) -> Option<HWND> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let inst = GetModuleHandleW(None).ok()?;
    let class = w!("BackseatTip");
    // Registered once; a second time fails and does no harm.
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
    // It takes no clicks, no keyboard, no place in the taskbar or Alt-Tab.
    let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED, class, w!(""), WS_POPUP, 0, 0, 1, 1, Some(owner), None, Some(inst.into()), None).ok()?;
    let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
    let round = DWMWCP_ROUNDSMALL;
    let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
    Some(h)
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let bgr = |c: u32| COLORREF((c & 0xff) << 16 | (c & 0xff00) | (c >> 16 & 0xff));
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            let Content { picture, mut text, scale } = CONTENT.lock().unwrap().clone();
            for (inset, c) in [(0, color::line()), (1, color::popup())] {
                let b = CreateSolidBrush(bgr(c));
                FillRect(dc, &RECT { left: inset, top: inset, right: r.right - inset, bottom: r.bottom - inset }, b);
                let _ = DeleteObject(b.into());
            }
            let f = font(scale);
            let old = SelectObject(dc, f.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, bgr(color::text()));
            let (px, mut py) = pad(scale);
            if let Some(p) = picture {
                let (w, high) = ((PICTURE.0 * scale) as i32, (PICTURE.1 * scale) as i32);
                let mut bi = BITMAPINFO::default();
                // Negative height: rows are top-down.
                bi.bmiHeader = BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: p.width as i32, biHeight: -(p.height as i32), biPlanes: 1, biBitCount: 32, ..Default::default() };
                SetStretchBltMode(dc, HALFTONE);
                StretchDIBits(dc, px, px, w, high, 0, 0, p.width as i32, p.height as i32, Some(p.pixels.as_ptr() as *const _), &bi, DIB_RGB_COLORS, SRCCOPY);
                py = px + high + py;
            }
            let mut t = RECT { left: px, top: py, right: r.right - px + 1, bottom: r.bottom };
            DrawTextW(dc, &mut text, &mut t, DT_WORDBREAK | DT_NOPREFIX);
            SelectObject(dc, old);
            let _ = DeleteObject(f.into());
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}
