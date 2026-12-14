//! The "longer delay" mode for watched streams (0.5, the user's ask 2026-12-08): the reserve
//! against a network that holds a stream back goes up to 1 s and remembers holds for 30 min
//! (`media::playout::set_high_latency`). On in Settings for good, or for this session from a
//! bar that offers it once when the pictures watched stall often.

use crate::i18n::t;
use crate::{color, set_setting, settings, Shell};
use gpui_kit::component::Sizable as _;
use gpui_kit::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// On for this session only (the bar's button).
static SESSION: AtomicBool = AtomicBool::new(false);
/// The bar was shown already this session (it never comes back).
static OFFERED: AtomicBool = AtomicBool::new(false);
/// Presses of L seen in the watched pictures (the offer taken from the video, fullscreen too).
static KEYS_SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Noticeable stalls (100 ms or more past the reserve) within `WINDOW` that bring the offer.
/// A first guess (the user's day of a friend's stream: 10 such in 3 hours with the old reserve,
/// 2 with the new one), to be set from more logs.
const STALLS: usize = 3;
const WINDOW: Duration = Duration::from_secs(600);

pub(crate) fn saved() -> bool {
    settings().get("watch.highLatency").and_then(|v| v.as_bool()).unwrap_or(false)
}

pub(crate) fn on() -> bool {
    saved() || SESSION.load(Ordering::SeqCst)
}

/// Tells the media side (at start and after each change).
pub(crate) fn apply() {
    media::playout::set_high_latency(on());
}

pub(crate) fn set_saved(v: bool) {
    set_setting("watch.highLatency", serde_json::Value::Bool(v));
    apply();
}

/// Tests only: STREAMER_APP_TEST_STALLS=<n> counts n noticeable stalls more than were seen.
fn stalls() -> usize {
    let extra = std::env::var("STREAMER_APP_TEST_STALLS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    media::viewer::big_stalls(WINDOW) + extra
}

impl Shell {
    /// Each tick: the offer, once a session, while watching and the mode is off.
    pub(crate) fn delay_offer_tick(&mut self, cx: &mut Context<Self>) {
        // L in a watched picture takes the offer while it is up (over the video, fullscreen
        // too: the bar of the main window is out of sight there).
        let keys: u64 = backseat_core::video_input(&self.core).iter().map(|i| i.offer_keys).sum();
        let before = KEYS_SEEN.swap(keys, Ordering::SeqCst);
        if self.delay_offer && keys > before {
            eprintln!("delay: the offer taken with L in the video");
            self.accept_delay_offer(cx);
            return;
        }
        if self.delay_offer || on() || OFFERED.load(Ordering::SeqCst) || self.snap.watches.is_empty() {
            return;
        }
        let n = stalls();
        if n >= STALLS {
            OFFERED.store(true, Ordering::SeqCst);
            self.delay_offer = true;
            eprintln!("delay: the pictures watched stalled {n} times in 10 min: the longer delay offered");
            // Tests only: STREAMER_APP_TEST_DELAY_OFFER=accept presses its button.
            if std::env::var("STREAMER_APP_TEST_DELAY_OFFER").as_deref() == Ok("accept") {
                self.accept_delay_offer(cx);
            }
            cx.notify();
        }
    }

    /// The offer as said over each watched picture while it is up (else None).
    pub(crate) fn delay_offer_notice(&self) -> Option<String> {
        self.delay_offer.then(|| t("delay.offer_video").to_string())
    }

    fn accept_delay_offer(&mut self, cx: &mut Context<Self>) {
        SESSION.store(true, Ordering::SeqCst);
        apply();
        self.delay_offer = false;
        eprintln!("delay: the longer delay on for this session");
        cx.notify();
    }

    /// Across the top, under the update's: the offer.
    pub(crate) fn delay_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use gpui_kit::component::button::Button;
        if !self.delay_offer {
            return None;
        }
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .h(px(36.))
                .text_color(rgb(color::bright()))
                .bg(rgb(0x6b4f2f))
                .child(div().flex_1().min_w_0().truncate().child(t("delay.offer")))
                .child(Button::new("delay-accept").cursor_pointer().small().label(t("delay.accept")).on_click(cx.listener(|s, _, _, cx| s.accept_delay_offer(cx))))
                .child(
                    div()
                        .id("delay-hide")
                        .cursor_pointer()
                        .px_1()
                        .text_color(rgb(0xf5e6d7))
                        .hover(|d| d.text_color(rgb(0xffffff)))
                        .child("✕")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.delay_offer = false;
                            eprintln!("delay: the offer closed");
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}
