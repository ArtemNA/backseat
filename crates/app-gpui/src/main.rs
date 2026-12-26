//! Backseat's window: GPUI and gpui-component. Everything
//! apart from the window is `backseat-core`. Stage 1: the window, rooms in the rail (from
//! the state file), people in the open room, a 1 s refresh, the tray.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod chat_ui;
mod seek;
mod seltext;
mod dialogs;
mod theme;
mod thumbs;
mod attach;
mod background;
mod disk;
mod unsent;
mod layout;
mod rows;
mod search_ui;
mod api_chat;
mod phone_ui;
mod picker;
mod i18n;
mod join;
mod room;
mod testing;
mod voice_ui;
mod mylink;
mod theater;
mod tip;
mod ui;
mod watch_ui;
mod notice;
mod dialog_window;
mod game_ui;
mod direct_ui;
mod delay_ui;
mod player_ui;
mod tray;
mod autostart;
mod place;
mod api;

use crate::ui::Keyed as _;
use backseat_core::{self as core, App as Core, Snapshot};
use gpui_kit::component::{Sizable as _, Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

actions!(backseat, [VideoBadge, VideoStats, VideoFullscreen, VideoWindowed]);
use i18n::{t, tf, tu};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

/// The main window's HWND, for showing and hiding it from the tray and other threads.
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

/// The current theme's colours (`theme`), read at each draw.
pub(crate) mod color {
    macro_rules! c {
        ($($n:ident),*) => { $(#[allow(dead_code)] pub fn $n() -> u32 { crate::theme::current().$n })* };
    }
    c!(rail, side, main, bar, hover, soft, select, line, strong, input, code, popup, text, muted, quiet, bright, accent, accent_hover, on_accent, link, live, green, punching);
}

/// A saved room, as the state file keeps it.
#[derive(Clone, Debug, PartialEq)]
struct Room {
    server: String,
    room: String,
    name: String,
    title: Option<String>,
}

impl Room {
    fn from_json(v: &serde_json::Value) -> Option<Room> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        Some(Room { server: s("server")?, room: s("room")?, name: s("name")?, title: s("title").filter(|t| !t.is_empty()) })
    }
    fn to_json(&self) -> serde_json::Value {
        let mut m = serde_json::json!({ "server": self.server, "room": self.room, "name": self.name });
        if let Some(t) = &self.title {
            m["title"] = t.clone().into();
        }
        m
    }
    fn same(&self, other: &Room) -> bool {
        self.room == other.room && self.server == other.server
    }
    fn label(&self) -> String {
        self.title.clone().unwrap_or_else(|| self.room.clone())
    }
    /// Two letters for the rail: first letters of two words, else the
    /// first two characters.
    fn initials(&self) -> String {
        initials(&self.label())
    }
}

/// A room's two letters on the rail. Words are the runs of letters and digits (any script):
/// brackets, dots, dashes and emoji between them only part them, so "(Не)Геи" is "НГ", not
/// "(Н". Two words or more: their first letters; one: its first letter and the next capital
/// in it ("NeoGames": "NG"), else its first two; none (only signs or emoji): the first one.
fn initials(label: &str) -> String {
    let words: Vec<Vec<char>> = label.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.chars().collect()).collect();
    let two: String = match words.as_slice() {
        [] => label.chars().find(|c| !c.is_whitespace()).map(String::from).unwrap_or_default(),
        [w] => match w.iter().skip(1).position(|c| c.is_uppercase()) {
            Some(i) => [w[0], w[i + 1]].iter().collect(),
            None => w.iter().take(2).collect(),
        },
        [a, b, ..] => [a[0], b[0]].iter().collect(),
    };
    two.to_uppercase()
}

#[cfg(test)]
mod initials_tests {
    use super::initials;

    #[test]
    fn letters_not_signs() {
        assert_eq!(initials("(Не)Геи"), "НГ");
        assert_eq!(initials("Friday games"), "FG");
        assert_eq!(initials("NeoGames"), "NG");
        assert_eq!(initials("hi"), "HI");
        assert_eq!(initials("2CB8SMCWJMWN"), "2C");
        assert_eq!(initials("[RU] сервер"), "RС");
        assert_eq!(initials("🎮 Ігри"), "ІГ");
        assert_eq!(initials("🎮🎮"), "🎮");
        assert_eq!(initials("a"), "A");
    }
}

/// How long the frames must say so before the frame-rate notice comes or goes.
const NOTICE_HOLD: Duration = Duration::from_secs(3);

struct Shell {
    core: Arc<Core>,
    /// Per watched streamer: whether its frame-rate notice is on, and since when the frames
    /// say otherwise (it flips only after `NOTICE_HOLD` of that: the first second of a watch
    /// shows fewer frames than come and made it blink, review 2026-12-04).
    /// The text is the last one said while throttled: it stays while the notice goes.
    notice_hold: std::collections::HashMap<u64, (bool, Option<std::time::Instant>, String)>,
    snap: Snapshot,
    rooms: Vec<Room>,
    current: Option<Room>,
    /// A join running in the background.
    joining: bool,
    /// The room asked for during it: opened once it ends.
    asked: Option<Room>,
    error: Option<String>,
    /// The last line written for tests, so only changes are written.
    reported: String,
    join: join::Join,
    /// The direct connection's state at the last refresh, to see it end.
    prev_direct: Option<&'static str>,
    /// The direct form starts over at the next refresh (it needs the window).
    reset_pending: bool,
    room: room::Room,
    /// When the message in `error` came, so a notice in a room goes away after a while.
    error_since: Option<std::time::Instant>,
    /// What its button does again (`notice`).
    error_again: Option<notice::Again>,
    /// The room that could not be opened, with none open behind it (`notice`).
    failed: Option<notice::Failed>,
    /// The room whose invite was copied last, and when: its button says so for a moment.
    copied: Option<(String, std::time::Instant)>,
    dialogs: dialogs::Dialogs,
    subs: Vec<Subscription>,
    /// Refreshes so far, for things done every other second.
    ticks: u64,
    /// A room's menu (right click in the rail) and where it opened.
    room_menu: Option<(Room, Point<Pixels>)>,
    /// A voice member's volume (right click on them).
    voice_menu: Option<voice_ui::VoiceMenu>,
    /// A watched stream's quality or "…", open from its bar.
    watch_menu: Option<watch_ui::WatchMenu>,
    /// The menu of where the game we play is shown, at this point (`game_ui`).
    game_menu: Option<Point<Pixels>>,
    /// "My connection" opened from the line under our name, at this point (mylink); what
    /// it shows, read in the tick at most once a second.
    link_menu: Option<Point<Pixels>>,
    /// The settings or go-live dialog's own window over this one (`dialog_window`).
    dialog_win: Option<dialog_window::DialogWin>,
    dialog_win_busy: bool,
    /// The main window (a click in the dialog's own window that needs this one).
    pub(crate) main_win: Option<AnyWindowHandle>,
    link_at: Option<std::time::Instant>,
    my_link: core::MyLink,
    /// The voice members the saved volumes were last given to.
    volumes_for: Vec<u64>,
    /// A newer release found by the update check.
    update: Option<core::update::Release>,
    /// The version being downloaded and installed now (the bar at the top says so).
    pub(crate) installing: Option<String>,
    /// The "version X is available" bar was closed (this run).
    update_hidden: bool,
    /// Members whose "runs an old version" bar was closed.
    pub(crate) old_hidden: std::collections::HashSet<u64>,
    /// The bar offering the longer delay for this session is up (`delay_ui`).
    pub(crate) delay_offer: bool,
    /// Temporary rooms that ended while this app ran: never put back on the rail.
    ended: Vec<String>,
    /// The chat (the middle of the window, or Home's).
    chat: chat_ui::ChatPanel,
    /// How the window is laid out (`layout`).
    layout: layout::Layout,
    /// Where we stream, sit in voice and watch (`refresh_activity`, each tick).
    act: layout::Activity,
    /// When each of the open chat's messages first showed here (the chat over the stream:
    /// `Shell::overlay_chat`).
    over_seen: std::collections::HashMap<String, std::time::Instant>,
    /// Search over the messages (`search_ui`).
    search: search_ui::SearchPanel,
    /// The bar of the open player.
    player_seek: Option<seek::Seek>,
    /// Who had the keyboard when it opened.
    player_from: Option<FocusHandle>,
    /// The player's own: while it is open, Tab stays within it.
    player_focus: FocusHandle,
}

/// One value of the state file.
pub(crate) fn state_value(key: &str) -> Option<serde_json::Value> {
    core::state_load().remove(key)
}

/// The saved settings (the state file's "settings" object).
pub(crate) fn settings() -> serde_json::Map<String, serde_json::Value> {
    match core::state_load().remove("settings") {
        Some(serde_json::Value::Object(m)) => m,
        _ => Default::default(),
    }
}

pub(crate) fn set_setting(key: &str, value: serde_json::Value) {
    core::state_update(|state| {
        let mut s = match state.remove("settings") {
            Some(serde_json::Value::Object(m)) => m,
            _ => Default::default(),
        };
        s.insert(key.into(), value);
        state.insert("settings".into(), serde_json::Value::Object(s));
    });
}

/// Shows the game we play to the others in `room` or not (`core::games::shared_in`).
pub(crate) fn set_game_shared(room: &str, on: bool) {
    let mut m = match settings().remove("game_share") {
        Some(serde_json::Value::Object(m)) => m,
        _ => Default::default(),
    };
    m.insert(room.to_string(), serde_json::Value::Bool(on));
    set_setting("game_share", serde_json::Value::Object(m));
}

impl Shell {
    fn new(core: Arc<Core>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = core::state_load();
        let mut rooms: Vec<Room> = state.get("rooms").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(Room::from_json).collect()).unwrap_or_default();
        // 0.2.27 and before saved a room joined "some other way" with no server, beside the
        // same room with its server (two of it on the rail): that copy goes.
        // STREAMER_DEBUG_KEEP_ROOM_COPIES: they stay (the spoiled variant).
        let copies = |r: &Room, all: &[Room]| std::env::var_os("STREAMER_DEBUG_KEEP_ROOM_COPIES").is_none() && r.server.is_empty() && all.iter().any(|x| x.room == r.room && !x.server.is_empty());
        let before = rooms.len();
        let all = rooms.clone();
        rooms.retain(|r| !copies(r, &all));
        if rooms.len() != before {
            eprintln!("rooms: {} copies with no server dropped", before - rooms.len());
            core::state_update(|st| {
                st.insert("rooms".into(), serde_json::Value::Array(rooms.iter().map(Room::to_json).collect()));
            });
        }
        let last = state.get("lastRoom").and_then(Room::from_json);
        let snap = core::snapshot(&core);
        let join = join::Join::new(window, cx);
        let chat = chat_ui::ChatPanel::new(window, cx);
        let search = search_ui::SearchPanel::new(window, cx);
        let mut shell = Shell { core, watch_menu: None, notice_hold: Default::default(), snap, rooms, current: None, joining: false, asked: None, error: None, reported: String::new(), join, prev_direct: None, reset_pending: false, room: room::Room::default(), error_since: None, error_again: None, failed: None, copied: None, dialogs: Default::default(), subs: vec![], ticks: 0, room_menu: None, update: None, installing: None, update_hidden: false, old_hidden: Default::default(), delay_offer: false, voice_menu: None, link_menu: None, dialog_win: None, dialog_win_busy: false, main_win: Some(window.window_handle()), link_at: None, my_link: Default::default(), game_menu: None, volumes_for: vec![], ended: vec![], chat, layout: Default::default(), act: Default::default(), over_seen: Default::default(), search, player_seek: None, player_from: None, player_focus: cx.focus_handle() };
        voice_ui::apply_settings(&shell.core);
        delay_ui::apply();
        // Before any room opens: what the app did when it went down moments ago comes back.
        core::come_back::start(&shell.core);
        shell.keep_rooms();
        // Streams start with the sound as it was last left (muted stays muted after a restart).
        {
            let st = settings();
            let muted = st.get("watch.muted").and_then(|v| v.as_bool()).unwrap_or(false);
            let volume = st.get("watch.volume").and_then(|v| v.as_u64()).unwrap_or(100) as u32;
            core::stream_sound_init(muted, volume);
        }
        // Tests only: STREAMER_APP_TEST_UPDATE_BAR=installing|available shows that bar with a
        // made-up version (no download).
        match std::env::var("STREAMER_APP_TEST_UPDATE_BAR").as_deref() {
            Ok("installing") => shell.installing = Some("9.9.9".into()),
            Ok("available") => shell.update = Some(core::update::Release::for_test("9.9.9")),
            _ => {}
        }
        // Started by an invite link: that room. The first snapshot took the link, so the
        // refresh never saw it and a link that started the app opened nothing.
        let start_link = shell.snap.link.take();
        if let Some(link) = start_link {
            shell.handle_link(&link, cx);
        // With a saved room, start in the last one opened. Not when a test joins by itself.
        } else if ["STREAMER_APP_AUTOJOIN", "STREAMER_APP_TEST_DIRECT", "STREAMER_APP_TEST_FORM"].iter().all(|k| std::env::var_os(k).is_none() || (*k == "STREAMER_APP_TEST_FORM" && std::env::var(k).is_ok_and(|v| v.starts_with("show")))) {
            // Not a room the user went offline in (or left): it stays so until opened by hand
            // (0.5); the last one not offline instead.
            let online = |r: &&Room| !core::is_offline(&shell.core, &r.server, &r.room, &r.name);
            let start = last.as_ref().and_then(|l| shell.rooms.iter().find(|r| r.same(l))).filter(online).or_else(|| shell.rooms.iter().rev().find(online)).cloned();
            if let Some(r) = start {
                shell.open_room(r, cx);
            }
        }
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let alive = this.update_in(cx, |s, window, cx| {
                s.tick(cx);
                s.ticks += 1;
                // Pictures in the go-live dialog every 2 s.
                if s.ticks % 2 == 0 {
                    s.refresh_thumbs(cx);
                }
                s.sync_tiles(window, cx);
                if s.reset_pending {
                    s.reset_pending = false;
                    s.reset_direct(window, cx);
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
        // "Who is speaking" needs more than the 1 s refresh: the voice part alone, 6 times a
        // second, redrawing only on a change.
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| loop {
            cx.background_executor().timer(Duration::from_millis(150)).await;
            let alive = this.update_in(cx, |s, window, cx| {
                s.sync_preview(window, cx);
                // The dialog's own window follows the main one (moved, hidden in the tray), and
                // goes when the dialog closed while the main window was not drawn (in the tray).
                s.sync_dialog_window(cx);
                s.place_dialog_window();
                // Clicks, mouse moves and T in the videos: at once, not with the 1 s tick.
                s.poll_video_input(window, cx);
                // A stream's sound changed (here or in its video window): saved for the next ones.
                if let Some((muted, volume)) = core::take_stream_sound_change() {
                    set_setting("watch.muted", serde_json::Value::Bool(muted));
                    set_setting("watch.volume", serde_json::Value::from(volume));
                }
                // The voice tab's meter moves with the microphone: redrawn while in voice or
                // while the microphone test runs (outside voice it stood still until the mouse
                // moved).
                let voice_tab = s.dialogs.settings.as_ref().is_some_and(|d| d.tab == dialogs::SetTab::Voice);
                if voice_tab && core::mic_test_on(&s.core) {
                    cx.notify();
                }
                // Chat: a message in the chat on screen makes no sound while we are in front; new
                // unread messages while we are not flash the taskbar button (until we come).
                let front = in_front(window.is_window_active() || dialog_window::dialog_in_front());
                core::chats::set_focused(front);
                flash_on_unread(front);
                if !s.snap.connected {
                    return;
                }
                // A chat message (or delivery) shows within a moment, not at the next second.
                if core::chats::chat_gen() != s.chat_seen() || core::chats::chat_file_gen() != s.chat_file_seen() {
                    cx.notify();
                }
                let v = core::voice_view(&s.core);
                if v != s.snap.voice {
                    s.snap.voice = v;
                    cx.notify();
                }
                s.apply_volumes();
                voice_ui::test_volume(s);
                if s.dialogs.settings.as_ref().is_some_and(|d| d.tab == dialogs::SetTab::Voice) && s.snap.voice.joined {
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
        api::start(&shell.core, window, cx);
        test_actions(cx);
        testing::test_voice(window, cx);
        join::test_direct(window, cx);
        join::test_form(window, cx);
        room::test_click_watch(window, cx);
        room::test_quality(window, cx);
        chat_ui::test_chat(window, cx);
        dialogs::test_dialogs(window, cx);
        dialogs::test_peek_change(window, cx);
        testing::test_form_more(window, cx);
        testing::test_rooms(window, cx);
        testing::test_ui_stress(window, cx);
        testing::test_thumb_tabs(window, cx);
        testing::test_ui_actions(window, cx);
        testing::test_watch_ui(window, cx);
        testing::test_chat_only(window, cx);
        testing::test_theater_dm(window, cx);
        testing::test_dm_direct(window, cx);
        testing::test_settings_again(window, cx);
        testing::test_entry(window, cx);
        testing::test_tray_close(window, cx);
        testing::on_main(window, cx);
        // The file rights read once off the UI's thread (a locked file is retried there, never
        // on the first menu drawn: round 4 of the 0.5 review).
        std::thread::spawn(|| {
            let _ = core::file_rights::list();
        });
        shell.start_updates(cx);
        shell
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        place::tick();
        self.snap = core::snapshot(&self.core);
        // Files never crowd out the sound and the picture: limits while live, watching or in voice.
        let full = settings().get("chat.files_full").and_then(|v| v.as_bool()).unwrap_or(false);
        let (up, down) = core::chats::file_caps(self.snap.live.as_ref().map(|l| l.upload_mbit), !self.snap.watches.is_empty(), self.snap.voice.joined, room::settings_upload_limit(), full);
        core::chats::set_caps(up, down);
        // The highlighted stream of several: a click on its picture; its sound at its volume.
        self.sync_stage_focus();
        self.refresh_link();
        // An invite to a direct connection declined, expired, failed: said under the header.
        self.dm_direct_news();
        player_ui::test_report();
        self.delay_offer_tick(cx);
        // A video window that shows fewer frames than come: said over that video (under its
        // badge), not in a line over the videos that came and went and moved them (2026-12-04).
        // STREAMER_DEBUG_NOTICE_LINE: in the line, as before (the spoiled variant).
        if std::env::var_os("STREAMER_DEBUG_NOTICE_LINE").is_none() {
            let now = std::time::Instant::now();
            let hold = &mut self.notice_hold;
            hold.retain(|id, _| self.snap.watches.iter().any(|w| w.streamer == *id));
            let notices: Vec<(u64, String)> = self.snap.watches.iter().filter_map(|w| {
                let (on, since, text) = hold.entry(w.streamer).or_insert((false, None, String::new()));
                let throttled = core::throttled(w);
                if throttled {
                    *text = tf("hint.video_background", &[("shown", &w.shown_fps.round()), ("rx", &w.received_fps.round())]).to_string();
                }
                if throttled == *on {
                    *since = None;
                } else if since.get_or_insert(now).elapsed() >= NOTICE_HOLD {
                    (*on, *since) = (!*on, None);
                }
                // The streamer sends nothing now: the last picture stands there.
                w.held.map(String::from).or_else(|| on.then(|| text.clone())).map(|t| (w.streamer, t))
            }).collect();
            // An error or "reconnecting" is said over the videos too (the line for it floats
            // over the middle and the video windows lie above it): before the frame rate.
            // STREAMER_DEBUG_LINE_IN_FLOW: only in the line, as before (the spoiled variant).
            let line = self.error.clone().or_else(|| self.snap.reconnecting.then(|| t("notice.reconnecting").to_string()));
            let notices = match line.filter(|_| std::env::var_os("STREAMER_DEBUG_LINE_IN_FLOW").is_none()) {
                Some(l) => self.snap.watches.iter().map(|w| (w.streamer, l.clone())).collect(),
                None => notices,
            };
            // The longer delay offer over the pictures too (fullscreen hides the bar): first.
            let notices = match self.delay_offer_notice() {
                Some(o) => self.snap.watches.iter().map(|w| (w.streamer, o.clone())).collect(),
                None => notices,
            };
            core::video_notices(&self.core, &notices);
            let (main, lines) = self.overlay_chat();
            core::video_chat(&self.core, main, &lines);
        }
        if let Some(n) = self.snap.notice.clone() {
            let (kind, rest) = n.split_once(':').unwrap_or((n.as_str(), ""));
            let text = match kind {
                "direct_ended" => t("notice.direct_ended").to_string(),
                "direct_punch_failed" => t("direct.punch_failed").to_string(),
                "lost" => t("notice.lost").to_string(),
                "live_ended" => t("notice.live_ended").to_string(),
                "other_device" => t("notice.other_device").to_string(),
                "temp_ended" => {
                    // It is gone for good: off the rail too.
                    self.ended.push(rest.to_string());
                    if let Some(r) = self.rooms.iter().find(|r| r.room == rest).cloned() {
                        self.forget_room(&r);
                    }
                    if self.current.as_ref().is_some_and(|c| c.room == rest) {
                        self.current = None;
                    }
                    // With no room left the join form covers the window: say it there.
                    if self.rooms.is_empty() {
                        self.join.error = Some(t("notice.temp_ended").to_string());
                    }
                    t("notice.temp_ended").to_string()
                }
                // The video process gave up: said in the app's language, not as a raw reason.
                "watch_ended" if rest == "the video stopped working" => t("notice.video_failed").to_string(),
                "relay_level" => match rest {
                    "warn" => t("relay.warn"),
                    "limited" => t("relay.limited"),
                    _ => t("relay.off"),
                }
                .to_string(),
                "watch_ended" if rest == core::RELAY_NO_STREAM => t("relay.no_stream").to_string(),
                "watch_ended" => tf("notice.watch_ended", &[("reason", &rest)]).to_string(),
                _ => tf("notice.error", &[("msg", &rest)]).to_string(),
            };
            self.problem(text, None);
        }
        // One with a button stays a little longer: time to read it and get there.
        let stays = Duration::from_secs(if self.error_again.is_some() { 20 } else { 10 });
        if self.error.is_some() && self.snap.connected && self.error_since.is_some_and(|t| t.elapsed() > stays) {
            self.clear_problem();
        }
        self.entry_tick(cx);
        if let Some(link) = self.snap.link.clone() {
            self.handle_link(&link, cx);
        }
        self.drop_ended_rooms();
        self.expire_codes();
        // A direct connection that ended: its form starts over. One that connected: the
        // form closes.
        if self.prev_direct == Some("connected") && self.snap.direct != Some("connected") {
            self.reset_pending = true;
        }
        if self.snap.direct == Some("connected") && self.join.direct_open {
            self.join.direct_open = false;
            self.join.open = false;
        }
        self.prev_direct = self.snap.direct;
        if self.snap.direct.is_some() {
            self.current = None;
            self.report();
            cx.notify();
            return;
        }
        // Joined some other way (tests): remember what we are in.
        if self.snap.connected && !self.joining && !self.join.busy && self.current.as_ref().is_none_or(|c| c.room != self.snap.room) && !self.ended.contains(&self.snap.room) {
            let me = self.snap.peers.iter().find(|p| p.me).map(|p| p.name.clone()).unwrap_or_default();
            // A saved room with this code is that room (its server is not in the snapshot): a new
            // entry with no server put it on the rail twice.
            let saved = self.rooms.iter().find(|x| x.room == self.snap.room && x.name == me).cloned();
            let r = match saved {
                Some(mut x) => {
                    x.title = self.snap.title.clone().or(x.title);
                    x
                }
                None => {
                    let server = std::env::var("STREAMER_APP_AUTOJOIN").ok().and_then(|j| j.split(';').next().map(String::from)).unwrap_or_default();
                    Room { server, room: self.snap.room.clone(), name: me, title: self.snap.title.clone() }
                }
            };
            self.remember(&r);
            self.current = Some(r);
        }
        self.refresh_activity();
        self.report();
        self.report_room();
        self.report_chat();
        cx.notify();
    }

    /// Joins a room in the background (joining blocks; video windows wait for this thread).
    fn open_room(&mut self, r: Room, cx: &mut Context<Self>) {
        self.open_room_then(r, cx, None);
    }

    /// `open_room`, telling `done` how the join went (the local API waits for it).
    pub(crate) fn open_room_then(&mut self, r: Room, cx: &mut Context<Self>, done: Option<api::Done>) {
        if self.joining {
            match done {
                Some(d) => d(Err("busy: another room is being joined".into())),
                // The last room asked for opens once this join ends (it may be the card's own
                // next try: the click was lost).
                None => self.asked = Some(r).filter(|r| self.current.as_ref().is_none_or(|c| !c.same(r))),
            }
            return;
        }
        if self.snap.connected && self.current.as_ref().is_some_and(|c| c.same(&r)) {
            if let Some(d) = done {
                d(Ok(()));
            }
            return;
        }
        // A join that fails leaves the open room as it was (the core keeps it until the new
        // one has joined), so the view goes back to it.
        let prev = self.current.replace(r.clone());
        let was_open = self.snap.connected || self.snap.reconnecting;
        self.joining = true;
        self.clear_problem();
        // Another room's card goes; this one's stays while it is tried again.
        if self.failed.as_ref().is_some_and(|f| !f.room.same(&r)) {
            self.failed = None;
        }
        self.remember(&r);
        let core = self.core.clone();
        let (r_room, wanted) = (r.room.clone(), r.clone());
        let task = background::run(cx, "joining", move || core::connect(&core, &r.server, &r.room, &r.name, r.title.as_deref()));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let mut result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.joining = false;
                let mut next = s.asked.take();
                // Taken off the list meanwhile: not opened, the room before it is.
                let removed = !s.rooms.iter().any(|x| x.same(&wanted));
                // Before `join_error`, which takes a room that is over off the list.
                let here = s.current.as_ref().is_some_and(|c| c.room == r_room);
                match &result {
                    Ok(()) if removed => {
                        core::leave_for_good(&s.core, Duration::from_millis(300));
                        s.snap = core::snapshot(&s.core);
                        s.current = None;
                        // Unless that one was taken off too: opened, it would be back on it.
                        next = next.or(prev.filter(|p| was_open && s.rooms.iter().any(|x| x.same(p))));
                        result = Err("the room was removed meanwhile".into());
                    }
                    Err(_) if removed => s.current = prev.filter(|_| was_open),
                    Ok(()) => s.failed = None,
                    Err(e) => {
                        let text = s.join_error(&r_room, e);
                        let known = text != *e;
                        // Still open, or coming back by itself.
                        let open = s.snap.connected || s.snap.reconnecting;
                        // The room open before goes on: said over it, with "Again".
                        if open && prev.is_some() {
                            let silent = notice::silent(e);
                            let text = if silent { tf("lobby.room_silent", &[("room", &wanted.label())]).to_string() } else { text };
                            s.problem(text, (silent || !known).then(|| notice::Again::Room(wanted.clone())));
                        } else {
                            s.problem(text, None);
                            // Not one that is gone for good (a temporary room over): that says it all.
                            if here && (!known || notice::silent(e)) {
                                s.entry_failed(wanted.clone(), e);
                            }
                        }
                        // With none open the view stays on the room that failed: its card.
                        if open && prev.is_some() && here {
                            s.current = prev;
                        }
                    }
                }
                s.tick(cx);
                if let Some(r) = next {
                    s.open_room(r, cx);
                }
            });
            if let Some(d) = done {
                d(result);
            }
        })
        .detach();
        cx.notify();
    }

    /// An invite link from a click (backseat://join/CODE): go there, or ask for a name.
    fn handle_link(&mut self, link: &str, cx: &mut Context<Self>) {
        let Some(code) = join::parse_code(link) else { return };
        let title = join::parse_title(link);
        if self.current.as_ref().is_some_and(|c| c.room == code) {
            self.asked = None;
            return;
        }
        if let Some(known) = self.rooms.iter().find(|r| r.room == code).cloned() {
            self.open_room(known, cx);
            return;
        }
        // The link's own server first (the invite page names it), then the settings'.
        let server = core::built_in()
            .map(String::from)
            .or_else(|| join::parse_server(link))
            .or_else(|| settings().get("server").and_then(|v| v.as_str()).filter(|v| !v.is_empty()).map(String::from))
            .or_else(|| self.current.as_ref().map(|c| c.server.clone()))
            .unwrap_or_else(|| self.join.server.read(cx).value().to_string());
        let name = self.current.as_ref().map(|c| c.name.clone()).unwrap_or_else(|| self.join.name.read(cx).value().trim().to_string());
        // A server none of our rooms or settings use: the app does not go there by itself (a
        // web page can open such a link); the form shows the server, the user presses Join.
        let setting = settings().get("server").and_then(|v| v.as_str()).map(String::from);
        let known = join::server_known(&server, core::built_in().is_some(), setting.iter().map(String::as_str).chain(self.rooms.iter().map(|r| r.server.as_str())).chain(self.current.iter().map(|c| c.server.as_str())));
        if !name.is_empty() && known {
            self.open_room(Room { server, room: code, name, title }, cx);
            return;
        }
        if !known {
            eprintln!("link: a server we do not know, asking first");
            self.join.pending_server = Some(server.clone());
        }
        // First time: ask for a name; the code goes into the form.
        self.open_join(cx);
        self.join.mode = join::Mode::Code;
        self.join.start = false;
        self.join.invited = true;
        self.join.pending_code = Some(join::fmt_code(&code));
        if !known {
            self.join.error = Some(i18n::tf("join.other_server", &[("server", &server)]).to_string());
        }
    }

    /// A room's menu (the right click on the rail, the room's name over its panel): go there
    /// or its invite, my name in it; its pictures; leaving it, for now or for good.
    pub(crate) fn render_room_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use core::file_rights::{self, Right, Scope};
        let (r, at) = self.room_menu.clone()?;
        let is_current = self.current.as_ref().is_some_and(|c| c.same(&r)) && self.snap.connected;
        let offline = core::is_offline(&self.core, &r.server, &r.room, &r.name);
        let close = |this: &mut Shell, cx: &mut Context<Shell>| {
            this.room_menu = None;
            cx.notify();
        };
        // Pictures here: one of three. "Never" for the whole server is in the settings; while it
        // is on, this room's choice waits, and that is said.
        let scope = Scope::Room(file_rights::room_scope_of(&r.server, &r.room));
        let server = Scope::Server(core::built_in().map(String::from).unwrap_or(r.server.clone()));
        let right = file_rights::get(&scope);
        let server_deny = file_rights::get(&server) == Some(Right::Deny);
        let choice = |id: &'static str, key: &str, want: Option<Right>, cx: &mut Context<Self>| {
            let (scope, name) = (scope.clone(), r.label());
            ui::radio(id, t(key), right == want).when(server_deny, |d| d.opacity(0.5)).on_click(cx.listener(move |this, _, _, cx| {
                this.room_menu = None;
                file_rights::change(scope.clone(), want, name.clone());
                cx.notify();
            }))
        };
        let (r1, r2, r3, r4, r5) = (r.clone(), r.clone(), r.clone(), r.clone(), r.clone());
        let card = ui::menu("room-menu", 264.)
            .when(!is_current, |d| {
                d.child(ui::item("rm-open", "icons/log-in.svg", t("rooms.open"), None).on_click(cx.listener(move |this, _, _, cx| {
                    this.room_menu = None;
                    this.open_room(r1.clone(), cx);
                })))
            })
            .child(ui::item("rm-invite", "icons/user-plus.svg", t("rooms.copy_invite"), None).on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                this.room_menu = None;
                this.copy_invite_at(&r2, e.position(), cx);
            })))
            .child(ui::item("rm-rename", "icons/pencil.svg", t("rooms.rename"), None).on_click(cx.listener(move |this, _, w, cx| this.rename_from_menu(r3.clone(), w, cx))))
            .child(ui::hr())
            .child(ui::cap(tu("files.room_pictures")).px_2().py_1())
            .when(server_deny, |d| {
                d.child(ui::item("rm-files-server", "icons/triangle-alert.svg", t("files.server_off"), Some(t("files.server_off_hint"))).on_click(cx.listener(|this, _, w, cx| {
                    this.room_menu = None;
                    cx.notify();
                    this.in_main_window(w, cx, |s, w, cx| s.open_settings(dialogs::SetTab::Files, w, cx));
                })))
            })
            .child(choice("rm-files-ask", "files.ask", None, cx))
            .child(choice("rm-files-allow", "files.allow", Some(Right::Allow), cx))
            .child(choice("rm-files-deny", "files.deny", Some(Right::Deny), cx))
            .child(ui::hr())
            .when(is_current, |d| {
                d.child(ui::item("rm-leave", "icons/log-out.svg", t("room.leave"), Some(t("rooms.leave_hint"))).on_click(cx.listener(|this, _, _, cx| {
                    this.room_menu = None;
                    this.leave(cx);
                })))
            })
            // Offline here: no connection at all (not even the chat) until opened.
            .when(!offline, |d| {
                d.child(ui::item("rm-offline", "icons/power.svg", t("rooms.offline"), Some(t("rooms.offline_hint"))).on_click(cx.listener(move |this, _, _, cx| {
                    this.room_menu = None;
                    this.go_offline(&r5, cx);
                })))
            })
            .when(is_current || !offline, |d| d.child(ui::hr()))
            .child(ui::item_danger("rm-remove", "icons/minus.svg", t("rooms.remove")).on_click(cx.listener(move |this, _, _, cx| {
                this.room_menu = None;
                this.forget_room(&r4);
                cx.notify();
            })));
        Some(
            ui::backdrop("room-menu-backdrop")
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| close(this, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| close(this, cx)))
                .child(ui::at(at, card))
                .into_any_element(),
        )
    }

    /// Copies a room's invite (a code room: text with the link and code; an older room: its name).
    pub(crate) fn copy_invite(&mut self, r: &Room, cx: &mut Context<Self>) {
        let code = if join::is_code(&r.room) { join::fmt_code(&r.room) } else { r.room.clone() };
        let text = if join::is_code(&r.room) { tf("invite.text", &[("title", &r.label()), ("code", &code), ("link", &join::invite_link(r))]).to_string() } else { code.clone() };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some((r.room.clone(), std::time::Instant::now()));
        if core::testing() {
            eprintln!("test: invite copied {code}");
        }
        cx.notify();
        // The button's check mark goes after a moment.
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            cx.background_executor().timer(notice::COPIED).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// The same from a click at `at`: "Copied" shows there at once.
    pub(crate) fn copy_invite_at(&mut self, r: &Room, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.copy_invite(r, cx);
        tip::flash(&t(if join::is_code(&r.room) { "room.copied" } else { "room.copied_plain" }), at, cx);
    }

    /// This room's invite was copied a moment ago.
    pub(crate) fn just_copied(&self, room: &str) -> bool {
        self.copied.as_ref().is_some_and(|(r, at)| r == room && at.elapsed() < notice::COPIED)
    }

    /// A temporary room's join error in the user's language, and an ended or forged one off
    /// the rail; any other error as it is.
    pub(crate) fn join_error(&mut self, room: &str, e: &str) -> String {
        use protocol::temp;
        let key = if e.ends_with(temp::ENDED) {
            "notice.temp_ended"
        } else if e.ends_with(temp::INVALID) {
            "notice.temp_invalid"
        } else if e.ends_with(temp::OFF) {
            "notice.temp_off"
        } else if e.ends_with(temp::OWNER_ONLY) {
            // A server whose rooms its owner makes (a public one): this code opens nothing there.
            "notice.owner_only"
        } else if e == core::BUSY {
            return t("notice.server_slow").to_string();
        } else {
            return e.to_string();
        };
        if key != "notice.temp_off" {
            if let Some(r) = self.rooms.iter().find(|r| r.room == room).cloned() {
                self.forget_room(&r);
            }
        }
        t(key).to_string()
    }

    /// Temporary rooms past their end (by this computer's clock) leave the rail, unless
    /// connected: the server says when those end.
    fn drop_ended_rooms(&mut self) {
        // (Nor one being joined now: the server decides.)
        let connected = |r: &Room| (self.joining && self.current.as_ref().is_some_and(|c| c.same(r))) || (self.snap.connected && self.snap.room == r.room) || self.snap.background.contains(&r.room);
        let over: Vec<Room> = self.rooms.iter().filter(|r| join::temp_over(&r.room) && !connected(r)).cloned().collect();
        for r in over {
            eprintln!("rooms: a temporary room is over, off the rail");
            self.forget_room(&r);
        }
    }

    /// Takes a room off the saved list (the open one stays open).
    fn forget_room(&mut self, r: &Room) {
        self.rooms.retain(|x| !x.same(r));
        // Its card goes with it (its next try would put the room back on the list).
        // STREAMER_DEBUG_REMOVED_COMES_BACK: it stays, as before (the spoiled variant).
        let spoiled = std::env::var_os("STREAMER_DEBUG_REMOVED_COMES_BACK").is_some();
        self.failed.take_if(|f| !spoiled && f.room.same(r));
        self.asked.take_if(|a| a.same(r));
        if !spoiled && !self.snap.connected && !self.snap.reconnecting {
            self.current.take_if(|c| c.same(r));
        }
        core::leave_background(&self.core, &r.room);
        core::state_update(|state| {
            state.insert("rooms".into(), serde_json::Value::Array(self.rooms.iter().map(Room::to_json).collect()));
        });
        self.keep_rooms();
    }

    /// The new name for a room; in the open room it takes effect by joining again.
    pub fn rename_room(&mut self, r: &Room, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() || name == r.name {
            return;
        }
        // Not while a room is being joined: that join (perhaps of this room, under the old
        // name) would end after the rename and bring the old name back, or a second copy.
        if self.joining || self.join.busy {
            self.problem(t("rooms.rename_wait"), None);
            cx.notify();
            return;
        }
        let next = Room { name: name.to_string(), ..r.clone() };
        // Kept in the background under the old name: that place goes.
        core::leave_background(&self.core, &r.room);
        for x in self.rooms.iter_mut().filter(|x| x.same(r)) {
            *x = next.clone();
        }
        core::state_update(|state| {
            state.insert("rooms".into(), serde_json::Value::Array(self.rooms.iter().map(Room::to_json).collect()));
        });
        // Joining again after a lost connection counts too: that rejoin is under the old name.
        let reopen = self.current.as_ref().is_some_and(|c| c.same(r)) && (self.snap.connected || self.snap.reconnecting);
        if reopen {
            self.current = None;
            // Not the user's Leave: the room comes back at once under its new name. Left
            // before the saved rooms change: a background join under the new name waits for
            // this Leave (`wait_left`), so the person is not in the room twice.
            core::leave_for_good(&self.core, Duration::from_millis(300));
        }
        self.keep_rooms();
        if reopen {
            self.snap = core::snapshot(&self.core);
            self.open_room(next, cx);
        }
        cx.notify();
    }

    /// Looks for a newer release 1.5 s after start (and installs it unless that is off: nothing
    /// is watched or streamed yet), then every 6 hours only to show it.
    fn start_updates(&mut self, cx: &mut Context<Self>) {
        if !core::updates_enabled() {
            return;
        }
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let ex = cx.background_executor().clone();
            ex.timer(Duration::from_millis(1500)).await;
            let mut first = true;
            loop {
                let Ok(core) = this.update(cx, |s, _| s.core.clone()) else { return };
                let r = ex.spawn(async move { core::check_update(&core) }).await;
                let install = first && settings().get("autoUpdate").and_then(|v| v.as_bool()) != Some(false);
                let newer = r.as_ref().is_ok_and(|r| r.newer);
                let _ = this.update(cx, |s, cx| {
                    s.update = r.ok().filter(|r| r.newer);
                    cx.notify();
                });
                if newer && install {
                    // Not while one the user started runs (this check may have been slow): ours
                    // would be refused, and its end took the "Downloading" off theirs.
                    let Ok(core) = this.update(cx, |s, cx| {
                        s.installing.is_none().then(|| {
                            s.installing = s.update.as_ref().map(|u| u.latest.clone());
                            cx.notify();
                            s.core.clone()
                        })
                    }) else {
                        return;
                    };
                    if let Some(core) = core {
                        let quit = ex.spawn(async move { core::install_update(&core) }).await;
                        match quit {
                            Ok(true) => {
                                let _ = cx.update(|cx| cx.quit());
                                return;
                            }
                            Ok(false) => {}
                            Err(e) => eprintln!("update: {e}"),
                        }
                        let _ = this.update(cx, |s, cx| {
                            s.installing = None;
                            cx.notify();
                        });
                    }
                }
                first = false;
                ex.timer(Duration::from_secs(6 * 3600)).await;
            }
        })
        .detach();
    }

    /// Draws again once an action in a queue (`core::queue`) is done.
    pub(crate) fn tick_after(&mut self, done: Receiver<()>, cx: &mut Context<Self>) {
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let ex = cx.background_executor().clone();
            let _ = ex.spawn(async move { done.recv() }).await;
            let _ = this.update(cx, |s, cx| {
                s.snap.voice = core::voice_view(&s.core);
                s.tick(cx);
            });
        })
        .detach();
    }

    /// "Go offline here" (the room's menu): left, open or in the background, and not joined in
    /// the background again until opened (`core::go_offline`).
    pub(crate) fn go_offline(&mut self, r: &Room, cx: &mut Context<Self>) {
        // Not while a room is being joined: that join (of this room) would end after it and
        // bring the room back.
        if self.joining || self.join.busy {
            self.problem(t("rooms.offline_wait"), None);
            cx.notify();
            return;
        }
        let open = self.current.as_ref().is_some_and(|c| c.same(r));
        core::go_offline(&self.core, &r.server, &r.room, &r.name);
        if open {
            self.current = None;
        }
        self.tick(cx);
    }

    pub(crate) fn leave(&mut self, cx: &mut Context<Self>) {
        core::leave(&self.core);
        self.current = None;
        self.tick(cx);
    }

    /// Puts the room in the saved list (or updates it) and makes it the last one opened.
    fn remember(&mut self, r: &Room) {
        match self.rooms.iter_mut().find(|x| x.same(r)) {
            Some(x) => *x = r.clone(),
            None => self.rooms.push(r.clone()),
        }
        core::state_update(|state| {
            state.insert("rooms".into(), serde_json::Value::Array(self.rooms.iter().map(Room::to_json).collect()));
            state.insert("lastRoom".into(), r.to_json());
        });
        self.keep_rooms();
    }

    /// Tells the core the saved rooms: each one not open stays connected in the background.
    fn keep_rooms(&self) {
        let rooms = self.rooms.iter().filter(|r| !r.server.is_empty() || core::built_in().is_some()).map(|r| core::KeptRoom { server: r.server.clone(), room: r.room.clone(), name: r.name.clone(), title: r.title.clone() }).collect();
        core::keep_rooms(&self.core, rooms);
    }

    /// Tests only (STREAMER_APP_TEST_GPUI): what the window shows, when it changes.
    fn report(&mut self) {
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_none() {
            return;
        }
        let rail: Vec<String> = self.rooms.iter().map(|r| format!("{}={}", r.initials(), r.room)).collect();
        let peers: Vec<String> = self.snap.peers.iter().map(|p| format!("{}{}{}{}", p.name, if p.streaming { "(live)" } else { "" }, if p.me { "(me)" } else { "" }, if p.away && !p.me { "(away)" } else { "" })).collect();
        // Where we stream, sit in voice, watch: the marks on the rail, and the lines over our
        // bar (Home, or another room than the one on screen).
        let act = self.activity();
        let marks: Vec<String> = self.rooms.iter().filter_map(|r| act.mark(&r.room).map(|(w, _, _)| format!("{}={w}", r.room))).collect();
        let lines = self.activity_texts().join(" | ");
        let line = format!(
            "rail [{}]; current {}; connected {}; room {}; peers {}; visible {}; join {}; error {}; form error {}; marks [{}]; act live {} voice {} watching [{}]; home {}; lines [{lines}]",
            rail.join(", "),
            self.current.as_ref().map(|c| c.room.as_str()).unwrap_or("-"),
            self.snap.connected,
            self.snap.room,
            peers.join(","),
            window_visible(),
            self.join_shown(),
            self.error.as_deref().unwrap_or("-"),
            self.join.error.as_deref().unwrap_or("-"),
            marks.join(" "),
            act.live.as_deref().unwrap_or("-"),
            act.voice.as_deref().unwrap_or("-"),
            act.watching.join(" "),
            self.chat.home
        );
        if line != self.reported {
            eprintln!("test: {line}");
            self.reported = line;
        }
    }

    pub(crate) fn rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current.clone();
        let unread = core::chats::chat_unread_rooms();
        let act = self.activity();
        // Many rooms scroll; their buttons keep their size (flex_none) instead of squeezing.
        let home = self.chat.home;
        let dm_unread = core::chats::chat_unread_dms();
        div().id("rail").w(px(72.)).h_full().flex_none().bg(rgb(color::rail())).overflow_y_scroll().flex().flex_col().items_center().gap_2().py_3()
        // Home: the private chats from every room.
        .child(
            div()
                .id("home")
                .keyed_around()
                .relative()
                .size_12()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(if home { 16. } else { 24. }))
                .bg(rgb(if home { color::accent() } else { color::main() }))
                .text_color(rgb(if home { color::on_accent() } else { color::bright() }))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(color::accent())).text_color(rgb(color::on_accent())).rounded(px(16.)))
                .child(gpui_kit::component::Icon::default().path("icons/message-square.svg").size_6())
                .when(dm_unread > 0, |d| d.child(div().absolute().right(px(-4.)).bottom(px(-4.)).min_w(px(18.)).h(px(18.)).px_1().rounded_full().border_2().border_color(rgb(color::rail())).bg(rgb(color::live())).flex().items_center().justify_center().text_size(px(10.)).font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child(dm_unread.min(99).to_string())))
                .tooltip(tip::tip(t("lay.home")))
                .on_click(cx.listener(|this, _, w, cx| this.open_home(w, cx))),
        )
        .child(div().w(px(32.)).h(px(2.)).flex_none().rounded_full().bg(rgb(color::line())))
        .children(self.rooms.iter().enumerate().map(|(i, r)| {
            let on = !home && current.as_ref().is_some_and(|c| c.same(r));
            // Still connected in the background (watching or streaming there): a green dot.
            let kept = !on && self.snap.background.iter().any(|b| *b == r.room);
            // What we do there, on the room's button (as Discord marks a server's call): live,
            // in voice, watching; else kept in the background.
            let mark = act.mark(&r.room);
            // Unread chat messages there (not in the room on screen while its chat shows).
            let unread = unread.get(&r.room).copied().unwrap_or(0);
            let room = r.clone();
            div()
                .id(("room", i))
                .keyed_around()
                .relative()
                .when(unread > 0, |d| d.child(div().absolute().right(px(-4.)).bottom(px(-4.)).min_w(px(18.)).h(px(18.)).px_1().rounded_full().border_2().border_color(rgb(color::rail())).bg(rgb(color::live())).flex().items_center().justify_center().text_size(px(10.)).font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(unread.min(99).to_string())))
                .when(kept && mark.is_none(), |d| d.child(div().absolute().right(px(-2.)).bottom(px(-2.)).size(px(16.)).rounded_full().bg(rgb(color::rail())).flex().items_center().justify_center().child(div().size(px(10.)).rounded_full().bg(rgb(color::green())))))
                .when_some(mark, |d, (what, bg, icon)| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("mark-{what}-{i}")))
                            .absolute()
                            .right(px(-4.))
                            .bottom(px(-4.))
                            .size(px(20.))
                            .rounded_full()
                            .border_2()
                            .border_color(rgb(color::rail()))
                            .bg(rgb(bg))
                            .text_color(rgb(0xffffff))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(gpui_kit::component::Icon::default().path(icon).size(px(11.))),
                    )
                })
                .size_12()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(if on { 16. } else { 24. }))
                .bg(rgb(name_colour(&r.label())))
                .text_color(rgb(0xffffff))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(|s| s.rounded(px(16.)))
                // At the window's edge: tall by the open room, a dot by one with something new.
                .when(on || unread > 0, |d| {
                    let h = if on { 36. } else { 8. };
                    d.child(div().absolute().left(px(-12.)).top(px((48. - h) / 2.)).w(px(4.)).h(px(h)).rounded_r(px(4.)).bg(rgb(color::bright())))
                })
                .child(r.initials())
                .tooltip(tip::tip(if unread > 0 { format!("{}\n{}", r.label(), tf("room.unread", &[("n", &unread)])) } else { r.label() }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.chat.home {
                        this.chat.home = false;
                        this.chat.conv = None;
                    }
                    this.open_room(room.clone(), cx);
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Right, {
                    let room = r.clone();
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        this.room_menu = Some((room.clone(), e.position));
                        cx.notify();
                    })
                })
        }))
        .child(
            div()
                .id("add-room")
                .keyed_around()
                .size_12()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(24.))
                .bg(rgb(color::main()))
                .text_color(rgb(color::green()))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(color::green())).text_color(rgb(color::bright())).rounded(px(16.)))
                // An icon, not a "+" character: a font's plus sits off centre.
                .child(gpui_kit::component::Icon::default().path("icons/plus.svg").size_6())
                .tooltip(tip::tip(t("rooms.add")))
                .on_click(cx.listener(|this, _, _, cx| this.open_join(cx))),
        )
    }

    pub(crate) fn side(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.chat.home {
            self.side_home(cx).into_any_element()
        } else {
            self.side_room(cx).into_any_element()
        }
    }

    /// "Voice connected" with the microphone, sound and hang-up buttons, above the name.
    pub(crate) fn voice_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let v = &self.snap.voice;
        let (mic_off, deaf) = (v.mic_muted || v.deafened, v.deafened);
        // Tighter than the other rows: three buttons and the words share 240 px.
        div()
            .flex()
            .items_center()
            .gap_0p5()
            .pl_4()
            .pr_2()
            .h(px(44.))
            .bg(rgb(color::bar()))
            .border_b_1()
            .border_color(rgb(color::line()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::green())).child(t("voice.connected")))
                    // In voice in a room kept in the background: which one, under it (as Discord).
                    // Which room: one kept in the background, or the open one while Home shows.
                    .when_some(v.elsewhere.clone().or_else(|| (v.joined && self.chat.home).then(|| self.snap.room.clone())), |d, code| {
                        let label = self.rooms.iter().find(|r| r.room == code).map(|r| r.label()).unwrap_or(code);
                        d.child(div().truncate().text_xs().text_color(rgb(color::muted())).child(label))
                    }),
            )
            .child(
                icon_button("voice-mic", if mic_off { "icons/mic-off.svg" } else { "icons/mic.svg" }, t(if mic_off { "voice.unmute" } else { "voice.mute" }))
                    .when(mic_off, |d| d.text_color(rgb(color::live())))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        core::set_mic_muted(&s.core, !mic_off);
                        s.snap.voice = core::voice_view(&s.core);
                        cx.notify();
                    })),
            )
            .child(
                icon_button("voice-deaf", if deaf { "icons/headphone-off.svg" } else { "icons/headphones.svg" }, t(if deaf { "voice.undeafen" } else { "voice.deafen" }))
                    .when(deaf, |d| d.text_color(rgb(color::live())))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        core::set_deafened(&s.core, !deaf);
                        s.snap.voice = core::voice_view(&s.core);
                        cx.notify();
                    })),
            )
            .child(icon_button("voice-leave", "icons/phone-off.svg", t("voice.leave")).text_color(rgb(ui::DANGER_TEXT)).on_click(cx.listener(|s, _, _, cx| {
                s.tick_after(core::leave_voice(&s.core), cx);
            })))
    }

    /// Joins the room's voice (a button).
    pub(crate) fn join_voice(&mut self, cx: &mut Context<Self>) {
        self.start_here(dialogs::Start::Voice, cx);
    }

    /// Opening the microphone may take a moment: off the UI thread.
    pub(crate) fn join_voice_then(&mut self, cx: &mut Context<Self>, done: Option<api::Done>) {
        let core = self.core.clone();
        let task = background::run(cx, "joining voice", move || core::join_voice(&core));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                if let Err(e) = &result {
                    let text = if e == core::QUEUE_BUSY { t("notice.last_action_busy") } else { tf("voice.failed", &[("e", e)]) };
                    s.problem(text, Some(notice::Again::Voice));
                }
                s.snap.voice = core::voice_view(&s.core);
                cx.notify();
            });
            if let Some(d) = done {
                d(result);
            }
        })
        .detach();
    }

    /// F3, Shift+F3, F11 and Esc for the video. F3 the badge, Shift+F3 the detailed stats:
    /// each one state for all videos (on if no video shows it). F11 and Esc: the most
    /// recently opened video.
    fn video_keys(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) {
        // Esc first closes the settings or go-live in their own window.
        if key == "escape" && self.esc_dialog(cx) {
            return;
        }
        // Esc first closes a picture shown big.
        if key == "escape" && core::player::view().is_some() {
            self.close_player(cx);
            return;
        }
        if key == "escape" && self.chat.lightbox.take().is_some() {
            cx.notify();
            return;
        }
        let Some(w) = self.snap.watches.last().cloned() else { return };
        let any_stats = self.snap.watches.iter().any(|w| w.overlay);
        let any_badge = self.snap.watches.iter().any(|w| w.badge);
        let action = match key {
            "f3" if shift => if any_stats { "no_overlay" } else { "overlay" },
            "f3" => if any_badge { "no_badge" } else { "badge" },
            "f11" => "toggle_fullscreen",
            "escape" if w.fullscreen => "windowed",
            _ => return,
        };
        if let Err(e) = core::video_window_do(&self.core, w.streamer, action) {
            eprintln!("keys: {action}: {e}");
        }
        eprintln!("keys: {key} -> {action}");
        self.snap.watches = core::watches(&self.core);
        cx.notify();
    }

    /// Across the top of the window: an update being downloaded (with a moving bar, as the
    /// download has no progress to show), or a newer version to install.
    fn update_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use gpui_kit::component::button::Button;
        use gpui_kit::component::progress::Progress;
        let bar = || div().flex_none().flex().items_center().gap_3().px_4().h(px(36.)).text_color(rgb(color::bright()));
        if let Some(v) = &self.installing {
            let text = tf("update.installing", &[("v", v)]);
            let track = Progress::new("update-bar").loading(true).accessibility_label(text.clone()).xsmall().color(rgb(color::on_accent())).absolute().bottom_0();
            return Some(bar().relative().bg(rgb(color::accent())).text_color(rgb(color::on_accent())).child(text).child(track).into_any_element());
        }
        let u = self.update.clone().filter(|_| !self.update_hidden)?;
        Some(
            bar()
                .bg(rgb(0x2f6b3f))
                .child(div().flex_1().min_w_0().truncate().child(tf("set.available", &[("v", &u.latest)])))
                .child(Button::new("update-install").cursor_pointer().small().label(t("set.install")).on_click(cx.listener(|s, _, _, cx| s.install_update_now(cx))))
                .child(
                    icon_button("update-hide", "icons/x.svg", t("update.later"))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.update_hidden = true;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// "Update now" from the bar at the top.
    fn install_update_now(&mut self, cx: &mut Context<Self>) {
        if self.installing.is_some() {
            return;
        }
        self.installing = self.update.as_ref().map(|u| u.latest.clone());
        let core = self.core.clone();
        let task = background::run(cx, "the update", move || core::install_update(&core));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                match r {
                    Ok(true) => cx.quit(),
                    Ok(false) => s.installing = None,
                    Err(e) => {
                        s.installing = None;
                        s.problem(tf("set.failed", &[("e", &e)]), None);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

}

/// Flashes the window's taskbar button (as Discord does) when there are more unread chat
/// messages than the last time we looked and the window is not in front; Windows stops it when
/// the window comes to the front. STREAMER_APP_TEST_GPUI: logged instead (a test never flashes).
fn flash_on_unread(front: bool) {
    static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let total: u32 = core::chats::chat_unread_rooms().values().sum();
    let before = LAST.swap(total, Ordering::Relaxed);
    if front || total <= before {
        return;
    }
    if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
        eprintln!("test: chat would flash the taskbar ({total} unread)");
        return;
    }
    use windows::Win32::UI::WindowsAndMessaging::{FlashWindowEx, FLASHWINFO, FLASHW_TIMERNOFG, FLASHW_TRAY};
    let info = FLASHWINFO { cbSize: std::mem::size_of::<FLASHWINFO>() as u32, hwnd: hwnd(), dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG, uCount: 0, dwTimeout: 0 };
    unsafe {
        let _ = FlashWindowEx(&info);
    }
}

/// The "BETA" badge: small, bold, on orange.
pub(crate) fn beta() -> Div {
    div().ml_1p5().px(px(5.)).py(px(1.)).rounded(px(4.)).bg(rgb(0xb5652a)).text_size(px(10.)).font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child("BETA")
}

/// A small icon button with a tooltip.
pub(crate) fn icon_button(id: &'static str, icon: &'static str, tip: SharedString) -> gpui_kit::component::button::Button {
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::{Icon, Sizable as _};
    let mut b = Button::new(id).ghost().small().cursor_pointer().icon(Icon::default().path(icon)).accessibility_label(tip.clone());
    // (Its own tooltip is drawn in the window, under a video.)
    b.interactivity().tooltip(tip::tip(tip));
    b
}

/// A vertical scroll area with its scrollbar on a layer over it, as gpui-kit's own scrollable
/// does. Added inside the scrolled element (`vertical_scrollbar`), the bar was part of the
/// content: it moved away with it, its thumb stuck at the top. The caller sizes the wrapper this
/// returns (flex_1, a width); `area` fills it.
#[track_caller]
pub(crate) fn scroll_y<H: gpui_kit::component::scroll::ScrollbarHandle + Clone>(area: impl IntoElement + Styled, handle: &H) -> Div {
    use gpui_kit::component::scroll::Scrollbar;
    let wrap = div().relative().flex().flex_col().min_h_0().min_w_0();
    let bar = Scrollbar::vertical(handle).id(ElementId::CodeLocation(*std::panic::Location::caller())).viewport_from_layout();
    wrap.child(area.flex_1().min_h_0()).child(div().absolute().inset_0().child(bar))
}

pub(crate) fn row() -> Div {
    div().flex().items_center().gap_2p5().px_4().py_1p5()
}

/// How our voice connection with `id` stands, by its name in `link_badge`.
fn voice_link(v: &backseat_core::VoiceView, id: u64) -> &'static str {
    if v.punching.contains(&id) {
        "punching"
    } else if v.connecting.contains(&id) {
        "connecting"
    } else if v.punched.contains(&id) {
        "punched"
    } else if v.relayed.contains(&id) {
        if v.relay_looks.contains(&id) { "relayed_looks" } else { "relayed" }
    } else {
        "direct"
    }
}

/// The icon, its colour and its tip's text key for how a connection stands; None when it is up
/// the usual way.
fn link_look(link: &str) -> Option<(&'static str, u32, &'static str)> {
    Some(match link {
        "punching" => ("icons/zap.svg", color::punching(), "voice.link_punching"),
        "connecting" => ("icons/loader-circle.svg", color::muted(), "voice.link_connecting"),
        "punched" => ("icons/link-2.svg", color::quiet(), "voice.link_punched"),
        "relayed" => ("icons/server.svg", color::quiet(), "voice.link_relayed"),
        "relayed_looks" => ("icons/server.svg", color::quiet(), "voice.link_relayed_looks"),
        _ => return None,
    })
}

/// A small icon for how a connection stands ("connecting", "punching", "punched", "relayed"), with a
/// tooltip; nothing when it is up the usual way. Quiet grey while it stays punched or relayed.
pub(crate) fn link_badge(id: String, link: &str) -> Option<Stateful<Div>> {
    use gpui_kit::component::{Icon, Sizable as _};
    let (icon, colour, tip) = link_look(link)?;
    Some(
        div()
            .id(SharedString::from(id))
            .flex_none()
            .text_color(rgb(colour))
            .tooltip(crate::tip::tip(t(tip)))
            .child(Icon::default().path(icon).xsmall()),
    )
}

/// A yellow moon at the corner of an avatar: its person is away from the computer. A yellow
/// disc with a bite of the background's colour, on a ring of it that parts it from the avatar.
fn moon(bg: u32) -> Div {
    let disc = |at: f32, size: f32, c: u32| div().absolute().left(px(at)).top(px(at)).size(px(size)).rounded_full().bg(rgb(c));
    div().absolute().right(px(-4.)).bottom(px(-4.)).size(px(17.)).rounded_full().bg(rgb(bg)).child(disc(2., 13., 0xf0b232)).child(disc(1., 10., bg))
}

/// `avatar` with the moon when its person is away (`PeerView::idle`).
fn with_moon(avatar: Div, idle: Option<u64>, bg: u32) -> Div {
    div().relative().flex_none().child(avatar).when(idle.is_some(), |d| d.child(moon(bg)))
}

/// "Away, 25 min" for a tooltip.
pub(crate) fn idle_text(secs: u64) -> SharedString {
    match secs / 60 {
        0 => t("room.idle").into(),
        m @ 1..=59 => i18n::tf("room.idle_min", &[("m", &m)]).to_string().into(),
        m => i18n::tf("room.idle_hours", &[("h", &(m / 60)), ("m", &(m % 60))]).to_string().into(),
    }
}

/// "1 h 42 min": how long someone is in voice, or streams.
pub(crate) fn how_long(secs: u64) -> SharedString {
    match secs / 60 {
        m @ 0..=59 => i18n::tf("time.min", &[("m", &m)]).to_string().into(),
        m => i18n::tf("time.hours", &[("h", &(m / 60)), ("m", &(m % 60))]).to_string().into(),
    }
}

/// An avatar with a green ring while its person speaks (the ring's room is always kept, so
/// nothing moves when it shows).
fn voice_avatar(name: &str, speaking: bool) -> Div {
    div().p(px(2.)).flex_none().rounded_full().border_2().border_color(rgb(if speaking { color::green() } else { color::side() })).child(avatar(name).size_6().text_xs())
}

/// A name's own colour, the same everywhere (people, rooms on the rail): seven of them.
fn name_colour(name: &str) -> u32 {
    const COLORS: [u32; 7] = [0xc2622d, 0x3a8a5c, 0x5d5fa8, 0x7a4e9a, 0x2f7f95, 0x9a4e6b, 0x7a6a2e];
    let h = name.chars().fold(0u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32));
    COLORS[(h % COLORS.len() as u32) as usize]
}

fn avatar(name: &str) -> Div {
    div().size_8().flex_none().rounded_full().bg(rgb(name_colour(name))).flex().items_center().justify_center().text_color(rgb(color::bright())).font_weight(FontWeight::BOLD).child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(code) = self.join.pending_code.take() {
            self.join.code.update(cx, |i, cx| i.set_value(code, window, cx));
        }
        if let Some(server) = self.join.pending_server.take() {
            self.join.server.update(cx, |i, cx| i.set_value(server, window, cx));
        }
        // The window's width first: what a narrow or medium window shows depends on it.
        self.layout.width = f32::from(window.viewport_size().width);
        self.sync_videos_hidden(cx);
        self.sync_tiles(window, cx);
        self.theater_chat_to_room(window, cx);
        self.sync_chat(cx);
        self.give_back_unsent(window, cx);
        self.look_at_files(cx);
        self.chat_images(cx);
        self.sync_dialog_window(cx);
        // In its own window (`dialog_window`) unless it is one drawn here.
        let dialog = if self.dialog_inline() { self.render_dialog(cx) } else { None };
        // Our menus: in the dialogs' window over this one (`dialog_window`), unless inline.
        let inline = self.menus_inline();
        let menu = if inline { self.render_room_menu(cx) } else { None };
        let voice_menu = if inline { self.render_voice_menu(cx) } else { None };
        let msg_menu = if inline { self.render_msg_menu(cx) } else { None };
        let game_menu = if inline { self.render_game_menu(cx) } else { None };
        let watch_menu = if inline { self.render_watch_menu(cx) } else { None };
        let link_menu = if inline { self.render_link_menu(cx) } else { None };
        let theater = self.theater_on();
        let lightbox = self.render_lightbox(cx);
        if self.join_shown() {
            return div().size_full().relative().font_family("Segoe UI").text_size(px(14.)).text_color(rgb(color::text())).child(self.render_join(window, cx)).children(dialog).into_any_element();
        }
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .font_family("Segoe UI")
            .text_size(px(14.))
            .text_color(rgb(color::text()))
            .bg(rgb(color::main()))
            .children(self.update_bar(cx))
            .children(self.delay_bar(cx))
            // A direct connection asked for in a private chat: invites to us, ours waiting.
            .children(self.dm_direct_bar(cx))
            // A member whose key is not the one known for their name: "Trust" (round 6).
            .children(self.key_bar(cx))
            // Members we have no connection with because of their version.
            .children(self.old_version_bar(cx))
            .children(self.relay_missed_bar())
            // Theater mode: the highlighted stream on the whole window, nothing else.
            .when(theater, |d| d.child(self.theater_view(window, cx)))
            .when(!theater && self.narrow(), |d| d.child(self.narrow_body(window, cx)))
            .when(!theater && !self.narrow(), |d| d.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.rail(cx))
                    .child(self.side(cx))
                    .child(self.col_edge("side-edge", 0, cx))
                    // A column's edge dragged: followed anywhere over the row (the videos' own
                    // windows lie over the middle: a fast drag over them is picked up again here).
                    .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                        s.drag_col(f32::from(e.position.x), e.pressed_button == Some(MouseButton::Left), cx);
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, cx| {
                        s.end_col_drag();
                        cx.notify();
                    }))
                    .child(if self.chat.home {
                        self.center_home(window, cx)
                    } else if self.snap.connected && !self.joining {
                        self.center_room(window, cx)
                    } else {
                        self.main(cx).into_any_element()
                    })
                    // Search results in place of the people (on Home too).
                    .when(self.search.open && (self.chat.home || self.snap.connected) && !self.joining, |d| d.child(self.search_column(cx)))
                    // Stream-first with its history open: the chat in place of the people.
                    .when(!self.search.open && self.stream_first() && self.layout.history, |d| d.child(self.col_edge("history-edge", 2, cx)).child(self.history_column(window, cx)))
                    .when(!self.search.open && !self.chat.home && self.snap.connected && !self.joining && self.people_shown() && self.snap.direct.is_none(), |d| d.child(self.col_edge("people-edge", 1, cx)).child(self.people_column(cx))),
            ))
            .children(menu)
            .children(voice_menu)
            .children(watch_menu)
            .children(msg_menu)
            .children(game_menu)
            .children(link_menu)
            .children(lightbox)
            // A sound or video file from the chat playing.
            .children(self.player_overlay(window, cx))
            .children(dialog)
            .into_any_element()
    }
}

