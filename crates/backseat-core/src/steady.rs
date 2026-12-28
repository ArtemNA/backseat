//! "My connection" without jitter: the numbers it shows and the warnings it gives follow the
//! last `WINDOW`, not the latest reading. One reading says little: what waits before the mixer
//! alone swings between 80 and 220 ms on a connection that is well, and a warning that goes by
//! each reading comes and goes all the time.

use crate::MyLink;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// What the numbers and the warnings look back on.
const WINDOW: Duration = Duration::from_secs(20);
/// Readings over less than this turn no warning on.
const ENOUGH: Duration = Duration::from_secs(8);

/// A warning comes on at `on` and goes off only under `off`.
#[derive(Clone, Copy)]
struct Limits {
    on: f64,
    off: f64,
}

/// Mouth to ear (ms). From about 400 ms two people start to talk over each other.
const VOICE: Limits = Limits { on: 400.0, off: 330.0 };
/// What waits before our mixer (ms). Up to 150 ms is an ordinary cushion (`Drain::HIGH_MS` in
/// `media::voice`); more stays there only for a network that keeps holding the sound back.
const HELD: Limits = Limits { on: 180.0, off: 130.0 };
/// A watched stream's lost packets (%).
const LOSS: Limits = Limits { on: 2.0, off: 1.0 };

/// One number's readings of the last `WINDOW`, and whether its warning is on.
#[derive(Default)]
struct Reading {
    seen: VecDeque<(Instant, f64)>,
    warns: bool,
}

impl Reading {
    /// Takes a reading (None: not known now) and gives the middle one of the window. The
    /// middle, not the mean: one odd reading does not move it.
    fn add(&mut self, now: Instant, v: Option<f64>, limits: Limits) -> Option<f64> {
        self.seen.extend(v.map(|v| (now, v)));
        while self.seen.front().is_some_and(|(t, _)| now.duration_since(*t) > WINDOW) {
            self.seen.pop_front();
        }
        let mut all: Vec<f64> = self.seen.iter().map(|s| s.1).collect();
        all.sort_unstable_by(f64::total_cmp);
        let middle = all.get(all.len() / 2).copied();
        let enough = self.seen.front().is_some_and(|(t, _)| now.duration_since(*t) >= ENOUGH);
        self.warns = match middle {
            Some(m) if self.warns => m >= limits.off,
            Some(m) => enough && m >= limits.on,
            None => false,
        };
        middle
    }
}

/// The readings behind "My connection", kept from one look to the next.
#[derive(Default)]
pub struct Steady {
    /// By person: their voice's way to us, and what of it waits before our mixer.
    peers: HashMap<u64, (Reading, Reading)>,
    /// By streamer: the packets their stream loses.
    loss: HashMap<u64, Reading>,
}

impl Steady {
    /// Puts the steady numbers and warnings into `l`, just read, with `watches` the loss of each
    /// watched stream (streamer, %).
    pub(crate) fn settle(&mut self, l: &mut MyLink, watches: impl Iterator<Item = (u64, f64)>, now: Instant) {
        self.peers.retain(|id, _| l.peers.iter().any(|p| p.id == *id));
        for p in &mut l.peers {
            let (voice, held) = self.peers.entry(p.id).or_default();
            p.voice_ms = voice.add(now, p.voice_ms, VOICE);
            p.late = voice.warns;
            held.add(now, Some(p.held_ms), HELD);
            p.held = held.warns;
        }
        let watches: Vec<_> = watches.collect();
        self.loss.retain(|id, _| watches.iter().any(|w| w.0 == *id));
        for (id, pct) in watches {
            self.loss.entry(id).or_default().add(now, Some(pct), LOSS);
        }
        l.losing = self.loss.values().any(|r| r.warns);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LinkPeer;

    /// A reading a second of (voice, held, loss): what was shown after each.
    fn shown(readings: impl IntoIterator<Item = (Option<f64>, f64, f64)>) -> Vec<MyLink> {
        let (mut s, t) = (Steady::default(), Instant::now());
        let one = |(i, (voice_ms, held_ms, loss)): (usize, (Option<f64>, f64, f64))| {
            let peer = LinkPeer { id: 7, name: "Ann".into(), voice_ms, held_ms, path: "punched", late: false, held: false };
            let mut l = MyLink { peers: vec![peer], ..Default::default() };
            s.settle(&mut l, [(9, loss)].into_iter(), t + Duration::from_secs(i as u64));
            l
        };
        readings.into_iter().enumerate().map(one).collect()
    }

    /// How many times `what` changed.
    fn changes(all: &[MyLink], what: impl Fn(&MyLink) -> bool) -> usize {
        all.windows(2).filter(|w| what(&w[0]) != what(&w[1])).count()
    }

    fn warned(l: &MyLink) -> bool {
        l.peers[0].late || l.peers[0].held || l.losing || !l.good(&[])
    }

    #[test]
    fn a_voice_that_swings_by_a_tenth_warns_of_nothing() {
        let all = shown((0..300).map(|i| {
            let swing = [0.0, 100.0, 30.0, 70.0, 10.0][i / 2 % 5];
            (Some(250.0 + swing), 60.0 + swing, if i % 7 == 0 { 3.0 } else { 0.0 })
        }));
        assert!(!all.iter().any(warned));
        // Nor does the number jump, once it has a few readings.
        let ms: Vec<f64> = all[20..].iter().map(|l| l.peers[0].voice_ms.unwrap()).collect();
        let (low, high) = ms.iter().fold((f64::MAX, 0.0f64), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(high - low <= 30.0, "{low}..{high}");
    }

    #[test]
    fn a_swing_over_a_limit_does_not_blink() {
        let all = shown((0..300).map(|i| {
            let up = i / 2 % 2 == 0;
            (Some(if up { 440.0 } else { 350.0 }), if up { 210.0 } else { 140.0 }, if up { 2.5 } else { 1.5 })
        }));
        assert!(changes(&all, |l| l.peers[0].late) <= 1);
        assert!(changes(&all, |l| l.peers[0].held) <= 1);
        assert!(changes(&all, |l| l.losing) <= 1);
    }

    #[test]
    fn a_real_delay_is_told_and_its_end_too() {
        let bad = std::iter::repeat_n((Some(600.0), 300.0, 5.0), 30);
        let well = std::iter::repeat_n((Some(200.0), 50.0, 0.0), 30);
        let all = shown(well.clone().chain(bad).chain(well));
        for what in [|l: &MyLink| l.peers[0].late, |l: &MyLink| l.peers[0].held, |l: &MyLink| l.losing, |l: &MyLink| !l.good(&[])] {
            assert_eq!(changes(&all, what), 2);
            assert!(!what(&all[29]) && what(&all[45]) && !what(&all[75]));
        }
        assert_eq!(all[45].peers[0].voice_ms, Some(600.0));
    }

    #[test]
    fn the_first_readings_are_shown_but_warn_of_nothing() {
        let all = shown(std::iter::repeat_n((Some(900.0), 400.0, 9.0), 20));
        assert_eq!(all[0].peers[0].voice_ms, Some(900.0));
        assert!(!warned(&all[5]) && warned(&all[8]));
    }

    #[test]
    fn a_voice_not_known_for_a_moment_keeps_its_number() {
        let all = shown((0..60).map(|i| (Some(200.0).filter(|_| i < 10 || (15..20).contains(&i)), 0.0, 0.0)));
        assert_eq!(all[12].peers[0].voice_ms, Some(200.0));
        assert_eq!(all[59].peers[0].voice_ms, None);
    }
}
