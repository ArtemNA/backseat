//! A chat paragraph that can be selected with the mouse and copied (Ctrl+C), with its styles
//! (bold, code, links...) and its clickable ranges (links, hidden spoilers).
//!
//! `gpui_base::SelectableText` with highlights and clicks: the window's one text selection
//! (`TextSelectionLayer`, in the `Root` that `gpui_kit::open_window` puts around the app; its
//! Ctrl+C copies what is selected). A press and release with nothing selected is a click on
//! the range under it; a drag selects. Before (InteractiveText) the chat's text could not be
//! selected at all (2026-12-04).

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::{TextSelection, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};
use gpui_kit::*;

type OnClick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// Tests only (STREAMER_APP_TEST_GPUI): the text and layout of each paragraph painted last,
/// so a test can find where on the window a piece of text is and drag over it.
fn recording() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STREAMER_APP_TEST_GPUI").is_some())
}

thread_local! {
    static PAINTED: std::cell::RefCell<Vec<(SharedString, TextLayout)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Tests only: the window points of the start and the end of `sub` in a paragraph painted
/// last (the middle of its line's height), if one holds it.
pub fn test_span(sub: &str) -> Option<(Point<Pixels>, Point<Pixels>)> {
    PAINTED.with(|p| {
        p.borrow().iter().rev().find_map(|(text, layout)| {
            let start = text.find(sub)?;
            let half = layout.line_height() / 2.0;
            let a = layout.position_for_index(start)?;
            let b = layout.position_for_index(start + sub.len())?;
            Some((point(a.x + px(1.0), a.y + half), point(b.x - px(1.0), b.y + half)))
        })
    })
}

pub struct ChatText {
    id: ElementId,
    text: SharedString,
    styled: StyledText,
    clicks: Vec<Range<usize>>,
    on_click: Option<OnClick>,
    color: Hsla,
    order: u64,
}

/// What this paragraph keeps between frames: its part in the window's selection, and a press
/// that began in it (`Some(range)`: on that clickable range).
#[derive(Clone)]
pub struct Kept {
    handle: TextSelectionHandle,
    press: Rc<std::cell::Cell<Option<Option<usize>>>>,
}

impl ChatText {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>, highlights: Vec<(Range<usize>, HighlightStyle)>, color: Hsla) -> Self {
        let text = text.into();
        Self { id: id.into(), styled: StyledText::new(text.clone()).with_highlights(highlights), text, clicks: vec![], on_click: None, color, order: 0 }
    }

    /// Its place among the window's selectable texts (a selection from one to another takes
    /// in those between): the chat's message index × 1000 + block. Without it every paragraph
    /// had the same place and a drag over two messages took the wrong halves (review
    /// 2026-12-04).
    /// STREAMER_DEBUG_TEXT_ONE_ORDER: all in one place, as at first (the spoiled variant).
    pub fn order(mut self, order: u64) -> Self {
        static ONE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        self.order = if *ONE.get_or_init(|| std::env::var_os("STREAMER_DEBUG_TEXT_ONE_ORDER").is_some()) { 0 } else { order };
        self
    }

    /// `f` gets the index (into `ranges`) of the range clicked.
    pub fn on_click(mut self, ranges: Vec<Range<usize>>, f: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.clicks = ranges;
        self.on_click = Some(Rc::new(f));
        self
    }

    fn paint_selection(layout: &TextLayout, range: Range<usize>, color: Hsla, window: &mut Window) {
        let (Some(start), Some(end)) = (layout.position_for_index(range.start), layout.position_for_index(range.end)) else { return };
        let (b, lh) = (layout.bounds(), layout.line_height());
        let mut quads = vec![];
        if start.y == end.y {
            quads.push(Bounds::from_corners(start, point(end.x, end.y + lh)));
        } else {
            quads.push(Bounds::from_corners(start, point(b.right(), start.y + lh)));
            if end.y > start.y + lh {
                quads.push(Bounds::from_corners(point(b.left(), start.y + lh), point(b.right(), end.y)));
            }
            quads.push(Bounds::from_corners(point(b.left(), end.y), point(end.x, end.y + lh)));
        }
        for q in quads {
            window.paint_quad(fill(q, color));
        }
    }

    /// The clickable range at `pos`, if any.
    fn hit(layout: &TextLayout, clicks: &[Range<usize>], pos: Point<Pixels>) -> Option<usize> {
        let i = layout.index_for_position(pos).ok()?;
        clicks.iter().position(|r| r.contains(&i))
    }
}