// Icons (lucide): gpui-kit's default set for its components, plus the few this app uses that
// the default set leaves out. Only these are in the exe, not the whole catalog.
gpui_kit::assets::icon_assets!(ExtraIcons, [Server, Link, Volume1, Clock, UserPlus, LogOut, Volume2, VolumeX, SquareArrowOutUpRight, PictureInPicture, Maximize, Plus, Settings, Monitor, Mic, MicOff, Headphones, HeadphoneOff, PhoneOff, Zap, Link2, MessageSquare, Send, AtSign, Play, Paperclip, File, Image, Users, SlidersHorizontal, MonitorOff, Activity, Gamepad2, ScreenShare, FolderOpen, TvMinimalPlay, Minimize, WifiOff, RefreshCw, TriangleAlert, X, Power, Pencil, LogIn, EyeOff, Reply, Ticket, Languages, User, Eye, Code]);

/// Every icon the code names is in the exe: one that is not shows as nothing.
#[cfg(test)]
mod icon_tests {
    use super::AssetSource as _;

    // `core::prelude`'s: gpui brings its own `test` attribute.
    #[::core::prelude::v1::test]
    fn every_icon_is_there() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing = std::collections::BTreeSet::new();
        for file in std::fs::read_dir(dir).unwrap() {
            let text = std::fs::read_to_string(file.unwrap().path()).unwrap_or_default();
            for part in text.split("\"icons/").skip(1) {
                let path = format!("icons/{}", part.split('"').next().unwrap_or_default());
                if path.ends_with(".svg") && !matches!(super::AppAssets.load(&path), Ok(Some(_))) {
                    missing.insert(path);
                }
            }
        }
        assert!(missing.is_empty(), "not in the exe: {missing:?}");
    }

    /// A tooltip drawn by GPUI lies under a video (another window): each goes through `tip`,
    /// which has a window of its own.
    #[::core::prelude::v1::test]
    fn no_tooltip_inside_the_window() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mark = concat!(".tool", "tip(");
        for file in std::fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.trim_start().starts_with("//")) {
                for after in line.split(mark).skip(1) {
                    assert!(after.starts_with("tip(") || after.starts_with("tip::tip(") || after.starts_with("crate::tip::tip("), "{}:{}: {line}", path.display(), n + 1);
                }
            }
        }
    }
}

