//! Diagnostics for sound that crackles (2026-11-24: a stream's sound and a voice started to
//! crackle after pauses, cured only by joining again). They change no sound; they only say,
//! in the log, where timestamps break and what the jitter buffers do:
//! - `watch_ts`: gaps and overlaps between consecutive buffers' timestamps at a pad, and
//!   buffers flagged as a discontinuity. The first break of each minute at once, then a
//!   summary per minute when there were any.
//! - `watch_jitterbuffers`: once a minute, what each jitter buffer of a webrtcbin did (lost,
//!   late, duplicates, average jitter) when any of those changed; and how late its packets
//!   came over the network (`Delay`): a queue filling on the way (a router's buffer behind
//!   an upload that is too small) shows as packets late by tens to hundreds of ms, none lost.
use gst::prelude::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A break bigger than this between buffers counts (a jitter buffer's normal rounding stays
/// well below; a crackle's holes are 10 ms and more).
const BREAK_NS: i64 = 2_000_000;

/// Timestamp continuity of one stream of buffers.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct TsStats {
    pub buffers: u64,
    pub gaps: u64,
    pub gap_max_ms: f64,
    pub overlaps: u64,
    pub overlap_max_ms: f64,
    pub disconts: u64,
    expected: Option<u64>,
}

/// What one buffer did to the continuity.
#[derive(Debug, PartialEq)]
pub enum Break {
    Gap(f64),
    Overlap(f64),
}

impl TsStats {
    /// One buffer: its timestamp and duration (ns), and whether it is flagged as a
    /// discontinuity. STREAMER_DEBUG_DIAG_BLIND: breaks are not seen (a test's spoiled run).
    pub fn feed(&mut self, pts: Option<u64>, dur: Option<u64>, discont: bool) -> Option<Break> {
        self.buffers += 1;
        if discont {
            self.disconts += 1;
        }
        let pts = pts?;
        static BLIND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let blind = *BLIND.get_or_init(|| std::env::var_os("STREAMER_DEBUG_DIAG_BLIND").is_some());
        let mut out = None;
        if let (Some(exp), false) = (self.expected, blind) {
            let d = pts as i64 - exp as i64;
            if d > BREAK_NS {
                let ms = d as f64 / 1e6;
                self.gaps += 1;
                self.gap_max_ms = self.gap_max_ms.max(ms);
                out = Some(Break::Gap(ms));
            } else if d < -BREAK_NS {
                let ms = -d as f64 / 1e6;
                self.overlaps += 1;
                self.overlap_max_ms = self.overlap_max_ms.max(ms);
                out = Some(Break::Overlap(ms));
            }
        }
        self.expected = dur.map(|d| pts + d);
        out
    }

    fn any(&self) -> bool {
        self.gaps + self.overlaps + self.disconts > 0
    }

    /// The counts so far, and a fresh start for the next minute (the expected next timestamp
    /// stays).
    fn take(&mut self) -> TsStats {
        let expected = self.expected;
        let out = std::mem::take(self);
        self.expected = expected;
        out
    }
}

/// Tests only: STREAMER_DEBUG_NO_DIAG turns these watches off (to see whether they disturb
/// what they watch).
fn off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::var_os("STREAMER_DEBUG_NO_DIAG").is_some())
}

/// Watches the timestamps of the buffers through `pad`, naming them `name` in the log.
pub fn watch_ts(pad: &gst::Pad, name: String) {
    if off() {
        return;
    }
    let st = Mutex::new((TsStats::default(), Instant::now(), false));
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        let Some(b) = info.buffer() else { return gst::PadProbeReturn::Ok };
        let mut g = st.lock().unwrap();
        let (stats, since, told) = &mut *g;
        let brk = stats.feed(b.pts().map(|t| t.nseconds()), b.duration().map(|t| t.nseconds()), b.flags().contains(gst::BufferFlags::DISCONT));
        if let (Some(brk), false) = (brk, *told) {
            *told = true;
            eprintln!("diag ts {name}: {brk:?} at {:?} (more this minute go to the summary)", b.pts());
        }
        if since.elapsed() >= Duration::from_secs(60) {
            let s = stats.take();
            if s.any() {
                eprintln!(
                    "diag ts {name}, last minute: {} buffers, gaps {} (max {:.1} ms), overlaps {} (max {:.1} ms), flagged discontinuities {}",
                    s.buffers, s.gaps, s.gap_max_ms, s.overlaps, s.overlap_max_ms, s.disconts
                );
            }
            *since = Instant::now();
            *told = false;
        }
        gst::PadProbeReturn::Ok
    });
}

