//! Small parts the menus, cards and rows share: a menu's card and its rows, a choice with a
//! dot, a small heading, a thin line.

use crate::color;
use gpui_kit::base::{Button, Radio, Switch, SwitchThumb, SwitchTrack, Toggle, ToggleGroup};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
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

// The library's unstyled controls, drawn our way. They take the keyboard on a click and with
// Tab; here a click leaves it where it is, so one typing goes on typing.

/// A control that leaves the keyboard where it is when clicked.
fn quiet<E: InteractiveElement>(e: E) -> E {
    e.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
}

/// A button without a look of its own. Its text keeps the usual line height (the library's is
/// as tall as the letters).
pub fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id).focusable(false).line_height(phi())
}

/// One of several, with a dot by the chosen one. Its click comes also when it is chosen
/// already (it closes the menu).
pub fn radio(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Radio {
    let label = label.into();
    quiet(Radio::new(id))
        .tab_stop(false)
        .checked(on)
        .accessibility_label(label.clone())
        .flex_none()
        .min_h(px(30.))
        .px_2()
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded_md()
        .cursor_pointer()
        .text_color(rgb(if on { color::bright() } else { color::text() }))
        .hover(|s| s.bg(rgb(color::hover())).text_color(rgb(color::bright())))
        .child(
            div()
                .flex_none()
                .size(px(16.))
                .rounded_full()
                .border_2()
                .border_color(rgb(if on { color::accent() } else { color::quiet() }))
                .flex()
                .items_center()
                .justify_center()
                .when(on, |d| d.child(div().size(px(8.)).rounded_full().bg(rgb(color::accent())))),
        )
        .child(div().flex_1().min_w_0().child(label))
}

/// A setting that is on or off: what it is, what that means, and the switch. The whole row is
/// clicked.
pub fn toggle(id: impl Into<ElementId>, label: impl Into<SharedString>, sub: Option<SharedString>, on: bool) -> Switch {
    let label = label.into();
    quiet(Switch::new(id))
        .tab_stop(false)
        .checked(on)
        .accessibility_label(label.clone())
        .flex_none()
        .min_h(px(44.))
        .px_2()
        .py_1p5()
        .mx(px(-8.))
        .flex()
        .items_center()
        .gap_4()
        .rounded_md()
        .cursor_pointer()
        .hover(|s| s.bg(rgb(color::soft())))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_color(rgb(color::bright())).child(label))
                .children(sub.map(|s| div().text_xs().text_color(rgb(color::muted())).child(s))),
        )
        .child(
            SwitchTrack::new("track")
                .checked(on)
                .flex_none()
                .w(px(36.))
                .h(px(20.))
                .p(px(2.))
                .rounded_full()
                .flex()
                .when(on, |d| d.justify_end())
                .bg(rgb(if on { color::accent() } else { color::strong() }))
                .child(SwitchThumb::new(on).size(px(16.)).rounded_full().bg(rgb(if on { 0xffffff } else { color::muted() }))),
        )
}

/// A choice shown as a row of buttons on a sunk strip, the chosen one lighter (`seg`).
pub fn seg_bar(id: &'static str) -> ToggleGroup {
    ToggleGroup::new(id).flex().gap_1().p_1().rounded_lg().bg(rgb(color::rail()))
}

/// One of `seg_bar`'s; its size is the caller's.
pub fn seg(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, disabled: bool) -> Toggle {
    chip(id, on)
        .disabled(disabled)
        .rounded_md()
        .when(disabled, |d| d.cursor_default())
        .when(on, |d| d.bg(rgb(color::select())).text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD))
        .when(!on && !disabled, |d| d.text_color(rgb(color::muted())).hover(|s| s.text_color(rgb(color::text()))))
        .when(!on && disabled, |d| d.text_color(rgb(0x5c5f66)))
        .child(label.into())
}

/// A small button that is on or off; its look is the caller's.
pub fn chip(id: impl Into<ElementId>, on: bool) -> Toggle {
    quiet(Toggle::new(id)).tab_stop(false).pressed(on).line_height(phi()).cursor_pointer()
}

/// What is behind a field's text: the library draws a dark theme's field see-through; ours has
/// the darkest colour under that, so it is darker than the card it is on. Not for a field that
/// can be disabled: all of that one is half clear, this too.
pub fn field_bg(cx: &App) -> Hsla {
    Hsla::from(rgb(color::rail())).blend(cx.theme().input_background())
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