/// Files are touched in `disk` only, which says so when that is done on the window's thread
/// (`chat::ui_thread`): drawing and clicks must not wait for a slow disk.
#[cfg(test)]
mod disk_tests {
    /// What touches the disk in `text`, but its test modules and lines marked with `KEPT`.
    fn found(text: &str) -> Vec<(usize, &str)> {
        // (In two parts: this file is read too.)
        const DISK: [&str; 11] = [concat!("std::", "fs"), concat!("fs", "::"), concat!("File::", "open"), concat!("File::", "create"), concat!("ImageReader::", "open"), concat!(".is_", "file()"), concat!(".is_", "dir()"), concat!(".exi", "sts()"), concat!(".meta", "data()"), concat!(".read_", "dir()"), concat!("Command::", "new")];
        const KEPT: &str = "// disk: a test's own";
        let (mut out, mut test, mut skip) = (vec![], false, false);
        for (n, line) in text.lines().enumerate() {
            if skip {
                skip = line != "}";
            } else if std::mem::replace(&mut test, line.trim() == "#[cfg(test)]") && line.starts_with("mod ") {
                skip = !line.ends_with(';');
            } else if !line.trim_start().starts_with("//") && !line.ends_with(KEPT) && DISK.iter().any(|d| line.contains(d)) {
                out.push((n + 1, line.trim()));
            }
        }
        out
    }

