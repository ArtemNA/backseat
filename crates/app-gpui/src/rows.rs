//! The chat's messages as GPUI's own list, one row each: only those on screen are drawn, and
//! every row is measured, so the scrollbar is right. Laid from the bottom: a short conversation
//! sits by the message box, and a list left at its end stays there while what is above or in it
//! grows (a link's preview, a picture loaded late), until scrolled up.
//!
//! Before, every message shown (up to 300) was laid out and drawn again at each draw of the
//! window.

use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

/// Draws the row of a message, by its index.
pub type Row = Rc<dyn Fn(usize, &mut Window, &mut App) -> AnyElement>;

/// A stretch of messages: the first and the last.
type Held = Rc<Cell<Option<(usize, usize)>>>;

pub struct Rows {
    list: ListState,
    /// The rows drawn in this frame and where, for `held`.
    drawn: Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>,
    /// The first and the last message with selected text, as the last frame had them: drawn
    /// also when scrolled out of sight (`hold`).
    held: Held,
    /// The messages by the last left press: a click there and Shift with a click elsewhere
    /// select all between, also when the first is out of sight by then.
    pressed: Held,
    /// Opened at a message (the "new" line): not kept at the end, also when that message and all
    /// after it fit on the screen (review 2026-12-02).
    stay: bool,
    /// The height of a line of text here, as last drawn (`wheel`).
    line: Rc<Cell<Pixels>>,
    /// Told where to be since the last draw: laid out there only after the next one.
    placed: bool,
}

impl Rows {
    pub fn new() -> Self {
        // (What is drawn beyond the screen matters little: every row is measured anyway.)
        Self { list: ListState::new(0, ListAlignment::Bottom, px(200.)).measure_all(), drawn: Rc::default(), held: Rc::default(), pressed: Rc::default(), stay: false, line: Rc::new(Cell::new(px(20.))), placed: false }
    }

    /// How far it is scrolled, and how far it can be.
    pub fn scrolled(&self) -> (Pixels, Pixels) {
        (-self.list.scroll_px_offset_for_scrollbar().y, self.list.max_offset_for_scrollbar().y)
    }

    pub fn to_end(&mut self) {
        (self.stay, self.placed) = (false, true);
        self.list.scroll_to_end();
    }

    pub fn to_top(&mut self) {
        (self.stay, self.placed) = (false, true);
        self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
    }

