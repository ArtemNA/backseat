//! Backseat: when a window wants frames. Upstream invalidates every window on every vsync, also
//! when nothing in it changes and when it is minimized or in the tray. GPUI itself can already
//! say when it needs a frame (`PlatformWindow::schedule_frame`, `frame_waker`), as it does on
//! macOS and Wayland; this is the Windows side of it. std only.

use std::{
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How long a window drawn frame after frame (an animation, scrolling) gets every vsync, asked or
/// not: a draw longer than a frame is then followed by the next one at once, as upstream.
const STEADY: Duration = Duration::from_millis(50);
/// Every window is looked at this often with nothing asked: a lost graphics device, a window that
/// came back from another virtual desktop, a request that was missed.
pub(crate) const IDLE: Duration = Duration::from_secs(1);

/// Wakes the vsync thread, which sleeps while no window wants a frame.
pub(crate) struct FrameBell {
    rung: Mutex<u64>,
    changed: Condvar,
}

/// One for the process: there is one platform, and its vsync thread can be replaced.
pub(crate) static BELL: FrameBell = FrameBell::new();

impl FrameBell {
    pub(crate) const fn new() -> Self {
        Self { rung: Mutex::new(0), changed: Condvar::new() }
    }

    pub(crate) fn ring(&self) {
        *self.rung.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.changed.notify_all();
    }

    /// Read before looking at what the windows want, so that no ring after it is missed.
    pub(crate) fn rung(&self) -> u64 {
        *self.rung.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sleeps until a ring after `seen`; false when `longest` passed without one.
    pub(crate) fn wait(&self, seen: u64, longest: Duration) -> bool {
        let rung = self.rung.lock().unwrap_or_else(|e| e.into_inner());
        let (rung, _) = self
            .changed
            .wait_timeout_while(rung, longest, |rung| *rung == seen)
            .unwrap_or_else(|e| e.into_inner());
        *rung != seen
    }
}

/// What one window wants.
#[derive(Default)]
pub(crate) struct FrameDemand {
    wanted: AtomicBool,
    times: Mutex<Times>,
}

#[derive(Default)]
struct Times {
    /// The last draw that was asked for.
    drawn: Option<Instant>,
    /// Every vsync until then.
    until: Option<Instant>,
}

impl FrameDemand {
    /// The window wants a frame, until one is drawn.
    pub(crate) fn want(&self) {
        self.wanted.store(true, Ordering::Release);
    }

    /// Every vsync for this long.
    pub(crate) fn hold(&self, now: Instant, long: Duration) {
        let mut times = self.times.lock().unwrap_or_else(|e| e.into_inner());
        times.until = times.until.max(Some(now + long));
    }

    /// A draw begins. What is asked from here on is for the next one.
    pub(crate) fn drawing(&self, now: Instant) {
        if !self.wanted.swap(false, Ordering::AcqRel) {
            return;
        }
        let last = self.times.lock().unwrap_or_else(|e| e.into_inner()).drawn.replace(now);
        if last.is_some_and(|last| now.duration_since(last) < STEADY) {
            self.hold(now, STEADY);
        }
    }

    pub(crate) fn wants(&self, now: Instant) -> bool {
        self.wanted.load(Ordering::Acquire)
            || self.times.lock().unwrap_or_else(|e| e.into_inner()).until.is_some_and(|until| now < until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_window_wants_nothing() {
        let window = FrameDemand::default();
        let t = Instant::now();
        assert!(!window.wants(t));
        window.want();
        assert!(window.wants(t) && window.wants(t + IDLE), "kept until it is drawn");
        window.drawing(t);
        assert!(!window.wants(t), "one change, one frame");
        // Paints nobody asked for (the system's own) keep nothing going.
        window.drawing(t + Duration::from_millis(5));
        assert!(!window.wants(t + Duration::from_millis(5)));
    }

    #[test]
    fn a_request_while_drawing_is_for_the_next_frame() {
        let window = FrameDemand::default();
        let t = Instant::now();
        window.want();
        window.drawing(t);
        window.want();
        assert!(window.wants(t + IDLE));
    }

    #[test]
    fn frame_after_frame_gets_every_vsync_and_then_rests() {
        let window = FrameDemand::default();
        let t = Instant::now();
        let second = t + Duration::from_millis(6);
        for now in [t, second] {
            window.want();
            window.drawing(now);
        }
        assert!(window.wants(second + STEADY / 2));
        assert!(!window.wants(second + STEADY));
    }

    #[test]
    fn the_bell_wakes_and_no_ring_is_missed() {
        let bell = FrameBell::new();
        let seen = bell.rung();
        assert!(!bell.wait(seen, Duration::from_millis(20)), "nobody rang");
        // Rung between the look and the sleep.
        bell.ring();
        assert!(bell.wait(seen, Duration::ZERO));
        let seen = bell.rung();
        std::thread::scope(|s| {
            s.spawn(|| bell.ring());
            assert!(bell.wait(seen, Duration::from_secs(20)));
        });
    }
}
