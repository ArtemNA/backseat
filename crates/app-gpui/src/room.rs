//! The open room's main area: streams being watched (each a native video window placed over
//! its tile), others live with a Watch button, and our own stream's panel. Same rules as the
//! webview UI (app.js: renderContent, tile, chip, syncVideos, renderLive).

use crate::i18n::{num, t, tf, tu};
use crate::{color, settings, Shell};
use backseat_core::{self as core, sampler::{LiveStats, WatchStats}, PeerView};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{Icon, IndexPath, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

/// What a viewer may ask for: the modes and bitrate presets the host can make.
pub const VIEW_MODES: [&str; 5] = ["1440p60", "1080p60", "1080p30", "720p60", "720p30"];
pub const PRESETS: [u32; 8] = [2000, 4000, 8000, 12000, 15000, 20000, 35000, 50000];

type Picker = Entity<SelectState<Vec<SharedString>>>;

/// A watched stream's quality pickers. Until the viewer picks something they follow what is
/// being watched.
pub struct Tile {
    mode: Picker,
    kbit: Picker,
    /// The rows we set last; a different selection means the viewer picked it.
    shown: (usize, usize),
    touched: bool,
    /// A pick is applied once the pickers stay still for a moment (`APPLY_AFTER`): changing
    /// both the size and the bitrate then restarts the streamer's encoder once, not twice.
    picked: u64,
    _subs: [Subscription; 2],
}

/// How long the pickers must stay still before a pick is asked for.
const APPLY_AFTER: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct Room {
    pub tiles: HashMap<u64, Tile>,
    /// Where each video window was put last (physical px), so it moves only on a change.
    /// Shared with the boxes' paint step, which places the windows.
    pub placed: Rc<RefCell<HashMap<u64, Option<(i32, i32, i32, i32)>>>>,
    pub below: ScrollHandle,
    /// Tests: how far the middle's end lies past the window's bottom (px; 0 when all of it,
    /// the chat's box included, fits), from its last draw.
    pub overflow: Rc<std::cell::Cell<f32>>,
    /// Tests: the middle's left edge and width (px), from its last draw.
    pub center: Rc<std::cell::Cell<(f32, f32)>>,
    /// Tests: the studio's right-most tile's right edge, and the panel's (px), last drawn.
    pub studio_edge: Rc<std::cell::Cell<(f32, f32)>>,
    pub videos_hidden: bool,
    /// The watches (by identity) when `videos_hidden` was last applied: one started meanwhile
    /// (through the API, under an open dialog) must be hidden too.
    pub hidden_watches: Vec<usize>,
    /// Tests: what was last written about the layout and our stream.
    pub reported: String,
    /// Our own stream's small picture, while the window is in front (`sync_preview`).
    pub preview: Option<std::sync::Arc<RenderImage>>,
    pub preview_on: bool,
    /// The preview shown big (a click on it), from a larger picture (core::set_preview_big).
    pub preview_big: bool,
    /// When the studio's panel (where the preview shows) was last drawn.
    pub panel_seen: std::cell::Cell<Option<std::time::Instant>>,
}

fn mbit(kbit: u32) -> String {
    num(kbit as f64 / 1000.0)
}

fn ms(v: f64) -> String {
    if v >= 1.0 {
        format!("{} {}", v.round(), t("unit.ms"))
    } else if v > 0.0 {
        format!("<1 {}", t("unit.ms"))
    } else {
        "—".into()
    }
}

/// "720p30 2000" -> "720p30 · 2 Mbit/s"
fn request_label(q: &Option<String>) -> String {
    match q.as_deref().map(|q| q.split_once(' ').unwrap_or((q, ""))) {
        None => t("card.source_quality").to_string(),
        Some((m, "")) => m.into(),
        Some((m, k)) => format!("{m} · {} {}", mbit(k.parse().unwrap_or(0)), t("unit.mbit")),
    }
}

/// "1280x720@30 4000 kbit/s" -> "720p30 · 4"
pub fn short_quality(q: &str) -> String {
    let parse = || -> Option<String> {
        let (wh, rest) = q.split_once('@')?;
        let (_, h) = wh.split_once('x')?;
        let mut it = rest.split_whitespace();
        let fps = it.next()?;
        let kbit: u32 = it.next()?.parse().ok()?;
        Some(format!("{h}p{fps} · {}", mbit(kbit)))
    };
    parse().unwrap_or_else(|| if q.is_empty() { "—".into() } else { q.into() })
}

/// What to ask for when starting to watch: the settings' "most to receive", or nothing.
pub fn watch_request() -> Option<String> {
    let w = settings().get("watch").cloned().unwrap_or_default();
    let s = |k: &str| w.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let (res, fps, kbit) = (s("res"), s("fps"), s("kbit"));
    if res.is_empty() && fps.is_empty() && kbit.is_empty() {
        return None;
    }
    let res = if res.is_empty() { "1440".into() } else { res };
    let fps = if fps.is_empty() { "60".into() } else { fps };
    Some(if kbit.is_empty() { format!("{res}p{fps}") } else { format!("{res}p{fps} {kbit}") })
}

pub(crate) fn clock(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60)
}

pub fn live_for(secs: u64) -> SharedString {
    tf("room.live_for", &[("t", &clock(secs))])
}

pub(crate) fn small_text(t: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(rgb(color::muted())).child(t.into())
}

pub(crate) fn card() -> Div {
    div().bg(rgb(color::side())).rounded(px(10.))
}

impl Shell {
    /// Watch a streamer (a Watch button). Joining the video blocks: off the UI thread.
    pub fn watch_stream(&mut self, id: u64, cx: &mut Context<Self>) {
        self.watch_stream_then(id, None, cx, None);
    }

