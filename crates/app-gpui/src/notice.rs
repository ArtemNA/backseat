//! What the app says when something does not work, and only then: a thing that worked shows on
//! its own button. In a room, one row under the header: amber while the connection comes back
//! by itself, red with what to do about it. Over a watched stream the video says it (the row
//! would move the picture: 2026-12-04). A room that could not be opened at all: a card in the
//! middle that tries again by itself.

use crate::i18n::{t, tf};
use crate::{color, core, ui, Room, Shell};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::{Duration, Instant};

/// What a notice's button does again.
#[derive(Clone, PartialEq, Debug)]
pub enum Again {
    Voice,
    Watch(u64),
    Room(Room),
    /// To a room that is on another server: the user agrees to go there.
    There(Room, core::group::Another),
}

/// A room that could not be opened, with none open behind it.
pub struct Failed {
    pub room: Room,
    /// As it came, for "Technical details".
    pub raw: String,
    /// The server gave no answer (then it is tried again by itself), else it said no.
    pub silent: bool,
    pub next: Option<Instant>,
    pub tries: u32,
    pub details: bool,
}

/// How long until the next try by itself.
const WAITS: [u64; 4] = [8, 15, 30, 60];

/// How long an invite's button says "Copied".
pub const COPIED: Duration = Duration::from_secs(2);

/// The error of a server that gave no answer.
pub fn silent(e: &str) -> bool {
    e == core::BUSY || e.contains("cannot reach server") || e.contains("no welcome from") || e.ends_with(protocol::temp::STARTING) || e.ends_with(protocol::LEAVING)
}

/// The question whether to go to another server.
pub fn where_to(a: &core::group::Another) -> String {
    if a.silent { tf("notice.other_silent", &[("server", &a.to), ("from", &a.from)]).to_string() } else { tf("notice.other_server", &[("server", &a.to)]).to_string() }
}

/// Says yes to it; the connection that is being made again goes there by itself then.
fn go_there(a: core::group::Another) -> Button {
    Button::new("notice-there").cursor_pointer().small().label(t("notice.go_there")).on_click(move |_, _, _| a.agree())
}

impl Shell {
    /// Says `text` under the header (or over the video), with a button for `again`.
    pub(crate) fn problem(&mut self, text: impl Into<String>, again: Option<Again>) {
        self.error = Some(text.into());
        self.error_again = again;
        self.error_since = Some(Instant::now());
    }

    pub(crate) fn clear_problem(&mut self) {
        self.error = None;
        self.error_again = None;
        self.error_since = None;
    }

    /// A room was not opened and none is open: the card, and when to try again.
    pub(crate) fn entry_failed(&mut self, room: Room, raw: &str) {
        let (tries, details) = self.failed.as_ref().filter(|f| f.room.same(&room)).map_or((0, false), |f| (f.tries, f.details));
        let silent = silent(raw);
        let wait = WAITS[(tries as usize).min(WAITS.len() - 1)];
        eprintln!("entry: failed, {}", if silent { format!("again in {wait} s") } else { "the server said no".into() });
        self.failed = Some(Failed { room, raw: raw.to_string(), silent, next: silent.then(|| Instant::now() + Duration::from_secs(wait)), tries: tries + 1, details });
    }

    /// Each second: the next try, once its time comes.
    /// STREAMER_DEBUG_NO_ENTRY_RETRY: only the button (the spoiled variant).
    pub(crate) fn entry_tick(&mut self, cx: &mut Context<Self>) {
        if self.failed.is_none() || self.joining || self.join.busy {
            return;
        }
        // Open by now some other way, or another room chosen: the card has no say.
        let gone = self.snap.connected || self.snap.reconnecting || self.current.as_ref().is_none_or(|c| self.failed.as_ref().is_some_and(|f| !f.room.same(c)));
        if gone {
            self.failed = None;
            return;
        }
        // Not while the join form is up: the user is going another way.
        let due = self.failed.as_ref().and_then(|f| f.next).is_some_and(|n| n <= Instant::now());
        if due && !self.join.open && std::env::var_os("STREAMER_DEBUG_NO_ENTRY_RETRY").is_none() {
            self.try_entry(cx);
        }
    }

    pub(crate) fn try_entry(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.failed.as_ref().map(|f| f.room.clone()) {
            self.open_room(r, cx);
        }
    }

    pub(crate) fn again(&mut self, what: Again, cx: &mut Context<Self>) {
        self.clear_problem();
        match what {
            Again::Voice => self.join_voice(cx),
            Again::Watch(id) => self.watch_stream(id, cx),
            Again::Room(r) => self.open_room(r, cx),
            Again::There(r, a) => {
                a.agree();
                self.open_room(r, cx);
            }
        }
        cx.notify();
    }

