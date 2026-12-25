//! The main window opens where it was left: its place, size, monitor and whether it was
//! maximized (state.json, "window"). All in physical pixels of the whole desktop, so monitors
//! at different scales do not mix.
//!
//! Its monitor gone (turned off, unplugged): the primary one instead, and what was saved stays
//! until the user moves the window, so it goes back once that monitor is on again. Windows' own
//! moves (a monitor turned off, a game changing the resolution) are not taken for the user's.

use backseat_core as core;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The size of the first start (logical px of what is inside the window).
const FIRST_SIZE: (i32, i32) = (1280, 800);
/// So much of the title bar (px) must be on some monitor to take the window by.
const GRIP: i32 = 100;
/// How long after a change of the monitors the window's moves are Windows' own (seconds).
const SETTLE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Rect {
    fn overlap(&self, o: &Rect) -> (i32, i32) {
        ((self.x + self.w).min(o.x + o.w) - self.x.max(o.x), (self.y + self.h).min(o.y + o.h) - self.y.max(o.y))
    }
    /// Moved, and made smaller where it must be, to lie inside `o`.
    fn inside(&self, o: &Rect) -> Rect {
        let (w, h) = (self.w.min(o.w), self.h.min(o.h));
        Rect { x: self.x.clamp(o.x, o.x + o.w - w), y: self.y.clamp(o.y, o.y + o.h - h), w, h }
    }
    fn centered(w: i32, h: i32, o: &Rect) -> Rect {
        Rect { x: o.x + (o.w - w) / 2, y: o.y + (o.h - h) / 2, w, h }.inside(o)
    }
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Rect {
        Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
    }
}

#[derive(Clone, Debug)]
struct Monitor {
    name: String,
    whole: Rect,
    /// Without the taskbar.
    work: Rect,
    dpi: i32,
    primary: bool,
}

impl Monitor {
    fn same(&self, o: &Monitor) -> bool {
        self.name == o.name && self.whole == o.whole && self.dpi == o.dpi
    }
}

fn same_monitors(a: &[Monitor], b: &[Monitor]) -> bool {
    a.len() == b.len() && a.iter().all(|m| b.iter().any(|x| m.same(x)))
}

/// Where the window is; of a maximized one, where it goes when no longer maximized.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    rect: Rect,
    maximized: bool,
    monitor: String,
    on: Rect,
    dpi: i32,
}

impl Place {
    fn to_json(&self) -> serde_json::Value {
        let r = |r: &Rect| json!([r.x, r.y, r.w, r.h]);
        json!({ "rect": r(&self.rect), "maximized": self.maximized, "monitor": self.monitor, "on": r(&self.on), "dpi": self.dpi })
    }

    fn from_json(v: &serde_json::Value) -> Option<Place> {
        let rect = |k: &str| {
            let n: Vec<i32> = v.get(k)?.as_array()?.iter().filter_map(|x| x.as_i64()?.try_into().ok()).collect();
            // Beyond what a desktop can be: not ours, and sums of it would not fit.
            let [x, y, w, h] = n[..] else { return None };
            (x.abs() < 100_000 && y.abs() < 100_000 && (100..100_000).contains(&w) && (100..100_000).contains(&h)).then_some(Rect { x, y, w, h })
        };
        let dpi = v.get("dpi")?.as_i64().filter(|d| (48..=960).contains(d))? as i32;
        Some(Place { rect: rect("rect")?, maximized: v.get("maximized")?.as_bool()?, monitor: v.get("monitor")?.as_str()?.into(), on: rect("on")?, dpi })
    }

