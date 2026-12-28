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
    static PAINTED: std::cell::RefCell<Vec<(SharedString, TextLayout, Vec<Range<usize>>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Tests only: the selected text as last painted (the highlight on screen), paragraphs joined
/// by new lines in their order on screen.
pub fn test_painted() -> String {
    PAINTED.with(|p| {
        let p = p.borrow();
        let mut parts: Vec<(Pixels, String)> = p
            .iter()
            .filter(|(_, _, r)| r.iter().any(|r| !r.is_empty()))
            .map(|(t, l, r)| (l.bounds().top(), r.iter().filter(|r| !r.is_empty()).map(|r| t[r.clone()].to_string()).collect::<String>()))
            .collect();
        parts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        parts.into_iter().map(|(_, s)| s).collect::<Vec<_>>().join("\n")
    })
}

/// Tests only: the window points of the start and the end of `sub` in a paragraph painted
/// last (the middle of its line's height), if one holds it.
pub fn test_span(sub: &str) -> Option<(Point<Pixels>, Point<Pixels>)> {
    PAINTED.with(|p| {
        p.borrow().iter().rev().find_map(|(text, layout, _)| {
            let start = text.find(sub)?;
            let half = layout.line_height() / 2.0;
            let a = layout.position_for_index(start)?;
            let b = layout.position_for_index(start + sub.len())?;
            Some((point(a.x + px(1.0), a.y + half), point(b.x - px(1.0), b.y + half)))
        })
    })
}

thread_local! {
    /// The first and the last message with selected text among those drawn in this frame.
    static SELECTED: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
}

/// The chat is about to be drawn: what the frame before had is forgotten.
pub fn new_frame() {
    SELECTED.with(|s| s.set(None));
    if recording() {
        PAINTED.with(|p| p.borrow_mut().clear());
    }
}

/// The first and the last message (their index) that the window's selection takes in, among
/// those drawn so far in this frame.
pub fn selected_rows() -> Option<(usize, usize)> {
    SELECTED.with(|s| s.get())
}

pub struct ChatText {
    id: ElementId,
    text: SharedString,
    styled: StyledText,
    clicks: Vec<Range<usize>>,
    on_click: Option<OnClick>,
    color: Hsla,
    order: u64,
    /// Its message's index in the chat.
    row: Option<usize>,
    /// The link of each clickable range (None: a spoiler), told to the message's right-click
    /// menu (`take_right_link`).
    links: Vec<Option<String>>,
    /// What is hidden (spoilers not opened): copied as `mark`.
    hidden: Vec<Range<usize>>,
    mark: SharedString,
}

/// The selected `ranges` of `text` as copied: `mark` for each hidden part they touch (parts
/// side by side, as a spoiler with a bold word in it, are one).
fn copied(text: &str, ranges: &[Range<usize>], hidden: &[Range<usize>], mark: &str) -> String {
    let mut out = String::new();
    for r in ranges {
        let mut at = r.start;
        let mut last = None;
        for h in hidden.iter().filter(|h| h.start < r.end && h.end > r.start) {
            if last != Some(h.start) {
                out.push_str(&text[at..h.start.max(at)]);
                out.push_str(mark);
            }
            at = h.end.min(r.end);
            last = Some(h.end);
        }
        out.push_str(&text[at..r.end]);
    }
    out
}

thread_local! {
    /// Where a left press on a link or a spoiler was (a shaky click there keeps the focus:
    /// `focus_after_drag`).
    static LINK_PRESS: std::cell::Cell<Option<Point<Pixels>>> = const { std::cell::Cell::new(None) };
    static RIGHT_LINK: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// The link under the last right press on a chat text, if any (taken: read once).
pub fn take_right_link() -> Option<String> {
    RIGHT_LINK.with(|l| l.borrow_mut().take())
}

/// How far (px) the pointer may move between the press and the release on a link and it is
/// still a click: a hand that shook selected a letter or two and the link did not open
/// (2026-12-04). STREAMER_DEBUG_LINK_NO_SLOP: none (the spoiled variant).
fn slop() -> Pixels {
    static NONE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *NONE.get_or_init(|| std::env::var_os("STREAMER_DEBUG_LINK_NO_SLOP").is_some()) { px(0.) } else { px(8.) }
}

/// What this paragraph keeps between frames: its part in the window's selection, and a press
/// that began in it (`Some(range)`: on that clickable range).
#[derive(Clone)]
pub struct Kept {
    handle: TextSelectionHandle,
    press: Rc<std::cell::Cell<Option<(Option<usize>, Point<Pixels>)>>>,
    /// What is selected of it, as last painted, as it is copied.
    copy: Rc<std::cell::RefCell<String>>,
    /// The window drawn anew when this paragraph's part of the selection changes. Without it
    /// the highlight followed a drag only when something else redrew the window: 0.2-0.3 s
    /// late, or only at the release (2026-12-04).
    _refresh: Option<Rc<Subscription>>,
}

impl ChatText {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>, highlights: Vec<(Range<usize>, HighlightStyle)>, color: Hsla) -> Self {
        let text = text.into();
        Self { id: id.into(), styled: StyledText::new(text.clone()).with_highlights(highlights), text, clicks: vec![], on_click: None, color, order: 0, row: None, links: vec![], hidden: vec![], mark: SharedString::default() }
    }

    /// Its place among the window's selectable texts (a selection from one to another takes
    /// in those between): the chat's message index × 1000 + block. Without it every paragraph
    /// had the same place and a drag over two messages took the wrong halves (review
    /// 2026-12-04).
    /// STREAMER_DEBUG_TEXT_ONE_ORDER: all in one place, as at first (the spoiled variant).
    pub fn order(mut self, order: u64) -> Self {
        self.row = Some((order / 1000) as usize);
        static ONE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        self.order = if *ONE.get_or_init(|| std::env::var_os("STREAMER_DEBUG_TEXT_ONE_ORDER").is_some()) { 0 } else { order };
        self
    }

    /// Another font for parts of it (in order, apart from each other).
    pub fn fonts(mut self, fonts: Vec<(Range<usize>, SharedString)>) -> Self {
        self.styled = self.styled.with_font_family_overrides(fonts);
        self
    }

    /// The link of each range given to `on_click` (None: not a link).
    pub fn links(mut self, links: Vec<Option<String>>) -> Self {
        self.links = links;
        self
    }

    /// The hidden parts (in order), and what is copied in their place.
    pub fn hidden(mut self, ranges: Vec<Range<usize>>, mark: SharedString) -> Self {
        self.hidden = ranges;
        self.mark = mark;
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
        // STREAMER_DEBUG_SELECT_NO_REFRESH: no redraw on a change (the spoiled variant).
        static NO_REFRESH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let no_refresh = *NO_REFRESH.get_or_init(|| std::env::var_os("STREAMER_DEBUG_SELECT_NO_REFRESH").is_some());
        let handle = window.with_element_state(global_id.expect("ChatText has an id"), |kept: Option<Kept>, window| {
            let kept = kept.unwrap_or_else(|| {
                let handle = TextSelectionHandle::new(self.text.clone(), cx);
                let refresh = (!no_refresh).then(|| Rc::new(handle.refresh_window_on_change(window, cx)));
                let copy: Rc<std::cell::RefCell<String>> = Rc::default();
                let c = copy.clone();
                handle.copy_with(move |_| c.borrow().clone(), cx);
                Kept { handle, press: Rc::default(), copy, _refresh: refresh }
            });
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
        if let Some(row) = self.row.filter(|_| handle.snapshot(cx).is_some()) {
            SELECTED.with(|s| s.set(Some(s.get().map_or((row, row), |(a, b)| (a.min(row), b.max(row))))));
        }
        hitbox
    }

    fn paint(&mut self, global_id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>, bounds: Bounds<Pixels>, kept: &mut Self::RequestLayoutState, hitbox: &mut Self::PrepaintState, window: &mut Window, cx: &mut App) {
        let handle = &kept.handle;
        let layout = self.styled.layout().clone();
        let projection = handle.update_runs(&[TextSelectionRun::new(self.text.clone(), layout.clone(), bounds)], cx);
        *kept.copy.borrow_mut() = copied(&self.text, &projection.ranges().iter().flatten().cloned().collect::<Vec<_>>(), &self.hidden, &self.mark);
        if recording() {
            let ranges: Vec<Range<usize>> = projection.ranges().iter().flatten().cloned().collect();
            PAINTED.with(|p| {
                let mut p = p.borrow_mut();
                p.retain(|(t, _, _)| *t != self.text);
                p.push((self.text.clone(), layout.clone(), ranges));
                if p.len() > 200 {
                    p.remove(0);
                }
            });
        }
        for range in projection.ranges().iter().flatten().cloned() {
            Self::paint_selection(&layout, range, self.color, window);
        }
        self.styled.paint(global_id, inspector_id, bounds, &mut (), &mut (), window, cx);
        // A hand over a link or a spoiler, the text cursor over the rest (it can be selected).
        if hitbox.is_hovered(window) {
            let on_link = self.on_click.is_some() && Self::hit(&layout, &self.clicks, window.mouse_position()).is_some();
            window.set_cursor_style(if on_link { CursorStyle::PointingHand } else { CursorStyle::IBeam }, hitbox);
        }
        // A press here: on which clickable range, if any (seen before the selection's own
        // handling, which may stop it).
        let (press, clicks, hb) = (kept.press.clone(), self.clicks.clone(), hitbox.clone());
        let at = layout.clone();
        let links = self.links.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, _| {
            if phase != DispatchPhase::Capture {
                return;
            }
            if e.button == MouseButton::Left {
                let hit = hb.is_hovered(window).then(|| Self::hit(&at, &clicks, e.position));
                // (Taken at the release: a press on no text finds it empty.)
                if let Some(h) = hit {
                    LINK_PRESS.with(|l| l.set(h.map(|_| e.position)));
                }
                press.set(hit.map(|h| (h, e.position)));
            } else if e.button == MouseButton::Right && hb.is_hovered(window) {
                let link = Self::hit(&at, &clicks, e.position).and_then(|i| links.get(i).cloned().flatten());
                RIGHT_LINK.with(|l| *l.borrow_mut() = link);
            }
        });
        let (press, clicks, hb, on_click) = (kept.press.clone(), self.clicks.clone(), hitbox.clone(), self.on_click.clone());
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                return;
            }
            // Only a press that began in this paragraph.
            let Some((pressed, from)) = press.take() else { return };
            // A drag that selected something is no click (the focus: `focus_after_drag`),
            // unless it began and ended on the same link within a few px: a shaky click.
            if !TextSelection::selected_text(window, cx).is_empty() {
                let moved = (e.position.x - from.x).abs().max((e.position.y - from.y).abs());
                let shaky = pressed.is_some() && moved < slop() && Self::hit(&layout, &clicks, e.position) == pressed;
                if !shaky {
                    return;
                }
                TextSelection::clear(window, cx);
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
        // A shaky click on a link: a click (`ChatText`), the focus stays.
        if let Some(from) = LINK_PRESS.with(|l| l.take()) {
            if (e.position.x - from.x).abs().max((e.position.y - from.y).abs()) < slop() {
                return;
            }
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

#[cfg(test)]
mod tests {
    use super::copied;

    #[test]
    fn a_hidden_spoiler_is_not_copied() {
        let text = "the end: he dies, sorry";
        let all = 0..text.len();
        assert_eq!(copied(text, &[all.clone()], &[9..16], "[spoiler]"), "the end: [spoiler], sorry");
        // Part of it, from inside, and only it.
        assert_eq!(copied(text, &[4..12], &[9..16], "[spoiler]"), "end: [spoiler]");
        assert_eq!(copied(text, &[12..18], &[9..16], "[spoiler]"), "[spoiler], ");
        assert_eq!(copied(text, &[10..12], &[9..16], "[spoiler]"), "[spoiler]");
        // A bold word in it: still one; two apart: two.
        assert_eq!(copied(text, &[all.clone()], &[9..12, 12..16], "[spoiler]"), "the end: [spoiler], sorry");
        assert_eq!(copied(text, &[all.clone()], &[0..3, 9..16], "[x]"), "[x] end: [x], sorry");
        // Nothing hidden, or not selected.
        assert_eq!(copied(text, &[all], &[], "[spoiler]"), text);
        assert_eq!(copied(text, &[0..9], &[9..16], "[spoiler]"), "the end: ");
        assert_eq!(copied(text, &[], &[9..16], "[spoiler]"), "");
    }
}