/// How early the buffers reach `sink` (an audio sink): its running time plus the pipeline's
/// latency (when it is due) less the clock's running time now. A buffer that comes too late
/// loses its first part to silence in the device: a listener's voice lost 0.5-2 ms ~20 times a
/// second (2026-12-09) with nothing lost before the sink. Once a minute: the least margin,
/// and how many buffers came with under 5 ms and late.
pub fn watch_sink_margin(sink: &gst::Element, name: &'static str) {
    if off() {
        return;
    }
    let Some(pad) = sink.static_pad("sink") else { return };
    // The pipeline's latency, asked off the streaming thread now and then.
    let latency = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
    #[derive(Default)]
    struct Minute {
        n: u64,
        least_us: Option<i64>,
        under5: u64,
        late: u64,
        /// The same by the device's own clock (the sink's, as it calibrates it against the
        /// pipeline's): what the device has not played yet. A sink whose device runs off from the
        /// pipeline's clock shows here, not in the margin by the pipeline's clock.
        dev_least_us: Option<i64>,
        dev_late: u64,
    }
    let minute: Arc<Mutex<Minute>> = Arc::default();
    let (weak, lat, min2) = (sink.downgrade(), latency.clone(), minute.clone());
    let _ = std::thread::Builder::new().name("diag-margin".into()).spawn(move || {
        let mut since = Instant::now();
        loop {
            std::thread::sleep(Duration::from_secs(5));
            let Some(sink) = weak.upgrade() else { return };
            let mut top = sink.clone();
            while let Some(p) = top.parent().and_then(|p| p.downcast::<gst::Element>().ok()) {
                top = p;
            }
            let mut q = gst::query::Latency::new();
            if top.query(&mut q) {
                lat.store(q.result().1.nseconds(), std::sync::atomic::Ordering::Relaxed);
            }
            // Tests: STREAMER_DEBUG_MARGIN_SECS, a shorter period than the minute.
            let every = std::env::var("STREAMER_DEBUG_MARGIN_SECS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(60);
            if since.elapsed() >= Duration::from_secs(every) {
                since = Instant::now();
                let m = std::mem::take(&mut *min2.lock().unwrap());
                if let Some(least) = m.least_us {
                    eprintln!(
                        "diag margin {name}, last minute: {} buffers, least {:.1} ms early, under 5 ms {}, late {}; by the device's clock least {} ms early, late {} (pipeline latency {} ms)",
                        m.n,
                        least as f64 / 1000.0,
                        m.under5,
                        m.late,
                        m.dev_least_us.map_or("?".to_string(), |d| format!("{:.1}", d as f64 / 1000.0)),
                        m.dev_late,
                        lat.load(std::sync::atomic::Ordering::Relaxed) / 1_000_000
                    );
                }
            }
        }
    });
    // Tests only: STREAMER_DEBUG_SINK_LATE_MS=<ms> holds every 50th buffer that long before the
    // sink (the spoiled variant: the margin must show late buffers).
    if let Some(ms) = std::env::var("STREAMER_DEBUG_SINK_LATE_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        let n = std::sync::atomic::AtomicU64::new(0);
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            if n.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 50 == 49 {
                std::thread::sleep(Duration::from_millis(ms));
            }
            gst::PadProbeReturn::Ok
        });
    }
    pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        let lat = latency.load(std::sync::atomic::Ordering::Relaxed);
        let Some(b) = info.buffer() else { return gst::PadProbeReturn::Ok };
        if lat == u64::MAX || b.flags().contains(gst::BufferFlags::GAP) {
            return gst::PadProbeReturn::Ok;
        }
        let (Some(pts), Some(el)) = (b.pts(), pad.parent_element()) else { return gst::PadProbeReturn::Ok };
        let (Some(clock), Some(base)) = (el.clock(), el.base_time()) else { return gst::PadProbeReturn::Ok };
        let Some(seg) = pad.sticky_event::<gst::event::Segment>(0) else { return gst::PadProbeReturn::Ok };
        let Some(seg) = seg.segment().downcast_ref::<gst::ClockTime>() else { return gst::PadProbeReturn::Ok };
        let Some(rt) = seg.to_running_time(pts) else { return gst::PadProbeReturn::Ok };
        let Some(now) = clock.time().checked_sub(base) else { return gst::PadProbeReturn::Ok };
        // The sink plays it ts-offset later still (the compatible output).
        let offset = if el.has_property("ts-offset") { el.property::<i64>("ts-offset") } else { 0 };
        let margin_us = (rt.nseconds() as i64 + lat as i64 + offset - now.nseconds() as i64) / 1000;
        let mut m = minute.lock().unwrap();
        m.n += 1;
        m.least_us = Some(m.least_us.map_or(margin_us, |l| l.min(margin_us)));
        if margin_us < 5_000 {
            m.under5 += 1;
        }
        if margin_us < 0 {
            m.late += 1;
        }
        if let Some(sc) = el.provide_clock() {
            let due = sc.unadjust_unlocked(gst::ClockTime::from_nseconds((base.nseconds() as i64 + rt.nseconds() as i64 + lat as i64 + offset).max(0) as u64));
            let dev_us = (due.nseconds() as i64 - sc.internal_time().nseconds() as i64) / 1000;
            m.dev_least_us = Some(m.dev_least_us.map_or(dev_us, |l| l.min(dev_us)));
            if dev_us < 0 {
                m.dev_late += 1;
            }
        }
        gst::PadProbeReturn::Ok
    });
}

