//! What is over a watched stream: whose it is, how it is connected, its quality, its sound,
//! theater and fullscreen, and the rest behind "…". The lists open in the menus' own window
//! (`dialog_window`): the video window lies over everything the main window draws.

use crate::i18n::{num, t, tf};
use crate::room::{mbit, PRESETS, VIEW_MODES};
use crate::{color, tip, ui, Shell};
use backseat_core::{self as core, sampler::WatchStats, PeerView};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The stream's sound in the bar, percent (100: as it comes).
const VOLUME_MAX: f32 = 200.;

/// What is open of a watched stream's bar.
#[derive(Clone, Copy, PartialEq)]
pub enum Opened {
    Quality,
    More,
}

#[derive(Clone, Copy)]
pub struct WatchMenu {
    pub id: u64,
    pub what: Opened,
    pub at: Point<Pixels>,
}

/// A watched stream's own state in the app: the quality picked, its volume's slider.
pub struct Tile {
    /// Rows of the quality list: 0 is "as streamed", then `VIEW_MODES`; 0 is "auto", then `PRESETS`.
    pub mode: usize,
    pub kbit: usize,
    /// Until the viewer picks something they follow what is being watched.
    pub touched: bool,
    /// A pick is applied once no other follows for a moment (`APPLY_AFTER`): changing both the
    /// size and the bitrate then restarts the streamer's encoder once, not twice.
    pub picked: u64,
    slider: Entity<SliderState>,
    /// The volume the slider shows, percent.
    volume: f32,
    _sub: Subscription,
}

impl Tile {
    pub fn new(w: &WatchStats, (mode, kbit): (usize, usize), cx: &mut Context<Shell>) -> Self {
        let (id, volume) = (w.streamer, w.volume as f32);
        let slider = cx.new(|_| SliderState::new().min(0.0).max(VOLUME_MAX).step(5.0).default_value(volume));
        let sub = cx.subscribe(&slider, move |s: &mut Shell, _, e: &SliderEvent, cx| {
            let (SliderEvent::Change(v) | SliderEvent::Release(v)) = e;
            s.stream_volume(id, v.start(), cx);
        });
        Self { mode, kbit, touched: false, picked: 0, slider, volume, _sub: sub }
    }

    /// The slider follows a volume set elsewhere (the picture's own controls, the API).
    pub fn follow(&mut self, w: &WatchStats, window: &mut Window, cx: &mut Context<Shell>) {
        let v = w.volume as f32;
        if (self.volume - v).abs() >= 1. {
            self.volume = v;
            self.slider.update(cx, |s, cx| s.set_value(v, window, cx));
        }
    }
}

/// "1080p60 · 8 Мбіт/с"; nothing picked: as streamed.
fn picked_label(mode: usize, kbit: usize) -> SharedString {
    match (mode, kbit) {
        (0, 0) => t("card.source_quality"),
        (0, k) => tf("tile.up_to", &[("q", &format!("{} {}", mbit(PRESETS[k - 1]), t("unit.mbit")))]),
        (m, 0) => tf("tile.up_to", &[("q", &VIEW_MODES[m - 1])]),
        (m, k) => tf("tile.up_to", &[("q", &format!("{} · {} {}", VIEW_MODES[m - 1], mbit(PRESETS[k - 1]), t("unit.mbit")))]),
    }
}

impl Shell {
    fn stream_volume(&mut self, id: u64, v: f32, cx: &mut Context<Self>) {
        if let Some(t) = self.room.tiles.get_mut(&id) {
            t.volume = v;
        }
        // Turning it up brings a muted sound back.
        if v > 0. && self.snap.watches.iter().any(|w| w.streamer == id && w.muted) {
            let _ = core::set_muted(&self.core, id, false);
        }
        let _ = core::set_stream_volume(&self.core, id, v / 100.);
        self.snap.watches = core::watches(&self.core);
        cx.notify();
    }

    /// What a button of the bar does with the stream's video window; its look follows at once
    /// (the stats sample once a second).
    pub(crate) fn window_do(&mut self, id: u64, action: &'static str, cx: &mut Context<Self>) {
        let _ = core::video_window_do(&self.core, id, action);
        self.snap.watches = core::watches(&self.core);
        cx.notify();
    }

    fn open_watch_menu(&mut self, id: u64, what: Opened, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.watch_menu = Some(WatchMenu { id, what, at: point(at.x - px(120.), at.y + px(18.)) });
        cx.notify();
    }

