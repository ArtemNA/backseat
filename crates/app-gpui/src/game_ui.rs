//! The game we play, as Discord shows it: a bar above our name with the game, where it is
//! shown to the others ("Shared ▾": a menu of rooms) and a button that streams it at once.

use crate::i18n::t;
use crate::ui::Keyed as _;
use crate::{color, icon_button, row, set_game_shared, settings, Shell};
use backseat_core as core;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

impl Shell {
    /// The bar, while a game runs (`core::games::main_game`). `live`: no stream button then.
    pub fn game_bar(&self, live: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let g = self.snap.game.clone()?;
        let connected = self.snap.connected;
        Some(
            row()
                .id("game-bar")
                // Taller where a line under the name needs another one (a translation, a narrow panel).
                .min_h(px(48.))
                .flex_none()
                .bg(rgb(color::bar()))
                .border_b_1()
                .border_color(rgb(color::line()))
                .child(div().size_8().flex_none().rounded_md().bg(rgb(color::side())).flex().items_center().justify_center().text_color(rgb(color::bright())).child(Icon::default().path("icons/gamepad-2.svg")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().id("game-name").truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(g.name.clone()))
                        // A guess (a window over its whole monitor): not shown to the others
                        // until its user says it is a game (2026-12-04).
                        // (With the settings' switch off nothing is shown anyway: that is said.)
                        .when(!g.shown && g.status, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_x_1p5()
                                    .gap_y_0p5()
                                    .text_xs()
                                    .child(div().min_w_0().truncate().text_color(rgb(color::muted())).child(t("game.guess")))
                                    .child(
                                        div()
                                            .id("game-mark")
                                            .keyed_around()
                                            .min_w_0()
                                            .truncate()
                                            .px_1p5()
                                            .rounded_sm()
                                            .cursor_pointer()
                                            .bg(rgb(color::accent()))
                                            .text_color(rgb(color::on_accent()))
                                            .hover(|s| s.opacity(0.85))
                                            .child(t("game.mark"))
                                            .on_click(cx.listener(|s, _, _, cx| s.mark_game(cx))),
                                    ),
                            )
                        })
                        // The settings' switch off: hidden everywhere, no room menu.
                        .when(!g.status, |d| d.child(div().id("game-status-off").text_xs().text_color(rgb(color::muted())).child(t("game.status_off"))))
                        .when(g.shown && g.status, |d| d.child(
                            div()
                                .id("game-share")
                                .keyed()
                                .flex()
                                .items_center()
                                .gap_1()
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgb(if g.shared { color::green() } else { color::muted() }))
                                .hover(|s| s.text_color(rgb(color::bright())))
                                .child(div().min_w_0().truncate().child(t(if g.shared { "game.shared" } else { "game.not_shared" })))
                                .child(Icon::default().path("icons/chevron-down.svg").xsmall())
                                .on_click(cx.listener(|s, e: &ClickEvent, _, cx| {
                                    s.game_menu = Some(e.position());
                                    cx.notify();
                                })),
                        )),
                )
                .when(connected && !live, |d| d.child(icon_button("game-stream", "icons/screen-share.svg", t("game.stream")).on_click(cx.listener(|s, _, w, cx| s.quick_live(w, cx)))))
                .into_any_element(),
        )
    }

    /// "This is a game" on the bar: the game's program marked a game, as the go-live
    /// dialog's tick does; from now on it may be shown to the others.
    pub fn mark_game(&mut self, cx: &mut Context<Self>) {
        let Some(g) = self.snap.game.clone() else { return };
        if g.exe.is_empty() {
            return;
        }
        crate::set_setting("games", core::games::Marks::from_settings(&settings()).with(&g.exe, Some(true)));
        if core::testing() {
            eprintln!("test: game marked {}", g.exe);
        }
        self.tick(cx);
    }

    /// The settings' "Show what I play": off, the game is told to no room at all.
    pub fn set_game_status(&mut self, on: bool, cx: &mut Context<Self>) {
        crate::set_setting("game_status", serde_json::Value::Bool(on));
        if core::testing() {
            eprintln!("test: game status {}", if on { "on" } else { "off" });
        }
        self.tick(cx);
    }

    /// Where the game is shown: every saved room, and a direct connection while one is open.
    /// Opens upwards from the click (the bar is at the bottom).
    pub fn render_game_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.game_menu?;
        let set = settings();
        let mut rooms: Vec<(String, String)> = self.rooms.iter().map(|r| (r.room.clone(), r.label())).collect();
        if self.snap.connected && self.snap.direct.is_some() && !rooms.iter().any(|(c, _)| *c == self.snap.room) {
            rooms.push((self.snap.room.clone(), t("game.direct").to_string()));
        }
        let boxes: Vec<AnyElement> = rooms
            .into_iter()
            .enumerate()
            .map(|(i, (code, label))| {
                let on = core::games::shared_in(&set, &code);
                Checkbox::new(SharedString::from(format!("game-share-{i}")))
                    .cursor_pointer()
                    .label(label)
                    .checked(on)
                    .on_click(cx.listener(move |_, v: &bool, _, cx| {
                        set_game_shared(&code, *v);
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let empty = boxes.is_empty();
        Some(
            crate::ui::backdrop("game-menu-backdrop")
                .on_mouse_down(MouseButton::Left, cx.listener(|s, _, _, cx| {
                    s.game_menu = None;
                    cx.notify();
                }))
                .child(crate::ui::above(
                    at,
                    div()
                        .id("game-menu")
                        .w(px(260.))
                        .p_3()
                        .gap_2()
                        .rounded_lg()
                        .bg(rgb(color::popup()))
                        .border_1()
                        .border_color(rgb(color::line()))
                        .flex()
                        .flex_col()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(t("game.share_title")))
                        .child(div().text_xs().text_color(rgb(color::muted())).child(t("game.share_hint")))
                        .when(empty, |d| d.child(div().text_xs().text_color(rgb(color::muted())).child(t("game.no_rooms"))))
                        .children(boxes),
                ))
                .into_any_element(),
        )
    }
}