    /// Where to open on the monitors there are now; None without any.
    fn fit(&self, monitors: &[Monitor]) -> Option<Rect> {
        // Windows may number the monitors anew: the one in the same spot first.
        let same_spot = |m: &&Monitor| m.whole == self.on && m.dpi == self.dpi;
        if let Some(m) = monitors.iter().find(|m| same_spot(m) && m.name == self.monitor).or_else(|| monitors.iter().find(same_spot)) {
            // As it was, also partly off the screen, if it can still be taken by its title.
            let title = Rect { h: self.dpi / 3, ..self.rect };
            let reachable = monitors.iter().any(|m| {
                let (w, h) = title.overlap(&m.work);
                w >= GRIP && h >= title.h / 2
            });
            return Some(if reachable { self.rect } else { self.rect.inside(&m.work) });
        }
        let scaled = |v: i32, m: &Monitor| (v as i64 * m.dpi as i64 / self.dpi as i64) as i32;
        // The same one, at another resolution, scale or spot.
        if let Some(m) = monitors.iter().find(|m| m.name == self.monitor) {
            let r = Rect { x: m.whole.x + scaled(self.rect.x - self.on.x, m), y: m.whole.y + scaled(self.rect.y - self.on.y, m), w: scaled(self.rect.w, m), h: scaled(self.rect.h, m) };
            return Some(r.inside(&m.work));
        }
        let m = primary(monitors)?;
        Some(Rect::centered(scaled(self.rect.w, m), scaled(self.rect.h, m), &m.work))
    }
}

fn primary(monitors: &[Monitor]) -> Option<&Monitor> {
    monitors.iter().find(|m| m.primary).or(monitors.first())
}

/// Tells the user's moves of the window from Windows' own.
struct Keeper {
    monitors: Vec<Monitor>,
    /// Saved, or where the window opened or Windows put it.
    kept: Place,
    seen: Place,
    settle: u8,
}

impl Keeper {
    fn new(monitors: Vec<Monitor>, at: Place) -> Keeper {
        Keeper { monitors, kept: at.clone(), seen: at, settle: 0 }
    }

    /// Once a second, and with `last` as the window goes: the place to save, if any.
    fn look(&mut self, monitors: Vec<Monitor>, now: Place, last: bool) -> Option<Place> {
        if !same_monitors(&self.monitors, &monitors) {
            self.monitors = monitors;
            self.settle = SETTLE;
        }
        if self.settle > 0 {
            self.settle -= 1;
            self.kept = now.clone();
            self.seen = now;
            return None;
        }
        // Not while it is being dragged.
        let still = self.seen == now;
        self.seen = now.clone();
        if (!still && !last) || self.kept == now {
            return None;
        }
        self.kept = now.clone();
        Some(now)
    }
}

static KEEPER: Mutex<Option<Keeper>> = Mutex::new(None);

/// STREAMER_APP_TEST_SIZE "WxH": the window opens at that size (tests of narrow windows), and
/// its place is neither read nor saved.
fn test_size() -> Option<(i32, i32)> {
    let v = std::env::var("STREAMER_APP_TEST_SIZE").ok()?;
    let (w, h) = v.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// The window's first showing, where it was left. Only now, not when it is made: started with
/// Windows it can stay in the tray for hours, and the monitors change meanwhile.
/// Not from inside a GPUI update: the window's messages come at once and need one of their own.
pub fn first_show(h: HWND) {
    let mons = monitors();
    let test = test_size();
    let saved = core::state_load().get("window").and_then(Place::from_json).filter(|_| test.is_none());
    let (rect, maximized) = match saved.as_ref().and_then(|p| Some((p.fit(&mons)?, p.maximized))) {
        Some(p) => p,
        None => {
            let Some(m) = primary(&mons) else {
                let _ = unsafe { ShowWindow(h, SW_SHOWNORMAL) };
                return;
            };
            let (w, hh) = test.unwrap_or(FIRST_SIZE);
            let mut r = RECT { left: 0, top: 0, right: w * m.dpi / 96, bottom: hh * m.dpi / 96 };
            let _ = unsafe { AdjustWindowRectExForDpi(&mut r, WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32), false, WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32), m.dpi as u32) };
            let r = Rect::from(r);
            (Rect::centered(r.w, r.h, &m.work), false)
        }
    };
    let show = if maximized { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL };
    // First hidden: on a monitor of another scale GPUI resizes the window as it gets there.
    put(h, rect, SW_HIDE);
    put(h, rect, show);
    if read(h).is_some_and(|p| p.rect != rect) {
        put(h, rect, show);
    }
    let at = read(h);
    eprintln!("window: opened at {},{} {}x{}{} ({})", rect.x, rect.y, rect.w, rect.h, if maximized { " maximized" } else { "" }, if saved.is_some() { "saved" } else { "first" });
    if let (Some(at), None) = (at, test) {
        *KEEPER.lock().unwrap() = Some(Keeper::new(mons, at));
    }
}

