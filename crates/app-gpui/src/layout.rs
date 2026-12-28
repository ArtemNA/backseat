//! The window (0.3): the rail (Home, then the rooms) | the room's channels (its chat, who is
//! live, voice) or Home's private chats | the middle: tabs (the chat; the studio while we are
//! live), the streams we watch on a stage over the chat (its height dragged, or folded into a
//! line) | the people in the room (can be hidden). Design: canvas "Backseat layouts", page
//! "Variant 1+3".

use crate::i18n::{t, tf, tu};
use crate::ui::Keyed as _;
use crate::{avatar, color, icon_button, row, set_setting, settings, voice_avatar, voice_link, Room, Shell};
use backseat_core::{self as core, chats, PeerView};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The stage's height, at the least and at the most (px); the chat keeps the rest.
const STAGE_MIN: f32 = 160.;
const CHAT_MIN: f32 = 200.;
/// Narrower windows (px): the people column hides (opened on demand); then one column with
/// tabs (chat, streams, people), the rooms and channels in a drawer.
pub const MEDIUM: f32 = 1100.;
pub const NARROW: f32 = 760.;
/// The stage's height at most in a narrow window (a small player over the chat).
const MINI_H: f32 = 260.;
/// The side panel's and the people column's widths, at the least and at the most (px).
pub const SIDE_W: (f32, f32) = (200., 380.);
pub const PEOPLE_W: (f32, f32) = (180., 360.);
pub const HISTORY_W: (f32, f32) = (260., 560.);

pub struct Layout {
    /// The people column shows.
    pub people: bool,
    /// The studio tab is open (while we are live).
    pub studio: bool,
    /// The stage's height (px), as last dragged.
    pub stage_h: f32,
    /// The stage folded into one line.
    pub stage_folded: bool,
    /// The chat folded into one line under the streams (they take the height).
    pub chat_folded: bool,
    /// A drag of the stage's edge: (pointer y at its start, height then).
    drag: Option<(f32, f32)>,
    /// The window's width at the last draw (px).
    pub width: f32,
    /// A narrow window's tab: 0 the chat, 1 the streams, 2 the people.
    pub tab: u8,
    /// A narrow window's drawer (the rail and the channels) is open.
    pub drawer: bool,
    /// The people column opened in a medium window (not kept: a wider window shows it).
    people_medium: bool,
    /// The stream-first layout's people column (off by default: the stream takes the width, as
    /// theater; it and the chat history share the right side, one at a time).
    pub people_watch: bool,
    /// The side panel's and the people column's widths (px), as last dragged.
    pub side_w: f32,
    pub people_w: f32,
    /// The stream-first layout's chat history column shows (else only the message box under the
    /// streams), and its width (px).
    pub history: bool,
    pub history_w: f32,
    /// How several watched streams share the stage: 0 by their number (2 side by side, 3 one
    /// large and two small, 4 a 2x2 grid), 1 all in a row, 2 the highlighted one large, 3 a grid.
    pub arrange: u8,
    /// The watched stream picked last (its bar, or a click on its picture): highlighted, its
    /// sound at its volume, the others' quieter.
    pub focus: Option<u64>,
    /// What was done on each watched picture, as last read (`sync_stage_focus`).
    clicks: std::collections::HashMap<u64, core::VideoInput>,
    /// Theater mode (T, or its button): the highlighted stream on the whole window.
    pub theater: bool,
    /// The mouse last moved over the theater's picture (its other streams show for a while).
    pub stirred: Option<std::time::Instant>,
    /// The pointer moved on a picture since `poll_video_input` last looked.
    over_video: bool,
    /// The stream the theater showed big at its last draw.
    pub theater_main: Option<u64>,
    /// Tests: "theater: message box shown" said once.
    pub theater_box_said: bool,
    /// The chat was put back to the room's as theater came on (`theater_chat_to_room`).
    pub theater_chat_done: bool,
    /// Watching, the "Chat only" tab (0.5 item 7): the chat on the whole middle, the stream still
    /// going (its sound plays, its picture hidden), a bar over the chat says so. Not kept: each
    /// watch starts on the stream.
    pub chat_only: bool,
    /// The highlight and the watches it was last sent for.
    focus_sent: Option<(Option<u64>, Vec<u64>)>,
    /// A drag of a column's edge: (which: 0 the side panel, 1 the people), pointer x at its
    /// start, the width then.
    col_drag: Option<(u8, f32, f32)>,
}

impl Default for Layout {
    fn default() -> Self {
        let s = settings();
        Layout {
            people: s.get("layout.people").and_then(|v| v.as_bool()).unwrap_or(true),
            studio: false,
            stage_h: s.get("layout.stage").and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(380.).max(STAGE_MIN),
            stage_folded: s.get("layout.folded").and_then(|v| v.as_bool()).unwrap_or(false),
            chat_folded: s.get("layout.chat_folded").and_then(|v| v.as_bool()).unwrap_or(false),
            drag: None,
            width: 1280.,
            tab: 0,
            drawer: false,
            people_medium: false,
            people_watch: s.get("layout.people_watch").and_then(|v| v.as_bool()).unwrap_or(false),
            side_w: s.get("layout.side_w").and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(240.).clamp(SIDE_W.0, SIDE_W.1),
            people_w: s.get("layout.people_w").and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(220.).clamp(PEOPLE_W.0, PEOPLE_W.1),
            col_drag: None,
            history: s.get("layout.history").and_then(|v| v.as_bool()).unwrap_or(false),
            history_w: s.get("layout.history_w").and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(340.).clamp(HISTORY_W.0, HISTORY_W.1),
            arrange: s.get("layout.arrange").and_then(|v| v.as_u64()).map(|v| v.min(3) as u8).unwrap_or(0),
            focus: None,
            clicks: Default::default(),
            focus_sent: None,
            theater: false,
            stirred: None,
            over_video: false,
            theater_main: None,
            theater_box_said: false,
            theater_chat_done: false,
            chat_only: false,
        }
    }
}

/// Where we stream, sit in voice and watch: marks on the rail, lines over our bar. Read once
/// a tick (`refresh_activity`), not at each draw: reading the sessions takes their locks.
#[derive(Clone, Default)]
pub struct Activity {
    pub live: Option<String>,
    pub voice: Option<String>,
    pub watching: Vec<String>,
}

impl Activity {
    /// A room's mark on the rail: what, its colour, its icon. Live first, then voice, then
    /// watching.
    pub fn mark(&self, room: &str) -> Option<(&'static str, u32, &'static str)> {
        if self.live.as_deref() == Some(room) {
            Some(("live", color::live(), "icons/monitor.svg"))
        } else if self.voice.as_deref() == Some(room) {
            Some(("voice", color::green(), "icons/headphones.svg"))
        } else if self.watching.iter().any(|w| w == room) {
            Some(("watch", color::accent(), "icons/play.svg"))
        } else {
            None
        }
    }
}

/// A small text button under the stage (fold the streams, the chat).
fn fold_button(id: &'static str, label: String, _cx: &mut Context<Shell>) -> Button {
    Button::new(id).small().cursor_pointer().label(label)
}

fn section(text: String) -> Div {
    div().px_4().pt_4().pb_1().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::muted())).child(text)
}

fn badge(n: u32) -> Div {
    div().flex_none().px_1p5().rounded_full().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child(n.min(99).to_string())
}

/// A channel-like row in the side panel.
fn channel(id: SharedString, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .keyed()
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

/// Someone live, in the side panel: their picture, their name, the game.
/// `secs`: how long they stream; before the game, whose name may be cut.
fn live_row(id: SharedString, who: &str, title: String, secs: Option<u64>, game: Option<String>, on: bool) -> Stateful<Div> {
    let under: Vec<String> = secs.map(|s| crate::how_long(s).to_string()).into_iter().chain(game).collect();
    div()
        .id(id)
        .keyed()
        .mx_2()
        .px_2()
        .py_1p5()
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded_md()
        .cursor_pointer()
        .when(on, |d| d.bg(rgb(color::select())))
        .hover(|s| s.bg(rgb(color::hover())))
        .child(avatar(who).size(px(28.)).text_xs())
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
                        .gap_1p5()
                        .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(title))
                        .child(div().size(px(7.)).flex_none().rounded_full().bg(rgb(color::live()))),
                )
                .when(!under.is_empty(), |d| d.child(div().truncate().text_xs().text_color(rgb(color::muted())).child(under.join(" · ")))),
        )
}