    #[::core::prelude::v1::test]
    fn files_are_touched_in_one_module() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut seen = 0;
        for file in std::fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if path.ends_with("disk.rs") {
                assert!(!found(&text).is_empty(), "the search finds nothing where files are touched");
                continue;
            }
            seen += 1;
            assert_eq!(found(&text), [], "{}: files belong in disk.rs, called off the UI thread", path.display());
        }
        assert!(seen > 20);
    }

    #[::core::prelude::v1::test]
    fn the_search_sees_code_and_not_its_tests() {
        let read = concat!("std::", "fs::read(p)");
        let text = format!("fn a() {{\n    {read};\n}}\n// {read}\n#[cfg(test)]\nmod tests {{\n    {read}\n}}\n{read} // disk: a test's own\nfn b() {{ {read} }}\n");
        assert_eq!(found(&text).iter().map(|f| f.0).collect::<Vec<_>>(), [2, 10]);
    }
}

struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }
    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// GPUI (gpui_platform_windows 0.3.0, `handle_size_msg`) does not resize its drawing surface on the
/// first WM_SIZE after the window was minimized (it counts on a call that is not there): a window
/// that came back at another size, moved by Windows to another monitor meanwhile (the user's
/// monitor turned off, 2026-12-06), drew only its old size, the rest see-through, until dragged.
/// After that first WM_SIZE, the window's size now goes to GPUI once more, as a plain WM_SIZE
/// (posted: GPUI is done with the first one by then). STREAMER_DEBUG_NO_RESTORE_RESIZE: not.
fn resize_after_restore(hwnd: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsZoomed, PostMessageW, SIZE_MAXIMIZED, SIZE_MINIMIZED, SIZE_RESTORED, WM_APP, WM_SIZE};
    const AGAIN: u32 = WM_APP + 0x51;
    static MINIMIZED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        unsafe {
            if msg == AGAIN {
                let mut r = RECT::default();
                if GetClientRect(h, &mut r).is_ok() && r.right > 0 && r.bottom > 0 {
                    let kind = if IsZoomed(h).as_bool() { SIZE_MAXIMIZED } else { SIZE_RESTORED };
                    let size = ((r.bottom as u32 & 0xffff) << 16) | (r.right as u32 & 0xffff);
                    eprintln!("window: size {}x{} again after a restore", r.right, r.bottom);
                    return DefSubclassProc(h, WM_SIZE, WPARAM(kind as usize), LPARAM(size as isize));
                }
                return LRESULT(0);
            }
            let out = DefSubclassProc(h, msg, wp, lp);
            if msg == WM_SIZE {
                if wp.0 == SIZE_MINIMIZED as usize {
                    MINIMIZED.store(true, Ordering::SeqCst);
                } else if MINIMIZED.swap(false, Ordering::SeqCst) {
                    let _ = PostMessageW(Some(h), AGAIN, WPARAM(0), LPARAM(0));
                }
            }
            out
        }
    }
    if std::env::var_os("STREAMER_DEBUG_NO_RESTORE_RESIZE").is_some() {
        return;
    }
    unsafe {
        let _ = SetWindowSubclass(HWND(hwnd as *mut _), Some(proc), 0x5153, 0);
    }
}

