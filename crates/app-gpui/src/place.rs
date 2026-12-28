//! The main window opens where it was left: its place, size, monitor and whether it was
//! maximized (state.json, "window"). All in physical pixels of the whole desktop, so monitors
//! at different scales do not mix.
//!
//! Its monitor gone (turned off, unplugged): the primary one instead, and what was saved stays
//! until the user moves the window, so it goes back once that monitor is on again. Windows' own
//! moves (a monitor turned off, a game changing the resolution) are not taken for the user's.

use crate::system::screens::{self, monitors, put, Monitor, Rect, Show};
use crate::system::window;
use backseat_core as core;
use serde_json::json;
use std::sync::Mutex;

/// The size of the first start (logical px of what is inside the window).
const FIRST_SIZE: (i32, i32) = (1280, 800);
/// So much of the title bar (px) must be on some monitor to take the window by.
const GRIP: i32 = 100;
/// How long after a change of the monitors the window's moves are Windows' own (seconds).
const SETTLE: u8 = 3;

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
    ///
    /// Windows maximizes a window on the monitor its normal place is on. That of a window
    /// dragged to the top of another monitor stays on the one it came from, so it is moved over.
    fn fit(&self, monitors: &[Monitor]) -> Option<Rect> {
        let (r, on) = self.normal(monitors)?;
        let area = |m: &Monitor| {
            let (w, h) = r.overlap(&m.whole);
            w.max(0) as i64 * h.max(0) as i64
        };
        let elsewhere = area(on) == 0 || monitors.iter().any(|m| area(m) > area(on));
        Some(if self.maximized && elsewhere { Rect::centered(r.w, r.h, &on.work) } else { r })
    }

    /// Its place when not maximized, and the monitor it opens on.
    fn normal<'a>(&self, monitors: &'a [Monitor]) -> Option<(Rect, &'a Monitor)> {
        // Windows may number the monitors anew: the one in the same spot first.
        let same_spot = |m: &&Monitor| m.whole == self.on && m.dpi == self.dpi;
        if let Some(m) = monitors.iter().find(|m| same_spot(m) && m.name == self.monitor).or_else(|| monitors.iter().find(same_spot)) {
            // As it was, also partly off the screen, if it can still be taken by its title.
            let title = Rect { h: self.dpi / 3, ..self.rect };
            let reachable = monitors.iter().any(|m| {
                let (w, h) = title.overlap(&m.work);
                w >= GRIP && h >= title.h / 2
            });
            return Some((if reachable { self.rect } else { self.rect.inside(&m.work) }, m));
        }
        let scaled = |v: i32, m: &Monitor| (v as i64 * m.dpi as i64 / self.dpi as i64) as i32;
        // The same one, at another resolution, scale or spot.
        if let Some(m) = monitors.iter().find(|m| m.name == self.monitor) {
            let r = Rect { x: m.whole.x + scaled(self.rect.x - self.on.x, m), y: m.whole.y + scaled(self.rect.y - self.on.y, m), w: scaled(self.rect.w, m), h: scaled(self.rect.h, m) };
            return Some((r.inside(&m.work), m));
        }
        let m = primary(monitors)?;
        Some((Rect::centered(scaled(self.rect.w, m), scaled(self.rect.h, m), &m.work), m))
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
    /// The user moved it by hand and that is not saved yet.
    by_hand: bool,
}

impl Keeper {
    fn new(monitors: Vec<Monitor>, at: Place) -> Keeper {
        Keeper { monitors, kept: at.clone(), seen: at, settle: 0, by_hand: false }
    }