    /// `watch_stream`; `quality` ("720p30 4000") instead of the settings' and of the tile's
    /// pickers; `done` hears how it went (the local API).
    pub fn watch_stream_then(&mut self, id: u64, quality: Option<String>, cx: &mut Context<Self>, done: Option<crate::api::Done>) {
        let core = self.core.clone();
        let quality = quality.or_else(watch_request);
        let task = cx.background_executor().spawn(async move { core::watch(&core, id, quality) });
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let result = task.await;
            // A second click while the first is being set up: nothing went wrong.
            let result = result.map(|_| ()).or_else(|e| if e.starts_with("already watching") { Ok(()) } else { Err(e) });
            let _ = this.update(cx, |s, cx| {
                if let Err(e) = &result {
                    s.error = Some(tf("notice.error", &[("msg", e)]).to_string());
                }
                s.tick(cx);
            });
            if let Some(d) = done {
                d(result);
            }
        })
        .detach();
        cx.notify();
    }

    /// A picker changed: asks for it when no other change follows within `APPLY_AFTER`.
    fn picker_changed(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(t) = self.room.tiles.get_mut(&id) else { return };
        t.touched = true;
        t.picked += 1;
        let picked = t.picked;
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            cx.background_executor().timer(APPLY_AFTER).await;
            let _ = this.update(cx, |s, cx| {
                if s.room.tiles.get(&id).is_some_and(|t| t.picked == picked) {
                    s.apply_quality(id, cx);
                }
            });
        })
        .detach();
    }

    /// Asks the streamer for what the pickers say (one of the host's presets). "As streamed"
    /// with no bitrate asks for the most: the streamer's own quality.
    pub fn apply_quality(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.room.tiles.get_mut(&id) {
            t.touched = true;
        }
        eprintln!("quality: asking {id} for {:?}", self.picked_request(id, cx));
        if let Some(q) = self.picked_request(id, cx).or_else(|| Some("1440p60".to_string())) {
            if let Err(e) = core::set_quality(&self.core, id, &q) {
                self.error = Some(e);
                self.error_since = Some(std::time::Instant::now());
            }
        }
        cx.notify();
    }

    pub fn stop_watch(&mut self, id: u64, cx: &mut Context<Self>) {
        core::unwatch(&self.core, id);
        self.tick(cx);
    }

    fn picked_request(&self, id: u64, cx: &App) -> Option<String> {
        let t = self.room.tiles.get(&id)?;
        let m = t.mode.read(cx).selected_index(cx).map(|i| i.row).unwrap_or(0);
        let k = t.kbit.read(cx).selected_index(cx).map(|i| i.row).unwrap_or(0);
        if m == 0 && k == 0 {
            return None;
        }
        let mode = if m == 0 { "1440p60" } else { VIEW_MODES[m - 1] };
        Some(if k == 0 { mode.to_string() } else { format!("{mode} {}", PRESETS[k - 1]) })
    }

    /// Makes the pickers for newly watched streams, and makes untouched ones show what is
    /// being watched.
    pub fn sync_tiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let watches = self.snap.watches.clone();
        self.room.tiles.retain(|id, _| watches.iter().any(|w| w.streamer == *id));
        self.room.placed.borrow_mut().retain(|id, _| watches.iter().any(|w| w.streamer == *id));
        for w in &watches {
            let (m, k) = match w.quality.as_deref().map(|q| q.split_once(' ').unwrap_or((q, ""))) {
                None => (0, 0),
                Some((m, k)) => (VIEW_MODES.iter().position(|x| *x == m).map_or(0, |i| i + 1), PRESETS.iter().position(|x| x.to_string() == k).map_or(0, |i| i + 1)),
            };
            if !self.room.tiles.contains_key(&w.streamer) {
                let modes: Vec<SharedString> = std::iter::once(t("card.source_quality")).chain(VIEW_MODES.iter().map(|m| SharedString::from(*m))).collect();
                let kbits: Vec<SharedString> = std::iter::once("—".into()).chain(PRESETS.iter().map(|k| SharedString::from(format!("{} {}", mbit(*k), t("unit.mbit"))))).collect();
                let mode = cx.new(|cx| SelectState::new(modes, Some(IndexPath::new(m)), window, cx));
                let kbit = cx.new(|cx| SelectState::new(kbits, Some(IndexPath::new(k)), window, cx));
                let id = w.streamer;
                let on_pick = move |s: &mut Shell, _: Picker, e: &SelectEvent<Vec<SharedString>>, cx: &mut Context<Shell>| {
                    if let SelectEvent::Confirm(Some(_)) = e {
                        s.picker_changed(id, cx);
                    }
                };
                let _subs = [cx.subscribe(&mode, on_pick), cx.subscribe(&kbit, on_pick)];
                self.room.tiles.insert(w.streamer, Tile { mode, kbit, shown: (m, k), touched: false, picked: 0, _subs });
                continue;
            }
            let t = self.room.tiles.get_mut(&w.streamer).unwrap();
            let now = (t.mode.read(cx).selected_index(cx).map_or(0, |i| i.row), t.kbit.read(cx).selected_index(cx).map_or(0, |i| i.row));
            // A picker the viewer changed counts as touched from then on.
            if now != t.shown {
                t.touched = true;
            }
            if t.touched || t.shown == (m, k) {
                continue;
            }
            t.shown = (m, k);
            let (mode, kbit) = (t.mode.clone(), t.kbit.clone());
            mode.update(cx, |s, cx| s.set_selected_index(Some(IndexPath::new(m)), window, cx));
            kbit.update(cx, |s, cx| s.set_selected_index(Some(IndexPath::new(k)), window, cx));
        }
    }

    /// Hides the video windows while the join form covers the room, or a list is open: the
    /// video windows sit above the main window, so a list opening over the video (the quality
    /// pickers under it) was hidden behind it. STREAMER_DEBUG_LISTS_UNDER_VIDEO: the old way.
    pub fn sync_videos_hidden(&mut self, cx: &App) {
        // A list open in the dialog's own window does not count: it is above the videos.
        let list_open = gpui_kit::component::GlobalState::is_in_deferred_context(cx) && self.dialog_win.is_none() && std::env::var_os("STREAMER_DEBUG_LISTS_UNDER_VIDEO").is_none();
        // Our own popups too (a member's volume, a room's menu): drawn in the main window,
        // under the video windows as the lists were.
        // In their own window over this one (`dialog_window`) they leave the videos shown.
        let menu_open = self.menu_open() && self.menus_inline() && std::env::var_os("STREAMER_DEBUG_LISTS_UNDER_VIDEO").is_none();
        // And while the middle shows no stage (Home, the studio, a folded stage).
        // A dialog in its own window (settings, go-live) leaves them shown, under it.
        let hide = self.join_shown() || self.dialog_inline() || list_open || menu_open || self.chat.picking || self.chat.lightbox.is_some() || core::player::view().is_some() || (core::chats::enabled() && self.stage_hidden() && !(self.layout.theater && !self.narrow()));
        let session = self.core.session.lock().unwrap().clone();
        // By identity: a stopped watch and a new one of the same streamer differ.
        let mut watches: Vec<usize> = session.map(|s| s.watching().iter().map(|w| std::sync::Arc::as_ptr(w) as usize).collect()).unwrap_or_default();
        watches.sort_unstable();
        if hide != self.room.videos_hidden || (hide && watches != self.room.hidden_watches) {
            self.room.videos_hidden = hide;
            core::videos_hidden(&self.core, hide);
        }
        self.room.hidden_watches = watches;
    }

    pub fn render_room(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let me = self.snap.me;
        let watched: Vec<PeerView> = self.snap.peers.iter().filter(|p| p.streaming && p.id != me && p.watching).cloned().collect();
        let others: Vec<PeerView> = self.snap.peers.iter().filter(|p| p.streaming && p.id != me && !p.watching).cloned().collect();
        let live = self.snap.live.clone();
        let header = self.room_header(&live, cx);
        let stage = if watched.is_empty() { None } else { Some(self.stage(&watched, cx)) };
        // A throttled video is said over the video itself now (`core::video_notices`);
        // STREAMER_DEBUG_NOTICE_LINE: here, as before.
        let hint = self.snap.watches.iter().filter(|_| std::env::var_os("STREAMER_DEBUG_NOTICE_LINE").is_some()).find(|w| core::throttled(w)).map(|w| {
            let name = self.snap.peers.iter().find(|p| p.id == w.streamer).map(|p| p.name.clone()).unwrap_or("?".into());
            tf("hint.background", &[("name", &name), ("shown", &w.shown_fps.round()), ("rx", &w.received_fps.round())]).to_string()
        });
        // Reconnecting shows where a hint would (amber): the room is kept meanwhile.
        let hint = if self.snap.reconnecting { Some(t("notice.reconnecting").to_string()) } else { hint };
        let notice = self.error.clone();
        let has_stage = stage.is_some();
        // The content goes in its own box: the scroll area holds only it and the scrollbar
        // (in the scroll area itself the scrollbar took a gap and made 24 px to scroll).
        let content = div()
            .px_4()
            .pt_2()
            .pb_4()
            .flex()
            .flex_col()
            .gap_4()
            // With a video on: one line of fixed height under it for a notice, a hint or the
            // keys, so a notice coming or going no longer resizes the video (it jumped).
            // Long text ends with "…"; all of it shows on hover.
            .when(has_stage, |d| {
                let (text, bg, fg): (SharedString, Option<u32>, u32) = match (&notice, &hint) {
                    (Some(n), _) => (n.clone().into(), Some(0x3b2326), 0xffb4b4),
                    (None, Some(h)) => (h.clone().into(), Some(0x3a3220), 0xf0d48a),
                    (None, None) => (t("tile.keys"), None, color::muted()),
                };
                let tip = text.clone();
                d.child(
                    div()
                        .id("below-line")
                        .h(px(30.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .px_3()
                        .rounded_md()
                        .when_some(bg, |d, c| d.bg(rgb(c)))
                        .text_color(rgb(fg))
                        .text_xs()
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                        .child(div().min_w_0().truncate().child(text)),
                )
            })
            .when(!has_stage, |d| {
                d.when_some(notice.clone(), |d, n| d.child(div().p_3().rounded_md().bg(rgb(0x3b2326)).text_color(rgb(0xffb4b4)).child(n)))
                    .when_some(hint.clone(), |d, h| d.child(div().p_3().rounded_md().bg(rgb(0x3a3220)).text_color(rgb(0xf0d48a)).child(h)))
            })
            .when(!others.is_empty(), |d| {
                d.child(div().flex().flex_col().gap_2().child(div().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::muted())).child(tu("room.also_live"))).child(div().flex().flex_wrap().gap_2p5().children(others.iter().map(|p| {
                    let id = p.id;
                    card().flex().items_center().gap_2p5().pl_2().pr_2p5().py_2().child(crate::avatar(&p.name)).child(div().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(p.name.clone())).child(Button::new(SharedString::from(format!("watch-{id}"))).cursor_pointer().primary().small().label(t("card.watch")).on_click(cx.listener(move |s, _, _, cx| s.watch_stream(id, cx))))
                }))))
            })
            .when_some(live.clone(), |d, l| d.child(self.live_panel(&l, cx)))
            .when(watched.is_empty() && others.is_empty() && live.is_none(), |d| d.child(div().py_10().flex().justify_center().text_color(rgb(color::muted())).child(t("room.none"))))
            // The spoiled variant for the watch gate's scroll check.
            .when(std::env::var_os("STREAMER_DEBUG_TALL_BELOW").is_some(), |d| d.child(div().flex_none().h(px(600.))));
        let below = div()
            .id("below")
            .overflow_y_scroll()
            .track_scroll(&self.room.below)
            .when(has_stage, |d| d.flex_none().max_h(relative(0.45)))
            .when(!has_stage, |d| d.flex_1().min_h_0())
            .child(content)
            .vertical_scrollbar(&self.room.below);
        div()
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(rgb(color::main()))
            .flex()
            .flex_col()
            .child(header)
            .when_some(stage, |d, s| d.child(s))
            .child(below)
            .into_any_element()
    }

    pub(crate) fn room_header(&self, live: &Option<LiveStats>, cx: &mut Context<Self>) -> impl IntoElement {
        let row = div().h_12().flex_none().px_4().flex().items_center().gap_3().border_b_1().border_color(rgb(color::line()));
        // The chat column, when hidden: a button to show it (with what is unread there).
        let chat_btn = (!self.chat.open && core::chats::enabled()).then(|| {
            let unread = core::chats::chat_unread_rooms().get(&self.snap.room).copied().unwrap_or(0);
            div().flex().items_center().gap_1().child(crate::icon_button("chat-open", "icons/message-square.svg", t("chat.show"), color::bright()).on_click(cx.listener(|s, _, _, cx| s.toggle_chat(cx)))).when(unread > 0, |d| d.child(div().px_1p5().rounded_full().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(unread.min(99).to_string())))
        });
        let row = match live {
            Some(l) => row
                .child(div().px_1p5().rounded_sm().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child("LIVE"))
                .child(div().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(t("live.title")))
                .child(div().flex_1().text_xs().text_color(rgb(color::muted())).child(format!("{} {} · {}", short_quality(&l.ceiling), t("unit.mbit"), l.encoder)))
                .child(Button::new("change-live").cursor_pointer().small().label(t("live.change")).on_click(cx.listener(|s, _, w, cx| s.open_golive(true, w, cx))))
                .child(Button::new("end-live").cursor_pointer().danger().small().label(t("live.end")).on_click(cx.listener(|s, _, _, cx| {
                    let c = s.core.clone();
                    // Wherever it runs when its turn comes: the open room may have changed by then.
                    s.in_order_then_tick(move || core::end_live_anywhere(&c), cx);
                }))),
            None => row.child(div().flex_1().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(t("room.streams"))),
        };
        row.children(chat_btn)
    }

    /// Watched streams on the stage. Several: by their number (2 side by side, 3 the
    /// highlighted one large and two small, 4 a 2×2 grid) or as picked over them (all in a
    /// row, the highlighted one large, a grid). The highlighted one is framed; its sound at
    /// its volume, the others' quieter (`Shell::sync_stage_focus`).
    pub(crate) fn stage(&self, watched: &[PeerView], cx: &mut Context<Self>) -> impl IntoElement {
        let n = watched.len();
        let focus = self.stage_focus();
        // 1 all in a row, 2 the highlighted one large, 3 a grid.
        // STREAMER_DEBUG_STAGE_ROWS: rows of two whatever is picked, as before (the spoiled variant).
        let arrange = match self.layout.arrange {
            _ if std::env::var_os("STREAMER_DEBUG_STAGE_ROWS").is_some() => 3,
            0 => match n {
                0..=2 => 1,
                3 => 2,
                _ => 3,
            },
            a => a,
        };
        let framed = n > 1;
        // Each tile's width (from the middle's width at the last draw): a narrow one gets a
        // short bar (name, sound, stop), the lists and the rest would be cut off.
        let room = (self.room.center.get().1 - 32.).max(0.);
        let width = |big: bool| match arrange {
            2 if n > 1 => (room - 12.) * if big { 0.75 } else { 0.25 },
            1 => (room - 12. * (n as f32 - 1.)) / n.max(1) as f32,
            _ if n > 1 => (room - 12.) / 2.,
            _ => room,
        };
        let mut tiles: Vec<(u64, AnyElement)> = watched
            .iter()
            .map(|p| {
                let on = Some(p.id) == focus;
                (p.id, self.tile(p, framed && on, width(on) < 520., cx).into_any_element())
            })
            .collect();
        let body = if arrange == 2 && n > 1 {
            // The highlighted one first and large; the others in a column at its right.
            let at = tiles.iter().position(|(id, _)| Some(*id) == focus).unwrap_or(0);
            let (_, big) = tiles.remove(at);
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap_3()
                .child(div().flex_grow(3.).flex_shrink(1.).flex_basis(px(0.)).min_w_0().flex().child(big))
                .child(div().flex_grow(1.).flex_shrink(1.).flex_basis(px(0.)).min_w_0().flex().flex_col().gap_3().children(tiles.into_iter().map(|(_, t)| div().flex_1().min_h_0().flex().child(t))))
        } else {
            let per_row = if arrange == 1 { n.max(1) } else if n == 1 { 1 } else { 2 };
            let mut rows: Vec<Vec<AnyElement>> = vec![];
            for (_, t) in tiles {
                if rows.last().is_none_or(|r| r.len() == per_row) {
                    rows.push(vec![]);
                }
                rows.last_mut().unwrap().push(t);
            }
            div().flex_1().min_h_0().flex().flex_col().gap_3().children(rows.into_iter().map(|r| div().flex_1().min_h_0().flex().gap_3().children(r)))
        };
        // How they share it: over the stage, only with several.
        let picker = (n > 1).then(|| {
            let opt = |a: u8, key: &'static str| {
                let on = self.layout.arrange == a;
                div()
                    .id(SharedString::from(format!("arrange-{a}")))
                    .px_2()
                    .py(px(3.))
                    .rounded_sm()
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if on { color::bright() } else { color::muted() }))
                    .when(on, |d| d.bg(rgb(color::input())))
                    .hover(|d| d.text_color(rgb(color::bright())))
                    .child(t(key))
                    .on_click(cx.listener(move |s, _, _, cx| s.set_arrange(a, cx)))
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1())
                .child(small_text(t("stage.arrange")))
                .child(div().flex().gap(px(2.)).p(px(2.)).rounded_md().bg(rgb(color::side())).child(opt(0, "stage.auto")).child(opt(1, "stage.row")).child(opt(2, "stage.big")).child(opt(3, "stage.grid")))
        });
        // Watching (stream-first): the streams to the middle's edges, as theater.
        let ye = self.stream_first();
        div().flex_1().min_h_0().when(ye, |d| d.px_2().pt_2().pb_1()).when(!ye, |d| d.px_4().pt_4().pb_2()).flex().flex_col().gap_2().children(picker).child(body)
    }

    fn tile(&self, p: &PeerView, highlighted: bool, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let id = p.id;
        let w: WatchStats = self.snap.watches.iter().find(|w| w.streamer == id).cloned().unwrap_or_default();
        let core = self.core.clone();
        let embedded = w.embedded;
        // Not `!embedded`: before the video window is made (or the first sample) that is false
        // too, and the "in its own window" line showed at every start.
        // STREAMER_DEBUG_POPPED_EARLY: the old way, the spoiled variant.
        let popped = if std::env::var_os("STREAMER_DEBUG_POPPED_EARLY").is_some() { !embedded } else { w.popped };
        let stat = format!("{:.0} fps · {}{}", w.shown_fps, ms(w.latency_ms), if w.quality.is_some() { format!(" · {}", request_label(&w.quality)) } else { String::new() });
        let throttled = w.received_fps > 20.0 && w.shown_fps < w.received_fps * 0.8;
        let placed = self.room.placed.clone();
        // The video window goes over this box, in physical pixels of the window's client area.
        let video = canvas(
            move |b, window, cx| {
                let s = window.scale_factor();
                let rect = (embedded && f32::from(b.size.width) > 4.0 && f32::from(b.size.height) > 4.0).then(|| {
                    ((f32::from(b.origin.x) * s).round() as i32, (f32::from(b.origin.y) * s).round() as i32, (f32::from(b.size.width) * s).round() as i32, (f32::from(b.size.height) * s).round() as i32)
                });
                if std::env::var_os("STREAMER_DEBUG_NO_PLACE").is_some() {
                    return;
                }
                let mut placed = placed.borrow_mut();
                if placed.get(&id) != Some(&rect) {
                    core::video_place(&core, id, rect);
                    placed.insert(id, rect);
                }
                let _ = cx;
            },
            |_, _, _, _| {},
        )
        .size_full();
        let tile = self.room.tiles.get(&id);
        let act = |action: &'static str| {
            cx.listener(move |s: &mut Shell, _: &ClickEvent, _: &mut Window, cx: &mut Context<Shell>| {
                let _ = core::video_window_do(&s.core, id, action);
                // The buttons' look follows at once (the stats sample once a second).
                s.snap.watches = core::watches(&s.core);
                cx.notify();
            })
        };
        card()
            .id(SharedString::from(format!("tile-{id}")))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            // The highlighted one of several: framed (its sound at its volume). A click on its
            // bar picks it; a click on its picture comes from the video window.
            .when(highlighted, |d| d.border_2().border_color(rgb(color::accent())))
            // Watching (stream-first, as theater): its bar over the picture, the picture under it
            // down to the message box. STREAMER_DEBUG_BAR_UNDER: under it, as before.
            .when(self.stream_first() && std::env::var_os("STREAMER_DEBUG_BAR_UNDER").is_none(), |d| d.flex_col_reverse())
            .on_mouse_down(MouseButton::Left, cx.listener(move |s, _, _, cx| s.set_stage_focus(id, cx)))
            .child(
                div()
                    .flex_1()
                    .min_h(px(120.))
                    .bg(rgb(0x000000))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(color::muted()))
                    .relative()
                    .child(video)
                    // Over the box, centred: as a second child of the row it sat beside the
                    // full-size video box, pushed to the right edge and cut off.
                    .when(popped, |d| d.child(div().absolute().inset_0().px_4().flex().items_center().justify_center().text_center().child(tf("tile.popped", &[("name", &p.name)])))),
            )
            .child(
                // One line, never wrapped (a second line under the player looked broken,
                // 2026-12-01): the numbers give way first (cut short), then the lists narrow;
                // the stats button is an icon. STREAMER_DEBUG_BAR_WRAPS: the old wrapping bar.
                div()
                    .flex()
                    .when(std::env::var_os("STREAMER_DEBUG_BAR_WRAPS").is_some(), |d| d.flex_wrap())
                    .items_center()
                    .gap_1p5()
                    .px_2p5()
                    .py_2()
                    .overflow_hidden()
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(p.name.clone()))
                    .children(crate::link_badge(format!("watch-link-{id}"), w.link))
                    .child(div().flex_1().min_w_0().truncate().text_xs().whitespace_nowrap().text_color(rgb(if throttled { 0xf0b232 } else { color::muted() })).child(stat))
                    .when_some(tile.filter(|_| !compact), |d, t| d.child(div().id(SharedString::from(format!("bar-mode-{id}"))).flex_shrink(1.).min_w(px(96.)).w(px(140.)).cursor_pointer().child(Select::new(&t.mode).small())).child(div().flex_shrink(1.).min_w(px(84.)).w(px(110.)).cursor_pointer().child(Select::new(&t.kbit).small())))
                    .child(Button::new(SharedString::from(format!("mute-{id}"))).cursor_pointer().small().icon(Icon::default().path(if w.muted { "icons/volume-x.svg" } else { "icons/volume-2.svg" })).tooltip(t(if w.muted { "tile.unmute" } else { "tile.mute" })).on_click(cx.listener(move |s, _, _, cx| {
                        let _ = core::set_muted(&s.core, id, !w.muted);
                        s.tick(cx);
                    })))
                    .when(!compact, |d| d.child(Button::new(SharedString::from(format!("stats-{id}"))).cursor_pointer().small().icon(Icon::default().path("icons/activity.svg")).tooltip(t("tile.stats")).when(w.overlay, |b| b.primary()).on_click(act(if w.overlay { "no_overlay" } else { "overlay" })))
                    .child(Button::new(SharedString::from(format!("pop-{id}"))).cursor_pointer().small().icon(Icon::default().path(if w.embedded { "icons/square-arrow-out-up-right.svg" } else { "icons/picture-in-picture.svg" })).tooltip(t(if w.embedded { "tile.popout" } else { "tile.popin" })).on_click(act(if w.embedded { "pop_out" } else { "pop_in" })))
                    .child(Button::new(SharedString::from(format!("fs-{id}"))).cursor_pointer().small().icon(Icon::default().path("icons/maximize.svg")).tooltip(t("tile.fullscreen")).on_click(act("toggle_fullscreen"))))
                    // Theater mode with this stream.
                    .when(!compact, |d| d.child(Button::new(SharedString::from(format!("theater-{id}"))).cursor_pointer().small().icon(Icon::default().path("icons/tv-minimal-play.svg")).tooltip(t("theater.enter")).on_click(cx.listener(move |s, _, _, cx| {
                        s.set_stage_focus(id, cx);
                        s.set_theater(true, cx);
                    }))))
                    // Narrow: the stop as an icon.
                    .map(|d| {
                        let stop = Button::new(SharedString::from(format!("stop-{id}"))).cursor_pointer().danger().small();
                        let stop = if compact { stop.icon(Icon::default().path("icons/close.svg")).tooltip(t("card.stop")) } else { stop.label(t("card.stop")) };
                        d.child(stop.on_click(cx.listener(move |s, _, _, cx| s.stop_watch(id, cx))))
                    }),
            )
    }

    /// Our own stream's small picture: on only while we are live and the window is in front
    /// (a window behind the game costs nothing), about 5 times a second. Each picture
    /// replaces the last in the GPU atlas.
    pub fn sync_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Tests: STREAMER_APP_TEST_PREVIEW_BIG opens the studio with the preview big once live.
        if std::env::var_os("STREAMER_APP_TEST_PREVIEW_BIG").is_some() && self.snap.live.is_some() && !self.room.preview_big {
            self.layout.studio = true;
            self.room.preview_big = true;
        }
        // Tests: STREAMER_APP_TEST_PREVIEW_TOGGLE, big and small by turns every 3 s.
        if std::env::var_os("STREAMER_APP_TEST_PREVIEW_TOGGLE").is_some() {
            static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            self.layout.studio = true;
            self.room.preview_big = (START.get_or_init(std::time::Instant::now).elapsed().as_secs() / 3) % 2 == 0;
        }
        // STREAMER_DEBUG_PREVIEW_ALWAYS: also while the window is behind (the spoiled variant).
        // The settings' own window in front counts as ours (`dialog_window`).
        let front = window.is_window_active() || crate::dialog_window::dialog_in_front() || std::env::var_os("STREAMER_DEBUG_PREVIEW_ALWAYS").is_some();
        // With no viewer yet the preview starts the capture itself (`Host::set_preview`).
        // Only while it is on screen (the studio's panel drawn in the last 1.5 s): elsewhere (Home,
        // another room, the chat) nobody sees it, and before the first viewer it alone keeps the
        // capture running. STREAMER_DEBUG_PREVIEW_UNSEEN: whether seen or not, as before.
        let seen = self.room.panel_seen.get().is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(1500)) || std::env::var_os("STREAMER_DEBUG_PREVIEW_UNSEEN").is_some();
        let want = self.snap.live.is_some() && front && seen;
        if want != self.room.preview_on {
            self.room.preview_on = want;
            if std::env::var_os("STREAMER_DEBUG_PREVIEW_LOG").is_some() {
                eprintln!("preview: {}", if want { "on" } else { "off" });
            }
            if !want {
                core::set_preview(&self.core, false);
                if let Some(old) = self.room.preview.take() {
                    cx.drop_image(old, Some(window));
                }
                cx.notify();
            }
        }
        if !want {
            return;
        }
        // Every time: a stream started again has a new host with its preview off.
        core::set_preview(&self.core, true);
        // STREAMER_DEBUG_PREVIEW_NO_BIG: the picture stays small (the spoiled variant).
        // Big only while it shows (the studio open): elsewhere nobody sees it.
        core::set_preview_big(&self.core, self.room.preview_big && self.layout.studio && std::env::var_os("STREAMER_DEBUG_PREVIEW_NO_BIG").is_none());
        if let Some((w, h, px)) = core::preview_frame(&self.core) {
            if let Some(buf) = image::RgbaImage::from_raw(w, h, px) {
                let new = std::sync::Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
                let size = self.room.preview.as_ref().map(|i| i.size(0));
                if std::env::var_os("STREAMER_DEBUG_PREVIEW_LOG").is_some() && size.is_none_or(|s| (s.width.0 as u32, s.height.0 as u32) != (w, h)) {
                    eprintln!("preview: {} picture {w}x{h}", if size.is_none() { "first" } else { "new size:" });
                }
                if let Some(old) = self.room.preview.replace(new) {
                    cx.drop_image(old, Some(window));
                }
                cx.notify();
            }
        }
    }

    /// Our stream's preview big (a click on the small one) or small again.
    pub fn set_preview_big(&mut self, big: bool, cx: &mut Context<Self>) {
        self.room.preview_big = big;
        core::set_preview_big(&self.core, big);
        cx.notify();
    }

    /// Our stream's preview big: across the studio, 16:9, with "Smaller" and "Full screen" (the
    /// app's window; the preview grows with it).
    fn big_preview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let w = (self.room.center.get().1 - 32.).max(320.);
        let h = (w * 9. / 16.).min(720.);
        card()
            .p(px(8.))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(small_text(t("live.preview"))))
                    .child(Button::new("preview-fullscreen").cursor_pointer().small().icon(Icon::default().path("icons/maximize.svg")).tooltip(t("tile.fullscreen")).on_click(cx.listener(|_, _, w, _| w.toggle_fullscreen())))
                    .child(Button::new("preview-small").cursor_pointer().small().label(t("live.preview_small")).on_click(cx.listener(|s, _, _, cx| s.set_preview_big(false, cx)))),
            )
            .child(div().w_full().h(px(h)).rounded_md().bg(rgb(0x000000)).overflow_hidden().flex().items_center().justify_center().map(|d| match &self.room.preview {
                Some(i) => d.child(img(i.clone()).w_full().h_full().object_fit(ObjectFit::Contain)),
                None => d.child(div().px_3().text_sm().text_center().text_color(rgb(color::muted())).child(t("live.preview_paused"))),
            }))
    }

    pub(crate) fn live_panel(&self, l: &LiveStats, cx: &mut Context<Self>) -> impl IntoElement {
        let big = self.room.preview_big;
        self.room.panel_seen.set(Some(std::time::Instant::now()));
        let active: Vec<_> = l.layers.iter().filter(|x| !x.parked).collect();
        let fps = active.iter().map(|x| x.fps).fold(0.0, f64::max).round();
        let limit = settings_upload_limit();
        let cap = if limit > 0.0 { limit } else { (l.ceiling_mbit * l.viewers.len().max(1) as f64).max(1.0) };
        let wont_fit = limit > 0.0 && l.upload_mbit + l.ceiling_mbit > limit;
        // In a narrow window the tiles go to the next line instead of past the right edge
        // (they were cut off there, 2026-12-04). STREAMER_DEBUG_STUDIO_NO_WRAP: one line, as
        // before (the spoiled variant).
        let wrap = std::env::var_os("STREAMER_DEBUG_STUDIO_NO_WRAP").is_none();
        let edge = self.room.studio_edge.clone();
        let edge2 = edge.clone();
        let tile = |label: SharedString, num: String| card().flex_1().when(wrap, |d| d.min_w(px(140.))).p(px(14.)).flex().flex_col().gap_1p5().child(small_text(label)).child(div().text_size(px(22.)).font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(num));
        let row = |cells: [AnyElement; 4], head: bool| {
            let grid = div().flex().items_center().gap_3().px_4().py(px(if head { 10. } else { 12. })).border_b_1().border_color(rgb(color::line()));
            let mut i = 0;
            grid.children(cells.into_iter().map(move |c| {
                let w = [2.0, 1.6, 1.0, 2.4][i];
                i += 1;
                div().flex_grow(w).flex_shrink(w).flex_basis(px(0.)).min_w_0().child(c)
            }))
        };
        let up = if limit > 0.0 { tf("up.of", &[("used", &num(l.upload_mbit)), ("limit", &num(limit))]).to_string() } else { format!("{} {}", num(l.upload_mbit), t("unit.mbit")) };
        div()
            .relative()
            .flex()
            .flex_col()
            .gap_4()
            .child(canvas(move |b, _, _| edge2.set((edge2.get().0, f32::from(b.right()))), |_, _, _, _| {}).absolute().inset_0())
            .when(big, |d| d.child(self.big_preview(cx)))
            .child(
                div()
                    .flex()
                    .when(wrap, |d| d.flex_wrap())
                    .gap_3()
                    .child(
                        card().id("preview-card").flex_none().p(px(8.)).flex().flex_col().gap_1p5().cursor_pointer().when(big, |d| d.hidden()).tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t("live.preview_big")).build(w, cx)).on_click(cx.listener(|s, _, _, cx| s.set_preview_big(true, cx))).child(small_text(t("live.preview"))).child(
                            div().w(px(224.)).h(px(126.)).rounded_md().bg(rgb(0x000000)).overflow_hidden().flex().items_center().justify_center().map(|d| match &self.room.preview {
                                Some(i) => d.child(img(i.clone()).w_full().h_full().object_fit(ObjectFit::Contain)),
                                None => d.child(div().px_3().text_xs().text_center().text_color(rgb(color::muted())).child(t("live.preview_paused"))),
                            }),
                        ),
                    )
                    .child(tile(t("live.viewers"), l.viewers.len().to_string()))
                    .child(tile(t("live.encoding"), format!("{fps} fps")).child(small_text(tf("live.layers", &[("n", &active.len()), ("list", &if active.is_empty() { "—".to_string() } else { active.iter().map(|x| short_quality(&x.quality)).collect::<Vec<_>>().join(", ") })]))))
                    .child(tile(t("live.upload"), up).relative().child(canvas(move |b, _, _| edge.set((f32::from(b.right()), edge.get().1)), |_, _, _, _| {}).absolute().inset_0()).child(div().h_2().rounded(px(4.)).bg(rgb(color::rail())).child(div().h_2().rounded(px(4.)).w(relative((l.upload_mbit / cap).min(1.0) as f32)).bg(rgb(if wont_fit { 0xf0b232 } else { 0x2f9e6e }))))),
            )
            .when(wont_fit, |d| d.child(div().p_3().rounded_md().bg(rgb(0x3a3220)).text_color(rgb(0xf0d48a)).child(tf("up.next_wont_fit", &[("used", &num(l.upload_mbit)), ("add", &num(l.ceiling_mbit)), ("limit", &num(limit))]))))
            .child(if l.viewers.is_empty() {
                div().py_6().flex().justify_center().text_color(rgb(color::muted())).child(t("live.no_viewers")).into_any_element()
            } else {
                card()
                    .overflow_hidden()
                    .child(row([small_text(t("live.th_viewer")).into_any_element(), small_text(t("live.th_quality")).into_any_element(), small_text(t("live.th_rtt")).into_any_element(), small_text(t("live.th_state")).into_any_element()], true))
                    .children(l.viewers.iter().map(|v| {
                        let q = v.problems.iter().find(|p| p.starts_with("queue:"));
                        let loss = v.problems.iter().find(|p| p.starts_with("loss:"));
                        let dot = |c: u32| div().size_2().rounded_full().bg(rgb(c));
                        let state = if let Some(q) = q {
                            let secs = q[6..].parse::<f64>().unwrap_or(0.0) / 1000.0;
                            div().flex().flex_col().child(div().flex().items_center().gap_1p5().text_color(rgb(0xf0b232)).child(dot(0xf0b232)).child(tf("live.queue", &[("s", &num(secs))]))).child(small_text(t("live.queue_note")))
                        } else if let Some(l) = loss {
                            div().flex().items_center().gap_1p5().text_color(rgb(0xf0b232)).child(dot(0xf0b232)).child(tf("live.loss", &[("pct", &&l[5..])]))
                        } else {
                            div().flex().items_center().gap_1p5().text_color(rgb(0x3fbf7f)).child(dot(0x3fbf7f)).child(t("live.ok"))
                        };
                        row([div().flex().items_center().gap_2p5().child(crate::avatar(&v.name)).child(v.name.clone()).children(crate::link_badge(format!("viewer-link-{}", v.id), v.link)).into_any_element(), div().child(short_quality(&v.quality)).into_any_element(), div().child(ms(v.rtt_ms)).into_any_element(), state.into_any_element()], false)
                    }))
                    .into_any_element()
            })
            .child(small_text(t("live.isolation")))
    }

    /// Tests only (STREAMER_APP_TEST_GPUI): the room's layout and our stream, when they change.
    pub fn report_room(&mut self) {
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_none() {
            return;
        }
        let tiles = self.snap.peers.iter().filter(|p| p.watching).count();
        // The room's middle with the chat: nothing may be pushed out under the window's edge;
        // the studio (or no chat): nothing extra to scroll in its column.
        let max = if core::chats::enabled() && !(self.layout.studio && self.snap.live.is_some()) { self.room.overflow.get() } else { f32::from(self.room.below.max_offset().y) };
        let view = f32::from(self.room.below.bounds().size.height);
        let placed: Vec<String> = self.room.placed.borrow().iter().map(|(id, r)| format!("{id}:{}", r.map(|(x, y, w, h)| format!("{x},{y},{w}x{h}")).unwrap_or("none".into()))).collect();
        let live = self.snap.live.as_ref().map(|l| format!("viewers {} [{}] layers {} [{}] ceiling {}", l.viewers.len(), l.viewers.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(","), l.layers.iter().filter(|x| !x.parked).count(), l.layers.iter().filter(|x| !x.parked).map(|x| x.quality.as_str()).collect::<Vec<_>>().join(","), l.ceiling)).unwrap_or("-".into());
        let asked: Vec<String> = self.snap.watches.iter().map(|w| format!("{}:{}", w.streamer, w.quality.clone().unwrap_or("source".into()))).collect();
        let (cx0, cw) = self.room.center.get();
        let (tr, pr) = self.room.studio_edge.get();
        let mode = if self.narrow() { "narrow" } else if self.layout.width < crate::layout::MEDIUM { "medium" } else { "wide" };
        let line = format!(
            "tiles {tiles}; below scroll max {max:.0} view {view:.0}; placed [{}]; asked [{}]; live {live}; layout {mode} width {:.0} center {cx0:.0}+{cw:.0} people {} tab {} drawer {} videos hidden {} folds stage {} chat {} studio tiles right {tr:.0} of {pr:.0} cols {:.0}/{:.0}",
            placed.join(" "),
            asked.join(" "),
            self.layout.width,
            self.people_shown(),
            self.layout.tab,
            self.layout.drawer,
            self.room.videos_hidden,
            self.layout.stage_folded,
            self.layout.chat_folded,
            self.layout.side_w,
            self.layout.people_w
        );
        if line != self.room.reported {
            eprintln!("test: {line}");
            self.room.reported = line;
        }
    }
}

