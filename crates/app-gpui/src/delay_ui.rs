//! The "longer delay" mode for watched streams (0.5, the user's ask 2026-12-08): the reserve
//! against a network that holds a stream back goes up to 1 s and remembers holds for 30 min
//! (`media::playout::set_high_latency`). On in Settings for good, or for this session from a
//! bar that offers it while the pictures watched stall often.

use crate::i18n::t;
use crate::{color, set_setting, settings, Shell};
use gpui_kit::component::Sizable as _;
use gpui_kit::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// On for this session only (the bar's button).
static SESSION: AtomicBool = AtomicBool::new(false);
/// Presses of L seen in the watched pictures (the offer taken from the video, fullscreen too).
static KEYS_SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Noticeable stalls (100 ms or more past the reserve) within `WINDOW` that bring the offer.
/// A first guess (the user's day of a friend's stream: 10 such in 3 hours with the old reserve,
/// 2 with the new one), to be set from more logs.
const STALLS: usize = 3;
const WINDOW: Duration = Duration::from_secs(600);
/// With no stall for this long the offer goes by itself.
const QUIET: Duration = Duration::from_secs(60);

/// The bar with the offer: up while the streams watched stall, gone by itself once they do not
/// (`QUIET`), or once those that did are not watched any more: closed, ended or started again.
/// Gone so, it comes back only after as many new stalls. Closed by the user, not in this session.
#[derive(Default)]
pub(crate) struct Offer {
    /// Up: the first of the stalls that brought it.
    up: Option<Instant>,
    /// It went by itself then: what stalled before does not count.
    gone: Option<Instant>,
    closed: bool,
}

impl Offer {
    pub(crate) fn is_up(&self) -> bool {
        self.up.is_some()
    }

    /// By the noticeable stalls of the streams watched now. `may_come`: a new offer may.
    fn look(&mut self, now: Instant, stalls: &[Instant], may_come: bool) {
        let ago = |t: &Instant| now.saturating_duration_since(*t);
        // Up, it keeps counting from where it began: the oldest leaving `WINDOW` do not end it.
        let counts = |t: &&Instant| match self.up {
            Some(since) => **t >= since,
            None => ago(t) <= WINDOW && self.gone.is_none_or(|g| **t > g),
        };
        let counted: Vec<Instant> = stalls.iter().filter(counts).copied().collect();
        let often = counted.len() >= STALLS && counted.iter().any(|t| ago(t) < QUIET);
        if self.is_up() && !often {
            (self.up, self.gone) = (None, Some(now));
        } else if !self.is_up() && often && may_come && !self.closed {
            self.up = counted.into_iter().min();
        }
    }

    /// Answered: with ✕, or taken.
    fn close(&mut self) {
        (self.up, self.closed) = (None, true);
    }
}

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

/// Tests only: STREAMER_APP_TEST_STALLS=<n> counts n noticeable stalls more, once, on the first
/// stream watched.
fn test_stalls(core: &backseat_core::App) {
    static LEFT: std::sync::LazyLock<AtomicUsize> = std::sync::LazyLock::new(|| AtomicUsize::new(std::env::var("STREAMER_APP_TEST_STALLS").ok().and_then(|v| v.parse().ok()).unwrap_or(0)));
    let n = LEFT.swap(0, Ordering::SeqCst);
    if n > 0 {
        backseat_core::test_stalls(core, n);
    }
}

impl Shell {
    /// Each tick: the offer comes and goes (`Offer`).
    pub(crate) fn delay_offer_tick(&mut self, cx: &mut Context<Self>) {
        // L in a watched picture takes the offer while it is up (over the video, fullscreen
        // too: the bar of the main window is out of sight there).
        let keys: u64 = backseat_core::video_input(&self.core).iter().map(|i| i.offer_keys).sum();
        let before = KEYS_SEEN.swap(keys, Ordering::SeqCst);
        if self.delay_offer.is_up() && keys > before {
            eprintln!("delay: the offer taken with L in the video");
            self.accept_delay_offer(cx);
            return;
        }
        let watching = !self.snap.watches.is_empty();
        if watching {
            test_stalls(&self.core);
        }
        let was = self.delay_offer.is_up();
        self.delay_offer.look(Instant::now(), &backseat_core::stream_stalls(&self.core), watching && !on());
        match (was, self.delay_offer.is_up()) {
            (false, true) => {
                eprintln!("delay: the pictures watched stall often: the longer delay offered");
                // Tests only: STREAMER_APP_TEST_DELAY_OFFER=accept presses its button.
                if std::env::var("STREAMER_APP_TEST_DELAY_OFFER").as_deref() == Ok("accept") {
                    self.accept_delay_offer(cx);
                }
                cx.notify();
            }
            (true, false) => {
                eprintln!("delay: no stalls in the streams watched any more: the offer goes");
                cx.notify();
            }
            _ => {}
        }
    }

