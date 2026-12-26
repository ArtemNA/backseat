//! A watched stream's sound on its way to the speakers, after the network: it waits in a queue
//! that the speakers empty at their own pace, is stamped as it leaves, each piece right after
//! the last (so the speakers see one even run of sound, whatever the network did to the
//! timestamps; after running dry, from now), and the wait is kept
//! small: when it stays over its target for a while (a network hold released at once, the
//! sender's clock running fast) or grows past `HIGH_MS`, the surplus is played out a little
//! faster (5-10 %, the pitch kept: `shorten`); only over `HARD_MS` (a long drop's backlog) is it
//! cut, in one go, joined over 5 ms, not to click.
//!
//! Why: with the stream's own timestamps, each hold on the way (a Wi-Fi link retransmitting,
//! 80-310 ms) reset the jitter buffer, which then pulled the time back in small steps over the
//! next second; the speakers took those as overlaps, and a resampler in front of them (speakers
//! not at 48 kHz) as ~31 ms breaks, each one a cut: 4-8 cuts in half a second, the "wheeze".
//! Here a hold is one gap (the queue runs dry) and at most one cut later. Never one 10 ms piece
//! at a time while the wait is high: that is the wheeze again (KNOWLEDGE/av-glitches.md).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gst::prelude::*;

/// The wait kept in hand: what is left after a cut. Over `HIGH_MS` (a backlog after a hold or a
/// drop), straight down to it. And when the wait never got under `TARGET_MS + SLACK_MS` for a
/// whole `WINDOW` (the pile after a hold, a sender's clock running fast), the surplus goes too:
/// a clean link keeps about `TARGET_MS`, not whatever piled up once.
pub const TARGET_MS: u64 = 20;
pub const HIGH_MS: u64 = 200;
/// Small: the surplus goes by playing a little faster, which is not heard.
const SLACK_MS: u64 = 5;
const WINDOW: std::time::Duration = std::time::Duration::from_secs(5);
/// The start's first window (see `Policy::cut`).
const START_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);
const START_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);
/// Over this (a backlog after a long drop) the surplus is cut at once; under it, it is played a
/// little faster instead (`shorten`), with nothing cut out.
pub const HARD_MS: u64 = 600;
/// Run dry by more than this (now past where the last piece ended): the next piece starts at
/// now, not right after the last one.
const RESTART_MS: u64 = 20;
/// How far ahead of its time a piece may go to the speakers (they need a little in hand).
pub const LEAD_MS: u64 = 10;
/// The queue's name in the viewer's pipeline.
const NAME: &str = "swait";

/// The wait in hand grows up to this for a network that holds sound back often (a Wi-Fi
/// upload: holds of 45-230 ms several times a minute, 2026-12-01, a crackle at each), and
/// comes back to `TARGET_MS` once such holds stop for `RESERVE_WINDOW`. 400 ms since
/// 2026-12-05 (the user's call; was 200): a friend's Wi-Fi held the stream 100-310 ms 40-80
/// times in 10 minutes, and each hold over 200 ms froze the picture and then jumped.
pub const RESERVE_CAP_MS: u64 = 400;
/// The cap in the "longer delay" mode (0.5, the user's ask 2026-12-08: up to 1000 ms).
pub const RESERVE_CAP_HIGH_MS: u64 = 1000;

static HIGH_LATENCY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The "longer delay" mode for watched streams: the reserve goes up to `RESERVE_CAP_HIGH_MS`
/// and remembers holds for `RESERVE_WINDOW_HIGH`. Takes effect at once, on the streams watched.
pub fn set_high_latency(on: bool) {
    if HIGH_LATENCY.swap(on, std::sync::atomic::Ordering::SeqCst) != on {
        eprintln!("viewer: longer delay for streams {}", if on { "on (reserve up to 1000 ms, holds remembered 30 min)" } else { "off" });
    }
}

pub fn high_latency() -> bool {
    HIGH_LATENCY.load(std::sync::atomic::Ordering::SeqCst)
}

/// `RESERVE_CAP_MS` (`RESERVE_CAP_HIGH_MS` in the longer delay mode).
pub(crate) fn reserve_cap() -> u64 {
    if high_latency() { RESERVE_CAP_HIGH_MS } else { RESERVE_CAP_MS }
}

/// Over this the surplus is cut, not played faster: `HARD_MS`, or more with a higher cap (a
/// reserve kept at 1000 ms must not be cut just for being over 600).
fn hard_ms() -> u64 {
    HARD_MS.max(reserve_cap() + 200)
}

/// Sound that stopped coming for longer than this was held on the way (pieces are 10-20 ms).
const HOLD_MS: u64 = 40;
/// Kept over the longest hold seen (`Reserve::target`): the queue runs that much under the wait
/// kept between holds.
const RESERVE_MARGIN_MS: u64 = 40;
/// Under the wait kept by more than this, the sound plays slower to fill it (see `lengthen`).
const SLOWER_UNDER_MS: u64 = 20;
/// Sound that stopped for longer than this was not held but lost (see `Reserve::note_gap`).
const OUTAGE_MS: u64 = 1000;
/// How long a hold is remembered: 10 minutes since 2026-12-09 (was 2; the user's day of a
/// friend's stream: noticeable stalls 10 -> 2 for ~75 ms more delay on that bad link, none on a
/// clean one), 30 in the longer delay mode.
const RESERVE_WINDOW: Duration = Duration::from_secs(600);
const RESERVE_WINDOW_HIGH: Duration = Duration::from_secs(1800);

/// `RESERVE_WINDOW` (`RESERVE_WINDOW_HIGH` in the longer delay mode); tests:
/// STREAMER_DEBUG_STREAM_RESERVE_WINDOW_SECS, another (120: as before).
fn reserve_window() -> Duration {
    static W: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    W.get_or_init(|| std::env::var("STREAMER_DEBUG_STREAM_RESERVE_WINDOW_SECS").ok().and_then(|v| v.parse().ok()).map(Duration::from_secs)).unwrap_or(if high_latency() { RESERVE_WINDOW_HIGH } else { RESERVE_WINDOW })
}