/// A click in the main window (the chat's box, a button) takes the keyboard back from a video
/// window: a click on a picture gives the video the keys (its own process: F11, Esc, T), and
/// GPUI does not ask for them again, so the chat's box took no typing after it (2026-12-06).
/// STREAMER_DEBUG_KEYS_STAY_IN_VIDEO: not (the spoiled variant).
fn keys_back_on_click(hwnd: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN};
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        unsafe {
            if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) && GetFocus() != h {
                if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
                    eprintln!("window: keys back from a video window");
                }
                let _ = SetFocus(Some(h));
            }
            DefSubclassProc(h, msg, wp, lp)
        }
    }
    if std::env::var_os("STREAMER_DEBUG_KEYS_STAY_IN_VIDEO").is_some() {
        return;
    }
    unsafe {
        let _ = SetWindowSubclass(HWND(hwnd as *mut _), Some(proc), 0x5155, 0);
    }
}

fn hwnd() -> windows::Win32::Foundation::HWND {
    windows::Win32::Foundation::HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _)
}

/// Whether we are in front: GPUI's "active" and, on Windows, also Windows' own foreground
/// window being ours (or a dialog of ours). GPUI's alone could stay on with another program in
/// front: a room's chat on screen then made no sound for a new message (2026-12-01; on the hidden
/// desktop of the tests it is on throughout).
fn in_front(active: bool) -> bool {
    #[cfg(windows)]
    if MAIN_HWND.load(Ordering::SeqCst) != 0 {
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetForegroundWindow, GA_ROOTOWNER};
        let fg = unsafe { GetForegroundWindow() };
        let ours = fg == hwnd() || unsafe { GetAncestor(fg, GA_ROOTOWNER) } == hwnd();
        return active && ours;
    }
    active
}

