//! The window (0.3): the rail (Home, then the rooms) | the room's channels (its chat, who is
//! live, voice) or Home's private chats | the middle: tabs (the chat; the studio while we are
//! live), the streams we watch on a stage over the chat (its height dragged, or folded into a
//! line) | the people in the room (can be hidden). Design: canvas "Backseat layouts", page
//! "Variant 1+3".

use crate::i18n::{t, tf, tu};
use crate::{avatar, color, icon_button, row, set_setting, settings, side_link_badge, voice_avatar, voice_link, Room, Shell};
use backseat_core::{self as core, chats, PeerView};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The stage's height, at the least and at the most (px); the chat keeps the rest.
const STAGE_MIN: f32 = 160.;
const CHAT_MIN: f32 = 200.;

pub struct Layout {
    /// The people column shows.
    pub people: bool,
    /// The studio tab is open (while we are live).
    pub studio: bool,
    /// The stage's height (px), as last dragged.
    pub stage_h: f32,
    /// The stage folded into one line.
    pub stage_folded: bool,
    /// A drag of the stage's edge: (pointer y at its start, height then).
    drag: Option<(f32, f32)>,
}

impl Default for Layout {
    fn default() -> Self {
        let s = settings();
        Layout {
            people: s.get("layout.people").and_then(|v| v.as_bool()).unwrap_or(true),
            studio: false,
            stage_h: s.get("layout.stage").and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(380.).max(STAGE_MIN),
            stage_folded: s.get("layout.folded").and_then(|v| v.as_bool()).unwrap_or(false),
            drag: None,
        }
    }
}

fn section(text: String) -> Div {
    div().px_4().pt_4().pb_1().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::muted())).child(text)
}

fn badge(n: u32) -> Div {
    div().px_1p5().rounded_full().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child(n.min(99).to_string())
}

/// A channel-like row in the side panel.
fn channel(id: SharedString, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .mx_2()
        .px_2()
        .py_1p5()
        .rounded_md()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .when(on, |d| d.bg(rgb(color::select())).text_color(rgb(color::bright())))
        .when(!on, |d| d.text_color(rgb(color::muted())).hover(|s| s.bg(rgb(color::hover())).text_color(rgb(color::bright()))))
}

impl Shell {
    /// The videos inside the window hide while what shows in the middle has no stage (Home,
    /// the studio, a folded stage).
    pub fn stage_hidden(&self) -> bool {
        self.chat.home || (self.layout.studio && self.snap.live.is_some()) || self.layout.stage_folded
    }

    fn set_people(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.people = on;
        // The people show where the search's results were.
        self.search.open = false;
        set_setting("layout.people", serde_json::Value::Bool(on));
        cx.notify();
    }

    fn fold_stage(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.stage_folded = on;
        set_setting("layout.folded", serde_json::Value::Bool(on));
        cx.notify();
    }