/// A backlog arriving this soon after the queue ran dry (a hold longer than the reserve) is cut
/// down to the reserve at once: the gap was heard anyway, and played out faster it kept the
/// sound up to 0.44 s late for seconds.
const AFTER_GAP: Duration = Duration::from_secs(1);
/// Over the wait kept by more than this, the sound plays faster (see `shorten`).
const OVER_MS: u64 = 50;

/// The backlog that comes after the queue ran dry: whether to cut it (see `AFTER_GAP`).
#[derive(Debug, Default)]
struct Backlog {
    /// When the queue last ran dry, or this backlog was last cut.
    last: Option<std::time::Instant>,
    /// Cutting, until the wait is down to the wait kept.
    cutting: bool,
}

impl Backlog {
    fn ran_dry(&mut self, now: std::time::Instant) {
        self.last = Some(now);
    }

    /// Whether the piece now leaving is cut, with `level` waiting behind it; `over`: the policy
    /// wants the wait down. In one go, down to the wait kept (as the backlog came in, every other
    /// piece was cut: 11 cuts in 10 s, each a join heard).
    fn cut(&mut self, over: bool, level: u64, keep: u64, now: std::time::Instant) -> bool {
        if over && level > keep + OVER_MS && self.last.is_some_and(|t| now.duration_since(t) < AFTER_GAP) {
            self.cutting = true;
        }
        if !over || level <= keep {
            self.cutting = false;
        }
        // A backlog still coming a second after the gap (a link little faster than the stream) is
        // the same one: its end was played out faster instead, the sound's wait went up to
        // 600 ms and the picture's with it, 650-670 ms of a frozen picture instead of 500
        // (2026-12-24).
        if self.cutting {
            self.last = Some(now);
        }
        self.cutting
    }
}

/// The wait to keep in hand, from the holds seen on the way (as the voice's cushion): once the
/// last `RESERVE_WINDOW` has two holds or more (one odd hold does not raise it), the longest of
/// them and `RESERVE_MARGIN_MS`, between the configured target and `RESERVE_CAP_MS`.
#[derive(Debug, Default)]
pub struct Reserve {
    holds: std::collections::VecDeque<(std::time::Instant, u64)>,
}

impl Reserve {
    /// Sound came after `gap_ms` with none: a hold on the way, when long enough. Not one over
    /// `OUTAGE_MS`: a link made anew or a switch, which no reserve covers; two of them held the
    /// sound and the picture at the cap for two minutes (review, 2026-12-05).
    pub fn note_gap(&mut self, gap_ms: u64, now: std::time::Instant) {
        if gap_ms > HOLD_MS && gap_ms <= OUTAGE_MS {
            self.holds.push_back((now, gap_ms));
        }
    }

    pub fn target(&mut self, base: u64, now: std::time::Instant) -> u64 {
        while self.holds.front().is_some_and(|(t, _)| now.duration_since(*t) > reserve_window()) {
            self.holds.pop_front();
        }
        let mut v: Vec<u64> = self.holds.iter().map(|h| h.1).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        // One odd hold does not raise it; once there are two, the longest of them is covered, with
        // 40 ms for the queue running under the wait kept (it sits 10-20 ms under it): the second
        // longest plus 20 ms let a friend's holds of 230-252 ms run the queue dry with 256 ms kept
        // (2026-12-11).
        if v.len() < 2 {
            return base;
        }
        (v[0] + RESERVE_MARGIN_MS).clamp(base, reserve_cap().max(base))
    }
}

/// Plays a piece `remove` frames shorter, the pitch kept: the piece's sound is joined to itself
/// `remove` frames later, at the place in it where the two match best, over `2 * remove`
/// frames (one step of WSOLA). `data` is interleaved S16 with `channels`; returns the shorter
/// piece, or None when the piece is too short to take that much from.
pub fn shorten(data: &[u8], channels: usize, remove: usize) -> Option<Vec<u8>> {
    let frames = data.len() / 2 / channels;
    let overlap = 2 * remove;
    if remove == 0 || frames < remove + 2 * overlap + 8 {
        return None;
    }
    let at = |f: usize, c: usize| i16::from_le_bytes([data[(f * channels + c) * 2], data[(f * channels + c) * 2 + 1]]) as i32;
    // Where the sound now and `remove` frames later look most alike (least difference over the
    // overlap, all channels), away from the piece's ends.
    let (lo, hi) = (overlap, frames - remove - overlap);
    let mut best = (i64::MAX, lo);
    for k in (lo..=hi).step_by(2) {
        let mut d = 0i64;
        for i in 0..overlap {
            for c in 0..channels {
                d += (at(k + i, c) - at(k + remove + i, c)).unsigned_abs() as i64;
            }
            if d >= best.0 {
                break;
            }
        }
        if d < best.0 {
            best = (d, k);
        }
    }
    let k = best.1;
    let mut out = Vec::with_capacity((frames - remove) * channels * 2);
    out.extend_from_slice(&data[..k * channels * 2]);
    for i in 0..overlap {
        let w = (i as f32 + 0.5) / overlap as f32;
        for c in 0..channels {
            let v = at(k + i, c) as f32 * (1.0 - w) + at(k + remove + i, c) as f32 * w;
            out.extend_from_slice(&(v.round().clamp(-32768.0, 32767.0) as i16).to_le_bytes());
        }
    }
    out.extend_from_slice(&data[(k + remove + overlap) * channels * 2..]);
    Some(out)
}