impl IntoElement for ChatText {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for ChatText {
    type RequestLayoutState = Kept;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, global_id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Self::RequestLayoutState) {
        let handle = window.with_element_state(global_id.expect("ChatText has an id"), |kept: Option<Kept>, _| {
            let kept = kept.unwrap_or_else(|| Kept { handle: TextSelectionHandle::new(self.text.clone(), cx), press: Rc::default() });
            (kept.clone(), kept)
        });
        let (layout_id, ()) = self.styled.request_layout(global_id, inspector_id, window, cx);
        (layout_id, handle)
    }

    fn prepaint(&mut self, global_id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>, bounds: Bounds<Pixels>, kept: &mut Self::RequestLayoutState, window: &mut Window, cx: &mut App) -> Self::PrepaintState {
        let handle = &kept.handle;
        self.styled.prepaint(global_id, inspector_id, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let reg = TextSelectionRegistration::new(hitbox.clone(), bounds).with_text_bounds(vec![bounds]).with_document_order(self.order).with_rendered_element(handle, window, cx);
        handle.register(reg, window, cx);
        hitbox
    }

    fn paint(&mut self, global_id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>, bounds: Bounds<Pixels>, kept: &mut Self::RequestLayoutState, hitbox: &mut Self::PrepaintState, window: &mut Window, cx: &mut App) {
        let handle = &kept.handle;
        let layout = self.styled.layout().clone();
        if recording() {
            PAINTED.with(|p| {
                let mut p = p.borrow_mut();
                p.retain(|(t, _)| *t != self.text);
                p.push((self.text.clone(), layout.clone()));
                if p.len() > 200 {
                    p.remove(0);
                }
            });
        }
        let projection = handle.update_runs(&[TextSelectionRun::new(self.text.clone(), layout.clone(), bounds)], cx);
        for range in projection.ranges().iter().flatten().cloned() {
            Self::paint_selection(&layout, range, self.color, window);
        }
        self.styled.paint(global_id, inspector_id, bounds, &mut (), &mut (), window, cx);
        if self.on_click.is_some() && hitbox.is_hovered(window) && Self::hit(&layout, &self.clicks, window.mouse_position()).is_some() {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }
        // A press here: on which clickable range, if any (seen before the selection's own
        // handling, which may stop it).
        let (press, clicks, hb) = (kept.press.clone(), self.clicks.clone(), hitbox.clone());
        let at = layout.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, _| {
            if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                press.set(hb.is_hovered(window).then(|| Self::hit(&at, &clicks, e.position)));
            }
        });
        let (press, clicks, hb, on_click) = (kept.press.clone(), self.clicks.clone(), hitbox.clone(), self.on_click.clone());
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                return;
            }
            // Only a press that began in this paragraph.
            let Some(pressed) = press.take() else { return };
            // A drag that selected something is no click (the focus: `focus_after_drag`).
            if !TextSelection::selected_text(window, cx).is_empty() {
                return;
            }
            // A click: pressed and let go on the same clickable range, as InteractiveText did.
            if let (Some(i), Some(f)) = (pressed, on_click.as_ref()) {
                if hb.is_hovered(window) && Self::hit(&layout, &clicks, e.position) == Some(i) {
                    f(i, window, cx);
                }
            }
        });
    }
}

/// Over the chat's messages (`area`, painted each frame): a drag begun anywhere in it (on a
/// text, beside it, on a name, between messages) that selected text gives the focus to
/// `focus`, under the window's Root: Ctrl+C then reaches its Copy, which copies the selection.
/// Left in the message box, Ctrl+C went to the box's own copy (nothing selected in it) and
/// copied nothing; with nothing focused it reached nothing (review 2026-12-04). A plain click
/// leaves the focus where it was (typing goes on).
/// STREAMER_DEBUG_TEXT_BLUR: the focus let go of instead (the spoiled variant).
/// `pressed`: kept by the caller across frames (the press and the release come in different
/// ones).
pub fn focus_after_drag(area: Bounds<Pixels>, focus: FocusHandle, pressed: Rc<std::cell::Cell<bool>>, window: &mut Window) {
    static BLUR: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let blur = *BLUR.get_or_init(|| std::env::var_os("STREAMER_DEBUG_TEXT_BLUR").is_some());
    let take = move |window: &mut Window, cx: &mut App| if blur { window.blur(cx) } else { focus.focus(window, cx) };
    let p = pressed.clone();
    window.on_mouse_event(move |e: &MouseDownEvent, phase, _, _| {
        if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
            p.set(area.contains(&e.position));
        }
    });
    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture || e.button != MouseButton::Left || !pressed.take() {
            return;
        }
        if !TextSelection::selected_text(window, cx).is_empty() {
            take(window, cx);
            return;
        }
        // (A drag quicker than a frame: what it selected is known once painted.)
        let later = take.clone();
        window.on_next_frame(move |window, cx| {
            if !TextSelection::selected_text(window, cx).is_empty() {
                later(window, cx);
            }
        });
    });
}