    /// Home: the private chats (`chat.home`).
    pub fn open_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let conv = self.chat.conv.clone().filter(|c| c.starts_with("dm:")).or_else(|| self.chat.dms.first().map(|d| d.conv.clone()));
        match conv {
            Some(c) => self.open_conv(Some(c), window, cx),
            None => {
                self.chat.home = true;
                cx.notify();
            }
        }
    }

    /// A person's private chat, from the people column or a voice member.
    pub fn message_person(&mut self, peer: u64, window: &mut Window, cx: &mut Context<Self>) {
        let key = chats::chat_peers(&self.snap.room).into_iter().find(|(id, _, _)| *id == peer).map(|(_, k, _)| k);
        if let Some(dm) = key.and_then(|k| chats::chat_dm(&k)) {
            self.open_conv(Some(dm), window, cx);
        }
    }

    /// The room's side panel: its name, channels (the chat, who is live, voice), then voice's
    /// bar and ours.
    pub fn side_room(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let direct = self.snap.direct.is_some();
        let title = if direct { t("direct.title").to_string() } else { self.snap.title.clone().or_else(|| self.current.as_ref().map(Room::label)).unwrap_or_else(|| "Backseat".into()) };
        let invite = self.current.clone().filter(|_| self.snap.connected && self.snap.direct.is_none());
        let me = self.snap.peers.iter().find(|p| p.me).map(|p| p.name.clone()).or_else(|| self.current.as_ref().map(|c| c.name.clone())).unwrap_or_default();
        let live = self.snap.live.is_some();
        let studio = self.layout.studio && live;
        let unread = chats::chat_unread_rooms().get(&self.snap.room).copied().unwrap_or(0);
        let streams: Vec<PeerView> = self.snap.peers.iter().filter(|p| p.streaming && !p.me).cloned().collect();
        let v = &self.snap.voice;
        let in_voice: Vec<PeerView> = self.snap.peers.iter().filter(|p| v.members.contains(&p.id)).cloned().collect();
        let shell = cx.entity().downgrade();
        let app_core = self.core.clone();
        div()
            .w(px(240.))
            .h_full()
            .flex_none()
            .bg(rgb(color::side()))
            .flex()
            .flex_col()
            .child(
                div()
                    .h_12()
                    .flex_none()
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(rgb(color::line()))
                    .child(div().flex_1().min_w_0().flex().items_center().overflow_hidden().whitespace_nowrap().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(title).when(direct, |d| d.child(crate::beta())))
                    .when_some(invite, |d, r| {
                        d.child(icon_button("invite", "icons/user-plus.svg", t("room.invite"), color::bright()).on_click(cx.listener(move |this, _, _, cx| this.copy_invite(&r, cx))))
                    })
                    .when(self.snap.connected, |d| d.child(icon_button("leave", "icons/log-out.svg", t("room.leave"), color::live()).on_click(cx.listener(|this, _, _, cx| this.leave(cx))))),
            )
            .child(
                div()
                    .id("channels")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(self.snap.connected, |d| {
                        d.child(section(tu("lay.text").to_string()))
                            .child(channel("ch-chat".into(), !studio).child(div().flex_1().truncate().child(format!("# {}", t("chat.room")))).when(unread > 0, |d| d.child(badge(unread))).on_click(cx.listener(|s, _, w, cx| {
                                s.layout.studio = false;
                                s.open_conv(None, w, cx);
                            })))
                            .child(section(tf("room.live", &[("n", &(streams.len() + live as usize))]).to_string()))
                            .when(live, |d| {
                                d.child(channel("ch-studio".into(), studio).child(div().size_2().rounded_full().bg(rgb(color::live()))).child(div().flex_1().truncate().child(t("lay.your_stream"))).child(div().text_xs().text_color(rgb(color::muted())).child(t("lay.studio"))).on_click(cx.listener(|s, _, _, cx| {
                                    s.layout.studio = true;
                                    cx.notify();
                                })))
                            })
                            .children(streams.iter().map(|p| {
                                let id = p.id;
                                channel(SharedString::from(format!("ch-live-{id}")), false)
                                    .child(div().size_2().rounded_full().bg(rgb(color::live())))
                                    .child(div().flex_1().truncate().child(p.name.clone()))
                                    .child(div().text_xs().text_color(rgb(if p.watching { color::text() } else { color::accent() })).child(t(if p.watching { "lay.watching" } else { "card.watch" })))
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.layout.studio = false;
                                        s.chat.home = false;
                                        if s.layout.stage_folded {
                                            s.fold_stage(false, cx);
                                        }
                                        if !s.snap.peers.iter().any(|p| p.id == id && p.watching) {
                                            s.watch_stream(id, cx);
                                        }
                                        cx.notify();
                                    }))
                            }))
                            .when(streams.is_empty() && !live, |d| d.child(div().px_4().py_1().text_sm().text_color(rgb(color::quiet())).child(t("lay.nobody_live"))))
                            .child(section(tf("voice.section", &[("n", &in_voice.len())]).to_string()))
                            .children(in_voice.iter().map(|p| {
                                let (id, name, me) = (p.id, p.name.clone(), p.me);
                                let muted = if p.me { v.mic_muted || v.deafened } else { v.muted.contains(&p.id) };
                                let deaf = if p.me { v.deafened } else { v.deaf.contains(&p.id) };
                                let left_name = name.clone();
                                row()
                                    .id(SharedString::from(format!("voice-member-{id}")))
                                    .py_1()
                                    .when(!me, |d| d.cursor_pointer().rounded_md().hover(|s| s.bg(rgb(color::hover()))))
                                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                        if !me {
                                            this.open_voice_menu(id, name.clone(), e.position, window, cx);
                                        }
                                    }))
                                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                        if !me {
                                            this.open_voice_menu(id, left_name.clone(), e.position, window, cx);
                                        }
                                    }))
                                    .child(voice_avatar(&p.name, v.speaking.contains(&p.id)))
                                    .child(div().flex_1().min_w_0().truncate().text_color(rgb(if v.speaking.contains(&p.id) { color::bright() } else { color::text() })).child(p.name.clone()))
                                    .children(side_link_badge(id, voice_link(v, id), shell.clone()))
                                    .when(!me && crate::voice_ui::muted_here(&app_core, v.joined, id, &p.name), |d| d.child(div().id(SharedString::from(format!("muted-here-{id}"))).text_color(rgb(color::muted())).child(Icon::default().path("icons/volume-x.svg").small())))
                                    .when(muted, |d| d.child(div().text_color(rgb(color::live())).child(Icon::default().path("icons/mic-off.svg").small())))
                                    .when(deaf, |d| d.child(div().text_color(rgb(color::live())).child(Icon::default().path("icons/headphone-off.svg").small())))
                            }))
                            .when(!v.joined, |d| {
                                d.child(
                                    row()
                                        .id("join-voice")
                                        .mx_2()
                                        .px_2()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .text_color(rgb(color::muted()))
                                        .hover(|s| s.bg(rgb(color::hover())).text_color(rgb(color::bright())))
                                        .child(Icon::default().path("icons/headphones.svg").small())
                                        .child(t("voice.join"))
                                        .on_click(cx.listener(|s, _, _, cx| s.join_voice(cx))),
                                )
                            })
                    }),
            )
            .when(self.snap.connected && (self.snap.voice.joined || self.snap.voice.elsewhere.is_some()), |d| d.child(self.voice_bar(cx)))
            .child(self.user_bar(&me, live, cx))
    }

    /// Our name, live or not, the settings, and "Go live".
    fn user_bar(&self, me: &str, live: bool, cx: &mut Context<Self>) -> impl IntoElement {
        row()
            .h(px(56.))
            .flex_none()
            .bg(rgb(color::bar()))
            .child(avatar(me))
            .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD).child(me.to_string())).child(div().truncate().text_xs().text_color(rgb(if live { 0xff9aa0 } else { color::muted() })).child(match &self.snap.live {
                Some(l) => crate::room::live_for(l.since_secs),
                None => t("room.not_live"),
            })))
            .child(icon_button("settings-btn", "icons/settings.svg", t("set.open"), color::bright()).on_click(cx.listener(|s, _, w, cx| s.open_settings(crate::dialogs::SetTab::General, w, cx))))
            .when(self.snap.connected && !live, |d| {
                d.child(Button::new("go-live").cursor_pointer().primary().small().icon(Icon::default().path("icons/monitor.svg")).tooltip(t("room.go_live")).on_click(cx.listener(|s, _, w, cx| s.open_golive(false, w, cx))))
            })
    }

    /// Home's side panel: every private chat, newest first, then people online in a shared
    /// room with none yet.
    pub fn side_home(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = self.current.as_ref().map(|c| c.name.clone()).unwrap_or_default();
        let cur = self.chat.current();
        let label = |room: &str| self.rooms.iter().find(|r| r.room == room).map(Room::label).unwrap_or_else(|| room.to_string());
        div()
            .w(px(240.))
            .h_full()
            .flex_none()
            .bg(rgb(color::side()))
            .flex()
            .flex_col()
            .child(div().h_12().flex_none().px_4().flex().items_center().border_b_1().border_color(rgb(color::line())).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(t("lay.home")))
            .child(
                div()
                    .id("dms")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt_2()
                    .children(self.chat.dms.iter().enumerate().map(|(i, d)| {
                        let conv = d.conv.clone();
                        let on = d.conv == cur;
                        let sub = match &d.via {
                            Some(r) => tf("lay.online_in", &[("room", &label(r))]).to_string(),
                            None => t("lay.offline").to_string(),
                        };
                        channel(SharedString::from(format!("dm-{i}")), on)
                            .py_1()
                            .when(d.via.is_none(), |x| x.opacity(0.65))
                            .child(avatar(&d.name))
                            .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().child(d.name.clone())).child(div().truncate().text_xs().text_color(rgb(color::quiet())).child(sub)))
                            .when(d.unread > 0, |x| x.child(badge(d.unread)))
                            .on_click(cx.listener(move |s, _, w, cx| s.open_conv(Some(conv.clone()), w, cx)))
                    }))
                    .when(self.chat.dms.is_empty(), |d| d.child(div().px_4().py_3().text_sm().text_color(rgb(color::quiet())).child(t("lay.no_dms")))),
            )
            .child(self.user_bar(&me, self.snap.live.is_some(), cx))
    }

    /// Home's middle: the private chat on screen.
    pub fn center_home(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let cur = self.chat.current();
        let d = self.chat.dms.iter().find(|d| d.conv == cur).cloned();
        let label = |room: &str| self.rooms.iter().find(|r| r.room == room).map(Room::label).unwrap_or_else(|| room.to_string());
        let header = div()
            .h_12()
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(rgb(color::line()))
            .when_some(d.clone(), |h, d| {
                h.child(avatar(&d.name).size_6().text_xs()).child(div().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(d.name.clone())).child(div().text_xs().text_color(rgb(if d.via.is_some() { color::green() } else { color::quiet() })).child(match &d.via {
                    Some(r) => tf("lay.online_in", &[("room", &label(r))]).to_string(),
                    None => t("lay.offline").to_string(),
                }))
            })
            .child(div().flex_1())
            .child(self.search_box());
        let body = if d.is_some() { self.chat_body(window, cx) } else { div().flex_1().flex().items_center().justify_center().text_color(rgb(color::muted())).child(t("lay.no_dms")).into_any_element() };
        div().flex_1().h_full().min_w_0().bg(rgb(color::main())).flex().flex_col().child(header).child(body).into_any_element()
    }

    /// The people in the room: online here, then in another room.
    pub fn people_column(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut here: Vec<&PeerView> = self.snap.peers.iter().filter(|p| !p.away || p.me).collect();
        here.sort_by_key(|p| !p.streaming);
        let away: Vec<&PeerView> = self.snap.peers.iter().filter(|p| p.away && !p.me).collect();
        let person = |p: &PeerView, cx: &mut Context<Self>| {
            let (id, me) = (p.id, p.me);
            row()
                .id(SharedString::from(format!("person-{id}")))
                .mx_2()
                .px_2()
                .rounded_md()
                .when(p.away && !me, |d| d.opacity(0.55))
                .when(!me, |d| d.cursor_pointer().hover(|s| s.bg(rgb(color::hover()))))
                .child(avatar(&p.name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_color(rgb(if me { color::bright() } else { color::text() })).child(if me { format!("{} ({})", p.name, t("room.you")) } else { p.name.clone() }))
                        .when(p.away && !me, |d| d.child(div().id(SharedString::from(format!("away-{id}"))).truncate().text_xs().text_color(rgb(color::muted())).child(t("room.away")))),
                )
                .when(p.streaming, |d| d.child(div().px_1p5().rounded_sm().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child("LIVE")))
                .when(!me, |d| d.on_click(cx.listener(move |s, _, w, cx| s.message_person(id, w, cx))))
        };
        div()
            .id("people")
            .w(px(220.))
            .h_full()
            .flex_none()
            .bg(rgb(color::side()))
            .overflow_y_scroll()
            .pb_3()
            .child(section(tf("lay.online", &[("n", &here.len())]).to_string()))
            .children(here.iter().map(|p| person(p, cx)).collect::<Vec<_>>())
            .when(!away.is_empty(), |d| d.child(section(tf("lay.elsewhere", &[("n", &away.len())]).to_string())).children(away.iter().map(|p| person(p, cx)).collect::<Vec<_>>()))
    }

    /// The room's middle: tabs (chat, studio), the stage with the streams we watch over the
    /// chat, who else is live.
    pub fn center_room(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let me = self.snap.me;
        let watched: Vec<PeerView> = self.snap.peers.iter().filter(|p| p.streaming && p.id != me && p.watching).cloned().collect();
        let others: Vec<PeerView> = self.snap.peers.iter().filter(|p| p.streaming && p.id != me && !p.watching).cloned().collect();
        let live = self.snap.live.clone();
        let studio = self.layout.studio && live.is_some();
        let unread = chats::chat_unread_rooms().get(&self.snap.room).copied().unwrap_or(0);
        let tab = |id: &'static str, label: String, on: bool| {
            div()
                .id(id)
                .h(px(30.))
                .px_3()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded_md()
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(color::select())).text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| d.text_color(rgb(color::muted())).hover(|s| s.bg(rgb(color::hover()))))
                .child(label)
        };
        let header = div()
            .h_12()
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(rgb(color::line()))
            .child(tab("tab-chat", format!("# {}", t("chat.room")), !studio).when(unread > 0 && studio, |d| d.child(badge(unread))).on_click(cx.listener(|s, _, _, cx| {
                s.layout.studio = false;
                cx.notify();
            })))
            .when(live.is_some(), |d| {
                d.child(tab("tab-studio", t("lay.studio").to_string(), studio).child(div().px_1().rounded_sm().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child("LIVE")).on_click(cx.listener(|s, _, _, cx| {
                    s.layout.studio = true;
                    cx.notify();
                })))
            })
            .child(div().flex_1())
            .when_some(live.clone().filter(|_| studio), |d, l| {
                d.child(div().text_xs().text_color(rgb(color::muted())).child(format!("{} {} · {}", crate::room::short_quality(&l.ceiling), t("unit.mbit"), l.encoder)))
                    .child(Button::new("change-live").cursor_pointer().small().label(t("live.change")).on_click(cx.listener(|s, _, w, cx| s.open_golive(true, w, cx))))
                    .child(Button::new("end-live").cursor_pointer().danger().small().label(t("live.end")).on_click(cx.listener(|s, _, _, cx| {
                        core::end_live(&s.core);
                        s.tick(cx);
                    })))
            })
            .child(self.search_box())
            .when(self.snap.direct.is_none(), |d| {
                let on = self.layout.people;
                d.child(icon_button("people-toggle", "icons/users.svg", t(if on { "lay.hide_people" } else { "lay.show_people" }), color::bright()).when(on, |b| b.text_color(rgb(color::bright()))).on_click(cx.listener(move |s, _, _, cx| s.set_people(!on, cx))))
            });
        // What is said under the header: an error, a hint (a throttled video), reconnecting.
        let hint = self.snap.watches.iter().find(|w| w.received_fps > 20.0 && w.shown_fps < w.received_fps * 0.8).map(|w| {
            let name = self.snap.peers.iter().find(|p| p.id == w.streamer).map(|p| p.name.clone()).unwrap_or("?".into());
            tf("hint.background", &[("name", &name), ("shown", &w.shown_fps.round()), ("rx", &w.received_fps.round())]).to_string()
        });
        let hint = if self.snap.reconnecting { Some(t("notice.reconnecting").to_string()) } else { hint };
        let notice = self.error.clone();
        let line = match (&notice, &hint) {
            (Some(n), _) => Some((n.clone(), 0x3b2326, 0xffb4b4)),
            (None, Some(h)) => Some((h.clone(), 0x3a3220, 0xf0d48a)),
            _ => None,
        };
        if studio {
            let l = live.clone().unwrap();
            let body = div().id("below").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.room.below).child(div().px_4().py_4().flex().flex_col().gap_4().when_some(line, |d, (text, bg, fg)| d.child(div().p_3().rounded_md().bg(rgb(bg)).text_color(rgb(fg)).child(text))).child(self.live_panel(&l))).vertical_scrollbar(&self.room.below);
            return div().flex_1().h_full().min_w_0().bg(rgb(color::main())).flex().flex_col().child(header).child(body).into_any_element();
        }
        // The stage's height: as dragged, but the chat keeps at least CHAT_MIN.
        let avail = f32::from(window.viewport_size().height) - 48. - 60.;
        let stage_h = self.layout.stage_h.clamp(STAGE_MIN, (avail - CHAT_MIN).max(STAGE_MIN));
        let folded = self.layout.stage_folded;
        let names = watched.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(", ");
        let stage = (!watched.is_empty()).then(|| {
            if folded {
                div()
                    .id("stage-folded")
                    .flex_none()
                    .mx_4()
                    .mt_3()
                    .h(px(44.))
                    .px_3()
                    .rounded_lg()
                    .bg(rgb(color::code()))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(color::hover())))
                    .child(div().size_2().rounded_full().bg(rgb(color::live())))
                    .child(div().flex_1().truncate().child(tf("lay.watching_who", &[("who", &names)])))
                    .child(div().text_xs().text_color(rgb(color::muted())).child(t("lay.unfold")))
                    .on_click(cx.listener(|s, _, _, cx| s.fold_stage(false, cx)))
                    .into_any_element()
            } else {
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(div().h(px(stage_h)).flex().flex_col().child(self.stage(&watched, cx)))
                    .child(
                        div()
                            .id("stage-edge")
                            .h(px(14.))
                            .mx_4()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor(CursorStyle::ResizeRow)
                            .child(div().flex_1())
                            .child(div().w(px(44.)).h(px(4.)).rounded_full().bg(rgb(color::strong())))
                            .child(div().flex_1().flex().justify_end().child(div().id("stage-fold").cursor_pointer().text_xs().text_color(rgb(color::quiet())).hover(|s| s.text_color(rgb(color::bright()))).child(t("lay.fold")).on_click(cx.listener(|s, _, _, cx| s.fold_stage(true, cx)))))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |s, e: &MouseDownEvent, _, _| s.layout.drag = Some((f32::from(e.position.y), stage_h)))),
                    )
                    .into_any_element()
            }
        });
        let also = (!others.is_empty()).then(|| {
            div().flex_none().mx_4().mt_2().flex().flex_wrap().items_center().gap_2().text_sm().text_color(rgb(color::muted())).child(t("room.also_live")).children(others.iter().map(|p| {
                let id = p.id;
                div()
                    .id(SharedString::from(format!("watch-{id}")))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(26.))
                    .px_2p5()
                    .rounded_full()
                    .bg(rgb(color::code()))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(color::hover())))
                    .child(div().size_2().rounded_full().bg(rgb(color::live())))
                    .child(div().text_color(rgb(color::text())).child(p.name.clone()))
                    .child(div().text_color(rgb(color::accent())).child(t("card.watch")))
                    .on_click(cx.listener(move |s, _, _, cx| s.watch_stream(id, cx)))
            }))
        });
        let chat = self.chat_body(window, cx);
        let overflow = self.room.overflow.clone();
        div()
            .id("center")
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(rgb(color::main()))
            .flex()
            .flex_col()
            .child(header)
            .when_some(line, |d, (text, bg, fg)| {
                let tip = text.clone();
                d.child(div().id("below-line").mx_4().mt_2().h(px(30.)).flex_none().flex().items_center().px_3().rounded_md().bg(rgb(bg)).text_color(rgb(fg)).text_xs().tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)).child(div().min_w_0().truncate().child(text)))
            })
            .children(stage)
            .children(also)
            // The spoiled variant for the watch gate's check: a block that does not shrink.
            .when(std::env::var_os("STREAMER_DEBUG_TALL_BELOW").is_some(), |d| d.child(div().flex_none().h(px(600.))))
            .child(chat)
            // Tests: where the middle ends against the window's bottom.
            .child(canvas(move |b, w, _| overflow.set((f32::from(b.origin.y) - f32::from(w.viewport_size().height)).max(0.)), |_, _, _, _| {}).w_full().h(px(0.)).flex_none())
            // Dragging the stage's edge: anywhere over the middle, until the button is let go.
            .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                if let Some((y0, h0)) = s.layout.drag {
                    if e.pressed_button == Some(MouseButton::Left) {
                        s.layout.stage_h = (h0 + f32::from(e.position.y) - y0).clamp(STAGE_MIN, (avail - CHAT_MIN).max(STAGE_MIN));
                        cx.notify();
                    } else {
                        s.end_drag();
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, _| s.end_drag()))
            .into_any_element()
    }

    fn end_drag(&mut self) {
        if self.layout.drag.take().is_some() {
            set_setting("layout.stage", serde_json::Value::from(self.layout.stage_h as f64));
        }
    }
}
