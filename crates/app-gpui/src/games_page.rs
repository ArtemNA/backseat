//! Settings, Games: whether and where others see what we play, and which programs are games
//! (`core::games`): each can be marked, hidden from the others, and set back to what Backseat
//! finds by itself.

use crate::dialogs::{small, toggle};
use crate::i18n::{t, tf, tu};
use crate::{color, set_game_shared, settings, tip, ui, Shell};
use backseat_core::{self as core, games};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The columns of the two switches and of the button that undoes a choice.
const GAME_W: f32 = 64.;
const SHOW_W: f32 = 84.;
const UNDO_W: f32 = 32.;

/// The programs listed: running, seen before, or marked.
pub fn list() -> Vec<games::Program> {
    games::programs(&core::windows_now(), &games::Seen::load(&core::state_load()), &games::Marks::from_settings(&settings()))
}

/// What a program's row says under its name: what its user chose, else what Backseat found.
fn why(p: &games::Program) -> SharedString {
    t(match (p.mark, p.hidden) {
        (Some(false), _) => "games.said_no",
        (_, true) => "games.said_hidden",
        (Some(true), _) => "games.said_yes",
        _ if p.library() => "games.library",
        _ => "game.guess_full",
    })
}

impl Shell {
    pub(crate) fn games_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let set = settings();
        let on = games::status_on(&set);
        let rooms: Vec<_> = self
            .game_rooms()
            .into_iter()
            .enumerate()
            .map(|(i, (code, label))| {
                div().max_w_full().px_2p5().py_1p5().rounded_md().bg(rgb(color::input())).child(
                    Checkbox::new(("games-room", i)).cursor_pointer().label(label).checked(games::shared_in(&set, &code)).disabled(!on).on_click(cx.listener(move |s, v: &bool, _, cx| {
                        set_game_shared(&code, *v);
                        s.tick(cx);
                        cx.notify();
                    })),
                )
            })
            .collect();
        let programs = list();
        let add = self.add_program(&programs, cx);
        let head = |w: f32, text: SharedString| div().w(px(w)).flex_none().text_center().child(text);
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(toggle("set-game-status", t("set.game_status"), Some(t("set.game_status_hint")), on, cx, |s, v, cx| s.set_game_status(v, cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .when(!on, |d| d.opacity(0.5))
                    .child(ui::cap(tu("games.rooms")))
                    .when(rooms.is_empty(), |d| d.child(small(t("game.no_rooms"))))
                    .child(div().flex().flex_wrap().gap_2().children(rooms)),
            )
            .child(ui::hr().mx_0())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().flex().flex_wrap().items_center().gap_2().pb_2().child(ui::cap(tu("games.programs")).flex_1()).child(add))
                    .when(programs.is_empty(), |d| d.child(small(t("games.none"))))
                    .when(!programs.is_empty(), |d| {
                        d.child(div().flex().justify_end().gap_2().pb_1().text_xs().text_color(rgb(color::muted())).child(head(GAME_W, t("games.game"))).child(head(SHOW_W, t("games.show"))))
                    })
                    .children(programs.into_iter().map(|p| self.program_row(p, on, cx)))
                    .child(
                        div()
                            .border_t_1()
                            .border_color(rgb(color::line()))
                            .mt_1()
                            .pt_3()
                            .flex()
                            .gap_2()
                            .child(div().flex_none().pt(px(3.)).text_color(rgb(color::link())).child(Icon::default().path("icons/rotate-ccw.svg").xsmall()))
                            .child(small(t("games.hint")).flex_1().min_w_0()),
                    ),
            )
            .into_any_element()
    }

    /// One program: what it is, the undo of what was chosen for it, and its two switches.
    fn program_row(&self, p: games::Program, on: bool, cx: &mut Context<Self>) -> Div {
        let id = |what: &str| SharedString::from(format!("{what}-{}", p.exe.to_lowercase()));
        let (game, shown, library) = (p.game(), p.shown(), p.library());
        let column = |w: f32| div().w(px(w)).flex_none().flex().justify_center();
        let undo = p.changed().then(|| {
            let exe = p.exe.clone();
            let label = tf("games.undo", &[("name", &p.name)]);
            let mut b = Button::new(id("game-undo")).ghost().small().cursor_pointer().icon(Icon::default().path("icons/rotate-ccw.svg").text_color(rgb(color::link()))).accessibility_label(label.clone());
            b.interactivity().tooltip(tip::tip(label));
            b.on_click(cx.listener(move |s, _, _, cx| s.change_marks(cx, |m| m.with(&exe, None))))
        });
        let is_game = {
            let exe = p.exe.clone();
            // (On again it may be shown again too, as "This is a game" does.)
            Switch::new(id("game-is")).accessibility_label(format!("{}: {}", p.name, t("games.game"))).checked(game).cursor_pointer().on_click(cx.listener(move |s, v: &bool, _, cx| {
                let v = *v;
                s.change_marks(cx, |m| if v { m.show(&exe, library) } else { m.with(&exe, Some(false)) });
            }))
        };
        let show = {
            let exe = p.exe.clone();
            Switch::new(id("game-show")).accessibility_label(format!("{}: {}", p.name, t("games.show"))).checked(shown).disabled(!on || !game).on_click(cx.listener(move |s, v: &bool, _, cx| {
                let v = *v;
                s.change_marks(cx, |m| if v { m.show(&exe, library) } else { m.hide(&exe) });
            }))
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .py_2()
            .border_t_1()
            .border_color(rgb(color::line()))
            .child(div().size_8().flex_none().rounded_md().bg(rgb(color::side())).flex().items_center().justify_center().text_color(rgb(if game { color::bright() } else { color::quiet() })).child(Icon::default().path("icons/gamepad-2.svg")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(p.name.clone()))
                            .when(p.running, |d| d.child(div().flex_none().text_xs().text_color(rgb(color::green())).child(t("games.running")))),
                    )
                    .child(small(why(&p))),
            )
            .child(column(UNDO_W).children(undo))
            .child(column(GAME_W).child(is_game))
            .child(column(SHOW_W).child(show))
    }

    /// "Add an open program": the open windows' programs that are not listed yet.
    fn add_program(&self, listed: &[games::Program], cx: &mut Context<Self>) -> Popover {
        let windows = core::windows_now();
        let open: Vec<(SharedString, SharedString)> = games::others(&windows, listed).into_iter().map(|w| (SharedString::from(w.title.clone()), SharedString::from(w.exe.clone()))).collect();
        let me = cx.entity().downgrade();
        Popover::new("games-add-list")
            .anchor(Anchor::TopRight)
            .trigger(Button::new("games-add").small().cursor_pointer().label(t("games.add")).dropdown_caret(true))
            .content(move |_, _, cx| {
                div()
                    .id("games-add-open")
                    .w(px(260.))
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .text_size(px(14.))
                    .when(open.is_empty(), |d| d.child(div().text_color(rgb(color::muted())).child(t("games.add_none"))))
                    .children(open.iter().map(|(title, exe)| {
                        let (me, exe) = (me.clone(), exe.clone());
                        ui::item(SharedString::from(format!("games-add-{exe}")), "icons/app-window.svg", title.clone(), Some(exe.clone())).on_click(cx.listener(move |list, _, window, cx| {
                            let _ = me.update(cx, |s, cx| s.change_marks(cx, |m| m.with(&exe, Some(true))));
                            list.dismiss(window, cx);
                        }))
                    }))
            })
    }
}
