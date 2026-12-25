//! The bar of the chat's player: the library's slider over the milliseconds of the file. While
//! it is dragged it shows where the pointer is, not where the player is; the file goes there
//! once, when it is let go.

use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

pub struct Seek {
    slider: Entity<SliderState>,
    held: Rc<Cell<bool>>,
    _sub: Subscription,
}

impl Seek {
    /// `go`: to that millisecond.
    pub fn new(cx: &mut App, go: impl Fn(u64) + 'static) -> Self {
        let slider = cx.new(|_| SliderState::new());
        let held = Rc::new(Cell::new(false));
        let h = held.clone();
        let _sub = cx.subscribe(&slider, move |_, e, _| match e {
            SliderEvent::Change(_) => h.set(true),
            SliderEvent::Release(to) => {
                h.set(false);
                go(to.end() as u64);
            }
        });
        Self { slider, held, _sub }
    }

    /// The bar at `pos` of `dur`, and the position it shows.
    pub fn draw(&self, pos: u64, dur: u64, window: &mut Window, cx: &mut App) -> (Slider, u64) {
        let at = self.slider.update(cx, |s, cx| {
            if s.max_value() != dur as f32 {
                s.set_max(dur as f32, window, cx);
                // An arrow key's move: a second, less in a short sound.
                s.set_step(if dur < 60_000 { 100. } else { 1000. }, window, cx);
            }
            if !self.held.get() && s.value().end() != pos as f32 {
                s.set_value(pos as f32, window, cx);
            }
            s.value().end() as u64
        });
        (Slider::new(&self.slider).disabled(dur == 0), at)
    }
}
