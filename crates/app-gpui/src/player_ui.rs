//! The chat's player (0.5, `core::player`): over the chat as the big picture is - a dimmed
//! window, the video in the middle (its own process's window, placed here), under it play or
//! pause, where it is (a click on the bar goes there), the volume, close (or Esc). A sound file
//! has the same bar with no picture. Opening runs off the UI thread.

use crate::i18n::{t, tf};
use crate::{color, Shell};
use backseat_core as core;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;

thread_local! {
    /// The progress bar's place on screen (for a click on it), and the picture's last place sent.
    static BAR: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
    static PLACED: Cell<Option<(i32, i32, i32, i32)>> = const { Cell::new(None) };
    /// The volume shown (0..2); the player starts at 1.
    static VOLUME: Cell<f64> = const { Cell::new(1.0) };
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

thread_local! {
    static REPORTED: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Tests only (STREAMER_APP_TEST_GPUI): the player as it is, when it changes (the position in
/// whole seconds): "test: player <name> pos <s> dur <ms> playing <b> ended <b> video <b>
/// error <e|-> placed <b>", or "test: player none".
pub fn test_report() {
    if std::env::var_os("STREAMER_APP_TEST_GPUI").is_none() {
        return;
    }
    let line = match core::player::view() {
        Some(v) => format!("{} pos {} dur {} playing {} ended {} video {} error {} placed {}", v.name, v.pos_ms / 1000, v.dur_ms, v.playing, v.ended, v.has_video, v.error.as_deref().unwrap_or("-"), PLACED.with(|p| p.get()).is_some()),
        None => "none".into(),
    };
    REPORTED.with(|r| {
        if *r.borrow() != line {
            eprintln!("test: player {line}");
            *r.borrow_mut() = line;
        }
    });
}

impl Shell {
    /// "Play" on a sound or video file in the chat.
    pub(crate) fn open_player(&mut self, path: std::path::PathBuf, name: String, cx: &mut Context<Self>) {
        let parent = crate::hwnd().0 as isize;
        PLACED.with(|p| p.set(None));
        VOLUME.with(|v| v.set(1.0));
        let task = cx.background_executor().spawn(async move { core::player::open(parent, &path, &name) });
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            if let Err(e) = task.await {
                eprintln!("player: not opened: {e}");
                let _ = this.update(cx, |s, cx| {
                    s.error = Some(tf("player.failed", &[("e", &e)]).to_string());
                    s.error_since = Some(std::time::Instant::now());
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn close_player(&mut self, cx: &mut Context<Self>) {
        PLACED.with(|p| p.set(None));
        core::player::close();
        cx.notify();
    }

    /// The player over the window, while one is open.
    pub fn player_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let v = core::player::view()?;
        let (pos, dur) = (v.pos_ms, v.dur_ms);
        let frac = if dur > 0 { (pos as f32 / dur as f32).clamp(0.0, 1.0) } else { 0.0 };
        let playing = v.playing && !v.ended;
        let volume = VOLUME.with(|x| x.get());
        // The picture's box: 16:9 within the window, at most 960 wide.
        let vp = window.viewport_size();
        let w = (f32::from(vp.width) - 120.0).clamp(240.0, 960.0);
        let h = (w * 9.0 / 16.0).min(f32::from(vp.height) - 220.0).max(120.0);
        let picture = v.has_video.then(|| {
            canvas(
                move |b, window, _| {
                    let s = window.scale_factor();
                    let rect = ((f32::from(b.origin.x) * s).round() as i32, (f32::from(b.origin.y) * s).round() as i32, (f32::from(b.size.width) * s).round() as i32, (f32::from(b.size.height) * s).round() as i32);
                    if PLACED.with(|p| p.get()) != Some(rect) {
                        PLACED.with(|p| p.set(Some(rect)));
                        core::player::place(Some(rect));
                    }
                },
                |_, _, _, _| {},
            )
            .w(px(w))
            .h(px(h))
            .bg(rgb(0x000000))
        });
        let btn = |id: &'static str, icon: &'static str| div().id(id).flex_none().p_2().rounded_md().cursor_pointer().text_color(rgb(color::bright())).hover(|s| s.bg(rgb(color::hover()))).child(Icon::default().path(icon).small());
        let bar = div()
            .id("player-bar")
            .flex_1()
            .h(px(18.))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(6.))
                    .rounded_full()
                    .bg(rgb(color::code()))
                    .child(div().absolute().left_0().top_0().h(px(6.)).rounded_full().bg(rgb(color::accent())).w(relative(frac)))
                    .child(canvas(|b, _, _| BAR.with(|c| c.set((f32::from(b.origin.x), f32::from(b.size.width)))), |_, _, _, _| {}).absolute().inset_0()),
            )
            .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, _| {
                let (x0, wd) = BAR.with(|c| c.get());
                if wd > 0.0 && dur > 0 {
                    let f = ((f32::from(e.position.x) - x0) / wd).clamp(0.0, 1.0) as f64;
                    core::player::control("seek", f * dur as f64);
                }
            });
        let controls = div()
            .w(px(w))
            .flex()
            .items_center()
            .gap_2()
            .child(btn("player-play", if playing { "icons/pause.svg" } else { "icons/play.svg" }).on_click(move |_, _, _| core::player::control(if playing { "pause" } else { "play" }, 0.0)))
            .child(div().flex_none().text_xs().text_color(rgb(color::text())).child(format!("{} / {}", clock(pos), if dur > 0 { clock(dur) } else { "-:--".into() })))
            .child(bar)
            .child(btn("player-quieter", "icons/volume-1.svg").on_click(cx.listener(move |_, _, _, cx| {
                let v = (volume - 0.1).max(0.0);
                VOLUME.with(|x| x.set(v));
                core::player::control("volume", v);
                cx.notify();
            })))
            .child(div().w(px(42.)).flex_none().text_xs().text_center().text_color(rgb(color::text())).child(format!("{}%", (volume * 100.0).round())))
            .child(btn("player-louder", "icons/volume-2.svg").on_click(cx.listener(move |_, _, _, cx| {
                let v = (volume + 0.1).min(2.0);
                VOLUME.with(|x| x.set(v));
                core::player::control("volume", v);
                cx.notify();
            })))
            // On the whole screen (the video process's own window; Esc or a double click back,
            // Space pauses, Left/Right 5 s). Only with a picture.
            .when(v.has_video, |d| d.child(btn("player-fullscreen", "icons/maximize.svg").on_click(|_, _, _| core::player::control("fullscreen", 0.0))))
            .child(btn("player-close", "icons/close.svg").on_click(cx.listener(|s, _, _, cx| s.close_player(cx))));
        let status = if let Some(e) = &v.error {
            Some(tf("player.failed", &[("e", e)]))
        } else if v.starting {
            Some(t("player.starting"))
        } else {
            None
        };
        Some(
            div()
                .id("player")
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x000000c8))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .on_mouse_down(MouseButton::Left, cx.listener(|s, _, _, cx| s.close_player(cx)))
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .p_4()
                        .rounded_lg()
                        .bg(rgb(color::main()))
                        .child(div().w(px(w)).truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(chat::files::safe_name(&v.name)))
                        .children(picture)
                        .when_some(status, |d, s| d.child(div().w(px(w)).text_xs().text_color(rgb(color::muted())).child(s)))
                        .child(controls),
                )
                .into_any_element(),
        )
    }
}
