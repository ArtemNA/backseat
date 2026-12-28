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

/// The person is at the computer, whatever window they use: a key, the mouse, a gamepad or their
/// voice in the last 2 minutes, and the screen is not locked. Their phone stays quiet then
/// (`chat::push`): the computer itself tells them of a message.
pub fn at_hand() -> bool {
    let (seen, spoke) = (*SEEN.lock().unwrap(), *SPOKE.lock().unwrap());
    at_computer(seen, spoke, Instant::now())
}

/// They are at the computer with Backseat's window in front: they see what is in it. Speaking is
/// no sign of that.
pub fn at_window() -> bool {
    let seen = *SEEN.lock().unwrap();
    at_computer(seen, None, Instant::now()) && media::platform::in_front()
}

/// `at`: now.
fn at_computer(seen: Option<Seen>, spoke: Option<Instant>, at: Instant) -> bool {
    // Not known yet: they just started it.
    seen.is_none_or(|s| !s.locked && at.saturating_duration_since(last_sign(s.input, spoke)) < Duration::from_secs(2 * 60))
}

fn last_sign(input: Instant, spoke: Option<Instant>) -> Instant {
    spoke.map_or(input, |s| s.max(input))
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
    let last = last_sign(seen.input, spoke);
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

    /// Whatever window is in front: a test has none.
    #[test]
    fn the_phone_is_quiet_while_the_computer_is_used() {
        let start = Instant::now();
        let after = |secs| start + Duration::from_secs(secs);
        let seen = |locked| Some(Seen { input: start, locked });
        assert!(at_computer(None, None, start), "just started");
        assert!(at_computer(seen(false), None, after(119)));
        assert!(!at_computer(seen(false), None, after(120)));
        assert!(!at_computer(seen(true), Some(start), start), "locked");
        assert!(at_computer(seen(false), Some(after(200)), after(319)), "talking with the hands off");
        assert!(!at_computer(seen(false), Some(after(200)), after(320)));
    }

    #[test]
    fn on_unless_set_off() {
        let mut s = serde_json::Map::new();
        assert!(status_on(&s));
        s.insert("idle_status".into(), false.into());
        assert!(!status_on(&s));
    }
}