    /// Once a second, and with `last` as the window goes: the place to save, if any.
    /// `by_hand`: the user dragged it since the last look. That counts also while the monitors
    /// change: right after a start of the PC they do, and the window is dragged at once.
    fn look(&mut self, monitors: Vec<Monitor>, now: Place, by_hand: bool, last: bool) -> Option<Place> {
        self.by_hand |= by_hand;
        if !same_monitors(&self.monitors, &monitors) {
            eprintln!("window: monitors changed, {} before, {} now", self.monitors.len(), monitors.len());
            self.monitors = monitors;
            self.settle = SETTLE;
        }
        // Not while it is being dragged.
        let still = self.seen == now || last;
        self.seen = now.clone();
        if self.settle > 0 {
            self.settle -= 1;
            if !self.by_hand {
                if self.kept != now {
                    eprintln!("window: moved by Windows to {:?}, not saved", now.rect);
                }
                self.kept = now;
                return None;
            }
        }
        if !still {
            return None;
        }
        self.by_hand = false;
        if self.kept == now {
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
pub fn first_show(h: isize) {
    let mons = monitors();
    let test = test_size();
    let saved = core::state_load().get("window").and_then(Place::from_json).filter(|_| test.is_none());
    let (rect, maximized) = match saved.as_ref().and_then(|p| Some((p.fit(&mons)?, p.maximized))) {
        Some(p) => p,
        None => {
            let Some(m) = primary(&mons) else {
                screens::show_normal(h);
                return;
            };
            let (w, hh) = test.unwrap_or(FIRST_SIZE);
            let r = screens::with_frame(h, w * m.dpi / 96, hh * m.dpi / 96, m.dpi);
            (Rect::centered(r.w, r.h, &m.work), false)
        }
    };
    let show = if maximized { Show::Maximized } else { Show::Normal };
    // First hidden: on a monitor of another scale GPUI resizes the window as it gets there.
    put(h, rect, Show::Hidden);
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
pub fn keep(h: isize, last: bool) {
    let mut keeper = KEEPER.lock().unwrap();
    let Some(k) = keeper.as_mut() else { return };
    let Some(now) = read(h) else { return };
    if let Some(p) = k.look(monitors(), now, window::dragged(), last) {
        core::state_update(|s| {
            s.insert("window".into(), p.to_json());
        });
        eprintln!("window: place saved {:?}{} on {}", p.rect, if p.maximized { " maximized" } else { "" }, p.monitor);
    }
}

/// None while there is nothing to keep (`screens::spot`).
fn read(h: isize) -> Option<Place> {
    let s = screens::spot(h)?;
    Some(Place { rect: s.rect, maximized: s.maximized, monitor: s.monitor.name, on: s.monitor.whole, dpi: s.monitor.dpi })
}

/// The main window's, once a second.
pub fn tick() {
    if window::main() != 0 {
        keep(window::main(), false);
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

    /// Dragged from the first monitor to the top of another: its normal place is still on the first.
    #[::core::prelude::v1::test]
    fn maximized_opens_on_the_monitor_it_was_maximized_on() {
        let m = three();
        let rect = Rect { x: 1072, y: 300, w: 1296, h: 839 };
        let p = |on: &Monitor, rect| Place { rect, maximized: true, monitor: on.name.clone(), on: on.whole, dpi: on.dpi };
        assert_eq!(p(&m[1], rect).fit(&m), Some(Rect { x: 2872, y: 96, w: 1296, h: 839 }));
        assert_eq!(p(&m[2], rect).fit(&m), Some(Rect { x: -2568, y: 624, w: 1296, h: 839 }));
        // On the same one, also partly on the next: as it was.
        assert_eq!(p(&m[0], rect).fit(&m), Some(rect));
        let over = Rect { x: 1700, ..rect };
        assert_eq!(p(&m[0], over).fit(&m), Some(over));
        // Not maximized: where it was.
        assert_eq!(Place { maximized: false, ..p(&m[1], rect) }.fit(&m), Some(rect));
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
        assert_eq!(k.look(m.clone(), a.clone(), false, false), None);
        // Dragged: saved once it stands still, and once.
        assert_eq!(k.look(m.clone(), b.clone(), false, false), None);
        assert_eq!(k.look(m.clone(), b.clone(), false, false), Some(b.clone()));
        assert_eq!(k.look(m.clone(), b.clone(), false, false), None);
        // Closed right after a move, and right after only maximizing.
        assert_eq!(k.look(m.clone(), c.clone(), false, true), Some(c.clone()));
        let max = Place { maximized: true, ..c };
        assert_eq!(k.look(m.clone(), max.clone(), false, true), Some(max));

        // The third monitor off: Windows moves the window, a little later; that is not saved.
        let mut k = Keeper::new(m.clone(), a.clone());
        let two = m[..2].to_vec();
        assert_eq!(k.look(two.clone(), a.clone(), false, false), None);
        for _ in 0..6 {
            assert_eq!(k.look(two.clone(), b.clone(), false, false), None);
        }
        assert_eq!(k.look(two.clone(), b.clone(), false, true), None);
        // The user moves it there: saved.
        let d = at(&m[0], 500, 100, 1000, 600);
        assert_eq!(k.look(two.clone(), d.clone(), false, false), None);
        assert_eq!(k.look(two, d.clone(), false, false), Some(d));
    }

    /// The PC starts, the monitors come up one by one, the window is dragged at once.
    #[::core::prelude::v1::test]
    fn dragged_while_the_monitors_change_is_saved() {
        let m = three();
        let (a, b, c) = (at(&m[0], 1072, 300, 1296, 839), at(&m[1], 2700, 50, 1000, 700), at(&m[1], 2900, 50, 1000, 700));
        let mut k = Keeper::new(m[..1].to_vec(), a.clone());
        assert_eq!(k.look(m[..2].to_vec(), a.clone(), false, false), None);
        assert_eq!(k.look(m[..2].to_vec(), b.clone(), true, false), None);
        // The third one comes up before it was seen standing still.
        assert_eq!(k.look(m.clone(), b.clone(), false, false), Some(b.clone()));
        assert_eq!(k.look(m.clone(), b.clone(), false, false), None);
        // Then Windows moves it: not saved.
        assert_eq!(k.look(m.clone(), c.clone(), false, false), None);
        assert_eq!(k.look(m.clone(), c, false, false), None);
        // A click on the title bar moves nothing, and stands for no later move.
        let mut k = Keeper::new(m.clone(), a.clone());
        assert_eq!(k.look(m.clone(), a.clone(), true, false), None);
        assert_eq!(k.look(m[..2].to_vec(), b.clone(), false, false), None);
        assert_eq!(k.look(m[..2].to_vec(), b, false, false), None);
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