    /// The stream's sound: off and on with a click, and how loud (`slider`: there is room).
    pub(crate) fn sound_control(&self, w: &WatchStats, slider: bool, cx: &mut Context<Self>) -> Div {
        let (id, muted) = (w.streamer, w.muted);
        let icon = if muted || w.volume == 0 { "icons/volume-x.svg" } else { "icons/volume-2.svg" };
        let button = Button::new(SharedString::from(format!("mute-{id}"))).cursor_pointer().ghost().small().icon(Icon::default().path(icon)).on_click(cx.listener(move |s, _, _, cx| {
            let _ = core::set_muted(&s.core, id, !muted);
            s.tick(cx);
        }));
        let bar = self.room.tiles.get(&id).filter(|_| slider).map(|t| {
            let text = if muted { crate::i18n::t("tile.muted") } else { format!("{}%", w.volume).into() };
            div().id(SharedString::from(format!("volume-{id}"))).w(px(84.)).flex_none().cursor_pointer().when(muted, |d| d.opacity(0.4)).tooltip(tip::tip(text)).child(Slider::new(&t.slider))
        });
        div().flex_none().flex().items_center().gap_1().child(tip::over(SharedString::from(format!("mute-tip-{id}")), t(if muted { "tile.unmute" } else { "tile.mute" }), button)).children(bar)
    }

    pub(crate) fn fullscreen_button(&self, id: u64, cx: &mut Context<Self>) -> impl IntoElement {
        tip::over(
            SharedString::from(format!("fs-tip-{id}")),
            t("tile.fullscreen_key"),
            Button::new(SharedString::from(format!("fs-{id}"))).cursor_pointer().ghost().small().icon(Icon::default().path("icons/maximize.svg")).on_click(cx.listener(move |s, _, _, cx| s.window_do(id, "toggle_fullscreen", cx))),
        )
    }

