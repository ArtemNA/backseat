//! Small parts the menus, cards and rows share: a menu's card and its rows, a choice with a
//! dot, a small heading, a thin line.

use crate::color;
use gpui_kit::component::{Icon, Sizable as _};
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

/// One of several, with a dot by the chosen one.
pub fn radio(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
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
        .child(div().flex_1().min_w_0().child(label.into()))
}

/// A setting that is on or off: what it is, what that means, and the switch. The whole row is
/// clicked.
pub fn toggle(id: impl Into<ElementId>, label: impl Into<SharedString>, sub: Option<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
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
                .child(div().text_color(rgb(color::bright())).child(label.into()))
                .children(sub.map(|s| div().text_xs().text_color(rgb(color::muted())).child(s))),
        )
        .child(
            div()
                .flex_none()
                .w(px(36.))
                .h(px(20.))
                .p(px(2.))
                .rounded_full()
                .flex()
                .when(on, |d| d.justify_end())
                .bg(rgb(if on { color::accent() } else { color::strong() }))
                .child(div().size(px(16.)).rounded_full().bg(rgb(if on { 0xffffff } else { color::muted() }))),
        )
}

/// A group's small heading.
pub fn cap(text: impl Into<SharedString>) -> Div {
    div().flex_none().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::muted())).child(text.into())
}

/// The thin line between a menu's groups.
pub fn hr() -> Div {
    div().flex_none().my_1p5().mx_2().h(px(1.)).bg(rgb(color::line()))
}