/// Plays a piece `add` frames longer, the pitch kept: the mirror of `shorten`. At the place where
/// the sound and itself `add` frames later look most alike, the piece goes back `add` frames
/// and plays that stretch again, joined over `2 * add` frames. Fills the wait back up to what is
/// kept after holds ate into it (2026-12-11). None when the piece is too short.
pub fn lengthen(data: &[u8], channels: usize, add: usize) -> Option<Vec<u8>> {
    let frames = data.len() / 2 / channels;
    let overlap = 2 * add;
    if add == 0 || frames < add + 2 * overlap + 8 {
        return None;
    }
    let at = |f: usize, c: usize| i16::from_le_bytes([data[(f * channels + c) * 2], data[(f * channels + c) * 2 + 1]]) as i32;
    let (lo, hi) = (overlap, frames - add - overlap);
    let mut best = (i64::MAX, lo);
    for k in (lo..=hi).step_by(2) {
        let mut d = 0i64;
        for i in 0..overlap {
            for c in 0..channels {
                d += (at(k + i, c) - at(k + add + i, c)).unsigned_abs() as i64;
            }
            if d >= best.0 {
                break;
            }
        }
        if d < best.0 {
            best = (d, k);
        }
    }
    let k = best.1;
    let mut out = Vec::with_capacity((frames + add) * channels * 2);
    // Up to `k + add`, then from there back into the sound at `k` (it looks the same there).
    out.extend_from_slice(&data[..(k + add) * channels * 2]);
    for i in 0..overlap {
        let w = (i as f32 + 0.5) / overlap as f32;
        for c in 0..channels {
            let v = at(k + add + i, c) as f32 * (1.0 - w) + at(k + i, c) as f32 * w;
            out.extend_from_slice(&(v.round().clamp(-32768.0, 32767.0) as i16).to_le_bytes());
        }
    }
    out.extend_from_slice(&data[(k + overlap) * channels * 2..]);
    Some(out)
}

/// What to cut, from the wait in front of the speakers.
#[derive(Debug)]
pub struct Policy {
    target: u64,
    high: u64,
    /// Cutting until the wait is down to this.
    cutting_to: Option<u64>,
    /// The least wait since `since` (the first piece, then each window's end).
    least: u64,
    since: Option<std::time::Instant>,
    /// When sound first waited: the first window begins `START_SETTLE` later and lasts
    /// `START_WINDOW`.
    started: Option<std::time::Instant>,
    first: bool,
}

impl Policy {
    pub fn new(target: u64, high: u64) -> Self {
        Self { target, high, cutting_to: None, least: u64::MAX, since: None, started: None, first: true }
    }

    /// A new wait to keep (`Reserve`); the most it may reach stays at least `OVER_MS` over it.
    pub fn set_target(&mut self, target: u64, base_high: u64) {
        self.target = target;
        self.high = base_high.max(target + OVER_MS);
    }

    /// Whether to drop the piece now leaving, with `level_ms` waiting behind it, at `now`. A
    /// cut takes every piece until the wait is down to its mark, in one go (the queue gives them
    /// back to back while they are dropped: one cut, not many).
    pub fn cut(&mut self, level_ms: u64, now: std::time::Instant) -> bool {
        if let Some(to) = self.cutting_to {
            if level_ms > to {
                return true;
            }
            self.cutting_to = None;
            self.least = u64::MAX;
            self.since = Some(now);
            return false;
        }
        if level_ms > self.high {
            self.cutting_to = Some(self.target);
            return true;
        }
        // The start: the first window begins `START_SETTLE` after sound first waits and lasts
        // `START_WINDOW`. From the first piece, the empty queue and then the wait still building
        // up counted as no surplus, and the wait built at the start (130-160 ms, the picture not
        // waiting for it) stayed ~10 s, then went in steps (2026-12-05).
        let window = if self.first {
            if self.since.is_none() {
                if level_ms == 0 && self.started.is_none() {
                    return false;
                }
                let s = *self.started.get_or_insert(now);
                if now.duration_since(s) < START_SETTLE {
                    return false;
                }
            }
            START_WINDOW
        } else {
            WINDOW
        };
        self.least = self.least.min(level_ms);
        let since = *self.since.get_or_insert(now);
        if now.duration_since(since) >= window {
            self.first = false;
            let surplus = self.least.saturating_sub(self.target);
            self.least = u64::MAX;
            self.since = Some(now);
            if surplus >= SLACK_MS {
                self.cutting_to = Some(level_ms.saturating_sub(surplus));
                return true;
            }
        }
        false
    }
}

/// The wait kept and the most it may reach, from STREAMER_STREAM_PLAYOUT="TARGET HIGH" (ms;
/// tests and tuning), else the defaults.
fn levels() -> (u64, u64) {
    std::env::var("STREAMER_STREAM_PLAYOUT")
        .ok()
        .and_then(|v| {
            let mut it = v.split_whitespace().filter_map(|x| x.parse::<u64>().ok());
            let (a, b) = (it.next()?, it.next()?);
            (a < b).then_some((a, b))
        })
        .unwrap_or((TARGET_MS, HIGH_MS))
}

/// The picture's wait for the sound, as `wait_queue` sets it: ms in the low 32 bits, when it was
/// set in the high ones (tenths of a second since the first use).
pub fn pack_wait(ms: u64) -> u64 {
    (tenths_now() << 32) | ms.min(UNPACED_MS - 1)
}

/// The wait packed by `pack_wait`, or 0 when it was last set over a second ago: the sound stopped
/// (its sharing ended, its branch is gone) and nothing would ever bring the picture's wait down,
/// up to `RESERVE_CAP_MS` late for good (review, 2026-12-05).
pub fn fresh_wait(v: u64) -> u64 {
    let ms = v & u32::MAX as u64;
    if tenths_now().saturating_sub(v >> 32) > 10 || ms == UNPACED_MS { 0 } else { ms }
}

