//! The bar of the chat's player: the library's slider over the milliseconds of the file. While
//! it is dragged it shows where the pointer is, not where the player is; the file goes there
//! once, when it is let go. Until the player says it moved, the bar stays where it was put: the
//! player reports a few times a second, and arrow keys pressed faster than that would each
//! count from the same old place.

use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A player that never says so (the file cannot be sought in) has its own place shown again.
const ANSWER: Duration = Duration::from_secs(1);

pub struct Seek {
    slider: Entity<SliderState>,
    held: Rc<Cell<bool>>,
    /// Where the player said it is, last; and that when it was asked to go elsewhere, and when.
    said: Rc<Cell<u64>>,
    asked: Rc<Cell<Option<(u64, Instant)>>>,
    _sub: Subscription,
}

impl Seek {
    /// `go`: to that millisecond.
    pub fn new(cx: &mut App, go: impl Fn(u64) + 'static) -> Self {
        let slider = cx.new(|_| SliderState::new());
        let held = Rc::new(Cell::new(false));
        let (said, asked) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(None)));
        let (h, s, a) = (held.clone(), said.clone(), asked.clone());
        let _sub = cx.subscribe(&slider, move |_, e, _| match e {
            SliderEvent::Change(_) => h.set(true),
            SliderEvent::Release(to) => {
                h.set(false);
                a.set(Some((s.get(), Instant::now())));
                go(to.end() as u64);
            }
        });
        Self { slider, held, said, asked, _sub }
    }

    /// The bar at `pos` of `dur`, and the position it shows.
    pub fn draw(&self, pos: u64, dur: u64, window: &mut Window, cx: &mut App) -> (Slider, u64) {
        self.said.set(pos);
        if self.asked.get().is_some_and(|(was, when)| was != pos || when.elapsed() > ANSWER) {
            self.asked.set(None);
        }
        let ours = self.held.get() || self.asked.get().is_some();
        let at = self.slider.update(cx, |s, cx| {
            if s.max_value() != dur as f32 {
                s.set_max(dur as f32, window, cx);
                // An arrow key's move: a second, less in a short sound.
                s.set_step(if dur < 60_000 { 100. } else { 1000. }, window, cx);
            }
            if !ours && s.value().end() != pos as f32 {
                s.set_value(pos as f32, window, cx);
            }
            s.value().end() as u64
        });
        (Slider::new(&self.slider).disabled(dur == 0), at)
    }
}