/// Once a minute, each jitter buffer of `webrtc` that lost, got late or duplicate packets in
/// that minute: its counts and average jitter. `label` names the connection in the log.
pub fn watch_jitterbuffers(webrtc: &gst::Element, label: String) {
    if off() {
        return;
    }
    let Some(rtpbin) = webrtc.downcast_ref::<gst::Bin>().and_then(|b| b.by_name("rtpbin")) else { return };
    rtpbin.connect("new-jitterbuffer", false, move |v| {
        let jb = v[1].get::<gst::Element>().unwrap();
        let delay: Arc<Mutex<Delay>> = Arc::default();
        if let (Some(sink), Ok(rtpbin), Ok(session)) = (jb.static_pad("sink"), v[0].get::<gst::Element>(), v[2].get::<u32>()) {
            watch_delay(&sink, delay.clone(), rtpbin.downgrade(), session);
        }
        let (weak, label) = (jb.downgrade(), label.clone());
        let _ = std::thread::Builder::new().name("diag-jb".into()).spawn(move || {
            let read = |jb: &gst::Element| {
                let s = jb.property::<gst::Structure>("stats");
                let g = |k: &str| s.get::<u64>(k).unwrap_or(0);
                (g("num-pushed"), g("num-lost"), g("num-late"), g("num-duplicates"), g("avg-jitter"))
            };
            // Its settings once, after the connection has set them (the handlers that set them
            // may run after this one): what it really waits, not what was asked of webrtcbin.
            std::thread::sleep(Duration::from_secs(3));
            let mut last = match weak.upgrade() {
                Some(jb) => {
                    eprintln!(
                        "diag jb {label} {}: latency {} ms, mode {}, do-lost {}, drop-on-latency {}, retransmission {}",
                        jb.name(),
                        jb.property::<u32>("latency"),
                        enum_nick(&jb.property_value("mode")),
                        jb.property::<bool>("do-lost"),
                        jb.property::<bool>("drop-on-latency"),
                        jb.property::<bool>("do-retransmission")
                    );
                    read(&jb)
                }
                None => return,
            };
            loop {
                std::thread::sleep(Duration::from_secs(60));
                let Some(jb) = weak.upgrade() else { return };
                let now = read(&jb);
                let (lost, late, dup) = (now.1.saturating_sub(last.1), now.2.saturating_sub(last.2), now.3.saturating_sub(last.3));
                if lost + late + dup > 0 {
                    eprintln!(
                        "diag jitterbuffer {label} {}: last minute {} packets out, lost {lost}, late {late}, duplicates {dup}, average jitter {:.1} ms",
                        jb.name(),
                        now.0.saturating_sub(last.0),
                        now.4 as f64 / 1e6
                    );
                }
                last = now;
                let (rate, (packets, max, over), (holds, more)) = {
                    let mut d = delay.lock().unwrap();
                    (d.rate(), d.take(), d.take_holds())
                };
                if !holds.is_empty() {
                    let list: Vec<String> = holds.iter().map(|h| format!("{} {:.0} ms ({} packets)", utc_hms(h.0), h.1, h.2)).collect();
                    eprintln!("diag holds {label} {}: {}{}", jb.name(), list.join(", "), if more > 0 { format!(", and {more} more") } else { String::new() });
                }
                if packets > 0 {
                    // Video's numbers include a big frame's own spread (all its packets carry
                    // one timestamp): a queue on the way is read from the sound's.
                    let kind = if rate == 90_000 { "video" } else { "sound" };
                    eprintln!(
                        "diag delay {label} {kind} {}: last minute {packets} packets, late on the way by up to {max:.0} ms; over 50 ms {}, over 150 ms {}, over 300 ms {}",
                        jb.name(),
                        over[0],
                        over[1],
                        over[2]
                    );
                }
            }
        });
        None
    });
}

/// How late RTP packets come, from their send time (RTP timestamp) to their arrival: each
/// packet's transit time less the fastest one seen in the last two minutes (the path with
/// empty queues; two minutes so that two clocks that run apart a little do not count). Fed
/// per packet, read once a minute.
#[derive(Default, Debug)]
pub struct Delay {
    rate: u32,
    last_ts: Option<u32>,
    ext_ts: i64,
    /// Fastest transit (ms) this minute and the minute before.
    floor: Option<f64>,
    floor_before: Option<f64>,
    pub packets: u64,
    pub max_ms: f64,
    /// Packets later than 50, 150 and 300 ms.
    pub over: [u64; 3],
    /// Sound only: the hold going on (its start, the latest so far, packets), packets on time
    /// since, and the holds of this minute (at most `MAX_HOLDS`, the rest counted).
    hold: Option<(std::time::SystemTime, f64, u32)>,
    calm: u32,
    holds: Vec<(std::time::SystemTime, f64, u32)>,
    holds_more: u32,
}

/// A hold starts with a packet later than this and ends after 3 packets in a row under
/// `HOLD_END_MS`; at most `MAX_HOLDS` a minute are listed.
const HOLD_START_MS: f64 = 40.0;
const HOLD_END_MS: f64 = 20.0;
const MAX_HOLDS: usize = 20;

/// "HH:MM:SS.mmm" UTC, as the log's own times.
pub fn utc_hms(t: std::time::SystemTime) -> String {
    let ms = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let day = ms % 86_400_000;
    format!("{:02}:{:02}:{:02}.{:03}", day / 3_600_000, day / 60_000 % 60, day / 1000 % 60, day % 1000)
}

/// An enum property's short name ("slave"), or its number.
fn enum_nick(v: &gst::glib::Value) -> String {
    gst::glib::EnumValue::from_value(v).map(|(_, e)| e.nick().to_string()).unwrap_or_else(|| format!("{v:?}"))
}