/// In the low bits of `pack_wait`'s value: the sound does not go through `wait_queue`.
const UNPACED_MS: u64 = u32::MAX as u64;

/// Set in place of `pack_wait` with every buffer of a stream sound that does not go through
/// `wait_queue` (through the voice's shared output, or tests' paths): the picture waits for
/// nothing, as before, and keeps no reserve of its own (it would run behind that sound; review,
/// 2026-12-05). With the time, as `pack_wait`: once that sound stops, the picture keeps its own
/// reserve again (set once for good, it kept none until the stream ended).
pub fn unpaced_wait() -> u64 {
    (tenths_now() << 32) | UNPACED_MS
}

/// Whether the sound set the wait packed by `pack_wait` within the last second (it flows).
pub fn sound_alive(v: u64) -> bool {
    v >> 32 != 0 && tenths_now().saturating_sub(v >> 32) <= 10
}

fn tenths_now() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    // From 1: 0 is a wait never set (`Audio::default`).
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 / 100 + 1
}

/// How long the picture waits (before the target is taken off): the reserve kept, or the sound's
/// own wait while it is over that (a reserve that came down: the sound plays its surplus out only
/// once its window sees it, up to 5 s on, and faster; the picture went straight down and ran up to
/// ~0.3 s ahead of the sound for seconds, 2026-12-06). Under the reserve (the queue ran dry in a
/// hold, the frames were held too) the reserve. STREAMER_DEBUG_VIDEO_WAIT_KEEP: the reserve only.
pub fn picture_wait(keep: u64, sound_wait: u64) -> u64 {
    static KEEP_ONLY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *KEEP_ONLY.get_or_init(|| std::env::var_os("STREAMER_DEBUG_VIDEO_WAIT_KEEP").is_some()) {
        return keep;
    }
    keep.max(sound_wait)
}

/// Whether the stream's sound goes through the wait (off: STREAMER_DEBUG_STREAM_NO_PLAYOUT,
/// the old way, for A/B and the spoiled run of the gates).
pub fn on() -> bool {
    std::env::var_os("STREAMER_DEBUG_STREAM_NO_PLAYOUT").is_none()
}