pub(crate) fn settings_upload_limit() -> f64 {
    let v = crate::state_value("uploadLimit");
    v.as_ref().and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(0.0).max(0.0)
}

/// Tests only: STREAMER_APP_CLICK_WATCH="name" presses that streamer's Watch button once it
/// shows, the way a user does.
pub fn test_click_watch(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(name) = std::env::var("STREAMER_APP_CLICK_WATCH") else { return };
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let executor = cx.background_executor().clone();
        for _ in 0..120 {
            executor.timer(Duration::from_millis(250)).await;
            let id = this.update(cx, |s, _| s.snap.peers.iter().find(|p| p.streaming && !p.me && !p.watching && p.name == name).map(|p| p.id)).ok().flatten();
            if let Some(id) = id {
                // STREAMER_TEST_WATCH_DELAY_SECS: pressed that much later (the pair's one
                // connection up first, as when a watch starts well after the join).
                if let Some(secs) = std::env::var("STREAMER_TEST_WATCH_DELAY_SECS").ok().and_then(|v| v.parse::<u64>().ok()) {
                    executor.timer(Duration::from_secs(secs)).await;
                }
                let _ = this.update(cx, |s, cx| s.watch_stream(id, cx));
                eprintln!("test: watch pressed for {name}");
                return;
            }
        }
        eprintln!("test: no stream of {name} to watch");
    })
    .detach();
}