impl Delay {
    /// One packet: its RTP timestamp at clock `rate`, arriving `arrival_ms` after any fixed
    /// start. STREAMER_DEBUG_DELAY_BLIND: nothing is late (a test's spoiled run).
    pub fn feed(&mut self, rate: u32, ts: u32, arrival_ms: f64) {
        static BLIND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if rate == 0 {
            return;
        }
        // The first rate stays: packets of another clock on the same pad (another payload
        // type) are not mixed in.
        if self.rate == 0 {
            self.rate = rate;
        } else if rate != self.rate {
            return;
        }
        // Extended timestamp (it wraps): steps of at most half the range either way. A step
        // of more than 10 s is the sender starting over (a new source): the floors start over.
        match self.last_ts {
            Some(last) => {
                let step = ts.wrapping_sub(last) as i32 as i64;
                if step.unsigned_abs() > rate as u64 * 10 {
                    self.floor = None;
                    self.floor_before = None;
                }
                self.ext_ts += step;
            }
            None => self.ext_ts = ts as i64,
        }
        self.last_ts = Some(ts);
        let transit = arrival_ms - self.ext_ts as f64 * 1000.0 / rate as f64;
        let floor = self.floor.map_or(transit, |f| f.min(transit));
        self.floor = Some(floor);
        let base = self.floor_before.map_or(floor, |f| f.min(floor));
        let blind = *BLIND.get_or_init(|| std::env::var_os("STREAMER_DEBUG_DELAY_BLIND").is_some());
        let late = if blind { 0.0 } else { transit - base };
        self.packets += 1;
        self.max_ms = self.max_ms.max(late);
        // Each hold on the way as an event (sound only: a video frame's packets share one
        // timestamp, so a big frame looks late by its own length).
        if self.rate != 90_000 {
            match &mut self.hold {
                None if late > HOLD_START_MS => {
                    self.hold = Some((std::time::SystemTime::now(), late, 1));
                    self.calm = 0;
                }
                Some(h) => {
                    h.1 = h.1.max(late);
                    h.2 += 1;
                    self.calm = if late < HOLD_END_MS { self.calm + 1 } else { 0 };
                    if self.calm >= 3 {
                        let h = self.hold.take().unwrap();
                        if self.holds.len() < MAX_HOLDS {
                            self.holds.push(h);
                        } else {
                            self.holds_more += 1;
                        }
                    }
                }
                None => {}
            }
        }
        for (i, limit) in [50.0, 150.0, 300.0].into_iter().enumerate() {
            if late > limit {
                self.over[i] += 1;
            }
        }
    }

    /// This minute's finished holds (start, latest ms, packets) and how many more were left
    /// out; the next minute starts.
    pub fn take_holds(&mut self) -> (Vec<(std::time::SystemTime, f64, u32)>, u32) {
        (std::mem::take(&mut self.holds), std::mem::take(&mut self.holds_more))
    }

    /// The clock rate of what was fed (90000: video; else sound).
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// This minute's numbers; the next minute starts (its floor keeps this one's; a minute
    /// with no packets keeps the one before).
    pub fn take(&mut self) -> (u64, f64, [u64; 3]) {
        let out = (self.packets, self.max_ms, self.over);
        if let Some(f) = self.floor.take() {
            self.floor_before = Some(f);
        }
        self.packets = 0;
        self.max_ms = 0.0;
        self.over = [0; 3];
        out
    }
}

/// Feeds `delay` with each RTP packet entering `pad` (before the jitter buffer's wait). The
/// caps there carry no clock rate (rtpbin asks webrtcbin for it by payload type): it is asked
/// of `rtpbin` the same way, once per payload type, for RTP session `session`.
fn watch_delay(pad: &gst::Pad, delay: Arc<Mutex<Delay>>, rtpbin: gst::glib::WeakRef<gst::Element>, session: u32) {
    let start = Instant::now();
    // Per payload type: its rate once known, else how many asks failed (asked again a few
    // times: webrtcbin may know it only a little later).
    let rates: Mutex<std::collections::HashMap<u8, Result<u32, u32>>> = Mutex::default();
    let rate_of = move |pt: u8| -> u32 {
        let tries = match rates.lock().unwrap().get(&pt) {
            Some(Ok(r)) => return *r,
            Some(Err(n)) if *n >= 50 => return 0,
            Some(Err(n)) => *n,
            None => 0,
        };
        let rate = rtpbin
            .upgrade()
            .and_then(|b| b.emit_by_name::<Option<gst::Caps>>("request-pt-map", &[&session, &(pt as u32)]))
            .and_then(|c| c.structure(0).and_then(|s| s.get::<i32>("clock-rate").ok()))
            .unwrap_or(0)
            .max(0) as u32;
        rates.lock().unwrap().insert(pt, if rate > 0 { Ok(rate) } else { Err(tries + 1) });
        rate
    };
    pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, info| {
        let arrival = start.elapsed().as_secs_f64() * 1000.0;
        // Rates first, outside the lock (asking may call into webrtcbin).
        let mut packets: Vec<(u32, u32)> = Vec::new();
        let mut one = |b: &gst::BufferRef| {
            if let Ok(rtp) = gst_rtp::RTPBuffer::from_buffer_readable(b) {
                packets.push((rate_of(rtp.payload_type()), rtp.timestamp()));
            }
        };
        match &info.data {
            Some(gst::PadProbeData::Buffer(b)) => one(b),
            Some(gst::PadProbeData::BufferList(l)) => l.iter().for_each(|b| one(b)),
            _ => {}
        }
        let mut d = delay.lock().unwrap();
        for (rate, ts) in packets {
            d.feed(rate, ts, arrival);
        }
        gst::PadProbeReturn::Ok
    });
}

