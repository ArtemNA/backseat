//! "My connection": a line under our name (all well, or delays), and on its click a menu of
//! everyone in voice with us (how late their voice comes, which way), what we send and get,
//! and the room server's round trip. Read in the tick (`Shell::refresh_link`), not in a draw.

use crate::i18n::{t, tf};
use crate::{color, Shell};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// How often the tick reads it.
const EVERY: std::time::Duration = std::time::Duration::from_secs(1);

impl Shell {
    /// Each tick, at most once a second: what the line and the menu show.
    pub fn refresh_link(&mut self) {
        if self.link_at.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.link_at = Some(std::time::Instant::now());
        self.my_link = core::my_link(&self.core, &self.snap.watches);
        // Tests: what the menu would show, every 5 s.
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 5 == 0 {
                let l = &self.my_link;
                let peers: Vec<String> = l.peers.iter().map(|p| format!("{}:{}:{}", p.name, p.voice_ms.map(|v| format!("{v:.0}")).unwrap_or("?".into()), p.path)).collect();
                eprintln!("link: good {} peers [{}] up {:?} down {:.1} server {:?}", l.good(&self.snap.watches), peers.join(" "), l.up_mbit, l.down_mbit, l.server_ms);
            }
        }
    }

    /// The line under our name: all well (green) or delays (amber); a click opens the menu.
    pub fn link_line(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let good = self.my_link.good(&self.snap.watches);
        div()
            .id("my-link")
            .truncate()
            .text_xs()
            .cursor_pointer()
            .text_color(rgb(if good { color::green() } else { 0xf0b232 }))
            .hover(|d| d.underline())
            .child(format!("● {}", t(if good { "link.good" } else { "link.delays" })))
            .on_mouse_down(MouseButton::Left, cx.listener(|s, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                s.link_menu = if s.link_menu.is_some() { None } else { Some(e.position) };
                s.link_at = None;
                s.refresh_link();
                cx.notify();
            }))
    }

    pub fn render_link_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.link_menu?;
        let l = &self.my_link;
        let ms = |v: f64| format!("{:.2} {}", v / 1000.0, t("unit.s"));
        let small = |s: SharedString| div().text_xs().text_color(rgb(color::muted())).child(s);
        let head = div().flex().gap_2().pb_1().border_b_1().border_color(rgb(color::line())).child(small(t("link.who")).flex_1()).child(small(t("link.voice_in")).w(px(72.))).child(small(t("link.path")).w(px(110.)));
        let rows: Vec<AnyElement> = l
            .peers
            .iter()
            .map(|p| {
                let way = match p.path {
                    "punched" => t("link.punched"),
                    "relayed" => t("link.relayed"),
                    "connecting" => t("link.connecting"),
                    "punching" => t("link.punching"),
                    _ => t("link.direct"),
                };
                let late = p.voice_ms.is_some_and(|v| v >= 300.0);
                div()
                    .flex()
                    .gap_2()
                    .text_sm()
                    .child(div().flex_1().min_w_0().truncate().text_color(rgb(color::bright())).child(p.name.clone()))
                    .child(div().w(px(72.)).text_color(rgb(if late { 0xf0b232 } else { color::text() })).child(p.voice_ms.map(ms).unwrap_or_else(|| "…".into())))
                    .child(div().w(px(110.)).truncate().text_color(rgb(color::text())).child(way))
                    .into_any_element()
            })
            .collect();
        // Someone whose sound waits before our mixer: their network holds it back.
        let hints: Vec<AnyElement> = l.peers.iter().filter(|p| p.held_ms >= 80.0).map(|p| div().text_xs().text_color(rgb(0xf0d48a)).child(tf("link.held", &[("name", &p.name)])).into_any_element()).collect();
        let row = |label: SharedString, value: String| div().flex().justify_between().gap_2().text_sm().child(div().text_color(rgb(color::muted())).child(label)).child(div().text_color(rgb(color::text())).child(value));
        let mbit = t("unit.mbit");
        let bottom = (window.viewport_size().height - at.y + px(8.)).max(px(0.));
        let menu = div()
            .id("link-menu")
            .absolute()
            .left(at.x)
            .bottom(bottom)
            .w(px(320.))
            .p_3()
            .gap_2()
            .rounded_lg()
            .bg(rgb(color::popup()))
            .border_1()
            .border_color(rgb(color::line()))
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(t("link.title")))
            .when(rows.is_empty(), |d| d.child(div().text_xs().text_color(rgb(color::muted())).child(t("link.no_voice"))))
            .when(!rows.is_empty(), |d| d.child(head).children(rows))
            .children(hints)
            .child(div().h(px(1.)).bg(rgb(color::line())))
            .when_some(l.up_mbit, |d, up| d.child(row(t("link.sending"), format!("{up:.1} {mbit}"))))
            .child(row(t("link.getting"), format!("{:.1} {mbit}", l.down_mbit)))
            .when_some(l.server_ms, |d, v| d.child(row(t("link.server"), tf("link.server_ms", &[("ms", &v)]).to_string())));
        Some(
            div()
                .id("link-menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|s, _, _, cx| {
                    s.link_menu = None;
                    cx.notify();
                }))
                .child(menu)
                .into_any_element(),
        )
    }
}

use backseat_core as core;