/// Saves the window's place if the user changed it (`last`: the window goes off the screen).
pub fn keep(h: HWND, last: bool) {
    let mut keeper = KEEPER.lock().unwrap();
    let Some(k) = keeper.as_mut() else { return };
    let Some(now) = read(h) else { return };
    if let Some(p) = k.look(monitors(), now, last) {
        let saved = core::state_update(|s| {
            s.insert("window".into(), p.to_json());
        });
        eprintln!("window: place saved {:?}{}", p.rect, saved.err().map(|e| format!(" failed: {e}")).unwrap_or_default());
    }
}

/// A window placement counts from the corner of the monitor's work area, a window's rectangle
/// from the monitor's: how far apart they are (a taskbar at the top or left).
fn work_offset(r: &Rect) -> (i32, i32) {
    let rc = RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h };
    monitor(unsafe { MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST) }).map_or((0, 0), |m| (m.work.x - m.whole.x, m.work.y - m.whole.y))
}

/// A placement, not `ShowWindow`: the first of those obeys the shortcut that started the app.
fn put(h: HWND, r: Rect, show: SHOW_WINDOW_CMD) {
    let (dx, dy) = work_offset(&r);
    let rc = RECT { left: r.x - dx, top: r.y - dy, right: r.x - dx + r.w, bottom: r.y - dy + r.h };
    let p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, showCmd: show.0 as u32, rcNormalPosition: rc, ..Default::default() };
    if let Err(e) = unsafe { SetWindowPlacement(h, &p) } {
        eprintln!("window: not placed: {e}");
    }
}

/// None while there is nothing to keep: hidden, minimized or full screen (there the way back is
/// a button that a new start does not show).
fn read(h: HWND) -> Option<Place> {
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
        Some(Place { rect, maximized, monitor: m.name, on: m.whole, dpi: m.dpi })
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

fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, all: LPARAM) -> windows::core::BOOL {
        let all = unsafe { &mut *(all.0 as *mut Vec<Monitor>) };
        all.extend(monitor(m));
        true.into()
    }
    let mut all: Vec<Monitor> = vec![];
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut all as *mut _ as isize)) };
    all
}