/// Whether pointing at `p`, who streams, shows a picture of it: only of one that a click would
/// start to watch.
fn still_shown(p: &PeerView) -> bool {
    p.streaming && !p.watching && p.streams == Some(true)
}

/// In place of "Watch" on a stream that cannot reach us: over the relay, which takes none. A click
/// on its row says the same.
fn no_stream_mark(id: u64) -> Stateful<Div> {
    div().id(SharedString::from(format!("no-stream-{id}"))).flex_none().text_color(rgb(color::muted())).tooltip(crate::tip::tip(t("relay.no_stream"))).child(Icon::default().path("icons/server.svg").small())
}

impl Shell {
    /// The videos inside the window hide while what shows in the middle has no stage (Home,
    /// the studio, a folded stage).
    /// In a narrow window: also under the drawer, on the people tab, behind the search, and on
    /// the chat tab while folded (the streams tab shows them even then).
    pub fn stage_hidden(&self) -> bool {
        let studio = self.layout.studio && self.snap.live.is_some();
        if self.narrow() {
            return self.layout.drawer || self.chat.home || studio || self.search.open || self.layout.tab == 2 || (self.layout.tab == 0 && self.layout.stage_folded);
        }
        self.chat.home || studio || self.layout.stage_folded || self.chat_only()
    }

    /// The open chat's messages are not on screen: something else is in their place (our stream's
    /// page, a narrow window's other tabs or its search), or the chat is folded or its history
    /// closed under a stream. As `center_room` and `narrow_body` draw it; theater apart.
    pub fn history_hidden(&self) -> bool {
        let narrow = self.narrow();
        if narrow && self.search.open {
            return true;
        }
        if self.chat.home {
            return false;
        }
        if self.layout.studio && self.snap.live.is_some() {
            return true;
        }
        if narrow {
            return self.layout.tab != 0;
        }
        if self.stream_first() {
            return !self.layout.history;
        }
        let me = self.snap.me;
        self.layout.chat_folded && !self.layout.stage_folded && !self.chat_only() && self.snap.peers.iter().any(|p| p.streaming && p.id != me && p.watching)
    }

    /// The "Chat only" tab is on (a wide or medium window: a narrow one has its own tabs).
    /// STREAMER_DEBUG_CHAT_ONLY_VIDEO: the stream's picture stays shown under it (the spoiled
    /// variant of `chat-only-gate`).
    pub fn chat_only(&self) -> bool {
        self.layout.chat_only && !self.narrow() && std::env::var_os("STREAMER_DEBUG_CHAT_ONLY_VIDEO").is_none()
    }

    /// The "Stream" / "Chat only" tabs while watching.
    pub fn set_chat_only(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.studio = false;
        if self.layout.chat_only != on {
            self.layout.chat_only = on;
            eprintln!("layout: chat only {}", if on { "on" } else { "off" });
        }
        cx.notify();
    }

    /// STREAMER_DEBUG_NO_NARROW: never (the width gate's spoiled variant).
    pub fn narrow(&self) -> bool {
        self.layout.width < NARROW && std::env::var_os("STREAMER_DEBUG_NO_NARROW").is_none()
    }

    /// The people column shows (a wide window: as kept; a medium one: when opened).
    pub fn people_shown(&self) -> bool {
        // Watching (stream-first): only when asked for there, and not with the history open
        // (one column on the right at a time). STREAMER_DEBUG_PEOPLE_UNDER_HISTORY: as before
        // (the people's own switch, hidden behind the history: the spoiled variant).
        if self.stream_first() && std::env::var_os("STREAMER_DEBUG_PEOPLE_UNDER_HISTORY").is_none() {
            return self.layout.people_watch && !self.layout.history;
        }
        if self.layout.width < MEDIUM {
            self.layout.people_medium
        } else {
            self.layout.people
        }
    }

    pub fn activity(&self) -> Activity {
        self.act.clone()
    }

    /// Reads where we stream, sit in voice and watch (each tick). Our stream's room from its
    /// session alone: its settings would wait on the stream's own lock (a stream starting).
    /// STREAMER_DEBUG_NO_MARKS: nothing (the marks gate's spoiled variant).
    pub fn refresh_activity(&mut self) {
        if std::env::var_os("STREAMER_DEBUG_NO_MARKS").is_some() {
            self.act = Activity::default();
            return;
        }
        let v = &self.snap.voice;
        self.act = Activity {
            live: core::live_session(&self.core).map(|s| s.room.clone()),
            voice: v.elsewhere.clone().or_else(|| (v.joined && self.snap.connected).then(|| self.snap.room.clone())),
            watching: core::watching_rooms(&self.core),
        };
    }

    /// Over our bar, where the room on screen does not show it: "Live in …", "Watching in …";
    /// a click opens that room.
    /// The lines' texts with their room codes (tests).
    pub fn activity_texts(&self) -> Vec<String> {
        self.activity_rows().into_iter().map(|(id, text, _, code)| format!("{id}:{code}:{text}")).collect()
    }