fn window_visible() -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd()).as_bool() }
}

/// The main window was not shown yet: `place::first_show` does it.
static FIRST_SHOW: AtomicBool = AtomicBool::new(true);

/// Brings the main window back (the tray, a later start).
pub fn show_main_window() {
    use windows::Win32::UI::WindowsAndMessaging::*;
    if MAIN_HWND.load(Ordering::SeqCst) == 0 {
        return;
    }
    let first = FIRST_SHOW.swap(false, Ordering::SeqCst);
    unsafe {
        let h = hwnd();
        if first {
            place::first_show(h);
        } else {
            let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
        }
        let _ = SetForegroundWindow(h);
    }
}

pub(crate) fn hide_main_window() {
    use windows::Win32::UI::WindowsAndMessaging::*;
    // A tooltip shown just then stayed on the desktop.
    tip::clear();
    place::keep(hwnd(), true);
    unsafe {
        let _ = ShowWindow(hwnd(), SW_HIDE);
    }
}

/// Tests only: STREAMER_APP_TEST_GPUI=close asks the window to close at +8 s (as its X
/// button does) and shows it again at +12 s (as the tray does).
fn test_actions(cx: &mut Context<Shell>) {
    if std::env::var("STREAMER_APP_TEST_GPUI").as_deref() != Ok("close") {
        return;
    }
    cx.spawn(async move |_, cx: &mut AsyncApp| {
        cx.background_executor().timer(Duration::from_secs(8)).await;
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::*;
            let _ = PostMessageW(Some(hwnd()), WM_CLOSE, Default::default(), Default::default());
        }
        eprintln!("test: close asked");
        cx.background_executor().timer(Duration::from_secs(4)).await;
        show_main_window();
        eprintln!("test: show asked");
    })
    .detach();
}

