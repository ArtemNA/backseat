//! Theater mode (Ґ+, 2026-12-06): the highlighted stream on the whole window under a slim bar
//! (its name, the other watched streams to switch to, "Exit"); a mouse move over the picture
//! shows the others live, small, over its bottom for a few seconds (their own video windows,
//! placed after the big one: on top of it). On and off with its button or T in a video (the
//! video window counts the key: `Shell::sync_stage_focus`); no T in the app itself, where it
//! is typed into the chat.

use crate::i18n::t;
use crate::ui::Keyed as _;
use crate::{color, Shell};
use backseat_core::{self as core, PeerView};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// How long the other streams show after the mouse moved over the picture.
const STIR_SHOWN: std::time::Duration = std::time::Duration::from_secs(3);
/// The other streams' size over the picture (px).
const THUMB: (f32, f32) = (240., 135.);

impl Shell {
    /// Theater mode is on and there is a stream to show (it turns off with the last watch).
    pub fn theater_on(&mut self) -> bool {
        let me = self.snap.me;
        let any = self.snap.connected && self.snap.peers.iter().any(|p| p.streaming && p.id != me && p.watching);
        // Tests: STREAMER_APP_TEST_THEATER turns it on once there is a watch.
        static TEST_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if any && std::env::var_os("STREAMER_APP_TEST_THEATER").is_some() && !TEST_ON.swap(true, std::sync::atomic::Ordering::SeqCst) {
            self.layout.theater = true;
            eprintln!("theater: on (test)");
        }
        if self.layout.theater && !any {
            self.layout.theater = false;
        }
        self.layout.theater && !self.narrow()
    }

    /// The count at "Chat history" while it is closed: the room's unread messages, and those of the
    /// private chat the box writes to (always so in a direct connection).
    pub fn history_unread(&self) -> u32 {
        let (cur, room) = (self.chat.current(), chat::room_conv(&self.snap.room));
        core::chats::chat_unread_of(&room) + if cur == room { 0 } else { core::chats::chat_unread_of(&cur) }
    }