    /// The row under the header: a problem, else "reconnecting". One at a time.
    pub(crate) fn notice_row(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let row = |bg: u32, fg: u32, text: SharedString| {
            div()
                .id("below-line")
                .flex_none()
                .min_h(px(40.))
                .py_1()
                .pl_3()
                .pr_2()
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded_lg()
                .bg(rgb(bg))
                .child(div().flex_none().text_color(rgb(fg)).child(Icon::default().path("icons/triangle-alert.svg").small()))
                .child(div().flex_1().min_w_0().text_size(px(13.)).text_color(rgb(color::bright())).child(text))
        };
        if let Some(e) = &self.error {
            let again = self.error_again.clone();
            let label = t(if matches!(again, Some(Again::There(..))) { "notice.go_there" } else { "notice.again" });
            return Some(
                row(0x3b2326, ui::DANGER_TEXT, e.clone().into())
                    .when_some(again, |d, a| {
                        d.child(
                            Button::new("notice-again")
                                .cursor_pointer()
                                .danger()
                                .small()
                                .label(label)
                                .on_click(cx.listener(move |s, _, _, cx| s.again(a.clone(), cx))),
                        )
                    })
                    .child(crate::icon_button("notice-close", "icons/x.svg", t("notice.close")).on_click(cx.listener(|s, _, _, cx| {
                        s.clear_problem();
                        cx.notify();
                    }))),
            );
        }
        if let Some(a) = self.snap.asks.clone() {
            return Some(row(0x3a3220, ui::AMBER, where_to(&a).into()).child(go_there(a)));
        }
        self.snap.reconnecting.then(|| row(0x3a3220, ui::AMBER, t("notice.reconnecting")))
    }

    /// The middle of the window with no room open: joining, what went wrong, or "pick a room".
    pub(crate) fn main(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.snap.title.clone().or_else(|| self.current.as_ref().map(Room::label)).unwrap_or_default();
        let plain = |s: SharedString| div().px_6().text_center().text_color(rgb(color::muted())).child(s).into_any_element();
        let body = match &self.failed {
            Some(f) => self.failed_card(f, cx),
            None if self.joining => plain(t("direct.connecting")),
            None if self.snap.asks.is_some() => {
                let a = self.snap.asks.clone().unwrap();
                div().flex().flex_col().items_center().gap_4().child(plain(where_to(&a).into())).child(go_there(a)).into_any_element()
            }
            None if self.snap.reconnecting => plain(t("notice.reconnecting")),
            None => match &self.error {
                Some(e) => plain(e.clone().into()),
                None => plain(t("lobby.pick")),
            },
        };
        div()
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(rgb(color::main()))
            .flex()
            .flex_col()
            .child(div().h_12().px_4().flex_none().flex().items_center().gap_3().border_b_1().border_color(rgb(color::line())).child(div().truncate().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(header)))
            .child(div().flex_1().min_h_0().flex().items_center().justify_center().child(body))
    }

    fn failed_card(&self, f: &Failed, cx: &mut Context<Self>) -> AnyElement {
        let left = f.next.map(|n| n.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64);
        let line = |s: SharedString| div().text_center().text_color(rgb(color::muted())).child(s);
        let there = core::group::another(&f.raw).map(|a| (f.room.clone(), a));
        let hint = match &there {
            Some((_, a)) => where_to(a).into(),
            None => t(if f.silent { "lobby.silent_hint" } else { "lobby.refused_hint" }),
        };
        div()
            .id("no-connection")
            .max_w(px(460.))
            .px_4()
            .flex()
            .flex_col()
            .items_center()
            .gap_4()
            .child(div().size(px(64.)).rounded_full().bg(rgb(color::soft())).flex().items_center().justify_center().text_color(rgb(ui::AMBER)).child(Icon::default().path("icons/wifi-off.svg").size(px(28.))))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1p5()
                    .child(div().text_center().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(t(if f.silent { "lobby.silent" } else { "lobby.refused" })))
                    .child(line(hint)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_3()
                    .child(
                        Button::new("entry-again")
                            .cursor_pointer()
                            .primary()
                            .loading(self.joining)
                            .icon(Icon::default().path("icons/refresh-cw.svg"))
                            .label(t("lobby.again"))
                            .on_click(cx.listener(|s, _, _, cx| s.try_entry(cx))),
                    )
                    .when_some(there, |d, (r, a)| d.child(Button::new("entry-there").cursor_pointer().label(t("notice.go_there")).on_click(cx.listener(move |s, _, _, cx| s.again(Again::There(r.clone(), a.clone()), cx)))))
                    .when(f.silent, |d| {
                        d.child(Button::new("entry-direct").cursor_pointer().icon(Icon::default().path("icons/zap.svg")).label(t("lobby.direct")).on_click(cx.listener(|s, _, _, cx| {
                            s.open_join(cx);
                            s.set_mode(crate::join::Mode::Direct, cx);
                        })))
                    }),
            )
            // Its place is kept while joining: the card does not jump.
            .children(f.silent.then(|| line(if self.joining { t("direct.connecting") } else { tf("lobby.next", &[("s", &left.unwrap_or(0))]) }).text_xs()))
            .child(
                div()
                    .id("entry-details")
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(rgb(color::link()))
                    .hover(|s| s.underline())
                    .child(t("lobby.details"))
                    .child(Icon::default().path(if f.details { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" }).xsmall())
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(f) = s.failed.as_mut() {
                            f.details = !f.details;
                        }
                        cx.notify();
                    })),
            )
            .when(f.details, |d| d.child(div().w_full().p_3().rounded_md().bg(rgb(color::code())).font_family("Consolas").text_xs().text_color(rgb(color::muted())).child(f.raw.clone())))
            .into_any_element()
    }
}