/// The main window's, once a second.
pub fn tick() {
    if crate::MAIN_HWND.load(Ordering::SeqCst) != 0 {
        keep(crate::hwnd(), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(n: u32, x: i32, y: i32, w: i32, h: i32, dpi: i32) -> Monitor {
        let whole = Rect { x, y, w, h };
        Monitor { name: format!(r"\\.\DISPLAY{n}"), whole, work: Rect { h: h - dpi / 2, ..whole }, dpi, primary: n == 1 }
    }
    fn three() -> Vec<Monitor> {
        vec![mon(1, 0, 0, 2560, 1440, 96), mon(2, 2560, 0, 1920, 1080, 96), mon(3, -3840, 0, 3840, 2160, 144)]
    }
    fn at(m: &Monitor, x: i32, y: i32, w: i32, h: i32) -> Place {
        Place { rect: Rect { x, y, w, h }, maximized: false, monitor: m.name.clone(), on: m.whole, dpi: m.dpi }
    }

    #[::core::prelude::v1::test]
    fn opens_where_it_was() {
        let m = three();
        for p in [at(&m[2], -3000, 200, 1500, 900), at(&m[1], 2700, 50, 1000, 700), at(&m[0], -7, 0, 1294, 1400)] {
            assert_eq!(p.fit(&m), Some(p.rect));
            assert_eq!(Place::from_json(&p.to_json()), Some(p));
        }
    }

    #[::core::prelude::v1::test]
    fn its_monitor_gone_opens_on_the_primary_one() {
        let m = three();
        let p = at(&m[2], -3000, 200, 1500, 900);
        // 1500x900 at 150% is 1000x600 at 100%, in the middle of what the taskbar leaves.
        assert_eq!(p.fit(&m[..2]), Some(Rect { x: 780, y: 396, w: 1000, h: 600 }));
        let big = at(&m[2], -3840, 0, 3840, 2100);
        let small = [mon(1, 0, 0, 1280, 720, 96)];
        assert_eq!(big.fit(&small), Some(small[0].work));
        assert_eq!(p.fit(&[]), None);
    }

    #[::core::prelude::v1::test]
    fn its_monitor_changed_keeps_it_there() {
        let m = three();
        let p = at(&m[1], 3560, 300, 900, 700);
        // Moved to the left of the primary one.
        assert_eq!(p.fit(&[m[0].clone(), mon(2, -1920, 0, 1920, 1080, 96)]), Some(Rect { x: -920, y: 300, w: 900, h: 700 }));
        // A smaller resolution: inside it whole.
        assert_eq!(p.fit(&[m[0].clone(), mon(2, 2560, 0, 1280, 720, 96)]), Some(Rect { x: 2940, y: 0, w: 900, h: 672 }));
        // Numbered anew by Windows, in the same spot.
        assert_eq!(p.fit(&[m[0].clone(), mon(5, 2560, 0, 1920, 1080, 96)]), Some(p.rect));
    }

    #[::core::prelude::v1::test]
    fn a_title_bar_out_of_reach_comes_back() {
        let m = [mon(1, 0, 0, 1920, 1080, 96)];
        assert_eq!(at(&m[0], 1800, 500, 900, 600).fit(&m), Some(Rect { x: 1800, y: 500, w: 900, h: 600 }));
        assert_eq!(at(&m[0], 1880, 500, 900, 600).fit(&m), Some(Rect { x: 1020, y: 432, w: 900, h: 600 }));
        assert_eq!(at(&m[0], 100, -300, 900, 800).fit(&m), Some(Rect { x: 100, y: 0, w: 900, h: 800 }));
    }

    #[::core::prelude::v1::test]
    fn saves_the_users_moves_only() {
        let m = three();
        let (a, b, c) = (at(&m[2], -3000, 200, 1500, 900), at(&m[0], 100, 100, 1000, 600), at(&m[0], 300, 100, 1000, 600));
        let mut k = Keeper::new(m.clone(), a.clone());
        assert_eq!(k.look(m.clone(), a.clone(), false), None);
        // Dragged: saved once it stands still, and once.
        assert_eq!(k.look(m.clone(), b.clone(), false), None);
        assert_eq!(k.look(m.clone(), b.clone(), false), Some(b.clone()));
        assert_eq!(k.look(m.clone(), b.clone(), false), None);
        // Closed right after a move, and right after only maximizing.
        assert_eq!(k.look(m.clone(), c.clone(), true), Some(c.clone()));
        let max = Place { maximized: true, ..c };
        assert_eq!(k.look(m.clone(), max.clone(), true), Some(max));

        // The third monitor off: Windows moves the window, a little later; that is not saved.
        let mut k = Keeper::new(m.clone(), a.clone());
        let two = m[..2].to_vec();
        assert_eq!(k.look(two.clone(), a.clone(), false), None);
        for _ in 0..6 {
            assert_eq!(k.look(two.clone(), b.clone(), false), None);
        }
        assert_eq!(k.look(two.clone(), b.clone(), true), None);
        // The user moves it there: saved.
        let d = at(&m[0], 500, 100, 1000, 600);
        assert_eq!(k.look(two.clone(), d.clone(), false), None);
        assert_eq!(k.look(two, d.clone(), false), Some(d));
    }

    #[::core::prelude::v1::test]
    fn a_broken_saved_place_is_none() {
        let good = at(&three()[0], 0, 0, 900, 600).to_json();
        for (key, bad) in [("rect", json!([0, 0, 900])), ("rect", json!([0, 0, 5, 5])), ("rect", json!([i64::MAX, 0, 900, 600])), ("dpi", json!(0)), ("on", json!(null)), ("monitor", json!(3))] {
            let mut v = good.clone();
            v[key] = bad;
            assert_eq!(Place::from_json(&v), None, "{key}");
        }
    }
}