/// On the sending side, once a minute: how long RTP packets leaving `pay` (a payloader, just
/// before webrtcbin and the network) took since their timestamp (the capture, in the
/// pipeline's running time): the encoder, queues and a busy computer. With the receiver's
/// "diag delay" for the same minute: what the receiver saw late beyond this came from the
/// network. `label` names it in the log.
pub fn watch_send(pay: &gst::Element, label: String) {
    if off() {
        return;
    }
    let Some(pad) = pay.static_pad("src") else { return };
    // (packets, max ms, over 50 ms, over 150 ms)
    let stats: Arc<Mutex<(u64, f64, u64, u64)>> = Arc::default();
    let (st, el) = (stats.clone(), pay.downgrade());
    pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, info| {
        let Some(now) = el.upgrade().and_then(|e| e.current_running_time()) else { return gst::PadProbeReturn::Ok };
        let one = |b: &gst::BufferRef| {
            if let Some(pts) = b.pts() {
                let ms = now.nseconds() as f64 / 1e6 - pts.nseconds() as f64 / 1e6;
                let mut s = st.lock().unwrap();
                s.0 += 1;
                s.1 = s.1.max(ms);
                s.2 += u64::from(ms > 50.0);
                s.3 += u64::from(ms > 150.0);
            }
        };
        match &info.data {
            Some(gst::PadProbeData::Buffer(b)) => one(b),
            Some(gst::PadProbeData::BufferList(l)) => l.iter().for_each(|b| one(b)),
            _ => {}
        }
        gst::PadProbeReturn::Ok
    });
    let weak = pay.downgrade();
    let _ = std::thread::Builder::new().name("diag-send".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(60));
            net_minute();
        if weak.upgrade().is_none() {
            return;
        }
        let (n, max, over50, over150) = std::mem::take(&mut *stats.lock().unwrap());
        if n > 0 {
            eprintln!("diag send {label}: last minute {n} packets, from capture to the network up to {max:.0} ms; over 50 ms {over50}, over 150 ms {over150}");
        }
    });
}

/// At `webrtc`'s sockets, once a minute: how late its RTP packets (clock
/// `rate`) came in off the network, before decryption and the jitter buffer (the RTP header
/// is not encrypted); and how long ours took from capture to the socket (running time less
/// the timestamp, after encryption). With "diag delay" (at the jitter buffer) and "diag send"
/// (at the payloader): a delay seen at the jitter buffer and not at the socket is our own
/// receiving; one at the other side's socket and not its payloader is its sending.
/// Every RTP packet counts: the connection carries one sound (Opus, or Opus inside RED with
/// its own payload type: `crate::fec`; RED's timestamp is the newest piece's). RTCP is left out
/// (its packet types 192-223 read as payload types 64-95, RFC 5761).
pub fn watch_sockets(webrtc: &gst::Element, label: String, rate: u32) {
    let ours_pt = |pt: u8| !(64..=95).contains(&pt);
    if off() {
        return;
    }
    let Some(bin) = webrtc.downcast_ref::<gst::Bin>() else { return };
    let delay: Arc<Mutex<Delay>> = Arc::default();
    // (packets, max ms, over 50 ms, over 150 ms)
    let out: Arc<Mutex<(u64, f64, u64, u64)>> = Arc::default();
    let (d, o) = (delay.clone(), out.clone());
    let start = Instant::now();
    bin.connect_deep_element_added(move |_, _, e| {
        let Some(f) = e.factory() else { return };
        if f.name() == "nicesrc" {
            let d = d.clone();
            if let Some(pad) = e.static_pad("src") {
                pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, info| {
                    let arrival = start.elapsed().as_secs_f64() * 1000.0;
                    let one = |b: &gst::BufferRef| {
                        if let Ok(rtp) = gst_rtp::RTPBuffer::from_buffer_readable(b) {
                            if ours_pt(rtp.payload_type()) {
                                d.lock().unwrap().feed(rate, rtp.timestamp(), arrival);
                            }
                        }
                    };
                    match &info.data {
                        Some(gst::PadProbeData::Buffer(b)) => one(b),
                        Some(gst::PadProbeData::BufferList(l)) => l.iter().for_each(|b| one(b)),
                        _ => {}
                    }
                    gst::PadProbeReturn::Ok
                });
            }
        } else if f.name() == "nicesink" {
            let (o, el) = (o.clone(), e.downgrade());
            if let Some(pad) = e.static_pad("sink") {
                pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, info| {
                    let Some(now) = el.upgrade().and_then(|e| e.current_running_time()) else { return gst::PadProbeReturn::Ok };
                    let one = |b: &gst::BufferRef| {
                        // RTP of ours only (RTCP and others have no capture time to go by).
                        let ours = gst_rtp::RTPBuffer::from_buffer_readable(b).is_ok_and(|r| ours_pt(r.payload_type()));
                        if let (true, Some(ts)) = (ours, b.pts()) {
                            let ms = (now.nseconds() as f64 - ts.nseconds() as f64) / 1e6;
                            let mut s = o.lock().unwrap();
                            s.0 += 1;
                            s.1 = s.1.max(ms);
                            s.2 += u64::from(ms > 50.0);
                            s.3 += u64::from(ms > 150.0);
                        }
                    };
                    match &info.data {
                        Some(gst::PadProbeData::Buffer(b)) => one(b),
                        Some(gst::PadProbeData::BufferList(l)) => l.iter().for_each(|b| one(b)),
                        _ => {}
                    }
                    gst::PadProbeReturn::Ok
                });
            }
        }
    });
    let weak = webrtc.downgrade();
    let _ = std::thread::Builder::new().name("diag-sockets".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(60));
        if weak.upgrade().is_none() {
            return;
        }
        let (n, max, over) = delay.lock().unwrap().take();
        if n > 0 {
            eprintln!("diag delay {label} at the socket: last minute {n} packets, late on the way by up to {max:.0} ms; over 50 ms {}, over 150 ms {}, over 300 ms {}", over[0], over[1], over[2]);
        }
        let (n, max, o50, o150) = std::mem::take(&mut *out.lock().unwrap());
        if n > 0 {
            eprintln!("diag send {label} at the socket: last minute {n} packets, from capture to the socket up to {max:.0} ms; over 50 ms {o50}, over 150 ms {o150}");
        }
    });
}