    /// The offer as said over each watched picture while it is up (else None).
    pub(crate) fn delay_offer_notice(&self) -> Option<String> {
        self.delay_offer.is_up().then(|| t("delay.offer_video").to_string())
    }

    fn accept_delay_offer(&mut self, cx: &mut Context<Self>) {
        SESSION.store(true, Ordering::SeqCst);
        apply();
        self.delay_offer.close();
        eprintln!("delay: the longer delay on for this session");
        cx.notify();
    }

    /// Across the top, under the update's: the offer.
    pub(crate) fn delay_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use gpui_kit::component::button::Button;
        if !self.delay_offer.is_up() {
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
                            s.delay_offer.close();
                            eprintln!("delay: the offer closed");
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    // By name: with GPUI's own, its `test` is taken for the plain one.
    use super::{Duration, Instant, Offer, WINDOW};

    fn at(secs: u64) -> Instant {
        static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(|| Instant::now() + WINDOW * 2);
        *START + Duration::from_secs(secs)
    }

    /// The offer brought by three stalls, the last at 60 s.
    fn up() -> (Offer, Vec<Instant>) {
        let (mut o, stalls) = (Offer::default(), vec![at(0), at(30), at(60)]);
        o.look(at(59), &stalls[..2], true);
        assert!(!o.is_up(), "two are not often");
        o.look(at(61), &stalls, true);
        assert!(o.is_up());
        (o, stalls)
    }

    #[test]
    fn a_minute_without_stalls_ends_the_offer() {
        let (mut o, mut stalls) = up();
        o.look(at(119), &stalls, true);
        assert!(o.is_up());
        stalls.push(at(119));
        o.look(at(178), &stalls, true);
        assert!(o.is_up(), "a stall more keeps it a minute more");
        o.look(at(179), &stalls, true);
        assert!(!o.is_up());
    }

    #[test]
    fn a_stream_not_watched_any_more_ends_the_offer() {
        // Closed, ended by the streamer, or started again (a new watch, with no stalls yet).
        let (mut o, _) = up();
        o.look(at(62), &[], true);
        assert!(!o.is_up());
        // Another one is still watched, which stalled once.
        let (mut o, _) = up();
        o.look(at(62), &[at(61)], true);
        assert!(!o.is_up());
    }

    #[test]
    fn it_comes_back_after_new_stalls_only() {
        let (mut o, mut stalls) = up();
        o.look(at(120), &stalls, true);
        assert!(!o.is_up());
        stalls.extend([at(130), at(140)]);
        o.look(at(141), &stalls, true);
        assert!(!o.is_up(), "those before it went do not count");
        stalls.push(at(150));
        o.look(at(151), &stalls, true);
        assert!(o.is_up());
    }

    #[test]
    fn closed_by_the_user_it_stays_away() {
        let (mut o, mut stalls) = up();
        o.close();
        assert!(!o.is_up());
        stalls.extend([at(70), at(80), at(90)]);
        o.look(at(91), &stalls, true);
        assert!(!o.is_up());
    }

    #[test]
    fn stalls_leaving_the_ten_minutes_do_not_end_it() {
        let (mut o, stalls) = (Offer::default(), vec![at(0), at(570), at(595)]);
        o.look(at(596), &stalls, true);
        assert!(o.is_up());
        o.look(at(610), &stalls, true);
        assert!(o.is_up(), "the last stall was 15 s ago");
    }

    #[test]
    fn old_stalls_bring_no_offer() {
        // Seen in a room in the background, which is opened minutes later.
        let mut o = Offer::default();
        o.look(at(200), &[at(0), at(30), at(60)], true);
        assert!(!o.is_up());
        o.look(at(61), &[at(0), at(30), at(60)], false);
        assert!(!o.is_up(), "nothing watched in the open room, or the longer delay is on already");
    }
}