/// The queue the stream's sound waits in before the speakers; `pipeline` gives the clock it is
/// stamped by. Put it after the decoder (S16 interleaved), before the volume.
/// `video_wait`: set to how much more than the target the sound keeps in hand (ms), for the
/// picture to wait as much.
pub fn wait_queue(pipeline: &gst::Pipeline, video_wait: Arc<std::sync::atomic::AtomicU64>) -> gst::Element {
    let q = gst::ElementFactory::make("queue")
        .name(NAME)
        .property("max-size-time", 2_000_000_000u64)
        .property("max-size-buffers", 0u32)
        .property("max-size-bytes", 0u32)
        .build()
        .unwrap();
    let (target, high) = levels();
    let out = q.static_pad("src").unwrap();
    let (pw, qw) = (pipeline.downgrade(), q.downgrade());
    let policy = Mutex::new(Policy::new(target, high));
    // Holds on the way: sound reaching the queue after a while with none. The wait in hand
    // follows them (`Reserve`). STREAMER_DEBUG_STREAM_FIXED_RESERVE: it stays at the target
    // (the 0.3.0-beta.1 way, the spoiled variant).
    let reserve = Arc::new(Mutex::new(Reserve::default()));
    let fixed = std::env::var_os("STREAMER_DEBUG_STREAM_FIXED_RESERVE").is_some();
    // Over the period, logged: holds on the way (count, longest ms, over the cap, outages over a
    // second): whether the cap is enough.
    let holds = Arc::new(Mutex::new((0u32, 0u64, 0u32, 0u32)));
    // How far the last piece let out was stamped ahead of the clock (ms), and the wait kept now:
    // with STREAMER_DEBUG_PLAYOUT_HOLDS each hold logs the sound left in hand as it ends.
    let ahead_now = Arc::new(std::sync::atomic::AtomicI64::new(0));
    // Microseconds of sound added by playing slower (filling the wait up to what is kept).
    let slowed = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let slowed_report = slowed.clone();
    let keep_now = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let log_holds = std::env::var_os("STREAMER_DEBUG_PLAYOUT_HOLDS").is_some();
    {
        let (ahead_in, keep_in, qh) = (ahead_now.clone(), keep_now.clone(), q.downgrade());
        let (r, h, last_in) = (reserve.clone(), holds.clone(), Mutex::new(None::<std::time::Instant>));
        q.static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            let now = std::time::Instant::now();
            if let Some(prev) = last_in.lock().unwrap().replace(now) {
                let gap = now.duration_since(prev).as_millis() as u64;
                if gap > HOLD_MS && log_holds {
                    let level = qh.upgrade().map(|q| q.property::<u64>("current-level-time") / 1_000_000).unwrap_or(0);
                    eprintln!("playout: hold {gap} ms ended: left in hand queue {level} ms + stamped ahead {} ms; keeping {} ms", ahead_in.load(std::sync::atomic::Ordering::Relaxed), keep_in.load(std::sync::atomic::Ordering::Relaxed));
                }
                if gap > HOLD_MS {
                    let mut h = h.lock().unwrap();
                    if gap > OUTAGE_MS {
                        h.3 += 1;
                    } else {
                        h.0 += 1;
                        h.1 = h.1.max(gap);
                        if gap + 20 > reserve_cap() {
                            h.2 += 1;
                        }
                    }
                }
                if !fixed {
                    r.lock().unwrap().note_gap(gap, now);
                }
            }
            gst::PadProbeReturn::Ok
        });
    }
    let no_cut = std::env::var_os("STREAMER_DEBUG_STREAM_NO_CUT").is_some();
    // The last frame let through (per channel) and whether the next one fades in from it.
    let join: Mutex<(Vec<i16>, bool)> = Mutex::new((Vec::new(), false));
    // Where the last piece let through ended, in running time: the next one starts there, so
    // the speakers (and a resampler before them) see one even run of sound; only after the
    // queue ran dry (now past that end) does it start at now, one gap.
    let end: Mutex<Option<gst::ClockTime>> = Mutex::new(None);
    // Over the minute: least and most wait, cuts and the sound they took (ms).
    // ... and how far the stamps ran ahead of the clock at most (ms): the sound's delay past the
    // queue, which must not grow either.
    let minute = Arc::new(Mutex::new((u64::MAX, 0u64, 0u32, 0u64, false, 0i64, 0u64)));
    // Over the minute: times the queue ran dry (a gap heard), and the wait kept now.
    let dry = Arc::new(Mutex::new((0u32, target)));
    let backlog = Mutex::new(Backlog::default());
    let d2 = dry.clone();
    let m2 = minute.clone();
    // The wait of each piece played, summed, and how many: its mean in the report.
    let mean = Arc::new(Mutex::new((0u64, 0u64)));
    let mean2 = mean.clone();
    // The sound's wait, smoothed over ~200 ms: the picture waits as much while the sound plays a
    // surplus out (picture_wait).
    let smooth = Mutex::new(0f64);
    out.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        let Some(p) = pw.upgrade() else { return gst::PadProbeReturn::Ok };
        let (Some(clock), Some(base)) = (p.clock(), p.base_time()) else { return gst::PadProbeReturn::Ok };
        let Some(gst::PadProbeData::Buffer(ref mut b)) = info.data else { return gst::PadProbeReturn::Ok };
        let Some(now) = clock.time().checked_sub(base) else { return gst::PadProbeReturn::Ok };
        let piece = b.duration().map(|d| d.mseconds()).unwrap_or(10).max(1);
        // The wait: the queue's span, but no more than its pieces hold (its timestamps jump
        // with the network's holds).
        let level = qw
            .upgrade()
            .map(|q| (q.property::<u64>("current-level-time") / 1_000_000).min(q.property::<u32>("current-level-buffers") as u64 * piece))
            .unwrap_or(0);
        let keep = if fixed { target } else { reserve.lock().unwrap().target(target, std::time::Instant::now()) };
        keep_now.store(keep, std::sync::atomic::Ordering::Relaxed);
        let smoothed = {
            let mut s = smooth.lock().unwrap();
            *s += (level as f64 - *s) * (piece as f64 / 200.0).min(1.0);
            // Not over the wait now: a cut takes the sound down at once (the picture must not rise
            // on the average's lag, then come down slowly behind it), and a moment's spike is not
            // followed either.
            (*s as u64).min(level)
        };
        video_wait.store(pack_wait(picture_wait(keep, smoothed).saturating_sub(target)), std::sync::atomic::Ordering::Relaxed);
        // STREAMER_DEBUG_STREAM_NO_CUT: nothing is cut (the spoiled variant: the wait grows).
        let cut = !no_cut && {
            let mut pol = policy.lock().unwrap();
            pol.set_target(keep, high);
            pol.cut(level, std::time::Instant::now())
        };
        // Just after a gap, a backlog over the most allowed is cut, not played out faster.
        let cut_now = backlog.lock().unwrap().cut(cut, level, keep, std::time::Instant::now());
        {
            let mut m = m2.lock().unwrap();
            // Cuts only (playing faster is counted where it is done).
            let hard = cut && (level > hard_ms() || cut_now);
            // The wait of what is played (a piece cut never waits before the speakers).
            if !hard {
                m.0 = m.0.min(level);
                m.1 = m.1.max(level);
                let mut a = mean2.lock().unwrap();
                a.0 += level;
                a.1 += 1;
            }
            if hard {
                if !m.4 {
                    m.2 += 1;
                }
                m.3 += piece;
            }
            m.4 = hard;
        }
        let caps = pad.current_caps();
        let st = caps.as_ref().and_then(|c| c.structure(0));
        let channels = st.and_then(|s| s.get::<i32>("channels").ok()).unwrap_or(2).max(1) as usize;
        let rate = st.and_then(|s| s.get::<i32>("rate").ok()).unwrap_or(48_000).max(1) as u64;
        // The join is written for 16-bit samples; any other format goes through as it is.
        let s16 = st.and_then(|s| s.get::<&str>("format").ok()) == Some("S16LE");
        let mut j = join.lock().unwrap();
        // Under HARD_MS the surplus is played out a little faster (5 %, 10 % for a bigger one)
        // instead of cut: nothing goes missing.
        let faster = cut && s16 && level <= hard_ms() && !cut_now;
        if cut && !faster {
            j.1 = true;
            return gst::PadProbeReturn::Drop;
        }
        // Under the wait kept by more than `SLOWER_UNDER_MS` (holds ate into it: the queue had
        // 79 ms left of 301 kept after a dozen of them, 2026-12-11), played 5 % slower, the pitch
        // kept, until it is back: filled as the surplus is played out, not only by running dry.
        let in_hand = level as i64 + ahead_now.load(std::sync::atomic::Ordering::Relaxed).max(0);
        let slower = !cut && s16 && !fixed && keep > target && in_hand + (SLOWER_UNDER_MS as i64) < keep as i64;
        if slower {
            let frames = b.size() as u64 / 2 / channels as u64;
            let add = (frames * 5 / 100) as usize;
            let longer = b.map_readable().ok().and_then(|m| lengthen(m.as_slice(), channels, add));
            if let Some(v) = longer {
                let (pts, flags) = (b.pts(), b.flags());
                let mut nb = gst::Buffer::from_mut_slice(v);
                {
                    let nb = nb.get_mut().unwrap();
                    nb.set_pts(pts);
                    nb.set_flags(flags);
                    nb.set_duration(gst::ClockTime::from_nseconds((frames + add as u64) * 1_000_000_000 / rate));
                }
                *b = nb;
                slowed.fetch_add(add as u64 * 1_000_000 / rate, std::sync::atomic::Ordering::Relaxed);
            }
        }
        if faster {
            let frames = b.size() as u64 / 2 / channels as u64;
            // Over the most allowed: 10 % (15 % 50 ms further on); a standing surplus under it: 5 %.
            // (15 % is near the most `shorten` takes from a 10 ms piece.)
            let pct = if level > keep + 2 * OVER_MS {
                15
            } else if level > keep + OVER_MS {
                10
            } else {
                5
            };
            let remove = (frames * pct / 100) as usize;
            let shorter = b.map_readable().ok().and_then(|m| shorten(m.as_slice(), channels, remove));
            if let Some(v) = shorter {
                let (pts, flags) = (b.pts(), b.flags());
                let mut nb = gst::Buffer::from_mut_slice(v);
                {
                    let nb = nb.get_mut().unwrap();
                    nb.set_pts(pts);
                    nb.set_flags(flags);
                    nb.set_duration(gst::ClockTime::from_nseconds((frames - remove as u64) * 1_000_000_000 / rate));
                }
                *b = nb;
                let mut m = m2.lock().unwrap();
                // Microseconds: 24 frames are half a millisecond.
                m.6 += remove as u64 * 1_000_000 / rate;
            }
        }
        let b = b.make_mut();
        if let (true, Ok(mut map)) = (s16, b.map_writable()) {
            let s = map.as_mut_slice();
            let frames = s.len() / 2 / channels;
            // Joined over 5 ms (240 frames at 48 kHz) from the last frame before the cut.
            if std::mem::take(&mut j.1) && j.0.len() == channels {
                let n = frames.min(240);
                for f in 0..n {
                    for c in 0..channels {
                        let i = (f * channels + c) * 2;
                        let x = i16::from_le_bytes([s[i], s[i + 1]]) as f32;
                        let from = j.0[c] as f32;
                        let v = from + (x - from) * f as f32 / n as f32;
                        s[i..i + 2].copy_from_slice(&(v as i16).to_le_bytes());
                    }
                }
            }
            if frames > 0 {
                let at = (frames - 1) * channels * 2;
                j.0 = (0..channels).map(|c| i16::from_le_bytes([s[at + c * 2], s[at + c * 2 + 1]])).collect();
            }
        }
        let dur = b.duration().unwrap_or(gst::ClockTime::from_mseconds(piece));
        let mut e = end.lock().unwrap();
        // After running dry the run starts again later by what the wait lacks of the wait to
        // keep: the queue fills up to it meanwhile (the gap is there anyway, only longer), so
        // the next hold as long finds sound in hand.
        let (pts, restart) = match *e {
            Some(at) if now <= at + gst::ClockTime::from_mseconds(RESTART_MS) => (at, false),
            Some(_) => (now + gst::ClockTime::from_mseconds(keep.saturating_sub(level + piece)), true),
            None => (now, true),
        };
        {
            let mut d = d2.lock().unwrap();
            if restart && e.is_some() {
                d.0 += 1;
                backlog.lock().unwrap().ran_dry(std::time::Instant::now());
            }
            d.1 = keep;
        }
        *e = Some(pts + dur);
        // A break only where the run starts again (the speakers and a resampler realign at once
        // there, not a second later); the network's own breaks are gone with its timestamps.
        if restart {
            b.set_flags(gst::BufferFlags::DISCONT);
        } else {
            b.unset_flags(gst::BufferFlags::DISCONT);
        }
        {
            let mut m = m2.lock().unwrap();
            m.5 = m.5.max((pts.nseconds() as i64 - now.nseconds() as i64) / 1_000_000);
            ahead_now.store((pts.nseconds() as i64 - now.nseconds() as i64) / 1_000_000, std::sync::atomic::Ordering::Relaxed);
        }
        b.set_pts(pts);
        b.set_dts(gst::ClockTime::NONE);
        drop(e);
        drop(j);
        // Not ahead of its time by more than LEAD_MS: the speakers' own buffer (a few hundred
        // ms on Windows) would otherwise take the surplus and hold it out of the queue's sight,
        // a delay that grew with a fast sender (425 ms in a minute at 1 %, 2026-11-30).
        if pts > now + gst::ClockTime::from_mseconds(LEAD_MS) {
            let at = base + pts - gst::ClockTime::from_mseconds(LEAD_MS);
            let _ = clock.new_single_shot_id(at).wait();
        }
        gst::PadProbeReturn::Ok
    });
    let weak = q.downgrade();
    let _ = std::thread::Builder::new().name("stream-wait".into()).spawn(move || {
        // Tests: STREAMER_DEBUG_STREAM_WAIT_SECS, another period than a minute.
        let period = std::env::var("STREAMER_DEBUG_STREAM_WAIT_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60u64);
        loop {
            std::thread::sleep(Duration::from_secs(period));
            if weak.upgrade().is_none() {
                return;
            }
            let mut m = minute.lock().unwrap();
            let (runs_dry, keep) = {
                let mut d = dry.lock().unwrap();
                (std::mem::take(&mut d.0), d.1)
            };
            let (sum, n) = std::mem::take(&mut *mean.lock().unwrap());
            let (hn, hmax, hover, hout) = std::mem::take(&mut *holds.lock().unwrap());
            if m.0 != u64::MAX {
                eprintln!(
                    "viewer: stream sound waited {}..{} ms (mean {}) before the speakers over the last {period} s, {} cuts ({} ms of sound), {} ms caught up by playing faster, {} ms filled by playing slower, stamps ahead of the clock by up to {} ms, ran dry {runs_dry} times, keeps {keep} ms; holds on the way {hn} (longest {hmax} ms, {hover} over the cap), outages over a second {hout}",
                    if m.0 == u64::MAX { 0 } else { m.0 },
                    m.1,
                    sum / n.max(1),
                    m.2,
                    m.3,
                    m.6 / 1000,
                    slowed_report.swap(0, std::sync::atomic::Ordering::Relaxed) / 1000,
                    m.5
                );
            }
            *m = (u64::MAX, 0, 0, 0, m.4, 0, 0);
        }
    });
    eprintln!("viewer: stream sound waits before the speakers (keeps {target}..{} ms as the network holds it back; over that plays faster, cuts over {} ms or just after running dry)", if fixed { target } else { reserve_cap().max(target) }, hard_ms());
    q
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn sine(frames: usize, channels: usize) -> Vec<u8> {
        (0..frames)
            .flat_map(|f| (0..channels).map(move |_| ((f as f32 * 2.0 * std::f32::consts::PI * 997.0 / 48_000.0).sin() * 12_000.0) as i16))
            .flat_map(|v| v.to_le_bytes())
            .collect()
    }

    fn samples(b: &[u8]) -> Vec<i32> {
        b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as i32).collect()
    }

    /// 5 % off a 10 ms stereo piece: 24 frames shorter, and no step in it bigger than the
    /// sine's own (a join at a matching place, not a click).
    #[test]
    fn shorten_keeps_the_wave_smooth() {
        let d = sine(480, 2);
        let out = shorten(&d, 2, 24).unwrap();
        assert_eq!(out.len(), (480 - 24) * 2 * 2);
        let step = |v: &[i32]| v.chunks_exact(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).max().unwrap();
        let (a, b) = (step(&samples(&d)), step(&samples(&out)));
        assert!(b as f32 <= a as f32 * 1.2, "steps {a} -> {b}");
        assert!(shorten(&d[..40 * 4], 2, 24).is_none(), "too short to take from");
    }

    /// 5 % onto a 10 ms stereo piece: 24 frames longer, and no step in it bigger than the sine's
    /// own (a join at a matching place, not a click).
    #[test]
    fn lengthen_keeps_the_wave_smooth() {
        let d = sine(480, 2);
        let out = lengthen(&d, 2, 24).unwrap();
        assert_eq!(out.len(), (480 + 24) * 2 * 2);
        let step = |v: &[i32]| v.chunks_exact(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).max().unwrap();
        let (a, b) = (step(&samples(&d)), step(&samples(&out)));
        assert!(b as f32 <= a as f32 * 1.2, "steps {a} -> {b}");
        assert!(lengthen(&d[..40 * 4], 2, 24).is_none(), "too short to add to");
    }

    /// The queue after a 600 ms gap with 400 ms kept, as a link brings the backlog in `rate` times
    /// faster than it plays: (the most it waited past the first second, cut ms, faster ms).
    fn after_a_gap(rate: f64, secs: u64) -> (u64, u64, u64) {
        let t = Instant::now();
        let (mut p, mut b) = (Policy::new(20, 200), Backlog::default());
        b.ran_dry(t);
        let (mut level, mut ms) = (400.0f64, 0f64);
        // What the link still has to bring over the stream's own rate.
        let mut extra = 600.0f64;
        let (mut most, mut cut_ms, mut faster_ms) = (0u64, 0u64, 0f64);
        while ms < secs as f64 * 1000.0 {
            let now = t + Duration::from_millis(ms as u64);
            p.set_target(400, 200);
            let over = p.cut(level as u64, now);
            if b.cut(over, level as u64, 400, now) {
                cut_ms += 10;
                level -= 10.0;
                continue;
            }
            // A piece plays: 10 ms, or 9 when faster.
            let plays = if over { 9.0 } else { 10.0 };
            faster_ms += 10.0 - plays;
            if ms > 1000.0 {
                most = most.max(level as u64);
            }
            let more = (plays * (rate - 1.0)).min(extra);
            extra -= more;
            level += plays + more - 10.0;
            ms += plays;
        }
        (most, cut_ms, faster_ms as u64)
    }

    /// A backlog that is still coming when the second after the gap is over is cut to its end
    /// (its end was played faster and the wait grew: 600 ms seen, the picture frozen for 650).
    #[test]
    fn a_slow_backlog_is_cut_to_its_end() {
        for rate in [1.2, 1.35, 2.0, 5.0] {
            let (most, cut, faster) = after_a_gap(rate, 8);
            assert!(most <= 400 + OVER_MS + 10, "rate {rate}: waited {most} ms");
            assert!(cut >= 500 && faster <= 60, "rate {rate}: cut {cut} ms, faster {faster} ms");
            assert!(cut <= 620, "rate {rate}: no more than the backlog, {cut} ms");
        }
    }

    /// With no gap and no cut in the last second a surplus is played faster, never cut.
    #[test]
    fn a_surplus_without_a_gap_is_not_cut() {
        let t = Instant::now();
        let mut b = Backlog::default();
        assert!(!b.cut(true, 500, 400, t));
        b.ran_dry(t);
        assert!(!b.cut(true, 500, 400, t + Duration::from_millis(1500)));
        assert!(b.cut(true, 500, 400, t + Duration::from_millis(900)));
        assert!(b.cut(true, 410, 400, t + Duration::from_millis(900)), "in one go, down to the wait kept");
        assert!(!b.cut(true, 400, 400, t + Duration::from_millis(900)));
        assert!(!b.cut(true, 500, 400, t + Duration::from_millis(1950)), "a second after the last cut: over");
    }

    #[test]
    fn reserve_follows_holds() {
        let t = Instant::now();
        let mut r = Reserve::default();
        r.note_gap(20, t);
        assert_eq!(r.target(20, t), 20, "a piece's spacing is no hold");
        r.note_gap(150, t);
        assert_eq!(r.target(20, t), 20, "one hold: not yet");
        r.note_gap(120, t + Duration::from_secs(10));
        assert_eq!(r.target(20, t + Duration::from_secs(10)), 190, "the longest: 150");
        r.note_gap(252, t + Duration::from_secs(15));
        assert_eq!(r.target(20, t + Duration::from_secs(15)), 292, "a longer one among them is covered");
        r.note_gap(400, t + Duration::from_secs(20));
        assert_eq!(r.target(20, t + Duration::from_secs(20)), 400, "the cap");
        r.note_gap(390, t + Duration::from_secs(21));
        assert_eq!(r.target(20, t + Duration::from_secs(21)), 400, "the cap");
        r.note_gap(5000, t + Duration::from_secs(150));
        r.note_gap(4000, t + Duration::from_secs(151));
        assert_eq!(r.target(20, t + Duration::from_secs(151)), 400, "outages over a second are no holds (the cap is from the holds before)");
        // Remembered 10 minutes since 2026-12-09 (2 before: gone at 200 s; spoiled with
        // STREAMER_DEBUG_STREAM_RESERVE_WINDOW_SECS=120).
        assert_eq!(r.target(20, t + Duration::from_secs(200)), 400, "still remembered after 3 minutes");
        assert_eq!(r.target(20, t + Duration::from_secs(590)), 400, "and after 9");
        assert_eq!(r.target(20, t + Duration::from_secs(625)), 20, "forgotten after the window");
    }

    /// A standing 119 ms with the target set again before every piece (as the queue does):
    /// trimmed within a window and a bit.
    #[test]
    fn standing_wait_with_target_set_each_piece() {
        let t = Instant::now();
        let mut p = Policy::new(20, 200);
        let mut cut = false;
        for i in 0..700u64 {
            p.set_target(20, 200);
            cut |= p.cut(119, t + Duration::from_millis(i * 10));
        }
        assert!(cut);
    }

    /// Over HIGH: cut down to TARGET in one go.
    #[test]
    fn backlog_cut_to_target() {
        let t = Instant::now();
        let mut p = Policy::new(20, 200);
        assert!(!p.cut(150, t), "under HIGH: nothing yet");
        assert!(p.cut(250, t), "over HIGH: cut");
        assert!(p.cut(100, t), "still cutting");
        assert!(!p.cut(20, t), "at TARGET: stops");
    }

    /// At the start: the empty queue and the wait building up are not counted; the first
    /// window begins 1 s after sound waits and lasts 1 s, then its surplus goes.
    #[test]
    fn start_surplus_goes_after_two_seconds() {
        let t0 = Instant::now();
        let mut p = Policy::new(20, 200);
        // Empty at first, then the wait builds up to 140 ms in the first half second.
        for i in 0..10u64 {
            assert!(!p.cut(0, t0 + Duration::from_millis(i * 10)));
        }
        let t = t0 + Duration::from_millis(100);
        for i in 0..20u64 {
            let level = (i * 30).min(140);
            assert!(!p.cut(level, t + Duration::from_millis(i * 100)), "settling and the first window: nothing");
        }
        assert!(p.cut(140, t + Duration::from_millis(2100)), "1 s settled, 1 s window: the surplus (120 ms) goes");
        assert!(p.cut(30, t + Duration::from_millis(2100)), "until down to the target");
        assert!(!p.cut(20, t + Duration::from_millis(2200)), "done");
    }

    /// Takes `p` through its start with no surplus; returns when the steady windows begin.
    fn past_start(p: &mut Policy, t: Instant) -> Instant {
        for i in 0..=20u64 {
            assert!(!p.cut(20, t + Duration::from_millis(i * 100)));
        }
        t + Duration::from_millis(2000)
    }

    /// A wait that stayed over TARGET + SLACK for a whole window: its surplus goes at once; a
    /// wait that dipped near TARGET in the window: nothing goes.
    #[test]
    fn standing_surplus_trimmed_after_a_window() {
        let t0 = Instant::now();
        let mut p = Policy::new(20, 200);
        let t = past_start(&mut p, t0);
        for i in 0..50 {
            assert!(!p.cut(70 + (i % 3), t + Duration::from_millis(i * 100)), "within the window: nothing");
        }
        assert!(p.cut(72, t + Duration::from_secs(5)), "after the window: the surplus (50 ms) goes");
        assert!(p.cut(40, t + Duration::from_secs(5)), "until 50 ms less than when it began");
        assert!(!p.cut(22, t + Duration::from_secs(5)), "done");
        let mut q = Policy::new(20, 200);
        let t = past_start(&mut q, t0);
        for i in 0..50 {
            let level = if i == 25 { 22 } else { 90 };
            assert!(!q.cut(level, t + Duration::from_millis(i * 100)));
        }
        assert!(!q.cut(90, t + Duration::from_secs(5)), "it dipped to 22 in the window: under SLACK, kept");
    }

    /// The picture's wait as the sound last set it, and none once the sound stopped setting it
    /// for over a second.
    #[test]
    fn video_wait_goes_when_the_sound_stops() {
        let v = pack_wait(150);
        assert_eq!(fresh_wait(v), 150);
        std::thread::sleep(Duration::from_millis(1250));
        assert_eq!(fresh_wait(v), 0, "a second and more: none");
        assert_eq!(fresh_wait(pack_wait(90)), 90, "set again");
    }

    /// A sound that sets no wait (through the voice's shared output) holds the picture's own
    /// reserve back only while it flows.
    #[test]
    fn an_unpaced_sound_counts_only_while_it_flows() {
        let v = unpaced_wait();
        assert!(sound_alive(v), "it flows");
        assert_eq!(fresh_wait(v), 0, "the picture waits for nothing");
        std::thread::sleep(Duration::from_millis(1250));
        assert!(!sound_alive(v), "it stopped: the picture keeps its own reserve again");
        assert_ne!(fresh_wait(pack_wait(u64::MAX)), 0, "a long wait is not taken for it");
    }
}