fn main() {
    // Started as the video process of a watched stream: that and nothing else.
    #[cfg(windows)]
    media::videoproc::run_if_asked();
    // STREAMER_APP_TEST_PROFILE "export|FILE" (with the history; then quits) or "import|FILE"
    // (taken as "Import and restart" takes it; this start puts it in place): the settings'
    // buttons without Windows' file picker (a crutch, on purpose: no dialog on the hidden
    // desktop to click).
    if let Some((what, file)) = std::env::var("STREAMER_APP_TEST_PROFILE").ok().as_deref().and_then(|v| v.split_once('|')).map(|(a, b)| (a.to_string(), std::path::PathBuf::from(b))) {
        match what.as_str() {
            "export" => {
                match core::profile::export(&file, true) {
                    Ok(i) => eprintln!("test: profile exported {} history {} bytes", &i.public[..8], i.db_bytes),
                    Err(e) => eprintln!("test: profile export failed: {e}"),
                }
                return;
            }
            "import" => match core::profile::import(&file) {
                Ok(i) => eprintln!("test: profile import staged {} history {} bytes", &i.public[..8], i.db_bytes),
                Err(e) => eprintln!("test: profile import failed: {e}"),
            },
            _ => {}
        }
    }
    let Some(core) = core::start(|_, _| show_main_window()) else { return };
    testing::apply_test_prefs();
    i18n::init();
    if settings().get("tray").and_then(|v| v.as_bool()) == Some(false) {
        core.close_to_tray.store(false, Ordering::SeqCst);
    }
    autostart::sync();
    // Started with Windows and asked to stay in the tray: the window is hidden; the tray (or a
    // later start) shows it.
    let hidden = autostart::started_by_windows() && !autostart::opens_window();
    gpui_kit::application().with_assets(AppAssets).run(move |cx: &mut App| {
        chat::ui_thread::starts_here();
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        // The saved colour theme (Graphite unless chosen), for our own drawing and for the
        // components (`theme::apply`).
        theme::init();
        theme::apply(cx);
        {
            let t = Theme::global_mut(cx);
            let h = |c: u32| -> Hsla { rgb(c).into() };
            t.tokens.button_danger = h(0xa1282f).into();
            t.tokens.button_danger_hover = h(0xb8323a).into();
            t.tokens.button_danger_active = h(0x8c2229).into();
            t.tokens.button_danger_foreground = h(0xffffff).into();
            t.button_danger_foreground = h(0xffffff);
        }
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions { title: Some("Backseat".into()), ..Default::default() }),
            // Shown below, where it was left (`place`).
            show: false,
            focus: false,
            ..Default::default()
        };
        let c = core.clone();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(RawWindowHandle::Win32(h)) = window.window_handle().map(|h| h.as_raw()) {
                MAIN_HWND.store(h.hwnd.get(), Ordering::SeqCst);
                resize_after_restore(h.hwnd.get());
                keys_back_on_click(h.hwnd.get());
                // Video windows go inside the main window (the UI gives each a place).
                media::present::set_default_parent(h.hwnd.get());
            }
            // Closing hides the window in the tray (the default); the tray's Quit ends the app.
            let close = c.clone();
            window.on_window_should_close(cx, move |_, cx| {
                if close.close_to_tray.load(Ordering::SeqCst) {
                    // The window goes, and the microphone test with it.
                    core::set_mic_test(&close, false);
                    hide_main_window();
                    eprintln!("window: hidden in the tray");
                    return false;
                }
                // Gone from the screen first: leaving every room takes a moment.
                hide_main_window();
                core::leave_everything(&close, Duration::from_millis(500));
                cx.quit();
                true
            });
            let c = c.clone();
            let shell = cx.new(|cx| Shell::new(c, window, cx));
            // The video's keys anywhere in the app, not only after a click on the video itself
            // (which has its own window and focus). App-wide actions: they run with nothing
            // focused too, where an element's key listener never hears the key.
            cx.bind_keys([
                KeyBinding::new("f3", VideoBadge, None),
                KeyBinding::new("shift-f3", VideoStats, None),
                KeyBinding::new("f11", VideoFullscreen, None),
                KeyBinding::new("escape", VideoWindowed, None),
            ]);
            for (key, shift) in [("f3", false), ("shift-f3", true), ("f11", false), ("escape", false)] {
                let w = shell.downgrade();
                let run = move |cx: &mut App| {
                    let _ = w.update(cx, |s, cx| s.video_keys(key.trim_start_matches("shift-"), shift, cx));
                };
                match key {
                    "f3" => cx.on_action(move |_: &VideoBadge, cx| run(cx)),
                    "shift-f3" => cx.on_action(move |_: &VideoStats, cx| run(cx)),
                    "f11" => cx.on_action(move |_: &VideoFullscreen, cx| run(cx)),
                    _ => cx.on_action(move |_: &VideoWindowed, cx| run(cx)),
                };
            }
            shell
        });
        let core = core.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let opened = opened.await;
            // Outside the update: showing it sends the window messages that need one.
            if opened.is_ok() && !hidden && FIRST_SHOW.swap(false, Ordering::SeqCst) {
                place::first_show(hwnd());
            }
            cx.update(|cx| {
                if let Err(e) = opened {
                    eprintln!("window: {e}");
                    cx.quit();
                    return;
                }
                match tray::start(core) {
                    Ok(()) => eprintln!("tray: ready"),
                    Err(e) => eprintln!("tray: {e}"),
                }
                if hidden {
                    eprintln!("window: started with Windows, hidden in the tray");
                } else {
                    cx.activate(true);
                }
            });
        })
        .detach();
    });
    // What changed after the rooms were left (`leave_everything` waits for the rest).
    core::state_written();
}
