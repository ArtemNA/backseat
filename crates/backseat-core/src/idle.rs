//! "Idle" (stepped away from the computer), as Discord shows it: a moon on the avatar.
//!
//! Nothing pressed on the keyboard, the mouse or a gamepad anywhere in Windows for 10
//! minutes; 30 while watching a stream (one sits still through it, but hardly that long).
//! Speaking in voice counts as being here. A locked screen is idle at once. The time runs
//! from the last sign of the person, so a stream that ends after 25 quiet minutes leaves
//! them idle right away. Only how long ago the input was is read (`GetLastInputInfo`): no
//! keys, no hooks, nothing a game's anti-cheat minds.

use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

pub const AFTER: Duration = Duration::from_secs(10 * 60);
pub const AFTER_WATCHING: Duration = Duration::from_secs(30 * 60);

/// What the polling thread saw last.
#[derive(Clone, Copy, Debug)]
struct Seen {
    /// The last key, mouse move or gamepad press.
    input: Instant,
    locked: bool,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
static SPOKE: Mutex<Option<Instant>> = Mutex::new(None);

/// How long the person is away, None while here. `quiet`: since their last sign.
pub fn decide(quiet: Duration, watching: bool, locked: bool) -> Option<Duration> {
    // STREAMER_DEBUG_IDLE_ONE_LIMIT: watching changes nothing (the spoiled variant).
    let watching = watching && std::env::var_os("STREAMER_DEBUG_IDLE_ONE_LIMIT").is_none();
    (locked || quiet >= if watching { AFTER_WATCHING } else { AFTER }).then_some(quiet)
}

/// The person has Backseat in front of them: its window is the one in front and they did
/// something in the last 2 minutes. Their phone stays quiet then (`chat::push`).
pub fn at_hand() -> bool {
    let seen = *SEEN.lock().unwrap();
    // Not known yet: they just started it.
    seen.is_none_or(|s| in_hand(s.input.elapsed(), s.locked, media::platform::in_front()))
}

fn in_hand(quiet: Duration, locked: bool, in_front: bool) -> bool {
    in_front && !locked && quiet < Duration::from_secs(2 * 60)
}

/// The settings' `"idle_status"`: whether the others see that we are away (on unless set off).
pub fn status_on(settings: &serde_json::Map<String, serde_json::Value>) -> bool {
    settings.get("idle_status").and_then(|v| v.as_bool()).unwrap_or(true)
}

/// How long we are away, None while here. Called with every snapshot: only reads what the
/// thread saw (asking for the lock and the gamepads may take milliseconds).
pub fn now(watching: bool, speaking: bool) -> Option<Duration> {
    static START: Once = Once::new();
    START.call_once(|| {
        let _ = std::thread::Builder::new().name("idle".into()).spawn(poll);
    });
    let at = Instant::now();
    let spoke = {
        let mut s = SPOKE.lock().unwrap();
        if speaking {
            *s = Some(at);
        }
        *s
    };
    let seen = (*SEEN.lock().unwrap())?;
    let last = spoke.map_or(seen.input, |s| s.max(seen.input));
    decide(at.saturating_duration_since(last), watching, seen.locked)
}

fn poll() {
    // STREAMER_DEBUG_IDLE_FILE: "<seconds since the last input> [locked]" read from this file
    // instead of Windows (tests: the machine's own input is the user's).
    let file = std::env::var_os("STREAMER_DEBUG_IDLE_FILE");
    let mut pad: Option<Instant> = None;
    loop {
        let at = Instant::now();
        let (since, locked) = match &file {
            Some(f) => {
                let text = std::fs::read_to_string(f).unwrap_or_default();
                let mut w = text.split_whitespace();
                (w.next().and_then(|s| s.parse().ok()).map(Duration::from_secs).unwrap_or_default(), w.next() == Some("locked"))
            }
            None => {
                if media::platform::gamepad_in_use() {
                    pad = Some(at);
                }
                (media::platform::since_input(), media::platform::screen_locked())
            }
        };
        // The computer may be up for less than that (a test's number): now, then.
        let input = at.checked_sub(since).unwrap_or(at);
        *SEEN.lock().unwrap() = Some(Seen { input: pad.map_or(input, |p| p.max(input)), locked });
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60;
    fn away(quiet_secs: u64, watching: bool, locked: bool) -> bool {
        decide(Duration::from_secs(quiet_secs), watching, locked).is_some()
    }

    #[test]
    fn ten_minutes_or_thirty_watching() {
        assert!(!away(10 * MIN - 1, false, false));
        assert!(away(10 * MIN, false, false));
        assert!(!away(30 * MIN - 1, true, false));
        assert!(away(30 * MIN, true, false));
    }

    #[test]
    fn locked_at_once() {
        assert!(away(0, false, true));
        assert!(away(0, true, true));
    }

    #[test]
    fn the_phone_is_quiet_only_while_the_window_is_used() {
        assert!(in_hand(Duration::from_secs(119), false, true));
        assert!(!in_hand(Duration::from_secs(120), false, true));
        assert!(!in_hand(Duration::ZERO, true, true));
        assert!(!in_hand(Duration::ZERO, false, false), "minimized, or a game over it");
    }

    #[test]
    fn on_unless_set_off() {
        let mut s = serde_json::Map::new();
        assert!(status_on(&s));
        s.insert("idle_status".into(), false.into());
        assert!(!status_on(&s));
    }
}