    /// Once as theater comes on (each draw, before the chat is read): its box writes to the
    /// room, whose messages show over the picture, so a private chat open before goes back to
    /// the room's. Only then: one opened in theater stays (a person's "Write", the search).
    /// Not in a direct connection (its chat is the private one); not with something typed in
    /// the box (its person is still writing it, and would find the box empty); not while
    /// files are being sent (on a failure they come back only to the chat they were for). Those
    /// skip it for this time in theater. Theater off (not a narrow window, where it only does
    /// not show) lets it run again next time.
    /// STREAMER_DEBUG_THEATER_IGNORES_DRAFT: switches with a draft or files attached too (spoiled).
    /// STREAMER_DEBUG_THEATER_KEEPS_DM: never (spoiled); STREAMER_DEBUG_THEATER_ROOM_EVERY_FRAME:
    /// at every draw (round 1's way: no private chat could be opened in theater).
    pub fn theater_chat_to_room(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = self.theater_on();
        if !self.layout.theater {
            self.layout.theater_chat_done = false;
            return;
        }
        let every = std::env::var_os("STREAMER_DEBUG_THEATER_ROOM_EVERY_FRAME").is_some();
        if !on || (self.layout.theater_chat_done && !every) || std::env::var_os("STREAMER_DEBUG_THEATER_KEEPS_DM").is_some() {
            return;
        }
        self.layout.theater_chat_done = true;
        // Something typed, or files attached and not sent yet (they would leave the box with their chat).
        let draft = (!self.chat.input.read(cx).value().trim().is_empty() || !self.chat.pending.is_empty()) && std::env::var_os("STREAMER_DEBUG_THEATER_IGNORES_DRAFT").is_none();
        let private = self.chat.home || self.chat.conv.is_some();
        if private && (draft || self.chat.preparing > 0) {
            if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
                eprintln!("theater: private chat kept ({})", if draft { "a draft or files in the box" } else { "files being sent" });
            }
            return;
        }
        if self.snap.direct.is_none() && private {
            // The private chat's messages go at once (they are not the room's to show over
            // the picture until the room's come).
            self.chat.msgs.clear();
            self.open_conv(None, window, cx);
            if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
                eprintln!("theater: chat back to the room");
            }
        }
    }

    pub fn set_theater(&mut self, on: bool, cx: &mut Context<Self>) {
        // Each time it comes on: its chat goes to the room's once more.
        if on && !self.layout.theater {
            self.layout.theater_chat_done = false;
        }
        self.layout.theater = on;
        self.layout.stirred = Some(std::time::Instant::now());
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
            eprintln!("theater: {}", if on { "on" } else { "off" });
        }
        cx.notify();
    }

    /// A stream's video window placed over this box (physical px of the window's client area).
    /// Placed anew, it lies on top: the windows of `above` are then placed again after it (the
    /// small ones over the big one, drawn after it).
    fn video_box(&self, id: u64, above: Vec<u64>, under: bool) -> impl IntoElement {
        let embedded = self.snap.watches.iter().find(|w| w.streamer == id).is_some_and(|w| w.embedded);
        let (core, placed) = (self.core.clone(), self.room.placed.clone());
        div().size_full().on_prepaint(move |b, window, _| {
            let rect = crate::ui::video_rect(embedded, b, window);
            let mut placed = placed.borrow_mut();
            if placed.get(&id) != Some(&rect) {
                // The big one under the small ones, whichever of their processes is quicker.
                core::video_place_z(&core, id, rect, under);
                placed.insert(id, rect);
                for a in &above {
                    placed.remove(a);
                }
            }
        })
    }

    /// A watched stream not on screen now: its video window away.
    fn video_away(&self, id: u64) {
        let mut placed = self.room.placed.borrow_mut();
        if placed.get(&id) != Some(&None) {
            core::video_place(&self.core, id, None);
            placed.insert(id, None);
        }
    }

    pub fn theater_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let me = self.snap.me;
        let watched: Vec<PeerView> = self.snap.peers.iter().filter(|p| p.streaming && p.id != me && p.watching).cloned().collect();
        let focus = self.stage_focus().unwrap_or(0);
        let main = watched.iter().find(|p| p.id == focus).cloned();
        let others: Vec<PeerView> = watched.iter().filter(|p| p.id != focus).cloned().collect();
        // Another stream big now: the others are placed again after it, so they lie on top.
        if self.layout.theater_main != main.as_ref().map(|p| p.id) {
            self.layout.theater_main = main.as_ref().map(|p| p.id);
            let mut placed = self.room.placed.borrow_mut();
            for p in &others {
                placed.remove(&p.id);
            }
        }
        let stirred = self.layout.stirred.is_some_and(|t| t.elapsed() < STIR_SHOWN) && std::env::var_os("STREAMER_DEBUG_THEATER_NO_THUMBS").is_none();
        if !stirred {
            for p in &others {
                self.video_away(p.id);
            }
        }
        let switch = |p: &PeerView, cx: &mut Context<Self>| {
            let id = p.id;
            div()
                .id(SharedString::from(format!("theater-to-{id}")))
                .keyed()
                .min_w_0()
                .truncate()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_sm()
                .text_color(rgb(color::muted()))
                .hover(|d| d.bg(rgb(color::hover())).text_color(rgb(color::bright())))
                .child(p.name.clone())
                .on_click(cx.listener(move |s, _, _, cx| s.set_stage_focus(id, cx)))
        };
        let bar = div()
            .h(px(40.))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(color::side()))
            .child(div().flex_none().px_1p5().rounded_sm().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child("LIVE"))
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(main.as_ref().map(|p| p.name.clone()).unwrap_or_default()))
            .child(div().w(px(1.)).h(px(18.)).flex_none().bg(rgb(color::line())))
            .children(others.iter().map(|p| switch(p, cx)))
            .child(div().flex_1())
            .children(main.as_ref().and_then(|p| self.snap.watches.iter().find(|w| w.streamer == p.id)).map(|w| self.sound_control(w, true, cx)))
            .children(main.as_ref().map(|p| self.fullscreen_button(p.id, cx)))
            .child(Button::new("theater-exit").cursor_pointer().small().icon(Icon::default().path("icons/minimize.svg")).label(t("theater.exit")).on_click(cx.listener(|s, _, _, cx| s.set_theater(false, cx))));
        let picture = div()
            .flex_1()
            .min_h_0()
            .relative()
            .bg(rgb(0x000000))
            .when_some(main.as_ref(), |d, p| d.child(self.video_box(p.id, if stirred { others.iter().map(|o| o.id).collect() } else { vec![] }, true)))
            .when(stirred && !others.is_empty(), |d| {
                d.child(div().absolute().left_0().right_0().bottom(px(16.)).flex().justify_center().gap_3().children(others.iter().map(|p| div().w(px(THUMB.0)).h(px(THUMB.1)).child(self.video_box(p.id, vec![], false)))))
            });
        // Under the picture: the message box (what is written shows over the picture for a
        // while) and "Chat history", which leaves theater for the room with its history open.
        // STREAMER_DEBUG_THEATER_NO_BOX: none, as before (the spoiled variant).
        let chat_room = std::env::var_os("STREAMER_DEBUG_THEATER_NO_BOX").is_none();
        let bottom = chat_room.then(|| {
            let unread = self.history_unread();
            div()
                .id("theater-chat")
                .flex_none()
                .bg(rgb(color::side()))
                .pt_3()
                .flex()
                .items_end()
                .child(div().flex_1().min_w_0().child(self.chat_composer(window, cx)))
                .child(
                    div()
                        .id("theater-history")
                        .keyed()
                        .flex_none()
                        .mr_4()
                        .mb_4()
                        .h(px(40.))
                        .px_3()
                        .rounded_lg()
                        .flex()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .bg(rgb(color::input()))
                        .text_color(rgb(color::text()))
                        .hover(|s| s.bg(rgb(color::hover())).text_color(rgb(color::bright())))
                        .child(format!("{} ▸", t("lay.history")))
                        .when(unread > 0, |d| d.child(div().px_1p5().rounded_full().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child(unread.to_string())))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.set_theater(false, cx);
                            s.set_history(true, cx);
                        })),
                )
        });
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() && bottom.is_some() && !self.layout.theater_box_said {
            self.layout.theater_box_said = true;
            eprintln!("theater: message box shown");
        }
        div().id("theater").size_full().flex().flex_col().child(bar).child(picture).children(bottom).into_any_element()
    }
}