    /// The bar. One line, never wrapped: the name gives way first. `compact` (narrow): no
    /// quality, no theater, the stop as an icon.
    pub(crate) fn watch_bar(&self, p: &PeerView, w: &WatchStats, compact: bool, cx: &mut Context<Self>) -> Div {
        let id = p.id;
        let quality = self.room.tiles.get(&id).filter(|_| !compact).map(|tile| {
            let open = self.watch_menu.is_some_and(|m| m.id == id && m.what == Opened::Quality);
            div()
                .id(SharedString::from(format!("bar-mode-{id}")))
                .flex_shrink(1.)
                .min_w(px(60.))
                .h(px(28.))
                .px_2()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(rgb(color::text()))
                .when(open, |d| d.bg(rgb(color::hover())))
                .hover(|s| s.bg(rgb(color::hover())).text_color(rgb(color::bright())))
                .child(div().min_w_0().truncate().child(format!("{}: {}", t("card.quality"), picked_label(tile.mode, tile.kbit))))
                .child(ui::chevron("icons/chevron-down.svg"))
                .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| s.open_watch_menu(id, Opened::Quality, e.position(), cx)))
        });
        let slow = core::throttled(w).then(|| {
            div()
                .id(SharedString::from(format!("slow-{id}")))
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(rgb(ui::AMBER))
                .tooltip(tip::tip(tf("hint.background", &[("name", &p.name), ("shown", &w.shown_fps.round()), ("rx", &w.received_fps.round())])))
                .child(tf("tile.slow", &[("shown", &w.shown_fps.round()), ("rx", &w.received_fps.round())]))
        });
        let theater = (!compact).then(|| {
            tip::over(
                SharedString::from(format!("theater-tip-{id}")),
                t("theater.enter"),
                Button::new(SharedString::from(format!("theater-{id}"))).cursor_pointer().ghost().small().icon(Icon::default().path("icons/tv-minimal-play.svg")).on_click(cx.listener(move |s, _, _, cx| {
                    s.set_stage_focus(id, cx);
                    s.set_theater(true, cx);
                })),
            )
        });
        let more = tip::over(
            SharedString::from(format!("more-tip-{id}")),
            t("tile.more"),
            Button::new(SharedString::from(format!("more-{id}"))).cursor_pointer().ghost().small().icon(Icon::default().path("icons/ellipsis.svg")).on_click(cx.listener(move |s, e: &ClickEvent, _, cx| s.open_watch_menu(id, Opened::More, e.position(), cx))),
        );
        let stop = Button::new(SharedString::from(format!("stop-{id}"))).cursor_pointer().small().icon(Icon::default().path("icons/eye-off.svg"));
        let stop = if compact { tip::over(SharedString::from(format!("stop-tip-{id}")), t("tile.stop"), stop.on_click(cx.listener(move |s, _, _, cx| s.stop_watch(id, cx)))).into_any_element() } else { div().flex_none().child(stop.label(t("tile.stop")).on_click(cx.listener(move |s, _, _, cx| s.stop_watch(id, cx)))).into_any_element() };
        div()
            .flex()
            .items_center()
            .gap_1()
            .pl_2p5()
            .pr_2()
            .h(px(44.))
            .flex_none()
            .overflow_hidden()
            .child(div().min_w(px(40.)).flex_shrink(1.).truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(p.name.clone()))
            .child(div().flex_none().px_1().children(crate::link_badge(format!("watch-link-{id}"), w.link)))
            .children(slow)
            .child(div().flex_1())
            .children(quality)
            .child(self.sound_control(w, !compact, cx))
            .children(theater)
            .child(self.fullscreen_button(id, cx))
            .child(more)
            .child(div().w(px(4.)).flex_none())
            .child(stop)
    }

    fn pick_quality(&mut self, id: u64, mode: Option<usize>, kbit: Option<usize>, cx: &mut Context<Self>) {
        let Some(t) = self.room.tiles.get_mut(&id) else { return };
        let was = (t.mode, t.kbit);
        t.mode = mode.unwrap_or(t.mode);
        t.kbit = kbit.unwrap_or(t.kbit);
        if (t.mode, t.kbit) != was {
            self.picker_changed(id, cx);
        }
        cx.notify();
    }

    pub fn render_watch_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.watch_menu?;
        let id = m.id;
        // The stream ended under its menu.
        let Some((w, tile)) = self.snap.watches.iter().find(|w| w.streamer == id).cloned().zip(self.room.tiles.get(&id)) else {
            self.watch_menu = None;
            return None;
        };
        let close = |s: &mut Shell, cx: &mut Context<Shell>| {
            s.watch_menu = None;
            cx.notify();
        };
        let card = match m.what {
            Opened::Quality => {
                let (mode, kbit) = (tile.mode, tile.kbit);
                let now = tf("tile.now", &[("fps", &w.received_fps.round()), ("mbit", &num((w.mbit * 10.).round() / 10.))]);
                ui::menu("quality-menu", 296.)
                    .child(ui::cap(t("tile.size")).px_2().pt_1p5().pb_1())
                    .child(ui::radio("quality-mode-0", t("card.source_quality"), mode == 0).on_click(cx.listener(move |s, _, _, cx| s.pick_quality(id, Some(0), None, cx))))
                    .children(VIEW_MODES.iter().enumerate().map(|(i, q)| ui::radio(SharedString::from(format!("quality-mode-{}", i + 1)), tf("tile.up_to", &[("q", q)]), mode == i + 1).on_click(cx.listener(move |s, _, _, cx| s.pick_quality(id, Some(i + 1), None, cx)))))
                    .child(ui::hr())
                    .child(ui::cap(tf("tile.bitrate", &[("unit", &t("unit.mbit"))])).px_2().pt_1().pb_2())
                    .child(div().px_2().pb_1p5().flex().flex_wrap().gap_1p5().children((0..=PRESETS.len()).map(|i| {
                        let on = kbit == i;
                        div()
                            .id(SharedString::from(format!("quality-kbit-{i}")))
                            .h(px(28.))
                            .px_2p5()
                            .flex()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(13.))
                            .bg(rgb(if on { color::accent() } else { color::hover() }))
                            .text_color(rgb(if on { color::on_accent() } else { color::text() }))
                            .hover(|s| s.opacity(0.85))
                            .child(if i == 0 { t("tile.auto") } else { mbit(PRESETS[i - 1]).into() })
                            .on_click(cx.listener(move |s, _, _, cx| s.pick_quality(id, None, Some(i), cx)))
                    })))
                    .child(div().px_2().pt_1().pb_1p5().text_xs().text_color(rgb(color::muted())).child(now))
            }
            Opened::More => {
                let row = |rid: &'static str, icon: &'static str, label: SharedString, sub: Option<SharedString>, on: bool, action: &'static str, cx: &mut Context<Self>| {
                    ui::item(rid, icon, label, sub).when(on, |d| d.child(div().flex_none().text_color(rgb(color::accent())).child(Icon::default().path("icons/check.svg").small()))).on_click(cx.listener(move |s, _, _, cx| {
                        s.watch_menu = None;
                        s.window_do(id, action, cx);
                    }))
                };
                ui::menu("watch-more-menu", 296.)
                    .child(row("watch-badge", "icons/activity.svg", t("tile.badge"), Some("F3".into()), w.badge, if w.badge { "no_badge" } else { "badge" }, cx))
                    .child(row("watch-stats", "icons/code.svg", t("tile.stats"), Some("Shift+F3".into()), w.overlay, if w.overlay { "no_overlay" } else { "overlay" }, cx))
                    .child(ui::hr())
                    .child(row("watch-pop", if w.embedded { "icons/square-arrow-out-up-right.svg" } else { "icons/picture-in-picture.svg" }, t(if w.embedded { "tile.popout" } else { "tile.popin" }), None, false, if w.embedded { "pop_out" } else { "pop_in" }, cx))
            }
        };
        Some(
            ui::backdrop("watch-menu-backdrop")
                .on_mouse_down(MouseButton::Left, cx.listener(move |s, _, _, cx| close(s, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |s, _, _, cx| close(s, cx)))
                .child(ui::at(m.at, card))
                .into_any_element(),
        )
    }
}