/// Tests only: STREAMER_APP_TEST_QUALITY="720p30 2000" picks that mode and bitrate in the
/// first watched stream's pickers 24 s after it shows and presses Apply; "...|stop" then
/// presses Stop 10 s later.
pub fn test_quality(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(spec) = std::env::var("STREAMER_APP_TEST_QUALITY") else { return };
    let (want, stop) = match spec.split_once('|') {
        Some((q, s)) => (q.to_string(), s == "stop"),
        None => (spec.clone(), false),
    };
    let (mode, kbit) = want.split_once(' ').map(|(m, k)| (m.to_string(), k.to_string())).unwrap_or((want.clone(), String::new()));
    let m = VIEW_MODES.iter().position(|x| *x == mode).map_or(0, |i| i + 1);
    let k = PRESETS.iter().position(|x| x.to_string() == kbit).map_or(0, |i| i + 1);
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let executor = cx.background_executor().clone();
        let mut id = None;
        for _ in 0..120 {
            executor.timer(Duration::from_millis(250)).await;
            id = this.update(cx, |s, _| s.room.tiles.keys().next().copied()).ok().flatten();
            if id.is_some() {
                break;
            }
        }
        let Some(id) = id else { return };
        executor.timer(Duration::from_secs(24)).await;
        let _ = this.update_in(cx, |s, window, cx| {
            if let Some(t) = s.room.tiles.get(&id) {
                let (a, b) = (t.mode.clone(), t.kbit.clone());
                a.update(cx, |p, cx| p.set_selected_index(Some(IndexPath::new(m)), window, cx));
                b.update(cx, |p, cx| p.set_selected_index(Some(IndexPath::new(k)), window, cx));
            }
            s.apply_quality(id, cx);
        });
        eprintln!("test: quality applied {want}");
        if stop {
            executor.timer(Duration::from_secs(10)).await;
            let _ = this.update(cx, |s, cx| s.stop_watch(id, cx));
            eprintln!("test: stop pressed");
        }
    })
    .detach();
}