    fn activity_rows(&self) -> Vec<(&'static str, String, u32, String)> {
        let act = self.activity();
        let here = (!self.chat.home && self.snap.connected).then(|| self.snap.room.clone());
        let label = |code: &str| self.rooms.iter().find(|r| r.room == code).map(Room::label).unwrap_or_else(|| code.to_string());
        let mut lines: Vec<(&'static str, String, u32, String)> = vec![];
        if let Some(r) = act.live.filter(|r| Some(r) != here.as_ref()) {
            lines.push(("act-live", tf("lay.live_in", &[("room", &label(&r))]).to_string(), color::live(), r));
        }
        for r in act.watching.into_iter().filter(|r| Some(r) != here.as_ref()) {
            lines.push(("act-watch", tf("lay.watching_in", &[("room", &label(&r))]).to_string(), color::accent(), r));
        }
        lines
    }

    fn activity_lines(&self, cx: &mut Context<Self>) -> Option<Div> {
        let lines = self.activity_rows();
        if lines.is_empty() {
            return None;
        }
        Some(div().flex_none().py_1().bg(rgb(color::bar())).border_b_1().border_color(rgb(color::line())).children(lines.into_iter().enumerate().map(|(i, (id, text, c, code))| {
            div()
                .id((id, i))
                .keyed()
                .mx_2()
                .px_2()
                .py_1()
                .rounded_md()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(color::hover())))
                .child(div().size_2().flex_none().rounded_full().bg(rgb(c)))
                .child(div().flex_1().min_w_0().truncate().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::text())).child(text))
                .on_click(cx.listener(move |s, _, _, cx| s.open_room_code(&code, cx)))
        })))
    }

    /// Opens a saved room by its code (from Home, a line over our bar, a private chat's
    /// "online in").
    pub fn open_room_code(&mut self, code: &str, cx: &mut Context<Self>) {
        if let Some(r) = self.rooms.iter().find(|r| r.room == code).cloned() {
            self.chat.home = false;
            self.chat.conv = None;
            self.open_room(r, cx);
            cx.notify();
        }
    }

    fn set_people(&mut self, on: bool, cx: &mut Context<Self>) {
        // The people show where the search's results were.
        self.search.open = false;
        if self.stream_first() && std::env::var_os("STREAMER_DEBUG_PEOPLE_UNDER_HISTORY").is_none() {
            // Watching: the people in place of the history.
            self.layout.people_watch = on;
            set_setting("layout.people_watch", serde_json::Value::Bool(on));
            if on && self.layout.history {
                self.layout.history = false;
                set_setting("layout.history", serde_json::Value::Bool(false));
            }
            if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
                eprintln!("layout: people {}", if on { "shown" } else { "hidden" });
            }
            cx.notify();
            return;
        }
        if self.layout.width < MEDIUM {
            self.layout.people_medium = on;
        } else {
            self.layout.people = on;
            set_setting("layout.people", serde_json::Value::Bool(on));
        }
        cx.notify();
    }

    /// One of the two folds at a time: folding the streams unfolds the chat, and back.
    pub fn fold_stage(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.stage_folded = on;
        set_setting("layout.folded", serde_json::Value::Bool(on));
        if on && self.layout.chat_folded {
            self.fold_chat(false, cx);
        }
        cx.notify();
    }

    pub fn fold_chat(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.chat_folded = on;
        set_setting("layout.chat_folded", serde_json::Value::Bool(on));
        if on && self.layout.stage_folded {
            self.fold_stage(false, cx);
        }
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
    /// STREAMER_DEBUG_WRITE_NOOP: nothing (the voice menu gate's spoiled variant).
    pub fn message_person(&mut self, peer: u64, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("STREAMER_DEBUG_WRITE_NOOP").is_some() {
            return;
        }
        let key = chats::chat_peers(&self.snap.room).into_iter().find(|(id, _, _)| *id == peer).map(|(_, k, _)| k)
            // Shown by the device we have no link with yet: the person is known all the same.
            .or_else(|| core::devices::person(&self.snap.room, peer));
        if let Some(dm) = key.and_then(|k| chats::chat_dm(&k)) {
            self.open_conv(Some(dm), window, cx);
        }
    }

    /// The room's side panel: its name, channels (the chat, who is live, voice), then voice's
    /// bar and ours.
    pub fn side_room(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let direct = self.snap.direct.is_some();
        let title = if direct { t("direct.title").to_string() } else { self.snap.title.clone().or_else(|| self.current.as_ref().map(Room::label)).unwrap_or_else(|| "Backseat".into()) };
        // The open room: its name opens its menu, and its invite is one click away.
        let open = self.current.clone().filter(|_| self.snap.connected && !direct);
        let copied = open.as_ref().is_some_and(|r| self.just_copied(&r.room));
        let me = self.snap.peers.iter().find(|p| p.me).map(|p| p.name.clone()).or_else(|| self.current.as_ref().map(|c| c.name.clone())).unwrap_or_default();
        let live = self.snap.live.is_some();
        let studio = self.layout.studio && live;
        let unread = chats::chat_unread_rooms().get(&self.snap.room).copied().unwrap_or(0);
        let streams: Vec<PeerView> = self.snap.peers.iter().filter(|p| p.streaming && !p.me).cloned().collect();
        let v = &self.snap.voice;
        let in_voice: Vec<PeerView> = self.snap.peers.iter().filter(|p| v.members.contains(&p.id)).cloned().collect();
        let app_core = self.core.clone();
        div()
            .w(px(self.layout.side_w))
            .h_full()
            .flex_none()
            .bg(rgb(color::side()))
            .flex()
            .flex_col()
            .child(
                div()
                    .h_12()
                    .flex_none()
                    .pl_2()
                    .pr_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .border_b_1()
                    .border_color(rgb(color::line()))
                    .child({
                        let name = div()
                            .id("room-name")
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .px_2()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .rounded_md()
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(title))
                            .when(direct, |d| d.child(crate::beta()));
                        match open.clone() {
                            Some(r) => name
                                .keyed()
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(color::hover())))
                                .child(crate::ui::chevron("icons/chevron-down.svg"))
                                .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                                    let at = e.position();
                                    s.room_menu = Some((r.clone(), point(at.x.min(px(88.)), at.y + px(20.))));
                                    cx.notify();
                                })),
                            None => name,
                        }
                    })
                    .when_some(open, |d, r| {
                        let (icon, tip) = if copied { ("icons/check.svg", "room.invite_copied") } else { ("icons/user-plus.svg", "room.invite") };
                        d.child(icon_button("invite", icon, t(tip)).when(copied, |b| b.text_color(rgb(color::green()))).on_click(cx.listener(move |this, e: &ClickEvent, _, cx| this.copy_invite(&r, e.position(), cx))))
                    })
                    // A direct connection has no menu: it ends here.
                    .when(direct && self.snap.connected, |d| d.child(icon_button("leave", "icons/log-out.svg", t("room.leave")).on_click(cx.listener(|this, _, _, cx| this.leave(cx))))),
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
                            // Ours first: its page (what we show, who watches).
                            .when(live, |d| {
                                let game = self.snap.game.as_ref().map(|g| g.name.clone());
                                d.child(live_row("ch-studio".into(), &me, t("lay.your_stream").to_string(), self.snap.peers.iter().find(|p| p.me).and_then(|p| p.live_secs), game, studio).on_click(cx.listener(|s, _, _, cx| {
                                    s.layout.studio = true;
                                    cx.notify();
                                })))
                            })
                            .children(streams.iter().map(|p| {
                                let id = p.id;
                                live_row(SharedString::from(format!("ch-live-{id}")), &p.name, p.name.clone(), p.live_secs, p.game.clone(), false)
                                    .when(still_shown(p), |d| crate::tip::with_still(d, self.core.clone(), id))
                                    .child(if p.watching {
                                        div().flex_none().text_xs().text_color(rgb(color::muted())).child(t("lay.watching")).into_any_element()
                                    } else if p.streams == Some(false) {
                                        no_stream_mark(id).into_any_element()
                                    } else {
                                        div().flex_none().h(px(26.)).px_2p5().flex().items_center().rounded_md().bg(rgb(color::accent())).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::on_accent())).child(t("card.watch")).into_any_element()
                                    })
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
                            .child(
                                section(tf("voice.section", &[("n", &in_voice.len())]).to_string())
                                    .flex()
                                    .justify_between()
                                    .children(self.snap.voice_secs.map(|s| div().id("voice-time").font_weight(FontWeight::NORMAL).tooltip(crate::tip::tip(t("voice.room_time"))).child(crate::how_long(s)))),
                            )
                            .children(in_voice.iter().map(|p| {
                                let (id, name, me) = (p.id, p.name.clone(), p.me);
                                let muted = if p.me { v.mic_muted || v.deafened } else { v.muted.contains(&p.id) };
                                let deaf = if p.me { v.deafened } else { v.deaf.contains(&p.id) };
                                let left_name = name.clone();
                                row()
                                    .id(SharedString::from(format!("voice-member-{id}")))
                                    .py_1()
                                    .when(!me, |d| d.keyed().cursor_pointer().rounded_md().hover(|s| s.bg(rgb(color::hover()))))
                                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                        if !me {
                                            this.open_voice_menu(id, name.clone(), e.position, window, cx);
                                        }
                                    }))
                                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                        if !me {
                                            this.open_voice_menu(id, left_name.clone(), e.position(), window, cx);
                                        }
                                    }))
                                    .child(crate::with_moon(voice_avatar(&p.name, v.speaking.contains(&p.id)), p.idle, color::side()))
                                    .when_some(p.idle, |d, secs| d.tooltip(crate::tip::tip(crate::idle_text(secs))))
                                    .child(div().flex_1().min_w_0().truncate().text_color(rgb(if v.speaking.contains(&p.id) { color::bright() } else { color::text() })).child(p.name.clone()))
                                    .children(crate::link_badge(format!("voice-link-{id}"), voice_link(v, id)))
                                    .when(!me && crate::voice_ui::muted_here(&app_core, &self.snap.room, v.joined, id, &p.name), |d| d.child(div().id(SharedString::from(format!("muted-here-{id}"))).text_color(rgb(color::muted())).child(Icon::default().path("icons/volume-x.svg").small())))
                                    .when(muted, |d| d.child(div().text_color(rgb(color::live())).child(Icon::default().path("icons/mic-off.svg").small())))
                                    .when(deaf, |d| d.child(div().text_color(rgb(color::live())).child(Icon::default().path("icons/headphone-off.svg").small())))
                                    .children(p.voice_secs.map(|s| div().flex_none().text_xs().text_color(rgb(color::muted())).child(crate::how_long(s))))
                            }))
                            .when(!v.joined, |d| {
                                d.child(
                                    div()
                                        .id("join-voice")
                                        .keyed_around()
                                        .mx_2()
                                        .mt_1p5()
                                        .h(px(36.))
                                        .px_3()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.))
                                        .rounded_md()
                                        .border_1()
                                        .border_color(rgb(0x2f6b52))
                                        .bg(rgb(0x1d3a2f))
                                        .cursor_pointer()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(0x8fe3bd))
                                        .hover(|s| s.bg(rgb(0x24493b)).text_color(rgb(0xb5f2d6)))
                                        .child(Icon::default().path("icons/headphones.svg").small())
                                        .child(div().min_w_0().truncate().child(t("voice.join")))
                                        .on_click(cx.listener(|s, _, _, cx| s.join_voice(cx))),
                                )
                            })
                    }),
            )
            .children(self.activity_lines(cx))
            .when(self.snap.connected && (self.snap.voice.joined || self.snap.voice.elsewhere.is_some()), |d| d.child(self.voice_bar(cx)))
            // The game we play, above our name (as Discord).
            .children(self.game_bar(self.act.live.is_some(), cx))
            .children(self.live_block(cx))
            .child(self.user_bar(&me, cx))
    }

    /// The app's main button over our name: "Start streaming"; live anywhere (a room in the
    /// background too): since when, how many watch, and changing or ending it.
    fn live_block(&self, cx: &mut Context<Self>) -> Option<Div> {
        let live = self.act.live.is_some();
        if !live && !self.snap.connected {
            return None;
        }
        let block = div().flex_none().px_3().py(px(10.)).bg(rgb(color::bar()));
        if !live {
            // Everyone here is on a relay that takes no streams: why, at once, instead of a start
            // nobody could watch. Works again by itself with the first direct connection.
            let nobody = core::nobody_to_stream(&self.snap);
            let start = Button::new("go-live").cursor_pointer().primary().w_full().disabled(nobody).icon(Icon::default().path("icons/screen-share.svg")).label(t("room.go_live")).on_click(cx.listener(|s, _, w, cx| s.open_golive(false, w, cx)));
            return Some(block.child(start).when(nobody, |d| d.child(div().pt_1p5().text_xs().text_color(rgb(color::muted())).child(t("relay.nobody_to_stream")))));
        }
        let head = self.snap.live.as_ref().map(|l| {
            let tip = crate::room::live_for(l.since_secs);
            div()
                .flex()
                // How many watch goes under it in a panel too narrow for both.
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_x_1p5()
                .pb_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(div().size_2().flex_none().rounded_full().bg(rgb(color::live())))
                        .child(div().whitespace_nowrap().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(t("live.on_air"))),
                )
                .child(div().id("live-time").flex_none().text_xs().text_color(rgb(color::muted())).tooltip(crate::tip::tip(tip)).child(format!("{} · {}", tf("live.watching", &[("n", &l.viewers.len())]), crate::room::clock(l.since_secs))))
        });
        Some(
            block.children(head).child(
                div()
                    .flex()
                    // As wide as their words; one under the other where both do not fit.
                    .flex_wrap()
                    .gap_2()
                    .child(div().flex_auto().child(Button::new("change-live").cursor_pointer().w_full().label(t("live.change")).on_click(cx.listener(|s, _, w, cx| s.open_golive(true, w, cx)))))
                    .child(div().flex_auto().child(Button::new("end-live").cursor_pointer().danger().w_full().label(t("live.finish")).on_click(cx.listener(|s, _, _, cx| {
                        s.tick_after(core::end_live_anywhere(&s.core), cx);
                    })))),
            ),
        )
    }

    /// Our name, how our connection stands, the settings.
    fn user_bar(&self, me: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let lost = self.snap.reconnecting || self.failed.is_some();
        row()
            .h(px(56.))
            .flex_none()
            .pr_2()
            .bg(rgb(color::bar()))
            .child(crate::with_moon(avatar(me), self.snap.peers.iter().find(|p| p.me).and_then(|p| p.idle), color::bar()))
            // Our name: a click changes it in the open room (as the room menu's "Change my
            // name"; a direct connection has no room to keep it in).
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child({
                        let name = div().id("me-name").truncate().text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD).child(me.to_string());
                        if self.rename_me_room().is_some() {
                            name.keyed().cursor_pointer().hover(|s| s.underline()).tooltip(crate::tip::tip(t("rooms.rename"))).on_click(cx.listener(|s, _, w, cx| s.rename_me(w, cx))).into_any_element()
                        } else {
                            name.into_any_element()
                        }
                    })
                    // In a room: how our connection stands (a click: everyone's, "My connection").
                    .children(if lost {
                        Some(div().truncate().text_xs().text_color(rgb(crate::ui::AMBER)).child(format!("● {}", t("link.none"))).into_any_element())
                    } else {
                        self.snap.connected.then(|| self.link_line(cx).into_any_element())
                    }),
            )
            .child(icon_button("settings-btn", "icons/settings.svg", t("set.open")).on_click(cx.listener(|s, _, w, cx| s.open_settings(crate::dialogs::SetTab::General, w, cx))))
    }

    /// Home's side panel: every private chat, newest first, then people online in a shared
    /// room with none yet.
    pub fn side_home(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = self.current.as_ref().map(|c| c.name.clone()).unwrap_or_default();
        let cur = self.chat.current();
        let label = |room: &str| self.rooms.iter().find(|r| r.room == room).map(Room::label).unwrap_or_else(|| room.to_string());
        div()
            .w(px(self.layout.side_w))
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
            .children(self.activity_lines(cx))
            // Voice, wherever it is, shows on Home too (as Discord's "Voice Connected").
            .when(self.snap.voice.joined || self.snap.voice.elsewhere.is_some(), |d| d.child(self.voice_bar(cx)))
            .children(self.live_block(cx))
            .child(self.user_bar(&me, cx))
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
                // "Online in <room>": a room of ours (shared with them); a click opens it.
                let via = d.via.clone();
                h.child(avatar(&d.name).size_6().text_xs()).child(div().min_w_0().truncate().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(d.name.clone())).child(
                    div()
                        .id("dm-online-in")
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(rgb(if via.is_some() { color::green() } else { color::quiet() }))
                        .when(via.is_some(), |x| x.keyed().cursor_pointer().hover(|s| s.underline()))
                        .child(match &via {
                            Some(r) => tf("lay.online_in", &[("room", &label(r))]).to_string(),
                            None => t("lay.offline").to_string(),
                        })
                        .when_some(via.clone(), |x, code| {
                            x.on_click(cx.listener(move |s, _, _, cx| s.open_room_code(&code, cx)))
                        }),
                )
            })
            .child(div().flex_1())
            .child(self.search_box());
        let body = if d.is_some() { self.chat_body(window, cx) } else { div().flex_1().flex().items_center().justify_center().text_color(rgb(color::muted())).child(t("lay.no_dms")).into_any_element() };
        div().flex_1().h_full().min_w_0().bg(rgb(color::main())).flex().flex_col().child(header).child(body).into_any_element()
    }

    /// The people in the room: online here, then in another room.
    pub fn people_column(&self, cx: &mut Context<Self>) -> Stateful<Div> {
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
                .when((p.away || p.connecting) && !me, |d| d.opacity(0.55))
                .when(!me, |d| d.keyed().cursor_pointer().hover(|s| s.bg(rgb(color::hover()))))
                .child(crate::with_moon(avatar(&p.name), p.idle, color::side()))
                .when_some(p.idle, |d, secs| d.tooltip(crate::tip::tip(crate::idle_text(secs))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_color(rgb(if me { color::bright() } else { color::text() })).child(if me { format!("{} ({})", p.name, t("room.you")) } else { p.name.clone() }))
                        // Us, not shown to the others here.
                        .when(p.hidden, |d| d.child(div().id("me-hidden").flex().items_center().gap_1().text_xs().text_color(rgb(color::muted())).child(Icon::default().path("icons/eye-off.svg").xsmall()).child(div().truncate().child(t("room.me_hidden")))))
                        .when(p.away && !me, |d| d.child(div().id(SharedString::from(format!("away-{id}"))).truncate().text_xs().text_color(rgb(color::muted())).child(t(if p.direct { "room.in_direct" } else { "room.away" }))))
                        .when(p.connecting && !p.away, |d| d.child(div().id(SharedString::from(format!("connecting-{id}"))).truncate().text_xs().text_color(rgb(color::muted())).child(t("room.connecting"))))
                        // The game they play (they share it here), as Discord's "Playing".
                        .when_some(p.game.clone().filter(|_| !p.away || me), |d, g| d.child(div().id(SharedString::from(format!("playing-{id}"))).truncate().text_xs().text_color(rgb(color::muted())).child(crate::i18n::tf("room.playing", &[("game", &g)])))),
                )
                .when(p.streaming, |d| d.child(div().px_1p5().rounded_sm().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child("LIVE")))
                .when(!me, |d| {
                    let name = p.name.clone();
                    d.on_click(cx.listener(move |s, _, w, cx| s.message_person(id, w, cx)))
                        .on_mouse_down(MouseButton::Right, cx.listener(move |s, e: &MouseDownEvent, w, cx| s.open_voice_menu(id, name.clone(), e.position, w, cx)))
                })
        };
        div()
            .id("people")
            .w(px(self.layout.people_w))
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
        // Nothing watched any more: the next watch starts on the stream.
        if watched.is_empty() && self.layout.chat_only {
            self.layout.chat_only = false;
        }
        // Watching (not narrow): "Stream" and "Chat only" in place of the room's chat tab.
        let watch_tabs = !watched.is_empty() && !self.narrow();
        let chat_only = self.layout.chat_only;
        // Three tabs in a window that is not wide: closer together, so their words stay whole.
        let tight = watch_tabs && live.is_some() && self.layout.width < MEDIUM;
        let tab = |id: &'static str, label: String, on: bool| {
            div()
                .id(id)
                .keyed()
                .min_w_0()
                .h(px(30.))
                .px(px(if tight { 8. } else { 12. }))
                .flex()
                .items_center()
                .gap_1p5()
                .rounded_md()
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(color::select())).text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| d.text_color(rgb(color::muted())).hover(|s| s.bg(rgb(color::hover()))))
                .child(div().min_w_0().truncate().child(label))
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
            .when(!watch_tabs, |d| {
                d.child(tab("tab-chat", format!("# {}", t("chat.room")), !studio).when(unread > 0 && studio, |d| d.child(badge(unread))).on_click(cx.listener(|s, _, _, cx| {
                    s.layout.studio = false;
                    cx.notify();
                })))
            })
            .when(watch_tabs, |d| {
                d.child(tab("tab-stream", format!("▶ {}", t("lay.tab_stream")), !studio && !chat_only).on_click(cx.listener(|s, _, _, cx| s.set_chat_only(false, cx))))
                    .child(tab("tab-chat-only", format!("# {}", t("lay.tab_chat_only")), !studio && chat_only).when(unread > 0 && !chat_only, |d| d.child(badge(unread))).on_click(cx.listener(|s, _, _, cx| s.set_chat_only(true, cx))))
            })
            .when(live.is_some(), |d| {
                d.child(tab("tab-studio", t("lay.studio").to_string(), studio).child(div().flex_none().px_1().rounded_sm().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child("LIVE")).on_click(cx.listener(|s, _, _, cx| {
                    s.layout.studio = true;
                    cx.notify();
                })))
            })
            // Changing and ending the stream: in our bar at the bottom left, where it starts. The
            // stream's quality here ends with "…" when the header is short.
            .child(div().flex_1().min_w_0().flex().justify_end().when_some(live.clone().filter(|_| studio), |d, l| {
                d.px_2().child(div().min_w_0().truncate().text_xs().text_color(rgb(color::muted())).child(format!("{} {} · {}", crate::room::short_quality(&l.ceiling), t("unit.mbit"), l.encoder)))
            }))
            .child(self.search_box())
            .when(self.snap.direct.is_none(), |d| {
                let on = self.people_shown();
                d.child(icon_button("people-toggle", "icons/users.svg", t(if on { "lay.hide_people" } else { "lay.show_people" })).selected(on).on_click(cx.listener(move |s, _, _, cx| s.set_people(!on, cx))))
            });
        // A narrow window: its tabs in place of the header; the streams and the people tabs.
        let narrow = self.narrow();
        let header = if narrow { self.narrow_tabs(watched.len() + others.len(), cx).into_any_element() } else { header.into_any_element() };
        if narrow && !studio && self.layout.tab == 1 {
            let body = if watched.is_empty() {
                div().flex_1().flex().items_center().justify_center().text_color(rgb(color::muted())).child(t(if others.is_empty() { "lay.nobody_live" } else { "lay.pick_stream" })).into_any_element()
            } else {
                div().flex_1().min_h_0().flex().flex_col().child(self.stage(&watched, cx)).into_any_element()
            };
            let also = self.also_live(&others, cx);
            return div().flex_1().h_full().min_w_0().bg(rgb(color::main())).flex().flex_col().child(header).child(body).children(also).child(div().h_3().flex_none()).into_any_element();
        }
        if narrow && !studio && self.layout.tab == 2 {
            return div().flex_1().h_full().min_w_0().bg(rgb(color::main())).flex().flex_col().child(header).child(self.people_column(cx).w_full().flex_1().min_h_0()).into_any_element();
        }
        // What is said under the header: an error, a hint (a throttled video), reconnecting.
        // A throttled video is said over the video itself now (`core::video_notices`);
        // STREAMER_DEBUG_NOTICE_LINE: here, as before.
        let hint = self.snap.watches.iter().filter(|_| std::env::var_os("STREAMER_DEBUG_NOTICE_LINE").is_some()).find(|w| core::throttled(w)).map(|w| {
            let name = self.snap.peers.iter().find(|p| p.id == w.streamer).map(|p| p.name.clone()).unwrap_or("?".into());
            tf("hint.background", &[("name", &name), ("shown", &w.shown_fps.round()), ("rx", &w.received_fps.round())]).to_string()
        });
        let hint = if self.snap.reconnecting { Some(t("notice.reconnecting").to_string()) } else { hint };
        let line = self.error.clone().map(|n| (n, 0x3b2326, 0xffb4b4)).or(hint.map(|h| (h, 0x3a3220, 0xf0d48a)));
        let row = self.notice_row(cx);
        if studio {
            let l = live.clone().unwrap();
            // Narrow: the header's buttons (change, end) at the top of the panel instead.
            let buttons = narrow.then(|| {
                div()
                    .flex()
                    .gap_2()
                    .child(Button::new("change-live").cursor_pointer().small().label(t("live.change")).on_click(cx.listener(|s, _, w, cx| s.open_golive(true, w, cx))))
                    .child(Button::new("end-live").cursor_pointer().danger().small().label(t("live.end")).on_click(cx.listener(|s, _, _, cx| {
                        // Wherever it runs when its turn comes: the open room may have changed by then.
                        s.tick_after(core::end_live_anywhere(&s.core), cx);
                    })))
            });
            let body = crate::scroll_y(div().id("below").overflow_y_scroll().track_scroll(&self.room.below).child(div().px_4().py_4().flex().flex_col().gap_4().children(buttons).children(row).child(self.live_panel(&l, cx))), &self.room.below).flex_1().min_h_0();
            return div().flex_1().h_full().min_w_0().bg(rgb(color::main())).flex().flex_col().child(header).child(body).into_any_element();
        }
        // The stage's height: as dragged, but the chat keeps at least CHAT_MIN.
        let avail = f32::from(window.viewport_size().height) - 48. - 60.;
        let stage_h = self.layout.stage_h.clamp(STAGE_MIN, (avail - CHAT_MIN).max(STAGE_MIN));
        let stage_h = if narrow { stage_h.min(MINI_H) } else { stage_h };
        let chat_only = self.chat_only();
        let folded = self.layout.stage_folded || chat_only;
        // The chat folded: the streams take the height (not in a narrow window).
        let ye = self.stream_first();
        let history = ye && self.layout.history;
        let chat_folded = !ye && self.layout.chat_folded && !watched.is_empty() && !narrow && !folded;
        let names = watched.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(", ");
        let fps = watched.first().and_then(|p| self.snap.watches.iter().find(|w| w.streamer == p.id)).map(|w| w.shown_fps);
        let sound_on = watched.iter().any(|p| self.snap.watches.iter().any(|w| w.streamer == p.id && !w.muted));
        let stage = (!watched.is_empty()).then(|| {
            if chat_only {
                // "Chat only": the stream goes on; this bar says so and brings it back.
                div()
                    .id("chat-only-bar")
                    .keyed()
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
                    .child(div().size_2().flex_none().rounded_full().bg(rgb(color::live())))
                    .child(div().flex_1().min_w_0().truncate().text_color(rgb(color::bright())).child(format!(
                        "▶ {} · {}",
                        tf("lay.watching_who", &[("who", &names)]),
                        t(if sound_on { "lay.sound_on" } else { "lay.sound_off" })
                    )))
                    .child(div().flex_none().px_2().py_1().rounded_md().bg(rgb(color::select())).text_color(rgb(color::bright())).child(t("lay.back_to_stream")))
                    .on_click(cx.listener(|s, _, _, cx| s.set_chat_only(false, cx)))
                    .into_any_element()
            } else if folded {
                div()
                    .id("stage-folded")
                    .keyed()
                    .flex_none()
                    .mx_4()
                    .mt_3()
                    .h(px(52.))
                    .px_3()
                    .rounded_lg()
                    .bg(rgb(color::code()))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(color::hover())))
                    .child(div().size_2().flex_none().rounded_full().bg(rgb(color::live())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().text_color(rgb(color::bright())).child(match fps {
                                Some(f) => format!("{} · {f:.0} fps", tf("lay.watching_who", &[("who", &names)])),
                                None => tf("lay.watching_who", &[("who", &names)]).to_string(),
                            }))
                            .child(div().truncate().text_xs().text_color(rgb(color::muted())).child(t("lay.stage_folded"))),
                    )
                    .child(div().text_color(rgb(color::muted())).child("▼"))
                    .on_click(cx.listener(|s, _, _, cx| s.fold_stage(false, cx)))
                    .into_any_element()
            } else if ye {
                // Stream-first: the streams take the middle, no edge to drag.
                div().flex_1().min_h_0().flex().flex_col().child(self.stage(&watched, cx)).into_any_element()
            } else {
                div()
                    .when(chat_folded, |d| d.flex_1().min_h_0())
                    .when(!chat_folded, |d| d.flex_none())
                    .flex()
                    .flex_col()
                    .child(div().when(chat_folded, |d| d.flex_1().min_h_0()).when(!chat_folded, |d| d.h(px(stage_h))).flex().flex_col().child(self.stage(&watched, cx)))
                    .child(
                        div()
                            .id("stage-edge")
                            .h(px(34.))
                            .mx_4()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(!chat_folded, |d| d.cursor(CursorStyle::ResizeRow))
                            .child(div().flex_1())
                            .child(div().w(px(44.)).h(px(4.)).rounded_full().bg(rgb(color::strong())))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .justify_end()
                                    .gap_1()
                                    .child(fold_button("stage-fold", format!("▲ {}", t("lay.fold_streams")), cx).on_click(cx.listener(|s, _, _, cx| s.fold_stage(true, cx))))
                                    .when(!narrow, |d| {
                                        let label = if chat_folded { format!("▲ {}", t("lay.unfold_chat")) } else { format!("▼ {}", t("lay.fold_chat")) };
                                        d.child(fold_button("chat-fold", label, cx).on_click(cx.listener(move |s, _, _, cx| s.fold_chat(!chat_folded, cx))))
                                    }),
                            )
                            // The edge drags the height (not while the chat is folded: the
                            // streams take it all then).
                            .when(!chat_folded, |d| d.on_mouse_down(MouseButton::Left, cx.listener(move |s, e: &MouseDownEvent, _, _| s.layout.drag = Some((f32::from(e.position.y), stage_h))))),
                    )
                    .into_any_element()
            }
        });
        // Who else is live shows in the side panel; a narrow window has it in a drawer.
        let also = self.also_live(&others, cx).filter(|_| narrow);
        let chat = if ye {
            if history {
                // The chat is in its column on the right.
                div().into_any_element()
            } else {
                let unread = self.history_unread();
                div()
                    .flex_none()
                    .flex()
                    .items_end()
                    .child(div().flex_1().min_w_0().child(self.chat_composer(window, cx)))
                    .child(
                        div()
                            .id("history-open")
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
                            .when(unread > 0, |d| d.child(badge(unread)))
                            .on_click(cx.listener(|s, _, _, cx| s.set_history(true, cx))),
                    )
                    .into_any_element()
            }
        } else if chat_folded {
            // One line at the bottom: what is new there; a click unfolds it.
            let unread = chats::chat_unread_rooms().get(&self.snap.room).copied().unwrap_or(0);
            div()
                .id("chat-folded")
                .keyed()
                .flex_none()
                .mx_4()
                .mb_4()
                .h(px(44.))
                .px_3()
                .rounded_lg()
                .bg(rgb(color::input()))
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(color::hover())))
                .child(div().text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD).child(format!("# {}", t("chat.room"))))
                .when(unread > 0, |d| d.child(badge(unread)))
                .child(div().flex_1().truncate().text_xs().text_color(rgb(color::muted())).child(t("lay.chat_folded")))
                .child(div().text_color(rgb(color::muted())).child("▲"))
                .on_click(cx.listener(|s, _, _, cx| s.fold_chat(false, cx)))
                .into_any_element()
        } else {
            self.chat_body(window, cx)
        };
        let overflow = self.room.overflow.clone();
        let center = self.room.center.clone();
        let stage_shown = !watched.is_empty() && !folded && !self.room.videos_hidden;
        let row = row.filter(|_| !stage_shown && std::env::var_os("STREAMER_DEBUG_LINE_IN_FLOW").is_none());
        div()
            .id("center")
            .relative()
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(rgb(color::main()))
            .flex()
            .flex_col()
            .child(header)
            // An error or "reconnecting": a row under the header that covers nothing (the chat
            // gives it the height). Never with a video shown: it would move the picture
            // (2026-12-04), so it is said on the video then.
            // STREAMER_DEBUG_LINE_IN_FLOW: a line with the video too (the spoiled variant).
            .when_some(row, |d, r| d.child(div().flex_none().px_4().pt_2().child(r)))
            .when_some(line.filter(|_| std::env::var_os("STREAMER_DEBUG_LINE_IN_FLOW").is_some()), |d, (text, bg, fg)| {
                d.child(div().id("below-line").mx_4().mt_2().h(px(30.)).flex_none().flex().items_center().px_3().rounded_md().bg(rgb(bg)).text_color(rgb(fg)).text_xs().child(div().min_w_0().truncate().child(text)))
            })
            .children(stage)
            .children(also)
            // The spoiled variant for the watch gate's check: a block that does not shrink.
            .when(std::env::var_os("STREAMER_DEBUG_TALL_BELOW").is_some(), |d| d.child(div().flex_none().h(px(600.))))
            .child(chat)
            // Tests: where the middle ends against the window's bottom.
            .child(
                div().w_full().h(px(0.)).flex_none().on_prepaint(move |b, w, _| {
                    overflow.set((f32::from(b.origin.y) - f32::from(w.viewport_size().height)).max(0.));
                    center.set((f32::from(b.origin.x), f32::from(b.size.width)));
                }),
            )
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

    /// "Also live": who else streams, a click to watch.
    fn also_live(&self, others: &[PeerView], cx: &mut Context<Self>) -> Option<impl IntoElement> {
        (!others.is_empty()).then(|| {
            div().flex_none().mx_4().mt_2().mb_2().pb_2().border_b_1().border_color(rgb(color::line())).flex().flex_wrap().items_center().gap_2().text_sm().text_color(rgb(color::muted())).child(t("room.also_live")).children(others.iter().map(|p| {
                let id = p.id;
                div()
                    .id(SharedString::from(format!("watch-{id}")))
                    .keyed()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .max_w_full()
                    .h(px(26.))
                    .px_2p5()
                    .rounded_full()
                    .bg(rgb(color::code()))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(color::hover())))
                    .child(div().size_2().flex_none().rounded_full().bg(rgb(color::live())))
                    .child(div().min_w_0().truncate().text_color(rgb(color::text())).child(p.name.clone()))
                    .child(if p.streams == Some(false) { no_stream_mark(id).into_any_element() } else { div().flex_none().text_color(rgb(color::accent())).child(t("card.watch")).into_any_element() })
                    .when(still_shown(p), |d| crate::tip::with_still(d, self.core.clone(), id))
                    .on_click(cx.listener(move |s, _, _, cx| s.watch_stream(id, cx)))
            }))
        })
    }

    /// A narrow window's tabs: the chat (its unread), the streams, the people.
    fn narrow_tabs(&self, streams: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let unread = chats::chat_unread_rooms().get(&self.snap.room).copied().unwrap_or(0);
        let studio = self.layout.studio && self.snap.live.is_some();
        let people = self.snap.peers.iter().filter(|p| !p.away || p.me).count();
        let tab = |id: &'static str, label: String, n: u8| {
            let on = !studio && self.layout.tab == n;
            div()
                .id(id)
                .keyed()
                .flex_1()
                .min_w_0()
                .h(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .gap_1p5()
                .rounded_md()
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(color::select())).text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| d.text_color(rgb(color::muted())).hover(|s| s.bg(rgb(color::hover()))))
                .child(div().min_w_0().truncate().child(label))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.layout.tab = n;
                    s.layout.studio = false;
                    cx.notify();
                }))
        };
        div()
            .h(px(44.))
            .flex_none()
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(rgb(color::line()))
            .child(tab("ntab-chat", t("lay.tab_chat").to_string(), 0).when(unread > 0 && (studio || self.layout.tab != 0), |d| d.child(badge(unread))))
            .child(tab("ntab-streams", tf("lay.tab_streams", &[("n", &streams)]).to_string(), 1))
            .child(tab("ntab-people", tf("lay.tab_people", &[("n", &people)]).to_string(), 2))
    }

    /// A narrow window: a bar (the drawer's button with everything unread, the room's name,
    /// the search), what is open, voice's bar; the drawer over it all.
    pub fn narrow_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let unread: u32 = chats::chat_unread_rooms().values().sum::<u32>() + chats::chat_unread_dms();
        let title = if self.chat.home {
            t("lay.home").to_string()
        } else if self.snap.direct.is_some() {
            t("direct.title").to_string()
        } else {
            self.snap.title.clone().or_else(|| self.current.as_ref().map(Room::label)).unwrap_or_else(|| "Backseat".into())
        };
        let searching = self.search.open;
        let bar = div()
            .h_12()
            .flex_none()
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(color::side()))
            .border_b_1()
            .border_color(rgb(color::line()))
            .child(
                div()
                    .relative()
                    .child(icon_button("drawer", "icons/menu.svg", t("lay.menu")).on_click(cx.listener(|s, _, _, cx| {
                        s.layout.drawer = !s.layout.drawer;
                        cx.notify();
                    })))
                    .when(unread > 0, |d| d.child(div().absolute().right(px(-4.)).top(px(-4.)).child(badge(unread)))),
            )
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(title))
            .when(self.snap.connected || self.chat.home, |d| {
                d.child(icon_button("narrow-search", "icons/search.svg", t("search.title")).selected(searching).on_click(cx.listener(move |s, _, _, cx| {
                    s.search.open = !searching;
                    cx.notify();
                })))
            });
        let content = if searching && (self.snap.connected || self.chat.home) {
            div().flex_1().min_h_0().flex().flex_col().child(div().p_2().child(self.search_box())).child(self.search_column(cx).w_full().flex_1().min_h_0()).into_any_element()
        } else if self.chat.home {
            self.center_home(window, cx)
        } else if self.snap.connected && !self.joining {
 self.center_room(window, cx)
        } else {
            self.main(cx).into_any_element()
        };
        let voice = (self.snap.connected && (self.snap.voice.joined || self.snap.voice.elsewhere.is_some())).then(|| self.voice_bar(cx));
        let drawer = self.layout.drawer.then(|| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .child(
                    div()
                        .id("drawer-panel")
                        .h_full()
                        .flex()
                        .child(self.rail(cx))
                        .child(self.side(cx))
                        // A pick there (a room, a channel, a private chat) closes the drawer.
                        .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, cx| {
                            s.layout.drawer = false;
                            cx.notify();
                        })),
                )
                .child(div().id("drawer-scrim").flex_1().h_full().bg(hsla(0., 0., 0., 0.5)).on_click(cx.listener(|s, _, _, cx| {
                    s.layout.drawer = false;
                    cx.notify();
                })))
        });
        div().relative().flex_1().min_h_0().flex().flex_col().bg(rgb(color::main())).child(bar).child(content).children(voice).children(drawer).into_any_element()
    }

    /// The edge between two columns: dragged sideways to size the side panel (`which` 0) or
    /// the people column (1). The drag itself is followed over the whole window (`drag_col`).
    pub fn col_edge(&self, id: &'static str, which: u8, cx: &mut Context<Self>) -> Stateful<Div> {
        let w = match which {
            0 => self.layout.side_w,
            1 => self.layout.people_w,
            _ => self.layout.history_w,
        };
        let on = self.layout.col_drag.is_some_and(|d| d.0 == which);
        div()
            .id(id)
            .w(px(5.))
            .h_full()
            .flex_none()
            .cursor(CursorStyle::ResizeColumn)
            .bg(rgb(if on { color::strong() } else { color::line() }))
            .hover(|s| s.bg(rgb(color::strong())))
            .on_mouse_down(MouseButton::Left, cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                // STREAMER_DEBUG_NO_COL_DRAG: the edge does nothing (the column gate's spoiled variant).
                if std::env::var_os("STREAMER_DEBUG_NO_COL_DRAG").is_some() {
                    return;
                }
                s.layout.col_drag = Some((which, f32::from(e.position.x), w));
                cx.notify();
            }))
    }

    /// A column's edge being dragged: its width follows the pointer (the people column grows
    /// leftwards); let go, it is kept. True while dragging.
    pub fn drag_col(&mut self, x: f32, pressed: bool, cx: &mut Context<Self>) -> bool {
        let Some((which, x0, w0)) = self.layout.col_drag else { return false };
        if !pressed {
            self.end_col_drag();
            cx.notify();
            return false;
        }
        match which {
            0 => self.layout.side_w = (w0 + x - x0).clamp(SIDE_W.0, SIDE_W.1),
            1 => self.layout.people_w = (w0 - (x - x0)).clamp(PEOPLE_W.0, PEOPLE_W.1),
            _ => self.layout.history_w = (w0 - (x - x0)).clamp(HISTORY_W.0, HISTORY_W.1),
        }
        cx.notify();
        true
    }

    pub fn end_col_drag(&mut self) {
        if let Some((which, _, _)) = self.layout.col_drag.take() {
            let (key, w) = match which {
                0 => ("layout.side_w", self.layout.side_w),
                1 => ("layout.people_w", self.layout.people_w),
                _ => ("layout.history_w", self.layout.history_w),
            };
            set_setting(key, serde_json::Value::from(w as f64));
        }
    }

    /// The stream-first layout (Є, 2026-12-06): streams watched here fill the middle, under them
    /// only the message box and "Chat history"; the history opens as a column on the right.
    /// A wide or medium window in a room, not on Home, the studio or a folded stage.
    /// STREAMER_DEBUG_OLD_LAYOUT: never (the chat under the stage, as before).
    pub fn stream_first(&self) -> bool {
        let me = self.snap.me;
        !self.narrow()
            && !self.chat.home
            && self.snap.connected
            && !(self.layout.studio && self.snap.live.is_some())
            && !self.layout.stage_folded
            && !self.chat_only()
            && self.snap.peers.iter().any(|p| p.streaming && p.id != me && p.watching)
            && std::env::var_os("STREAMER_DEBUG_OLD_LAYOUT").is_none()
    }

    /// The room's new messages show over the main stream (`overlay_chat`).
    /// STREAMER_DEBUG_NO_CHAT_OVER: never.
    pub fn chat_over(&self) -> bool {
        // In theater too, the history column kept open or not (theater has none: what is written
        // shows only over the picture). STREAMER_DEBUG_THEATER_NO_CHAT_OVER: not in theater with the
        // history kept open, as before (the spoiled variant).
        let theater = self.layout.theater && !self.narrow() && (!self.layout.history || std::env::var_os("STREAMER_DEBUG_THEATER_NO_CHAT_OVER").is_none());
        // Theater shows them whatever the layout under it (a folded stage too).
        ((theater && self.snap.connected) || (self.stream_first() && !self.layout.history)) && self.chat.current() == chat::room_conv(&self.chat.room) && std::env::var_os("STREAMER_DEBUG_NO_CHAT_OVER").is_none()
    }

    /// The chat over the main stream (the stream-first layout with its history closed): the
    /// room's messages that came in the last `OVER_SECS`, three at most, oldest first, and the
    /// streamer whose video shows them (the highlighted one). Timed by when each showed here, not
    /// by its author's clock; ones written over two minutes ago (history loaded) never show.
    /// From the chat as it is: no lock or wait here.
    pub fn overlay_chat(&mut self) -> (Option<u64>, Vec<(String, String)>) {
        const OVER_SECS: u64 = 10;
        let now = std::time::Instant::now();
        let shown = self.chat_over();
        // Every message of the open conversation, shown over the stream or not (seen in the
        // history column, it is not new when the column closes).
        for m in &self.chat.msgs {
            self.over_seen.entry(m.id.clone()).or_insert(now);
        }
        // Kept for a while across a switch of conversation (back again, they are not new), let
        // go after 5 minutes (a message is shown for at most 2).
        // Those of the open conversation stay (let go and seen again, one from a clock some
        // minutes ahead came back over the stream).
        let open: std::collections::HashSet<&str> = self.chat.msgs.iter().map(|m| m.id.as_str()).collect();
        self.over_seen.retain(|id, t| open.contains(id.as_str()) || now.duration_since(*t) < std::time::Duration::from_secs(300));
        if !shown {
            return (None, vec![]);
        }
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        let mut lines: Vec<(String, String)> = self
            .chat
            .msgs
            .iter()
            .rev()
            .filter(|m| !m.folded && self.over_seen.get(&m.id).is_some_and(|t| now.duration_since(*t).as_secs() < OVER_SECS) && (now_ms - m.ts).abs() < 120_000)
            .take(3)
            .map(|m| {
                let text = if m.text.trim().is_empty() { m.files.iter().map(|f| f.name.clone()).collect::<Vec<_>>().join(", ") } else { m.text.clone() };
                (m.name.clone(), text)
            })
            .collect();
        lines.reverse();
        let main = self.stage_focus();
        (main, lines)
    }

    /// The watched stream highlighted on the stage: the one picked last while still watched,
    /// else the first.
    pub fn stage_focus(&self) -> Option<u64> {
        let me = self.snap.me;
        let watched = || self.snap.peers.iter().filter(|p| p.streaming && p.id != me && p.watching);
        self.layout.focus.filter(|f| watched().any(|p| p.id == *f)).or_else(|| watched().next().map(|p| p.id))
    }

    /// Picks the highlighted stream (a bar's click; a click on a picture comes through
    /// `sync_stage_focus`). Clicks on pictures before this one are taken in first, so they do
    /// not win over it.
    pub fn set_stage_focus(&mut self, id: u64, cx: &mut Context<Self>) {
        self.sync_stage_focus();
        if self.layout.focus != Some(id) {
            self.layout.focus = Some(id);
            self.sync_stage_focus();
            cx.notify();
        }
    }

    /// Every 150 ms: what was done on the pictures (`sync_stage_focus`), and a redraw when it
    /// changed something or the theater's other streams are to show or go.
    pub fn poll_video_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = (self.layout.focus, self.layout.theater, self.layout.stirred);
        self.sync_stage_focus();
        // The pointer went onto a picture (another process's window): GPUI keeps the last place it
        // had here, and the button there stayed lit with its tooltip over the video. Told once
        // that the pointer is outside. After this update: an event is not dispatched inside one.
        let away = point(px(-1.), px(-1.));
        if std::mem::take(&mut self.layout.over_video) && window.mouse_position() != away {
            window.defer(cx, move |window, cx| {
                window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: away, pressed_button: None, modifiers: Modifiers::default() }), cx);
            });
        }
        let stirring = self.layout.theater && self.layout.stirred.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(4));
        if before != (self.layout.focus, self.layout.theater, self.layout.stirred) || stirring {
            cx.notify();
        }
    }

    /// A click on a watched picture highlights that stream (the newest click of a tick: the
    /// last stream in the list with one); the highlighted one's sound at its volume, the
    /// others' quieter. Sent only on a change (of the highlight or of the watches: a new
    /// watch starts at its full volume). T in the pictures: theater on or off, once per press
    /// (an odd count of them since the last look turns it over).
    pub fn sync_stage_focus(&mut self) {
        let input = core::video_input(&self.core);
        let mut presses = 0;
        for i in &input {
            let Some(seen) = self.layout.clicks.insert(i.streamer, *i) else { continue };
            if seen.clicks < i.clicks {
                self.layout.focus = Some(i.streamer);
            }
            // Moves matter only in theater (elsewhere they woke the window every 150 ms).
            if seen.moves < i.moves {
                self.layout.over_video = true;
                if self.layout.theater {
                    self.layout.stirred = Some(std::time::Instant::now());
                }
            }
            presses += i.theater_keys.saturating_sub(seen.theater_keys);
        }
        if presses % 2 == 1 {
            // On again: its chat goes to the room's once more (as `set_theater`).
            if !self.layout.theater {
                self.layout.theater_chat_done = false;
            }
            self.layout.theater = !self.layout.theater;
            if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
                eprintln!("theater: {} (T in a video)", if self.layout.theater { "on" } else { "off" });
            }
            self.layout.stirred = Some(std::time::Instant::now());
        }
        self.layout.clicks.retain(|id, _| input.iter().any(|w| w.streamer == *id));
        let focus = self.stage_focus();
        let mut ids: Vec<u64> = input.iter().map(|w| w.streamer).collect();
        ids.sort_unstable();
        let key = (focus, ids);
        if self.layout.focus_sent.as_ref() != Some(&key) {
            core::stage_focus(&self.core, focus);
            if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
                eprintln!("stage: highlighted {:?} of {:?}", key.0, key.1);
            }
            self.layout.focus_sent = Some(key);
        }
    }
    /// Sets how several watched streams share the stage (kept in the settings).
    pub fn set_arrange(&mut self, a: u8, cx: &mut Context<Self>) {
        self.layout.arrange = a;
        set_setting("layout.arrange", serde_json::Value::from(a));
        cx.notify();
    }

    /// Tests: the people's switch as its button turns it (on, unless shown).
    pub fn toggle_people_for_test(&mut self, cx: &mut Context<Self>) {
        let on = self.people_shown();
        self.set_people(!on, cx);
    }

    pub fn set_history(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.history = on;
        set_setting("layout.history", serde_json::Value::Bool(on));
        // The history in place of the people.
        if on && self.layout.people_watch {
            self.layout.people_watch = false;
            set_setting("layout.people_watch", serde_json::Value::Bool(false));
        }
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
            eprintln!("layout: history {}", if on { "shown" } else { "hidden" });
        }
        cx.notify();
    }

    /// The chat history column of the stream-first layout: its title with "Hide", the chat.
    pub fn history_column(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let body = self.chat_body(window, cx);
        div()
            .id("history")
            .w(px(self.layout.history_w))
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
                    .border_b_1()
                    .border_color(rgb(color::line()))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(format!("# {}", t("chat.room"))))
                    .child(fold_button("history-hide", format!("◂ {}", t("lay.history_hide")), cx).on_click(cx.listener(|s, _, _, cx| s.set_history(false, cx)))),
            )
            .child(body)
    }

    fn end_drag(&mut self) {
        if self.layout.drag.take().is_some() {
            set_setting("layout.stage", serde_json::Value::from(self.layout.stage_h as f64));
        }
    }
}
