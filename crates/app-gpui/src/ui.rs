//! Small parts the menus, cards and rows share: a menu's card and its rows, a choice with a
//! dot, a small heading, a thin line.

use crate::color;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Red text for what cannot be undone by the same click (leave the list, stop).
pub const DANGER_TEXT: u32 = 0xff8a8f;
/// Amber: something waits or works worse, by itself.
pub const AMBER: u32 = 0xf0b232;

/// Whose place a menu keeps: everything under it takes no clicks; one on it closes the menu.
pub fn backdrop(id: &'static str) -> Stateful<Div> {
    div().id(id).absolute().inset_0().occlude()
}

/// `card` at `at`, moved back inside the window where it would stick out.
pub fn at(at: Point<Pixels>, card: impl IntoElement) -> Anchored {
    anchored().position(at).snap_to_window_with_margin(px(8.)).child(card)
}

/// `card` over `at`, its lower left corner a little above it (what the panel under the rooms
/// opens), moved back inside the window too.
pub fn above(at: Point<Pixels>, card: impl IntoElement) -> Anchored {
    anchored().anchor(Anchor::BottomLeft).position(at - point(px(0.), px(8.))).snap_to_window_with_margin(px(8.)).child(card)
}

/// A menu's card.
pub fn menu(id: &'static str, width: f32) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(width))
        .p_1p5()
        .rounded_lg()
        .bg(rgb(color::popup()))
        .border_1()
        .border_color(rgb(color::line()))
        .shadow_lg()
        .flex()
        .flex_col()
        .text_color(rgb(color::text()))
        .text_size(px(14.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
}

/// How a row the keyboard is on looks: a frame, as the library's controls have, but inside the
/// row (a scrolled list cuts off what is outside it).
pub fn focus_frame(s: StyleRefinement) -> StyleRefinement {
    s.bg(rgb(color::hover())).shadow(vec![BoxShadow::new(px(0.), px(0.), rgb(color::accent()).into()).spread_radius(px(2.)).inset()])
}

/// The same around something that has a colour or a picture of its own.
fn focus_ring(s: StyleRefinement) -> StyleRefinement {
    s.shadow(vec![BoxShadow::new(px(0.), px(0.), rgb(color::bright()).into()).spread_radius(px(2.))])
}

/// What is clicked and is no control of the library's: Tab reaches it, Enter and Space click
/// it. The mouse leaves the keyboard where it was (in the message box), as the library's
/// buttons do.
pub trait Keyed: InteractiveElement + Sized {
    fn keyed(self) -> Self {
        self.tab_index(0).focus_visible(focus_frame).on_any_mouse_down(|_, window, _| window.prevent_default())
    }

    /// For one with a colour or a picture of its own: the frame goes around it.
    fn keyed_around(self) -> Self {
        self.tab_index(0).focus_visible(focus_ring).on_any_mouse_down(|_, window, _| window.prevent_default())
    }
}

impl Keyed for Stateful<Div> {}

/// Lines that do not wrap, scrolled sideways where they are longer than the place: by the bar
/// under them, Shift and the wheel, or a touchpad. (The wheel alone goes on to what is around.)
pub fn sideways(id: SharedString, handle: &ScrollHandle, lines: impl IntoIterator<Item = AnyElement>) -> Div {
    let mut area = div().id(id.clone()).flex().flex_col().items_start().overflow_x_scroll().track_scroll(handle).pb_3();
    area.style().restrict_scroll_to_axis = Some(true);
    // (Each line as wide as its text: only then is there something to scroll to.)
    let area = area.children(lines.into_iter().map(|l| div().flex_none().min_w_full().px_3().whitespace_nowrap().child(l)));
    let bar = Scrollbar::horizontal(handle).id(SharedString::from(format!("{id}-bar"))).viewport_from_layout();
    div().relative().child(area).child(div().absolute().inset_0().child(bar))
}

/// A menu's row: an icon, what it does, and in small under it what that means.
pub fn item(id: impl Into<ElementId>, icon: &'static str, label: impl Into<SharedString>, sub: Option<SharedString>) -> Stateful<Div> {
    item_colour(id, icon, label, sub, color::text(), color::muted())
}

/// The same in red.
pub fn item_danger(id: impl Into<ElementId>, icon: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    item_colour(id, icon, label, None, DANGER_TEXT, DANGER_TEXT)
}

fn item_colour(id: impl Into<ElementId>, icon: &'static str, label: impl Into<SharedString>, sub: Option<SharedString>, text: u32, mark: u32) -> Stateful<Div> {
    let danger = text == DANGER_TEXT;
    div()
        .id(id)
        .tab_index(0)
        .focus_visible(focus_frame)
        .flex_none()
        .min_h(px(34.))
        .px_2()
        .when(sub.is_some(), |d| d.py(px(5.)))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded_md()
        .cursor_pointer()
        .text_color(rgb(text))
        .hover(move |s| if danger { s.bg(rgb(0x3b2326)) } else { s.bg(rgb(color::hover())).text_color(rgb(color::bright())) })
        .child(div().flex_none().text_color(rgb(mark)).child(Icon::default().path(icon).small()))
        .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().child(label.into())).children(sub.map(|s| div().text_xs().text_color(rgb(color::muted())).child(s))))
}

/// A row that opens something: a small chevron at its end.
pub fn chevron(icon: &'static str) -> Div {
    div().flex_none().text_color(rgb(color::muted())).child(Icon::default().path(icon).xsmall())
}

/// One of several in a menu, with a tick by the chosen one.
pub fn radio(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Radio {
    Radio::new(id).label(label.into()).checked(on).px_2().py_1p5()
}

/// One of a few buttons to choose from, the chosen one in the accent colour. (Not the
/// library's Toggle: a click on that takes the keyboard, so what is typed next to the chat or
/// the search would go nowhere.)
pub fn choice(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Button {
    Button::new(id).small().cursor_pointer().label(label).selected(on).toggled(on).when(on, |b| b.primary())
}

/// `choice`s side by side; those that do not fit (a long translation, a narrow window) take
/// another line, else they are cut off.
pub fn choices(id: &'static str) -> ButtonGroup {
    ButtonGroup::new(id).flex_wrap().with_size(Size::Medium)
}

/// `b` in the physical pixels of the window's client area (where a video window goes).
pub fn physical(b: Bounds<Pixels>, window: &Window) -> (i32, i32, i32, i32) {
    let s = window.scale_factor();
    let px = |v: Pixels| (f32::from(v) * s).round() as i32;
    (px(b.origin.x), px(b.origin.y), px(b.size.width), px(b.size.height))
}

/// `physical`, for a video that is shown in the window and has room there; else None.
pub fn video_rect(embedded: bool, b: Bounds<Pixels>, window: &Window) -> Option<(i32, i32, i32, i32)> {
    (embedded && f32::from(b.size.width) > 4.0 && f32::from(b.size.height) > 4.0).then(|| physical(b, window))
}

/// A group's small heading.
pub fn cap(text: impl Into<SharedString>) -> Div {
    div().flex_none().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::muted())).child(text.into())
}

/// The thin line between a menu's groups.
pub fn hr() -> Div {
    div().flex_none().my_1p5().mx_2().h(px(1.)).bg(rgb(color::line()))
}