/// Counts what a leaky queue throws away (its "overrun"), logged once a minute when any.
/// Once, when `sink` has its format: the rate, channels and sample format it takes. A rate
/// other than the stream's 48 kHz means a resampler before it (its own timestamp tolerance,
/// ~31 ms at 48 kHz in, applies to every break in the stream's timing).
pub fn watch_output_format(sink: &gst::Element, label: &'static str) {
    let Some(pad) = sink.static_pad("sink") else { return };
    let told = std::sync::atomic::AtomicBool::new(false);
    pad.connect_notify(Some("caps"), move |pad, _| {
        let Some(caps) = pad.current_caps() else { return };
        let Some(s) = caps.structure(0) else { return };
        if told.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        eprintln!(
            "{label}: the speakers take {} Hz, {} channels, {}",
            s.get::<i32>("rate").unwrap_or(0),
            s.get::<i32>("channels").unwrap_or(0),
            s.get::<&str>("format").unwrap_or("?")
        );
    });
}

/// At most once a minute, whoever calls it (the viewer's and the sender's minute logs): the
/// network adapters in use, when they changed, and the Wi-Fi link's state if one is up (no
/// network names). A hold on the way that comes with a weak or slow Wi-Fi link shows here.
pub fn net_minute() {
    static LAST: Mutex<Option<(Instant, String)>> = Mutex::new(None);
    let mut g = LAST.lock().unwrap();
    if g.as_ref().is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(55)) {
        return;
    }
    let adapters = crate::platform::adapters_report();
    if g.as_ref().is_none_or(|(_, a)| *a != adapters) {
        eprintln!("net: adapters up: {adapters}");
    }
    if let Some(w) = crate::platform::wifi_report() {
        eprintln!("net: {w}");
    }
    crate::platform::wifi_refresh();
    cpu_minute();
    *g = Some((Instant::now(), adapters));
}

/// The CPU over a minute, from one-second samples: this process in % of one core and the
/// whole machine in % of all its cores, each as a mean and the busiest second. A voice that
/// breaks while the machine is busy (a game loading) shows next to it.
pub struct CpuMeter {
    cores: f64,
    last: Option<(Instant, u64, u64, u64)>,
    n: u32,
    proc_sum: f64,
    proc_max: f64,
    sys_sum: f64,
    sys_max: f64,
}

impl CpuMeter {
    pub fn new(cores: usize) -> Self {
        Self { cores: cores.max(1) as f64, last: None, n: 0, proc_sum: 0.0, proc_max: 0.0, sys_sum: 0.0, sys_max: 0.0 }
    }

    /// Times so far (100 ns units: this process, the machine busy, the machine in all).
    pub fn sample(&mut self, now: Instant, proc: u64, busy: u64, total: u64) {
        if let Some((t, p0, b0, a0)) = self.last {
            let wall = now.duration_since(t).as_secs_f64() * 1e7;
            if wall > 0.0 && total > a0 {
                let p = 100.0 * proc.saturating_sub(p0) as f64 / wall;
                let s = 100.0 * busy.saturating_sub(b0) as f64 / (total - a0) as f64;
                self.n += 1;
                self.proc_sum += p;
                self.proc_max = self.proc_max.max(p);
                self.sys_sum += s;
                self.sys_max = self.sys_max.max(s);
            }
        }
        self.last = Some((now, proc, busy, total));
    }

    /// The line for the samples since the last one (None without any); they start over.
    pub fn take_line(&mut self) -> Option<String> {
        if self.n == 0 {
            return None;
        }
        let n = f64::from(self.n);
        let line = format!(
            "diag cpu, last minute: Backseat {:.0} % of one core (busiest second {:.0}), the machine {:.0} % of its {} cores (busiest second {:.0})",
            self.proc_sum / n,
            self.proc_max,
            self.sys_sum / n,
            self.cores,
            self.sys_max
        );
        (self.n, self.proc_sum, self.proc_max, self.sys_sum, self.sys_max) = (0, 0.0, 0.0, 0.0, 0.0);
        Some(line)
    }
}

/// Asks for the CPU line: logged once a minute while anything asked within the last 90 s
/// (voice, a stream's minute logs), so an idle app writes none. The sampling thread starts
/// on the first call and samples every second.
pub fn cpu_minute() {
    static WANTED: Mutex<Option<Instant>> = Mutex::new(None);
    static STARTED: std::sync::Once = std::sync::Once::new();
    *WANTED.lock().unwrap() = Some(Instant::now());
    if off() {
        return;
    }
    STARTED.call_once(|| {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let _ = std::thread::Builder::new().name("diag-cpu".into()).spawn(move || {
            let mut m = CpuMeter::new(cores);
            let mut since = Instant::now();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let Some((p, b, t)) = crate::platform::cpu_times() else { return };
                let now = Instant::now();
                m.sample(now, p, b, t);
                if now.duration_since(since) >= Duration::from_secs(60) {
                    since = now;
                    let wanted = WANTED.lock().unwrap().is_some_and(|w| w.elapsed() < Duration::from_secs(90));
                    if let (Some(line), true) = (m.take_line(), wanted) {
                        eprintln!("{line}");
                    }
                }
            }
        });
    });
}

