//! The monitors, and where a window is on them. All in physical pixels of the whole desktop.

use super::window::hwnd;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Rect {
        Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
    }
}

#[derive(Clone, Debug)]
pub struct Monitor {
    pub name: String,
    pub whole: Rect,
    /// Without the taskbar.
    pub work: Rect,
    pub dpi: i32,
    pub primary: bool,
}

/// Where a window is; of a maximized one, `rect` is where it goes when no longer maximized.
pub struct Spot {
    pub rect: Rect,
    pub maximized: bool,
    pub monitor: Monitor,
}

/// How `put` leaves the window.
#[derive(Clone, Copy)]
pub enum Show {
    Hidden,
    Normal,
    Maximized,
}

/// Shows it where Windows put it.
pub fn show_normal(h: isize) {
    let _ = unsafe { ShowWindow(hwnd(h), SW_SHOWNORMAL) };
}

/// The size of the whole window `h` when what is inside it is `w` by `inside` at `dpi`.
pub fn with_frame(h: isize, w: i32, inside: i32, dpi: i32) -> Rect {
    let h = hwnd(h);
    let mut r = RECT { left: 0, top: 0, right: w, bottom: inside };
    let _ = unsafe { AdjustWindowRectExForDpi(&mut r, WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32), false, WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32), dpi as u32) };
    r.into()
}

/// A window placement counts from the corner of the monitor's work area, a window's rectangle
/// from the monitor's: how far apart they are (a taskbar at the top or left).
fn work_offset(r: &Rect) -> (i32, i32) {
    let rc = RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h };
    monitor(unsafe { MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST) }).map_or((0, 0), |m| (m.work.x - m.whole.x, m.work.y - m.whole.y))
}

/// A placement, not `ShowWindow`: the first of those obeys the shortcut that started the app.
pub fn put(h: isize, r: Rect, show: Show) {
    let show = match show {
        Show::Hidden => SW_HIDE,
        Show::Normal => SW_SHOWNORMAL,
        Show::Maximized => SW_SHOWMAXIMIZED,
    };
    let (dx, dy) = work_offset(&r);
    let rc = RECT { left: r.x - dx, top: r.y - dy, right: r.x - dx + r.w, bottom: r.y - dy + r.h };
    let p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, showCmd: show.0 as u32, rcNormalPosition: rc, ..Default::default() };
    if let Err(e) = unsafe { SetWindowPlacement(hwnd(h), &p) } {
        eprintln!("window: not placed: {e}");
    }
}

/// None while there is nothing to keep: hidden, minimized or full screen (there the way back is
/// a button that a new start does not show).
pub fn spot(h: isize) -> Option<Spot> {
    let h = hwnd(h);
    unsafe {
        let framed = GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || !framed {
            return None;
        }
        let maximized = IsZoomed(h).as_bool();
        let rect: Rect = if maximized {
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            GetWindowPlacement(h, &mut p).ok()?;
            let r = Rect::from(p.rcNormalPosition);
            let (dx, dy) = work_offset(&r);
            Rect { x: r.x + dx, y: r.y + dy, ..r }
        } else {
            // Not its placement: that of a window snapped to a side is from before.
            let mut r = RECT::default();
            GetWindowRect(h, &mut r).ok()?;
            r.into()
        };
        let m = monitor(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))?;
        Some(Spot { rect, maximized, monitor: m })
    }
}

fn monitor(m: HMONITOR) -> Option<Monitor> {
    let mut i = MONITORINFOEXW::default();
    i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let (mut dpi, mut dpi_y) = (96u32, 96u32);
    unsafe {
        GetMonitorInfoW(m, &mut i as *mut _ as *mut MONITORINFO).ok().ok()?;
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
    }
    let end = i.szDevice.iter().position(|c| *c == 0).unwrap_or(i.szDevice.len());
    Some(Monitor { name: String::from_utf16_lossy(&i.szDevice[..end]), whole: i.monitorInfo.rcMonitor.into(), work: i.monitorInfo.rcWork.into(), dpi: dpi as i32, primary: i.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0 })
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, all: LPARAM) -> windows::core::BOOL {
        let all = unsafe { &mut *(all.0 as *mut Vec<Monitor>) };
        all.extend(monitor(m));
        true.into()
    }
    let mut all: Vec<Monitor> = vec![];
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut all as *mut _ as isize)) };
    all
}