    /// The message `ix` at the top, and the list kept there.
    pub fn open_at(&mut self, ix: usize) {
        (self.stay, self.placed) = (true, true);
        self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.) });
    }

    /// The rows are those of the messages `new` now (`old`: what they were, by id), each message
    /// still there keeping its row, so what is on screen stays in place. All are measured again:
    /// what is in them may have changed too.
    pub fn change(&mut self, old: &[&str], new: &[&str]) {
        if self.list.item_count() != old.len() {
            self.list.reset(new.len());
        } else {
            for (gone, come) in changes(old, new) {
                self.list.splice(gone, come);
            }
        }
        self.measure(0..new.len());
        let now = |i: usize| old.get(i).and_then(|o| new.iter().position(|n| n == o));
        for h in [&self.held, &self.pressed] {
            h.set(h.get().and_then(|(a, b)| Some((now(a)?, now(b)?))));
        }
    }

    /// What is in these rows changed: their heights are read again.
    pub fn measure(&self, rows: Range<usize>) {
        self.list.remeasure_items(rows);
    }

    /// Left at the end, the list keeps to it: this holds it where it is instead. False while all
    /// fits on the screen (there is no place to hold yet: again at the next draw).
    fn stay_here(&self) -> bool {
        let (h, max) = (self.list.viewport_bounds().size.height, self.scrolled().1);
        if max <= px(0.) {
            self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
            return false;
        }
        if self.list.logical_scroll_top().item_ix >= self.list.item_count() {
            // (Half a pixel short of the end: exactly at it, it would count as left there.)
            self.list.scroll_by(-(h + px(0.5)));
        }
        true
    }

    /// The list of `count` rows, with its scrollbar.
    /// STREAMER_DEBUG_NO_FOLLOW: never kept at the end (the spoiled variant).
    pub fn draw(&mut self, count: usize, row: Row) -> Div {
        // (Emptied elsewhere.)
        if self.list.item_count() != count {
            self.list.reset(count);
            self.held.set(None);
            self.pressed.set(None);
        }
        if !std::mem::take(&mut self.placed) {
            if self.stay {
                self.stay = !self.stay_here();
            } else if std::env::var_os("STREAMER_DEBUG_NO_FOLLOW").is_some() {
                self.stay_here();
            }
        }
        self.drawn.borrow_mut().clear();
        crate::seltext::new_frame();
        let (drawn, r) = (self.drawn.clone(), row.clone());
        let rows = list(self.list.clone(), move |ix, window, cx| {
            let drawn = drawn.clone();
            // (Where it is drawn: a row only measured has no place.)
            let place = canvas(move |at, _, _| drawn.borrow_mut().push((ix, at)), |_, _, _, _| {}).absolute().inset_0();
            div().relative().w_full().child(r(ix, window, cx)).child(place).into_any_element()
        });
        crate::scroll_y(rows, &self.list).on_scroll(self.wheel()).child(self.hold(row))
    }

    /// The wheel moves the list by 20 px a line; every other scrolled area here goes by the text's
    /// line height, and sideways (Shift) moves it too. What is missing to that is added after
    /// the list's own (several turns between two draws count from the same place, as in it).
    fn wheel(&self) -> impl Fn(&ScrollEvent, &mut Window, &mut App) + 'static {
        let (list, line, turned) = (self.list.clone(), self.line.clone(), Cell::new(px(0.)));
        move |e, window, _| {
            let d = e.delta.pixel_delta(line.get());
            let asked = if d.y == px(0.) {
                d.x
            } else if d.x.abs() > d.y.abs() {
                px(0.)
            } else {
                d.y
            };
            turned.set(turned.get() + asked - e.delta.pixel_delta(px(20.)).y);
            if turned.get() != px(0.) {
                list.scroll_by(-turned.get());
                window.refresh();
            }
        }
    }

    /// The messages with selected text that are scrolled out of sight, drawn where they are,
    /// above or below what is shown (clipped: nothing of them is seen). The list draws only what
    /// is on screen, and a text not drawn leaves the window's selection: a drag past one screen
    /// lost what it began with, and Ctrl+C all that was out of sight. Nothing selected: nothing.
    /// STREAMER_DEBUG_CHAT_NO_HOLD: never (the spoiled variant).
    fn hold(&self, row: Row) -> impl IntoElement {
        let (drawn, held, pressed) = (self.drawn.clone(), self.held.clone(), self.pressed.clone());
        let line = self.line.clone();
        let (drawn_, held_, pressed_) = (drawn.clone(), held.clone(), pressed.clone());
        canvas(
            move |area, window, cx| {
                let mut blocks = vec![];
                let on = std::env::var_os("STREAMER_DEBUG_CHAT_NO_HOLD").is_none();
                let ends = {
                    let d = drawn.borrow();
                    d.iter().min_by_key(|r| r.0).copied().zip(d.iter().max_by_key(|r| r.0).copied())
                };
                let Some(((first, top), (last, bottom))) = ends.filter(|_| on) else { return blocks };
                let was = held.get();
                if let Some((a, b)) = was {
                    for (rows, above) in [(a..(b + 1).min(first), true), (a.max(last + 1)..b + 1, false)] {
                        if rows.is_empty() {
                            continue;
                        }
                        let rows: Vec<AnyElement> = rows.map(|ix| row(ix, window, cx)).collect();
                        let mut block = div().w(area.size.width).flex().flex_col().children(rows).into_any_element();
                        let h = block.layout_as_root(size(AvailableSpace::Definite(area.size.width), AvailableSpace::MinContent), window, cx).height;
                        let at = point(area.left(), if above { top.top() - h } else { bottom.bottom() });
                        window.with_content_mask(Some(ContentMask { bounds: area }), |window| block.prepaint_at(at, window, cx));
                        blocks.push(block);
                    }
                }
                let now = crate::seltext::selected_rows().or(pressed.get());
                held.set(now);
                // More is selected than was drawn (Shift and a click far from where it began):
                // the rest is drawn in the next frame.
                let seen = |ix: usize| (first..=last).contains(&ix) || was.is_some_and(|(a, b)| (a..=b).contains(&ix));
                if now.is_some_and(|(a, b)| !(a..=b).all(seen)) {
                    window.request_animation_frame();
                }
                blocks
            },
            move |area, blocks, window, cx| {
                line.set(window.line_height());
                window.on_mouse_event(move |e: &MouseDownEvent, phase, _, _| {
                    if phase != DispatchPhase::Capture || e.button != MouseButton::Left || e.modifiers.shift || !area.contains(&e.position) {
                        return;
                    }
                    // (Beside the text, the selection begins at the text above.)
                    let row = drawn_.borrow().iter().find(|(_, at)| at.top() <= e.position.y && e.position.y < at.bottom()).map(|r| (r.0.saturating_sub(1), r.0));
                    pressed_.set(row);
                    held_.set(row);
                });
                window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
                    for mut b in blocks {
                        b.paint(window, cx);
                    }
                })
            },
        )
        .absolute()
        .inset_0()
    }
}

/// What turns a list of rows `old` (by id) into `new`: each range taken out, and how many rows
/// come in its place, one after another. The rows at the start of `old` that are gone (only so
/// many messages are shown) go by themselves, then the one stretch that differs.
fn changes(old: &[&str], new: &[&str]) -> Vec<(Range<usize>, usize)> {
    let mut out = vec![];
    let gone = new.first().and_then(|n| old.iter().position(|o| o == n)).unwrap_or(0);
    if gone > 0 {
        out.push((0..gone, 0));
    }
    let old = &old[gone..];
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    if head + tail < old.len() || head + tail < new.len() {
        out.push((head..old.len() - tail, new.len() - head - tail));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::changes;

    #[test]
    fn rows_keep_their_messages() {
        assert_eq!(changes(&[], &["a", "b"]), [(0..0, 2)]);
        assert_eq!(changes(&["a", "b"], &["a", "b"]), []);
        assert_eq!(changes(&["a"], &["a", "b"]), [(1..1, 1)]);
        // The oldest goes as a new one comes: the rest keep their rows.
        assert_eq!(changes(&["a", "b", "c"], &["b", "c", "d"]), [(0..1, 0), (2..2, 1)]);
        // Taken back, or one put between.
        assert_eq!(changes(&["a", "b", "c"], &["a", "c"]), [(1..2, 0)]);
        assert_eq!(changes(&["a", "c"], &["a", "b", "c"]), [(1..1, 1)]);
        // Another chat, or none.
        assert_eq!(changes(&["a", "b"], &["x"]), [(0..2, 1)]);
        assert_eq!(changes(&["a", "b"], &[]), [(0..2, 0)]);
        assert_eq!(changes(&["a", "a"], &["a"]), [(1..2, 0)]);
    }
}