pub fn watch_queue_drops(queue: &gst::Element, name: String) {
    let n = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let n2 = n.clone();
    queue.connect("overrun", false, move |_| {
        n2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        None
    });
    let weak = queue.downgrade();
    let _ = std::thread::Builder::new().name("diag-queue".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(60));
        if weak.upgrade().is_none() {
            return;
        }
        let k = n.swap(0, std::sync::atomic::Ordering::Relaxed);
        if k > 0 {
            eprintln!("diag queue {name}: full {k} times in the last minute (dropping its oldest)");
        }
    });
}

/// Speech the microphone's own processing removed (2026-12-04: a friend heard the voice cut
/// now and then while the network and his output were clean). The sound is compared in 200 ms
/// windows at three points: as captured, after the echo canceller (webrtcdsp: echo, noise,
/// gain) and as sent (after the denoiser). A window with speech at the microphone (over
/// `SPEECH_DB`) that comes out more than `CUT_DB` quieter from a stage was cut by it.
pub struct MicCuts {
    stages: [MicStage; 3],
    /// Samples the denoiser holds back (its output is that much later): skipped once at the
    /// last point so its windows line up with the others.
    skip: usize,
    speech: u32,
    windows: u32,
    cut_dsp: u32,
    cut_denoiser: u32,
    /// When the cuts of this minute were (first few).
    when: Vec<Instant>,
}

#[derive(Default)]
struct MicStage {
    sum: f64,
    n: usize,
    done: std::collections::VecDeque<f64>,
}

impl MicCuts {
    pub const WINDOW: usize = 9600;
    pub const SPEECH_DB: f64 = -45.0;
    pub const CUT_DB: f64 = 25.0;

    pub fn new(denoiser_delay: usize) -> Self {
        Self { stages: Default::default(), skip: denoiser_delay, speech: 0, windows: 0, cut_dsp: 0, cut_denoiser: 0, when: Vec::new() }
    }

    /// S16LE mono at `stage` (0: captured, 1: after the canceller, 2: as sent).
    pub fn feed(&mut self, stage: usize, bytes: &[u8], now: Instant) {
        let mut start = 0;
        if stage == 2 && self.skip > 0 {
            start = self.skip.min(bytes.len() / 2);
            self.skip -= start;
        }
        let st = &mut self.stages[stage];
        for v in bytes[start * 2..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f64 / 32768.0) {
            st.sum += v * v;
            st.n += 1;
            if st.n == Self::WINDOW {
                st.done.push_back(10.0 * (st.sum / Self::WINDOW as f64).max(1e-12).log10());
                st.sum = 0.0;
                st.n = 0;
            }
        }
        while self.stages.iter().all(|s| !s.done.is_empty()) {
            let [r, a, o] = [0, 1, 2].map(|i| self.stages[i].done.pop_front().unwrap());
            self.windows += 1;
            if r < Self::SPEECH_DB {
                continue;
            }
            self.speech += 1;
            let cut = if a < r - Self::CUT_DB {
                self.cut_dsp += 1;
                true
            } else if o < a - Self::CUT_DB {
                self.cut_denoiser += 1;
                true
            } else {
                false
            };
            if cut && self.when.len() < 8 {
                self.when.push(now);
            }
        }
    }

    /// The minute's line (None without speech), and the counts start over.
    pub fn take_line(&mut self, now: Instant) -> Option<String> {
        let line = (self.speech > 0).then(|| {
            let when = self.when.iter().map(|t| format!("-{}s", now.duration_since(*t).as_secs())).collect::<Vec<_>>().join(" ");
            format!(
                "diag mic, last minute: speech in {} of {} 200-ms windows; cut by the echo/noise processing {}, by the denoiser {}{}",
                self.speech,
                self.windows,
                self.cut_dsp,
                self.cut_denoiser,
                if when.is_empty() { String::new() } else { format!(" (at {when})") }
            )
        });
        self.speech = 0;
        self.windows = 0;
        self.cut_dsp = 0;
        self.cut_denoiser = 0;
        self.when.clear();
        line
    }
}

/// `MicCuts` on the microphone's chain: `captured` (before the canceller), `after_dsp` (after
/// it) and `sent` (after the denoiser; the same as `after_dsp` without one), logged once a
/// minute when there was speech.
pub fn watch_mic_cuts(captured: &gst::Pad, after_dsp: &gst::Pad, sent: &gst::Pad, denoiser_delay: usize) {
    if off() {
        return;
    }
    let st = Arc::new(Mutex::new((MicCuts::new(denoiser_delay), Instant::now())));
    for (stage, pad) in [captured, after_dsp, sent].into_iter().enumerate() {
        let st = st.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            let Some(m) = info.buffer().and_then(|b| b.map_readable().ok()) else { return gst::PadProbeReturn::Ok };
            let now = Instant::now();
            let mut g = st.lock().unwrap();
            g.0.feed(stage, m.as_slice(), now);
            if stage == 0 && now.duration_since(g.1) >= Duration::from_secs(60) {
                g.1 = now;
                if let Some(line) = g.0.take_line(now) {
                    eprintln!("{line}");
                }
            }
            gst::PadProbeReturn::Ok
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    /// Packets every 20 ms (48 kHz) on time, then 10 held 200 ms by a queue on the way and let
    /// out together: they come up to 200 ms late, the rest on time; the timestamp's wrap is no
    /// jump. Spoiled: STREAMER_DEBUG_DELAY_BLIND.
    #[test]
    fn a_queue_on_the_way_is_seen() {
        let mut d = Delay::default();
        let start = u32::MAX - 48_000; // wraps a second in
        for i in 0..200u32 {
            let ts = start.wrapping_add(i * 960);
            let sent = i as f64 * 20.0;
            // Packets 100..110 wait in a queue and come together 230 ms after packet 100 was
            // sent (200 ms later than the usual 30): 200, 180, 160 ... ms late.
            let arrival = if (100..110).contains(&i) { 100.0 * 20.0 + 230.0 + (i - 100) as f64 * 0.1 } else { sent + 30.0 };
            d.feed(48_000, ts, arrival);
        }
        let (packets, max, over) = d.take();
        assert_eq!(packets, 200);
        assert!((max - 200.0).abs() < 1.0, "the queue's 200 ms: {max}");
        assert_eq!(over, [8, 3, 0], "late over 50 / 150 / 300 ms");
        // Steady packets next minute: nothing late.
        for i in 200..400u32 {
            d.feed(48_000, start.wrapping_add(i * 960), i as f64 * 20.0 + 30.0);
        }
        let (_, max, over) = d.take();
        assert!(max < 1.0 && over == [0, 0, 0], "{max} {over:?}");
        // The sender starts over: its timestamps jump back an hour. Not an hour late.
        let back = start.wrapping_add(400 * 960).wrapping_sub(48_000 * 3600);
        for i in 0..100u32 {
            d.feed(48_000, back.wrapping_add(i * 960), (400 + i) as f64 * 20.0 + 30.0);
        }
        let (_, max, _) = d.take();
        assert!(max < 1.0, "a new source counted as late: {max} ms");
    }

    /// Continuous 10 ms buffers: no breaks; a 10 ms hole and a 15 ms step back are seen with
    /// their size. Spoiled: STREAMER_DEBUG_DIAG_BLIND.
    #[test]
    fn breaks_are_seen() {
        let mut s = TsStats::default();
        for i in 0..10 {
            assert_eq!(s.feed(Some(i * 10 * MS), Some(10 * MS), false), None);
        }
        assert_eq!(s.feed(Some(110 * MS), Some(10 * MS), false), Some(Break::Gap(10.0)));
        assert_eq!(s.feed(Some(105 * MS), Some(10 * MS), true), Some(Break::Overlap(15.0)));
        assert_eq!(s.feed(Some(116 * MS), Some(10 * MS), false), None, "1 ms of rounding is not a break");
        let t = s.take();
        assert_eq!((t.buffers, t.gaps, t.overlaps, t.disconts), (13, 1, 1, 1));
        assert_eq!(s.feed(Some(126 * MS), Some(10 * MS), false), None, "the next minute goes on from the last buffer");
    }
}

#[cfg(test)]
mod mic_cut_tests {
    use super::MicCuts;
    use std::time::Instant;

    /// 200 ms of a tone at `db` dBFS (RMS), S16LE mono.
    fn win(db: f64) -> Vec<u8> {
        let amp = 10f64.powf(db / 20.0) * 2f64.sqrt() * 32767.0;
        (0..MicCuts::WINDOW).flat_map(|i| ((amp * (i as f64 * 0.0577).sin()) as i16).to_le_bytes()).collect()
    }

    /// Speech that comes out of a stage 30 dB quieter is a cut by that stage; 10 dB quieter
    /// (noise suppression on speech) and quiet windows are not; the denoiser's delay is
    /// skipped at the last point; the counts start over after the line.
    #[test]
    fn cuts_are_counted_by_stage() {
        let now = Instant::now();
        let mut m = MicCuts::new(1440);
        m.feed(2, &vec![0u8; 1440 * 2], now);
        // (captured, after the canceller, sent) per window. The denoiser's cut comes right after a loud window: without the skip its window would hold 30 ms of that one.
        for (r, a, o) in [(-30.0, -28.0, -29.0), (-30.0, -29.0, -60.0), (-30.0, -62.0, -62.0), (-30.0, -40.0, -42.0), (-70.0, -90.0, -90.0)] {
            m.feed(0, &win(r), now);
            m.feed(1, &win(a), now);
            m.feed(2, &win(o), now);
        }
        let line = m.take_line(now).unwrap();
        assert!(line.contains("speech in 4 of 5 200-ms windows; cut by the echo/noise processing 1, by the denoiser 1 (at -0s -0s)"), "{line}");
        assert_eq!(m.take_line(now), None, "the next minute starts from nothing");
    }
}

#[cfg(test)]
mod cpu_tests {
    use super::CpuMeter;
    use std::time::{Duration, Instant};

    /// Two seconds: this process used 0.5 s then 1.5 s of CPU (50 % and 150 % of one core);
    /// the machine (8 cores) was busy 25 % then 75 %. Mean and busiest second of each; nothing
    /// before the second sample and after the line.
    #[test]
    fn cpu_line_means_and_peaks() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let mut m = CpuMeter::new(8);
        m.sample(s(0), 0, 0, 0);
        assert_eq!(m.take_line(), None);
        // The machine's total per second: 8 cores x 1e7.
        m.sample(s(1), 5_000_000, 20_000_000, 80_000_000);
        m.sample(s(2), 20_000_000, 80_000_000, 160_000_000);
        let line = m.take_line().unwrap();
        assert_eq!(line, "diag cpu, last minute: Backseat 100 % of one core (busiest second 150), the machine 50 % of its 8 cores (busiest second 75)");
        assert_eq!(m.take_line(), None);
    }
}
