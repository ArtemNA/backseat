//! Voice chat in a room: everyone in voice talks with everyone else in voice, each pair over
//! its one connection (`crate::link`; a mesh: rooms are small, ~32 kbit/s per pair). One member's bad
//! link stays on its own pairs: its send queue drops, and the mixer does not wait for it.
//!
//! microphone -> webrtcdsp (echo, noise, gain) -> volume (mute) -> opusenc -> tee
//!     tee -> leaky queue -> rtpopuspay -> the pair's connection (one per peer)
//! the pair's connection -> depay -> opusdec -> volume (per peer) -> audiomixer
//!     audiomixer -> webrtcechoprobe (what the speakers play, for the echo canceller)
//!                -> volume (deafen) -> speakers
//!
//! The speakers are played by this process, and the stream's system-sound capture leaves
//! out our own process tree (host.rs), so the voices never go into a stream.

use crate::signal::Outbox;
use gst::prelude::*;
use protocol::PeerId;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const VOICE_PT: u32 = 111;
use crate::playback::ECHO_PROBE;
const RATE: i32 = 48_000;

#[derive(Clone, Debug)]
pub struct VoiceConfig {
    /// Opus bitrate.
    pub kbit: u32,
    /// Receive jitter buffer, ms.
    pub latency_ms: u32,
    /// Test only: a steady tone at this frequency instead of the microphone; noise
    /// suppression and gain control off (they would take a steady tone for noise).
    pub test_tone: Option<f64>,
    /// Test only: no sound device out; levels are still measured.
    pub silent: bool,
    /// The microphone (a device id from `playback::devices(true)`), None for the system's.
    pub mic: Option<String>,
    /// Echo cancelling, noise suppression and gain control, as the settings say.
    pub dsp: DspConfig,
    /// How it starts (`set_mic_muted`, `set_transmit`): told later, the first moments of a
    /// microphone that is off would be sent.
    pub mic_off: bool,
    pub transmit: bool,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self { kbit: 32, latency_ms: 60, test_tone: None, silent: false, mic: None, dsp: DspConfig::default(), mic_off: false, transmit: true }
    }
}

/// What the microphone's processing does (Settings -> Voice).
#[derive(Clone, Debug, PartialEq)]
pub struct DspConfig {
    /// Takes what the speakers play out of the microphone.
    pub echo_cancel: bool,
    /// Noise suppression level as webrtcdsp names it ("low", "moderate", "high",
    /// "very-high"), in place of DeepFilterNet; None: none of webrtcdsp's.
    pub noise: Option<String>,
    /// Evens out the microphone's loudness.
    pub auto_gain: bool,
    /// The DeepFilterNet3 denoiser (a neural network) after the processing.
    pub deepfilter: bool,
    /// How hard it cuts: 0 strong, 1 medium, 2 soft (`denoise::strength`).
    pub deepfilter_strength: u8,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self { echo_cancel: true, noise: None, auto_gain: true, deepfilter: true, deepfilter_strength: 1 }
    }
}

/// webrtcdsp's noise suppression levels.
pub const WEBRTC_LEVELS: [&str; 4] = ["low", "moderate", "high", "very-high"];

impl DspConfig {
    /// Noise and gain on a webrtcdsp (echo cancelling is set by the caller). `tested`: a
    /// steady test tone, which both would take for noise: off.
    pub fn apply(&self, dsp: &gst::Element, tested: bool) {
        let noise = self.noise.as_deref().filter(|_| !tested);
        // Only webrtcdsp's own level names: another (a newer version's choice in the shared
        // settings) panicked inside GStreamer's setter and took the app down.
        let noise = match noise {
            Some(l) if !WEBRTC_LEVELS.contains(&l) => {
                eprintln!("voice: unknown noise suppression level {l:?}, none");
                None
            }
            n => n,
        };
        dsp.set_property("noise-suppression", noise.is_some());
        if let Some(level) = noise {
            dsp.set_property_from_str("noise-suppression-level", level);
        }
        dsp.set_property("gain-control", self.auto_gain && !tested);
        dsp.set_property("high-pass-filter", true);
    }

    /// The elements after webrtcdsp (S16LE mono in, S16LE mono out): DeepFilterNet when
    /// chosen, else none. `tested`: a steady test tone, which it would take for noise: none.
    /// The network not loading leaves the voice as it is (logged), not without a microphone.
    pub fn after(&self, tested: bool) -> Result<Vec<gst::Element>, String> {
        if !self.deepfilter || tested {
            return Ok(vec![]);
        }
        crate::denoise::set_strength(self.deepfilter_strength);
        let dfn = match crate::denoise::element(self.deepfilter_strength) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("voice: no denoiser: {e}");
                return Ok(vec![]);
            }
        };
        let mk = |f: &str| gst::ElementFactory::make(f).build().map_err(|e| format!("{f}: {e}"));
        let f32 = gst::Caps::builder("audio/x-raw").field("format", "F32LE").field("rate", RATE).field("channels", 1i32).field("layout", "interleaved").build();
        let s16 = gst::Caps::builder("audio/x-raw").field("format", "S16LE").field("rate", RATE).field("channels", 1i32).field("layout", "interleaved").build();
        let cf = |c: gst::Caps| gst::ElementFactory::make("capsfilter").property("caps", c).build().unwrap();
        Ok(vec![mk("audioconvert")?, cf(f32), dfn, mk("audioconvert")?, cf(s16)])
    }
}

/// A sound level, updated every 100 ms: for "who is speaking" and the gates.
#[derive(Default)]
pub struct Level {
    acc: Mutex<(f64, u64, Option<Instant>)>,
    /// dBFS of the last 100 ms, -100 for silence, stored as bits.
    last: std::sync::atomic::AtomicU64,
    /// When `last` was measured, ms since `epoch()`.
    at: std::sync::atomic::AtomicU64,
    /// The loudest 100 ms since `take_max`, as bits (0: none).
    max: std::sync::atomic::AtomicU64,
}

fn epoch() -> Instant {
    static E: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *E.get_or_init(Instant::now)
}

impl Level {
    fn feed(&self, samples: &[u8]) {
        let mut a = self.acc.lock().unwrap();
        for s in samples.chunks_exact(2) {
            let v = i16::from_le_bytes([s[0], s[1]]) as f64 / 32768.0;
            a.0 += v * v;
            a.1 += 1;
        }
        let start = *a.2.get_or_insert_with(Instant::now);
        if start.elapsed() >= Duration::from_millis(100) && a.1 > 0 {
            let db = 20.0 * (a.0 / a.1 as f64).sqrt().max(1e-5).log10();
            self.last.store(db.to_bits(), Ordering::Relaxed);
            self.at.store(epoch().elapsed().as_millis() as u64, Ordering::Relaxed);
            let m = self.max.load(Ordering::Relaxed);
            if m == 0 || db > f64::from_bits(m) {
                self.max.store(db.to_bits(), Ordering::Relaxed);
            }
            *a = (0.0, 0, Some(Instant::now()));
        }
    }

    /// dBFS of the last 100 ms of sound (-100: nothing, or nothing for 600 ms). 600, not 300: a
    /// voice can reach the mixer in clumps, ~290 ms with nothing between
    /// (see the stamping in `receive`), and read as silence at 300 (2026-12-03). Muted or gated
    /// sound still comes (silent pieces), so a speaker still goes quiet at once.
    pub fn db(&self) -> f64 {
        if epoch().elapsed().as_millis() as u64 > self.at.load(Ordering::Relaxed) + 600 {
            return -100.0;
        }
        match self.last.load(Ordering::Relaxed) {
            0 => -100.0,
            b => f64::from_bits(b),
        }
    }

    /// The loudest 100 ms since the last call (-100: none).
    pub fn take_max(&self) -> f64 {
        match self.max.swap(0, Ordering::Relaxed) {
            0 => -100.0,
            b => f64::from_bits(b),
        }
    }

    /// Measures S16 mono buffers passing `pad`.
    fn watch(self: &Arc<Self>, pad: &gst::Pad) {
        let me = self.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(map) = info.buffer().and_then(|b| b.map_readable().ok()) {
                me.feed(map.as_slice());
            }
            gst::PadProbeReturn::Ok
        });
    }
}

struct Peer {
    /// The pair's one connection, which carries it (`crate::link`), and what takes its sound there.
    pair: Arc<crate::link::Peer>,
    vin: Arc<VoiceIn>,
    /// Send side: queue and payloader, and the tee pad feeding them.
    send: Vec<gst::Element>,
    tee_pad: gst::Pad,
    /// Receive side, made when the peer's audio arrives, and its pad on the shared mixer.
    recv: Arc<Mutex<Option<(Vec<gst::Element>, gst::Pad)>>>,
    level: Arc<Level>,
    link: Arc<dyn Outbox>,
    /// How long our sound took from the encoder's input to the network for them since the
    /// last report: (sum of ms, pieces).
    send_ms: Arc<Mutex<(f64, u32)>>,
}

/// Mouth to ear with one member, in parts (ms), for the member's menu. Their part is what
/// they tell us (capture, noise suppression, encoder, their queues); None until told (an
/// older version tells nothing).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PeerLatency {
    pub theirs: Option<f64>,
    /// Half the round trip of our connection with them.
    pub network: Option<f64>,
    /// What waits before our mixer now. (The jitter buffer's setting is not added: it lets
    /// pieces that come in order through at once, and holds only for a missing one; the wait
    /// before the mixer shows what was held. With it the menu read ~50 ms above a measure of
    /// mouth to mixer, 2026-11-29.)
    pub buffer: f64,
    /// From our mixer's input to the speakers: its room for a late piece, the rest of the
    /// output's wait and the device's buffer.
    pub output: f64,
}

impl PeerLatency {
    pub fn total(&self) -> f64 {
        self.theirs.unwrap_or(0.0) + self.network.unwrap_or(0.0) + self.buffer + self.output
    }
}

/// What a member's menu shows, per member: (their part, the round trip, what waits
/// before our mixer).
#[derive(Clone, Copy, Debug, Default)]
struct LatNow {
    /// Their part and when it came (older than `LAT_STALE`: not shown).
    theirs: Option<(f64, Instant)>,
    /// The round trip, and when its report came (older than `REPORT_STALE`: not shown).
    network: Option<(RoundTrip, Instant)>,
    wait: f64,
}

/// A round trip and which report told it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RoundTrip {
    ms: f64,
    /// The report's (last sender report, delay since it): no two reports have the same.
    report: (u32, u32),
}

impl LatNow {
    /// What the connection says now (Some(None): it knows none yet), or that it did not answer
    /// in time (`told` None: what it said last stays). It repeats its last report for as long as
    /// it lives, so the time is that of the report's first showing.
    fn round_trip(&mut self, told: Option<Option<RoundTrip>>, now: Instant) {
        match (told, &self.network) {
            (None, _) => {}
            (Some(Some(new)), Some((old, _))) if new.report == old.report => {}
            (Some(new), _) => self.network = new.map(|r| (r, now)),
        }
    }

    /// Half the round trip.
    fn network_at(&self, now: Instant) -> Option<f64> {
        self.network.filter(|(_, at)| now.duration_since(*at) < REPORT_STALE).map(|(r, _)| r.ms / 2.0)
    }
}

/// The message with our part of the delay to them, in ms.
pub(crate) const DELAY: &str = "lat";
/// How often our part of the delay is told and the parts renewed.
const LAT_EVERY: Duration = Duration::from_secs(2);
/// Their part older than this is not shown (they stopped telling: no sound goes out, say).
const LAT_STALE: Duration = Duration::from_secs(7);
/// Reports come every 3 to 9 s, on an overloaded computer up to 20 s apart: none for so long
/// means that nothing comes from them.
const REPORT_STALE: Duration = Duration::from_secs(30);

/// The round trip (ms) of `webrtc`'s sound, from its RTCP reports (Some(None): none came yet).
/// None: the stats did not come within 300 ms (a connection being torn down: the reports for
/// the other peers go on).
fn round_trip_ms(webrtc: &gst::Element) -> Option<Option<RoundTrip>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let promise = gst::Promise::with_change_func(move |reply| {
        if let Ok(Some(r)) = reply {
            let _ = tx.send(r.to_owned());
        }
    });
    webrtc.emit_by_name::<()>("get-stats", &[&None::<gst::Pad>, &promise]);
    let reply = rx.recv_timeout(Duration::from_millis(300)).ok()?;
    Some(round_trip_in(&reply))
}

/// The longest round trip (ms) in webrtcbin's stats. GStreamer says 0 both before a report told
/// it anything and for a round trip shorter than the clock's step (a home network, the same PC).
/// The two differ in the report itself: its "last sender report" is 0 only in the first case.
fn round_trip_in(stats: &gst::StructureRef) -> Option<RoundTrip> {
    stats
        .iter()
        .filter_map(|(_, v)| v.get::<gst::Structure>().ok())
        .filter_map(|s| {
            let rtt = s.get::<f64>("round-trip-time").ok()?;
            let source = s.get::<gst::Structure>("gst-rtpsource-stats").ok();
            let field = |name: &str| source.as_ref().and_then(|r| r.get::<u32>(name).ok()).unwrap_or(0);
            let report = (field("rb-lsr"), field("rb-dlsr"));
            (rtt > 0.0 || report.0 != 0).then_some(RoundTrip { ms: rtt * 1000.0, report })
        })
        .max_by(|a, b| a.ms.total_cmp(&b.ms))
}

/// The "hi" payload of a fresh join into voice: whoever has a connection with the sender
/// already (a leftover from before a crash, a broken link) starts it over. A plain "hi" (an
/// answer, or "I am still here") leaves a working connection as it is.
pub const JOIN: &str = "join";

/// How a voice connection with a peer stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Being made (or made again after it broke).
    Connecting,
    /// Not up; a hole in the NAT is being punched for it.
    Punching,
    /// Up, the usual way.
    Direct,
    /// Up through a punched hole.
    Punched,
    /// Up over the relay (TURN): nothing direct worked.
    Relayed,
}

pub struct Voice {
    /// Wi-Fi's low-latency mode while in voice (`platform::WifiGuard`).
    _wifi: crate::platform::WifiGuard,
    /// The process's shared output pipeline: the voice lives inside it (one clock, the
    /// peers' sound straight into its mixer, the echo probe next to the canceller).
    pipeline: gst::Pipeline,
    mixer: gst::Element,
    /// The microphone and its echo canceller (a pipeline of their own).
    mic_pipe: gst::Pipeline,
    /// The send chain in the shared pipeline (encoder, fan-out), removed when the voice stops.
    mic: Vec<gst::Element>,
    mute: gst::Element,
    tee: gst::Element,
    /// Stops the test room's feeding thread.
    room_stop: Arc<AtomicBool>,
    cfg: VoiceConfig,
    peers: Mutex<HashMap<PeerId, Peer>>,
    /// Peers whose connection is being built now, outside the `peers` lock (`claim`), and the
    /// signal when one is done: what asks about that one peer waits for it (`wait_added`),
    /// the UI's readers of every peer do not.
    adding: Mutex<std::collections::HashSet<PeerId>>,
    added: std::sync::Condvar,
    mic_level: Arc<Level>,
    /// The microphone before the echo canceller (gates: the echo is there to cancel).
    raw_level: Arc<Level>,
    stopped: AtomicBool,
    /// Sound off: every peer's volume element muted, now and for peers that come later.
    deafened: Arc<AtomicBool>,
    /// Microphone off by the user, and whether we may send now (push-to-talk: the key is
    /// down; otherwise always). Sound goes out only when not muted and allowed.
    mic_muted: AtomicBool,
    transmit: AtomicBool,
    /// Held while the two are applied (`apply_mic`).
    mic_applying: Mutex<()>,
    /// Loudness per peer (1: as received), kept for a peer whose sound comes later.
    volumes: Arc<Mutex<HashMap<PeerId, f64>>>,
    /// Peers muted here (their sound off for us only; their volume kept).
    muted_peers: Arc<Mutex<std::collections::HashSet<PeerId>>>,
    /// Mouth-to-ear parts per peer, renewed every `LAT_EVERY` (`report_latency`).
    lat: Mutex<HashMap<PeerId, LatNow>>,
    /// Capture to the encoder (`mic_ms` in `new`), and its last mean.
    mic_ms: Arc<Mutex<(f64, u32)>>,
    mic_mean: Mutex<Option<f64>>,
    /// Our output's latency (ms), renewed with `lat`.
    out_ms: std::sync::atomic::AtomicU64,
    /// Voice activity threshold (`Gate`): below it for a while, silence goes out.
    gate: Arc<Gate>,
    /// Told when the microphone fails (unplugged, taken away).
    on_mic_error: Arc<Mutex<Option<Box<dyn Fn(String) + Send + Sync>>>>,
}

/// Voice activity: the microphone (after noise suppression) opens above a threshold and
/// stays open 300 ms after the sound falls below it, so word ends are not cut.
#[derive(Default)]
pub struct Gate {
    /// Threshold dBFS as bits, 0 for none (always open).
    threshold: std::sync::atomic::AtomicU64,
    /// The level of each 10 ms before the gate, dBFS as bits (for the settings' meter).
    level: std::sync::atomic::AtomicU64,
    /// The loudest 10 ms before the gate since `take_max`, as bits (0: none).
    max: std::sync::atomic::AtomicU64,
    open_until: Mutex<Option<Instant>>,
}

const GATE_HOLD: Duration = Duration::from_millis(300);

impl Gate {
    fn pass(&self, data: &mut [u8]) {
        let mut sum = 0f64;
        let n = data.len() / 2;
        for s in data.chunks_exact(2) {
            let v = i16::from_le_bytes([s[0], s[1]]) as f64 / 32768.0;
            sum += v * v;
        }
        let db = if n > 0 { 20.0 * (sum / n as f64).sqrt().max(1e-5).log10() } else { -100.0 };
        self.level.store(db.to_bits(), Ordering::Relaxed);
        let m = self.max.load(Ordering::Relaxed);
        if m == 0 || db > f64::from_bits(m) {
            self.max.store(db.to_bits(), Ordering::Relaxed);
        }
        let t = self.threshold.load(Ordering::Relaxed);
        if t == 0 {
            return;
        }
        let mut until = self.open_until.lock().unwrap();
        if db >= f64::from_bits(t) {
            *until = Some(Instant::now() + GATE_HOLD);
        }
        if !until.is_some_and(|u| Instant::now() < u) {
            data.fill(0);
        }
    }

    pub fn level_db(&self) -> f64 {
        match self.level.load(Ordering::Relaxed) {
            0 => -100.0,
            b => f64::from_bits(b),
        }
    }
}

fn make(factory: &str) -> Result<gst::Element, String> {
    gst::ElementFactory::make(factory).build().map_err(|e| format!("{factory}: {e}"))
}

/// The microphone pipeline's clock: the system's. Tests only: STREAMER_DEBUG_VOICE_MIC_PPM=<n>
/// gives it one that runs n parts per million fast, so a live test source makes that much more
/// sound than a second holds, as a microphone whose crystal runs fast does (the voice delay
/// grew over a long session until joining again, 2026-11-28).
fn mic_clock() -> gst::Clock {
    let ppm = std::env::var("STREAMER_DEBUG_VOICE_MIC_PPM").ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    if ppm == 0 {
        return gst::SystemClock::obtain();
    }
    let c: gst::Clock = gst::glib::Object::new::<gst::SystemClock>().upcast();
    let now = c.internal_time();
    c.set_calibration(now, now, (1_000_000 + ppm) as u64, 1_000_000);
    eprintln!("voice: test: the microphone's clock runs {ppm} ppm fast");
    c
}

fn mono_caps() -> gst::Element {
    let caps = gst::Caps::builder("audio/x-raw").field("format", "S16LE").field("rate", RATE).field("channels", 1i32).field("layout", "interleaved").build();
    gst::ElementFactory::make("capsfilter").property("caps", &caps).build().unwrap()
}

/// Tests only: STREAMER_DEBUG_VOICE_ADD_SLOW_MS=<n>: building a peer's connection takes n ms
/// more (a slow machine or device).
fn add_slow() -> Option<Duration> {
    static V: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("STREAMER_DEBUG_VOICE_ADD_SLOW_MS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|&n| n > 0).map(Duration::from_millis))
}

/// The right to build `id`'s connection (`Voice::claim`).
enum Claim<'a> {
    /// Nothing to build: the voice stopped, or the peer is there.
    Skip,
    /// Built outside it; the id is in `adding` until this is dropped (after the insert).
    Free(Adding<'a>),
}

/// `id` in `Voice::adding` while its connection is built; out (and the waiters told) when
/// dropped, the build's failure included.
struct Adding<'a>(&'a Voice, PeerId);

impl Drop for Adding<'_> {
    fn drop(&mut self) {
        self.0.adding.lock().unwrap().remove(&self.1);
        self.0.added.notify_all();
    }
}

impl Voice {
    /// Before building `id`'s connection: checked and claimed under the `peers` lock, then
    /// built without it, so the UI's readers do not wait for
    /// it to be made and started. A second add of the same id meanwhile waits for the
    /// first and then looks again (as it waited for the lock before): it finds the peer, or
    /// builds it itself if the first one failed.
    fn claim(&self, id: PeerId) -> Claim<'_> {
        loop {
            let peers = self.peers.lock().unwrap();
            if self.stopped.load(Ordering::SeqCst) || peers.contains_key(&id) {
                return Claim::Skip;
            }
            // Lock order: `peers`, then `adding`.
            let mut a = self.adding.lock().unwrap();
            if a.insert(id) {
                return Claim::Free(Adding(self, id));
            }
            drop(peers);
            while a.contains(&id) {
                a = self.added.wait(a).unwrap();
            }
        }
    }

    /// Waits while `id`'s connection is being built: who asks about that one peer (its
    /// messages, its removal, whether it is there) sees it as when the build held the lock.
    fn wait_added(&self, id: PeerId) {
        let mut a = self.adding.lock().unwrap();
        while a.contains(&id) {
            a = self.added.wait(a).unwrap();
        }
    }

    pub fn new(cfg: VoiceConfig) -> Result<Arc<Self>, String> {
        // The peers (their connections, the sound to the speakers) live in the shared output's
        // pipeline: one clock, their sound straight into its mixer. The microphone with the
        // echo canceller has a pipeline of its own and hands what it sends over: in the shared
        // pipeline, behind the mixer, the canceller cancelled nothing (stream echo -34.9 dBFS
        // left of -32), while in a pipeline of its own it does (-60..-85, the gate).
        if cfg.silent {
            crate::playback::set_silent();
        }
        let out = crate::playback::get()?;
        let pipeline = out.pipeline().clone();
        let mixer = out.mixer().clone();
        let room_stop = Arc::new(AtomicBool::new(false));
        let mic_pipe = gst::Pipeline::with_name("voice-mic");
        mic_pipe.use_clock(Some(&mic_clock()));

        // In.
        // Tests only: STREAMER_DEBUG_VOICE_ROOM makes the microphone hear what our speakers
        // play, 40 ms later and 6 dB down, as a room would (and nothing else). Timestamped as a
        // real microphone would be: when the sound reached it, 40 ms after it was played.
        // "<delay ms>:<gain>" (default "40:0.5"); "1000:1" is an echo bot for a person to
        // hear themselves.
        let room_spec = std::env::var("STREAMER_DEBUG_VOICE_ROOM").ok();
        let room = room_spec.is_some();
        let (room_ms, room_gain) = room_spec
            .as_deref()
            .and_then(|v| v.split_once(':'))
            .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<f64>().ok()?)))
            .unwrap_or((40, 0.5));
        let src = if room {
            // What the speakers play, heard `room_ms` after it is played: a buffer plays at
            // its running time plus the pipeline's latency (when the sink renders it), so the
            // microphone hears it then plus the room's delay, stamped with that time, and is
            // handed on when the clock gets there. (Stamping on arrival from the mixer made
            // the echo come before its sound once the voice added latency to the pipeline.)
            let a = gst_app::AppSrc::builder().caps(&crate::playback::caps()).is_live(true).format(gst::Format::Time).min_latency(0).max_latency(1_000_000_000).build();
            let line: Arc<Mutex<std::collections::VecDeque<gst::Buffer>>> = Arc::default();
            let l = line.clone();
            // `tap` gives clock time (running time + base time).
            crate::playback::get()?.tap(move |b| l.lock().unwrap().push_back(b))?;
            let (feed, stop, delay, pw, mw) = (a.clone(), room_stop.clone(), gst::ClockTime::from_mseconds(room_ms), pipeline.downgrade(), mic_pipe.downgrade());
            std::thread::Builder::new()
                .name("voice-room".into())
                .spawn(move || {
                    let (mut latency, mut asked) = (gst::ClockTime::ZERO, Instant::now() - Duration::from_secs(1));
                    loop {
                    std::thread::sleep(Duration::from_millis(1));
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let (Some(_p), Some(m)) = (pw.upgrade(), mw.upgrade()) else { return };
                    // Played at the shared pipeline's running time + the speakers' latency;
                    // stamped in the microphone pipeline's time (same clock, own base time).
                    let (Some(clock), Some(base)) = (m.clock(), m.base_time()) else { continue };
                    if asked.elapsed() > Duration::from_millis(500) {
                        if let Ok(out) = crate::playback::get() {
                            latency = out.render_latency();
                        }
                        asked = Instant::now();
                    }
                    let now = clock.time();
                    loop {
                        let due = {
                            let mut q = line.lock().unwrap();
                            match q.front().and_then(|b| b.pts()) {
                                Some(at) if now >= at + latency + delay => q.pop_front(),
                                Some(_) => None,
                                // No stamp: cannot place it; dropped.
                                None => {
                                    q.pop_front();
                                    None
                                }
                            }
                        };
                        match due {
                            Some(mut b) => {
                                // Stamped `delay` after the buffer's own stamp. (Adding the speakers'
                                // latency, as a room hears it, the canceller cancelled nothing; the
                                // real microphone is measured in the voice log instead: device vs
                                // processed level.)
                                let heard = b.pts().unwrap() + delay;
                                let _ = latency;
                                {
                                    let b = b.make_mut();
                                    b.set_pts(heard.checked_sub(base));
                                    b.set_dts(gst::ClockTime::NONE);
                                }
                                let _ = feed.push_buffer(b);
                            }
                            None => break,
                        }
                    }
                    }
                })
                .unwrap();
            let bin = gst::Bin::new();
            let v = gst::ElementFactory::make("volume").property("volume", room_gain).build().unwrap();
            bin.add_many([a.upcast_ref(), &v]).unwrap();
            gst::Element::link_many([a.upcast_ref(), &v]).unwrap();
            bin.add_pad(&gst::GhostPad::with_target(&v.static_pad("src").unwrap()).unwrap()).unwrap();
            bin.upcast()
        } else {
            match cfg.test_tone {
            // Tests only: STREAMER_DEBUG_VOICE_FILE=<wav> with a test tone: that file instead
            // of the tone, at real time (speech to listen to before and after the network).
            Some(_) if std::env::var_os("STREAMER_DEBUG_VOICE_FILE").is_some() => {
                let path = std::env::var("STREAMER_DEBUG_VOICE_FILE").unwrap_or_default().replace('\\', "/");
                let desc = format!("filesrc location=\"{path}\" ! wavparse ! audioconvert ! audioresample ! audio/x-raw,format=S16LE,rate=48000,channels=1 ! identity sync=true");
                gst::parse::bin_from_description(&desc, true).map_err(|e| format!("voice file: {e}"))?.upcast()
            }
            Some(f) => gst::ElementFactory::make("audiotestsrc")
                .property_from_str("wave", "sine")
                .property("freq", f)
                .property("volume", 0.3f64)
                .property("is-live", true)
                .property("samplesperbuffer", 480i32)
                .build()
                .map_err(|e| e.to_string())?,
            None => {
                let s = make("wasapi2src")?;
                if s.has_property("low-latency") {
                    s.set_property("low-latency", false);
                }
                if let (Some(d), true) = (&cfg.mic, s.has_property("device")) {
                    s.set_property("device", d);
                }
                s
            }
            }
        };
        let dsp = make("webrtcdsp")?;
        dsp.set_property("probe", ECHO_PROBE);
        dsp.set_property("echo-cancel", cfg.dsp.echo_cancel && std::env::var_os("STREAMER_DEBUG_VOICE_NO_AEC").is_none());
        // Tests only: STREAMER_DEBUG_VOICE_FILE_AS_MIC with STREAMER_DEBUG_VOICE_FILE: the file
        // is processed as a microphone is (gain control, noise suppression, the denoiser as
        // set), not as a test tone.
        let file_as_mic = std::env::var_os("STREAMER_DEBUG_VOICE_FILE").is_some() && std::env::var_os("STREAMER_DEBUG_VOICE_FILE_AS_MIC").is_some();
        let tested = (cfg.test_tone.is_some() && !file_as_mic) || room;
        cfg.dsp.apply(&dsp, tested);
        // STREAMER_DEBUG_VOICE_DENOISE_TONE: the denoiser stays on for a test tone (which it
        // takes for noise and removes): proves it runs in the live microphone pipeline.
        let tested = tested && !(cfg.test_tone.is_some() && std::env::var_os("STREAMER_DEBUG_VOICE_DENOISE_TONE").is_some());
        let mute = gst::ElementFactory::make("volume").property("mute", cfg.mic_off || !cfg.transmit).build().unwrap();
        let opus = make("opusenc")?;
        opus.set_property_from_str("audio-type", "voice");
        opus.set_property_from_str("frame-size", "20");
        opus.set_property("bitrate", (cfg.kbit * 1000) as i32);
        opus.set_property("inband-fec", true);
        opus.set_property("packet-loss-percentage", 10i32);
        let tee = gst::ElementFactory::make("tee").property("allow-not-linked", true).build().unwrap();
        // Capture side, in its own pipeline, up to an appsink...
        let handoff = gst_app::AppSink::builder().sync(false).build();
        handoff.set_property("async", false);
        let mut inp = vec![src, make("audioconvert")?, make("audioresample")?, mono_caps(), dsp];
        // Tests only: STREAMER_DEBUG_VOICE_TONE_PULSE: the test tone speaks 1 s and pauses 0.5 s,
        // as speech has pauses (the drain drops pieces of pauses); "noise": the pauses hold
        // noise at about -40 dBFS, as a microphone without noise suppression has.
        if let (Some(_), Ok(mode)) = (cfg.test_tone, std::env::var("STREAMER_DEBUG_VOICE_TONE_PULSE")) {
            let (n, noise) = (std::sync::atomic::AtomicU64::new(0), mode == "noise");
            let seed = std::sync::atomic::AtomicU32::new(12345);
            // "short": 1.8 s of tone and a 0.2 s pause.
            let (period, on) = if mode == "short" { (200, 180) } else { (150, 100) };
            inp[3].static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                // 480 samples a buffer: 150 buffers = 1.5 s, the last 50 a pause.
                let k = n.fetch_add(1, Ordering::Relaxed);
                if k % period == 0 {
                    eprintln!("voice test: tone starts at {} ns", gst::SystemClock::obtain().time().nseconds());
                }
                if k % period >= on {
                    if let Some(b) = info.buffer_mut() {
                        if let Ok(mut m) = b.make_mut().map_writable() {
                            for c in m.as_mut_slice().chunks_exact_mut(2) {
                                let v = if noise {
                                    let x = seed.load(Ordering::Relaxed).wrapping_mul(1_103_515_245).wrapping_add(12345);
                                    seed.store(x, Ordering::Relaxed);
                                    ((x >> 16) as i16 as i32 * 570 / 32768) as i16
                                } else {
                                    0
                                };
                                c.copy_from_slice(&v.to_le_bytes());
                            }
                        }
                    }
                }
                gst::PadProbeReturn::Ok
            });
        }
        inp.extend(cfg.dsp.after(tested)?);
        inp.extend([mute.clone(), handoff.clone().upcast()]);
        mic_pipe.add_many(&inp).map_err(|e| e.to_string())?;
        gst::Element::link_many(&inp).map_err(|e| e.to_string())?;
        // ...and on in the shared pipeline: encoder and the fan-out to the peers.
        let mono = gst::Caps::builder("audio/x-raw").field("format", "S16LE").field("rate", RATE).field("channels", 1i32).field("layout", "interleaved").build();
        let send_src = gst_app::AppSrc::builder().caps(&mono).is_live(true).format(gst::Format::Time).do_timestamp(true).min_latency(0).max_latency(1_000_000_000).build();
        send_src.set_property("block", false);
        send_src.set_property_from_str("leaky-type", "downstream");
        send_src.set_max_bytes((RATE * 2 / 5) as u64); // 200 ms
        let feed = send_src.clone();
        // Capture to here (device, echo canceller, noise suppression), for our part of the delay
        // told to others: (sum of ms, pieces) since the last report.
        let mic_ms: Arc<Mutex<(f64, u32)>> = Arc::default();
        let (mm, mpw) = (mic_ms.clone(), mic_pipe.downgrade());
        handoff.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    if let Some(mut b) = sink.pull_sample().ok().and_then(|s| s.buffer_owned()) {
                        if let (Some(pts), Some(now)) = (b.pts(), mpw.upgrade().and_then(|p| p.current_running_time())) {
                            let ms = (now.nseconds() as f64 - pts.nseconds() as f64) / 1e6;
                            if (0.0..2000.0).contains(&ms) {
                                let mut m = mm.lock().unwrap();
                                m.0 += ms;
                                m.1 += 1;
                            }
                        }
                        {
                            let b = b.make_mut();
                            b.set_pts(gst::ClockTime::NONE);
                            b.set_dts(gst::ClockTime::NONE);
                        }
                        let _ = feed.push_buffer(b);
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let send = [send_src.upcast(), opus, tee.clone()];
        pipeline.add_many(&send).map_err(|e| e.to_string())?;
        gst::Element::link_many(&send).map_err(|e| e.to_string())?;
        let mic_level = Arc::new(Level::default());
        mic_level.watch(&mute.static_pad("src").unwrap());
        // The voice activity gate, after all the processing (canceller, denoiser) and before
        // mute: it opened on a whine the processing removes.
        let gate = Arc::new(Gate::default());
        let g = gate.clone();
        let gate_at = inp.len() - 3;
        inp[gate_at].static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(gst::PadProbeData::Buffer(ref mut b)) = info.data {
                let b = b.make_mut();
                if let Ok(mut m) = b.map_writable() {
                    g.pass(m.as_mut_slice());
                }
            }
            gst::PadProbeReturn::Ok
        });
        let raw_level = Arc::new(Level::default());
        raw_level.watch(&inp[4].static_pad("sink").unwrap());
        // For the log: breaks in what the microphone gives, and speech its processing removed
        // (captured, after webrtcdsp, as sent). The denoiser's output runs 1440 samples (30 ms)
        // behind (`denoise`: fft 960 - hop 480 + 2 hops of lookahead).
        crate::diag::cpu_minute();
        // The voice's own threads in Windows' Pro Audio class (the devices' threads already are,
        // in wasapi2): capture with the canceller and denoiser, the encoder.
        crate::platform::pro_audio_pad(&inp[4].static_pad("sink").unwrap(), "microphone");
        crate::platform::pro_audio_pad(&send[0].static_pad("src").unwrap(), "voice encoder");
        crate::diag::watch_ts(&inp[4].static_pad("sink").unwrap(), "microphone capture".into());
        let denoiser_delay = if inp.len() - 3 > 4 { 1440 } else { 0 };
        crate::diag::watch_mic_cuts(&inp[4].static_pad("sink").unwrap(), &inp[4].static_pad("src").unwrap(), &inp[inp.len() - 3].static_pad("src").unwrap(), denoiser_delay);

        // The echo probe is in the output from its start (`Playback::new`). A probe put in only
        // for the voice (to avoid the backlog below) cancelled nothing in the gate, cause not
        // found. Known, open: after watching a while before joining voice the probe is behind
        // and nothing is cancelled (gate -VoiceAfter 20: -34.9 dBFS left of -32).
        // The shared pipeline already plays: start the send chain downstream first.
        for e in send.iter().rev() {
            let _ = e.sync_state_with_parent();
        }
        if let Err(e) = mic_pipe.set_state(gst::State::Playing) {
            let _ = mic_pipe.set_state(gst::State::Null);
            for e in &send {
                let _ = e.set_state(gst::State::Null);
                let _ = pipeline.remove(e);
            }
            return Err(format!("cannot open the microphone: {e}"));
        }
        let on_mic_error: Arc<Mutex<Option<Box<dyn Fn(String) + Send + Sync>>>> = Arc::default();
        let tell = on_mic_error.clone();
        crate::drain_bus_with(&mic_pipe, "voice-mic", Some(Box::new(move |e: String, _| {
            if let Some(f) = tell.lock().unwrap().as_ref() {
                f(e);
            }
        })));
        let (mic_off, transmit) = (cfg.mic_off, cfg.transmit);
        let v = Arc::new(Self { _wifi: crate::platform::WifiGuard::hold(), pipeline, mixer, mic_pipe, mic: send.to_vec(), mute, tee, room_stop, cfg, peers: Mutex::default(), adding: Mutex::default(), added: std::sync::Condvar::new(), mic_level, raw_level, stopped: AtomicBool::new(false), deafened: Arc::default(), mic_muted: AtomicBool::new(mic_off), transmit: AtomicBool::new(transmit), mic_applying: Mutex::default(), volumes: Arc::default(), muted_peers: Arc::default(), lat: Mutex::default(), mic_ms, mic_mean: Mutex::default(), out_ms: Default::default(), gate, on_mic_error });
        let me = Arc::downgrade(&v);
        let _ = std::thread::Builder::new().name("voice-latency".into()).spawn(move || loop {
            std::thread::sleep(LAT_EVERY);
            let Some(v) = me.upgrade() else { return };
            if v.stopped.load(Ordering::SeqCst) {
                return;
            }
            v.report_latency();
        });
        Ok(v)
    }

    /// `f` is told the microphone's error (it was unplugged or another program took it).
    pub fn on_mic_error(&self, f: impl Fn(String) + Send + Sync + 'static) {
        *self.on_mic_error.lock().unwrap() = Some(Box::new(f));
    }

    pub fn has(&self, id: PeerId) -> bool {
        self.wait_added(id);
        self.peers.lock().unwrap().contains_key(&id)
    }

    pub fn peer_ids(&self) -> Vec<PeerId> {
        self.peers.lock().unwrap().keys().copied().collect()
    }

    /// Voice with `id` over the pair's one connection (`pair`, `crate::link`): our sound goes to
    /// its voice way in, theirs comes from it into the mixer. Nothing to negotiate, punch or
    /// start over here: the one connection does that. `link`: messages to them.
    pub fn add_peer(&self, id: PeerId, link: Arc<dyn Outbox>, pair: Arc<crate::link::Peer>) -> Result<(), String> {
        // Claimed, not held, while the chain is made: the session may ask for the same peer from
        // two threads at once, and the second one must find it (`claim`); the UI's readers
        // meanwhile do not wait.
        let _adding = match self.claim(id) {
            Claim::Skip => return Ok(()),
            Claim::Free(a) => a,
        };
        if let Some(d) = add_slow() {
            std::thread::sleep(d);
        }
        let level = Arc::new(Level::default());
        let recv: Arc<Mutex<Option<(Vec<gst::Element>, gst::Pad)>>> = Arc::default();
        let vin = Arc::new(VoiceIn {
            id,
            pipeline: self.pipeline.downgrade(),
            mixer: self.mixer.clone(),
            level: level.clone(),
            volumes: self.volumes.clone(),
            deafened: self.deafened.clone(),
            muted: self.muted_peers.clone(),
            latency_ms: self.cfg.latency_ms,
            src: Mutex::default(),
            closed: AtomicBool::new(false),
            recv: recv.clone(),
            times: Mutex::default(),
        });
        pair.set_receiver(crate::link::Route::Voice, vin.clone() as Arc<dyn crate::link::Receiver>);
        let (queue, pay, hold_q) = send_chain()?;
        let sink = crate::host::link_sink(&pair, crate::link::Route::Voice, id);
        let mut send = vec![queue.clone(), pay.clone()];
        send.extend(hold_q.clone());
        send.push(sink.clone());
        self.pipeline.add_many(&send).map_err(|e| e.to_string())?;
        let mut chain = vec![&queue, &pay];
        chain.extend(hold_q.as_ref());
        chain.push(&sink);
        gst::Element::link_many(chain).map_err(|e| e.to_string())?;
        for e in &send {
            e.sync_state_with_parent().map_err(|e| e.to_string())?;
        }
        crate::diag::watch_send(&pay, format!("voice to {id}"));
        // Our part of the delay, told to them (`report_latency`).
        let send_ms: Arc<Mutex<(f64, u32)>> = Arc::default();
        {
            let (sm, el) = (send_ms.clone(), pay.downgrade());
            pay.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                if let (Some(now), Some(pts)) = (el.upgrade().and_then(|e| e.current_running_time()), info.buffer().and_then(|b| b.pts())) {
                    let ms = (now.nseconds() as f64 - pts.nseconds() as f64) / 1e6;
                    if (0.0..2000.0).contains(&ms) {
                        let mut s = sm.lock().unwrap();
                        s.0 += ms;
                        s.1 += 1;
                    }
                }
                gst::PadProbeReturn::Ok
            });
        }
        let tee_pad = self.tee.request_pad_simple("src_%u").unwrap();
        // Spoiled variant for the gate: nothing is sent.
        if std::env::var_os("STREAMER_DEBUG_VOICE_NO_SEND").is_none() {
            tee_pad.link(&queue.static_pad("sink").unwrap()).map_err(|e| format!("voice {id}: {e:?}"))?;
        }
        // A voice stopped meanwhile waits for this build (`stop`) and then removes it.
        self.peers.lock().unwrap().insert(id, Peer { pair, vin, send, tee_pad, recv, level, link, send_ms });
        // A voice made again starts with no delay parts of the last one.
        self.lat.lock().unwrap().remove(&id);
        eprintln!("voice: {id} over the one connection");
        Ok(())
    }

    /// Ends the voice with `id`.
    pub fn remove_peer(&self, id: PeerId) {
        // One being built is removed once built (as when the build held the lock).
        self.wait_added(id);
        let Some(p) = self.peers.lock().unwrap().remove(&id) else { return };
        self.lat.lock().unwrap().remove(&id);
        let tee = &self.tee;
        // Unlink the tee pad between buffers.
        if let Some(peer) = p.tee_pad.peer() {
            let (tx, rx) = std::sync::mpsc::channel();
            p.tee_pad.add_probe(gst::PadProbeType::IDLE, move |pad, _| {
                let _ = pad.unlink(&peer);
                let _ = tx.send(());
                gst::PadProbeReturn::Remove
            });
            let _ = rx.recv_timeout(Duration::from_millis(500));
        }
        tee.release_request_pad(&p.tee_pad);
        p.pair.clear_receiver(&(p.vin.clone() as Arc<dyn crate::link::Receiver>));
        // No chain after this; one being built now is waited for (it is in `recv` then).
        p.vin.closed.store(true, Ordering::SeqCst);
        drop(p.vin.src.lock().unwrap());
        for e in &p.send {
            let _ = e.set_state(gst::State::Null);
        }
        for e in &p.send {
            let _ = self.pipeline.remove(e);
        }
        if let Some((chain, mix_pad)) = p.recv.lock().unwrap().take() {
            for e in &chain {
                let _ = e.set_state(gst::State::Null);
                let _ = self.pipeline.remove(e);
            }
            if let Ok(out) = crate::playback::get() {
                out.forget_level(&mix_pad);
            }
            self.mixer.release_request_pad(&mix_pad);
        }
        eprintln!("voice: {id} gone");
    }

    /// One signaling message from `id`: their part of the delay to us (`report_latency`).
    /// Never waits: it comes on the data channel's thread too (one being added hears it in 2 s).
    pub fn on_message(&self, id: PeerId, kind: &str, payload: &str) {
        if kind == DELAY {
            if let Ok(ms) = payload.trim().parse::<f64>() {
                if ms.is_finite() && (0.0..10_000.0).contains(&ms) && self.peers.lock().unwrap().contains_key(&id) {
                    self.lat.lock().unwrap().entry(id).or_default().theirs = Some((ms, Instant::now()));
                }
            }
        }
    }

    /// Our microphone off (silence is sent) or on.
    pub fn set_mic_muted(&self, on: bool) {
        self.mic_muted.store(on, Ordering::SeqCst);
        self.apply_mic();
    }

    /// Push-to-talk: send only while `on` (the key is down). Without push-to-talk, on.
    pub fn set_transmit(&self, on: bool) {
        self.transmit.store(on, Ordering::SeqCst);
        self.apply_mic();
    }

    /// Voice activity threshold in dBFS, None to send all the time.
    pub fn set_threshold(&self, db: Option<f64>) {
        self.gate.threshold.store(db.map_or(0, f64::to_bits), Ordering::Relaxed);
    }

    /// The microphone's level before the threshold (after noise suppression), last 10 ms.
    pub fn input_db(&self) -> f64 {
        self.gate.level_db()
    }

    /// For the log: the loudest moments since the last call of what the device gave, of it
    /// after echo/noise/gain processing, and of what was sent (after threshold and mute);
    /// dBFS, -100 for nothing.
    pub fn level_report(&self) -> (f64, f64, f64) {
        let g = match self.gate.max.swap(0, Ordering::Relaxed) {
            0 => -100.0,
            b => f64::from_bits(b),
        };
        (self.raw_level.take_max(), g, self.mic_level.take_max())
    }

    pub fn transmitting(&self) -> bool {
        self.transmit.load(Ordering::SeqCst) && !self.mic_muted.load(Ordering::SeqCst)
    }

    fn apply_mic(&self) {
        // Read and applied as one: of two at once (the button and the push-to-talk key), the
        // one that read before the other's change could apply last.
        let _one = self.mic_applying.lock().unwrap_or_else(|e| e.into_inner());
        self.mute.set_property("mute", !self.transmitting());
    }

    /// Nobody heard (and, as in other voice apps, the microphone stays as it is).
    pub fn set_deafened(&self, on: bool) {
        self.deafened.store(on, Ordering::SeqCst);
        for id in self.peer_ids() {
            self.apply_peer_mute(id);
        }
    }

    /// One member's loudness, 0..2 (1: as received).
    pub fn set_peer_volume(&self, id: PeerId, v: f64) {
        let v = v.clamp(0.0, 2.0);
        self.volumes.lock().unwrap().insert(id, v);
        if let Some(e) = self.pipeline.by_name(&format!("vvol-{id}")) {
            e.set_property("volume", v);
        }
    }

    pub fn peer_volume(&self, id: PeerId) -> f64 {
        self.volumes.lock().unwrap().get(&id).copied().unwrap_or(1.0)
    }

    /// Every `LAT_EVERY`: tells each peer our part of the delay to them, and renews ours to
    /// them (half the round trip, what waits before our mixer) and our output's latency.
    fn report_latency(&self) {
        let peers: Vec<(PeerId, Option<gst::Element>, Arc<dyn Outbox>, Arc<Mutex<(f64, u32)>>)> = self
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(id, p)| (*id, p.pair.webrtc(), p.link.clone(), p.send_ms.clone()))
            .collect();
        // Capture to the encoder, the mean since the last report (kept when no sound went).
        let mic = std::mem::take(&mut *self.mic_ms.lock().unwrap());
        if mic.1 > 0 {
            *self.mic_mean.lock().unwrap() = Some(mic.0 / mic.1 as f64);
        }
        let mic = (*self.mic_mean.lock().unwrap()).unwrap_or(0.0);
        // What waits before our mixer per peer, the mean of a few looks (it swings between
        // near nothing and the mixer's next helping: 80..220 ms one look to the next), capped
        // as the drain caps it (a jump in the timestamps alone reads as seconds).
        let queues: Vec<(PeerId, Option<gst::Element>)> = peers.iter().map(|(id, ..)| (*id, self.pipeline.by_name(&format!("vwait-{id}")))).collect();
        let mut waits: HashMap<PeerId, f64> = HashMap::new();
        for _ in 0..8 {
            for (id, q) in &queues {
                if let Some(q) = q {
                    let ms = (q.property::<u64>("current-level-time") as f64 / 1e6).min(q.property::<u32>("current-level-buffers") as f64 * 20.0);
                    *waits.entry(*id).or_default() += ms / 8.0;
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        for (id, webrtc, link, send_ms) in peers {
            let s = std::mem::take(&mut *send_ms.lock().unwrap());
            let sent = if s.1 > 0 { mic + s.0 / s.1 as f64 } else { 0.0 };
            // STREAMER_DEBUG_NO_LAT: not told (the spoiled variant: as an older version).
            if sent > 0.0 && std::env::var_os("STREAMER_DEBUG_NO_LAT").is_none() {
                link.send(DELAY, &format!("{sent:.0}"));
            }
            // No connection at all: nothing known.
            let rtt = webrtc.as_ref().map_or(Some(None), round_trip_ms);
            let wait = waits.get(&id).copied().unwrap_or(0.0);
            // Not for a peer that left meanwhile.
            if !self.peers.lock().unwrap().contains_key(&id) {
                continue;
            }
            let mut l = self.lat.lock().unwrap();
            let e = l.entry(id).or_default();
            e.round_trip(rtt, Instant::now());
            e.wait = wait;
        }
        if let Ok(p) = crate::playback::get() {
            // The wait before the speakers (the mixer's room and our margin included) and the
            // device's own buffer.
            self.out_ms.store(p.heard_after().mseconds(), Ordering::Relaxed);
        }
    }

    /// Mouth to ear with `id` now, in parts (None: not in voice with them).
    pub fn peer_latency(&self, id: PeerId) -> Option<PeerLatency> {
        if !self.peers.lock().unwrap().contains_key(&id) {
            return None;
        }
        let l = self.lat.lock().unwrap().get(&id).copied().unwrap_or_default();
        Some(PeerLatency {
            theirs: l.theirs.filter(|(_, at)| at.elapsed() < LAT_STALE).map(|(ms, _)| ms),
            network: l.network_at(Instant::now()),
            buffer: l.wait,
            // The mixer's room and what follows it to the speakers (`report_latency`).
            output: self.out_ms.load(Ordering::Relaxed) as f64,
        })
    }

    /// One member's sound off (for us only) or on again; their volume stays as it was.
    /// STREAMER_DEBUG_PEER_MUTE_NOOP: nothing happens (the spoiled variant of its gate).
    pub fn set_peer_muted(&self, id: PeerId, on: bool) {
        if std::env::var_os("STREAMER_DEBUG_PEER_MUTE_NOOP").is_some() {
            return;
        }
        {
            let mut m = self.muted_peers.lock().unwrap();
            if on {
                m.insert(id);
            } else {
                m.remove(&id);
            }
        }
        self.apply_peer_mute(id);
    }

    pub fn peer_muted(&self, id: PeerId) -> bool {
        self.muted_peers.lock().unwrap().contains(&id)
    }

    /// A peer's volume element muted while we are deafened or they are muted here.
    fn apply_peer_mute(&self, id: PeerId) {
        let off = self.deafened.load(Ordering::SeqCst) || self.peer_muted(id);
        if let Some(v) = self.pipeline.by_name(&format!("vvol-{id}")) {
            v.set_property("mute", off);
        }
    }

    /// dBFS of our microphone (after the echo canceller) over the last 100 ms.
    pub fn mic_db(&self) -> f64 {
        self.mic_level.db()
    }

    /// The loudest 100 ms of the microphone before the echo canceller since the last call.
    pub fn raw_max_db(&self) -> f64 {
        self.raw_level.take_max()
    }

    /// The loudest 100 ms of our microphone since the last call.
    pub fn mic_max_db(&self) -> f64 {
        self.mic_level.take_max()
    }

    /// dBFS of what each peer sends, over the last 100 ms.
    pub fn peer_db(&self) -> Vec<(PeerId, f64)> {
        self.peers.lock().unwrap().iter().map(|(id, p)| (*id, p.level.db())).collect()
    }

    /// How the connection with each peer stands, for the UI. STREAMER_DEBUG_LINK_NO_HOLE
    /// (tests only, the spoiled variant): a punched hole is not told.
    pub fn links(&self) -> Vec<(PeerId, Link)> {
        let no_hole = std::env::var_os("STREAMER_DEBUG_LINK_NO_HOLE").is_some();
        // From flags, not a property of its webrtcbin: the UI asks 6-7 times a second, and a
        // property read waits on webrtcbin's lock (a slow or stuck operation would hold up the
        // whole window).
        self.peers
            .lock()
            .unwrap()
            .iter()
            .map(|(id, p)| {
                let link = if p.pair.live() {
                    if p.pair.relay().is_some() {
                        Link::Relayed
                    } else if p.pair.on_hole() && !no_hole {
                        Link::Punched
                    } else {
                        Link::Direct
                    }
                } else if p.pair.punching() {
                    Link::Punching
                } else {
                    Link::Connecting
                };
                (*id, link)
            })
            .collect()
    }

    /// Leaves voice: the peers' connections and the microphone chain go out of the shared
    /// pipeline (which keeps playing the streams and sounds).
    pub fn stop(&self) {
        // Under `peers`, as `claim` reads it: a build that saw "not stopped" has its id in
        // `adding` by now, and is waited for below (else it could add a peer after this).
        {
            let _peers = self.peers.lock().unwrap();
            if self.stopped.swap(true, Ordering::SeqCst) {
                return;
            }
        }
        // Builds under way end first (no new one starts now: `claim`), then are removed.
        {
            let mut a = self.adding.lock().unwrap();
            while !a.is_empty() {
                a = self.added.wait(a).unwrap();
            }
        }
        // Side by side: each waits up to 500 ms for a gap on its tee pad.
        let ids = self.peer_ids();
        if ids.len() > 1 {
            std::thread::scope(|s| {
                for id in ids {
                    s.spawn(move || self.remove_peer(id));
                }
            });
        } else {
            for id in ids {
                self.remove_peer(id);
            }
        }
        self.room_stop.store(true, Ordering::SeqCst);
        let _ = self.mic_pipe.set_state(gst::State::Null);
        for e in &self.mic {
            let _ = e.set_state(gst::State::Null);
        }
        for e in &self.mic {
            let _ = self.pipeline.remove(e);
        }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A peer's sound over the pair's one connection (`crate::link::Receiver`): into the shared
/// pipeline by an appsrc, timed as a jitter buffer would (`SoundTimes`), then `receive`.
struct VoiceIn {
    id: PeerId,
    pipeline: gst::glib::WeakRef<gst::Pipeline>,
    mixer: gst::Element,
    level: Arc<Level>,
    volumes: Arc<Mutex<HashMap<PeerId, f64>>>,
    deafened: Arc<AtomicBool>,
    muted: Arc<Mutex<std::collections::HashSet<PeerId>>>,
    latency_ms: u32,
    src: Mutex<Option<gst_app::AppSrc>>,
    /// Set by `remove_peer`: no chain is built after.
    closed: AtomicBool,
    recv: Arc<Mutex<Option<(Vec<gst::Element>, gst::Pad)>>>,
    times: Mutex<crate::link::SoundTimes>,
}

impl VoiceIn {
    /// The volume the user gave them. Tests only: STREAMER_DEBUG_VOICE_PEER_VOLUME: every peer at
    /// that volume.
    fn volume(&self) -> f64 {
        let test = std::env::var("STREAMER_DEBUG_VOICE_PEER_VOLUME").ok().and_then(|v| v.parse().ok());
        test.unwrap_or_else(|| self.volumes.lock().unwrap().get(&self.id).copied().unwrap_or(1.0))
    }
}

impl crate::link::Receiver for VoiceIn {
    fn jitterbuffer(&self, _route: crate::link::Route, jb: &gst::Element) {
        crate::platform::pro_audio_pad(&jb.static_pad("src").unwrap(), "voice jitter buffer");
        // The voice's wait, not rtpbin's 200 ms: in the shared output that latency is everyone's (a
        // watched stream's sound came 170 ms later while anyone was in voice).
        jb.set_property("latency", self.latency_ms);
    }

    fn sample(&self, _stream: u64, route: crate::link::Route, sample: &gst::Sample, _back: &gst::Element) {
        if route != crate::link::Route::Voice {
            return;
        }
        let id = self.id;
        let known = self.src.lock().unwrap().clone();
        let src = match known {
            Some(s) => s,
            None => {
                // Built under the lock, and not once `close`d: a first packet taken while
                // `remove_peer` ran built a chain nobody removed, and its names (vwait-N) then
                // kept every later chain for that member from playing (review 2026-12-03).
                let mut slot = self.src.lock().unwrap();
                if self.closed.load(Ordering::SeqCst) || slot.is_some() {
                    return;
                }
                let (Some(p), Some(caps)) = (self.pipeline.upgrade(), sample.caps_owned()) else { return };
                let src = gst_app::AppSrc::builder().name(format!("vlink-{id}")).is_live(true).format(gst::Format::Time).caps(&caps).max_bytes(1_000_000).build();
                src.set_property_from_str("leaky-type", "downstream");
                if p.add(&src).is_err() {
                    return;
                }
                let volume = self.volume();
                let off = self.deafened.load(Ordering::SeqCst) || self.muted.lock().unwrap().contains(&id);
                match receive(&p, &self.mixer, &src.static_pad("src").unwrap(), id, &self.level, volume, off) {
                    Ok((mut chain, pad)) => {
                        chain.push(src.clone().upcast());
                        // Set again now that it can be found by name: a "sound off", mute or
                        // volume while the chain was built went to no element.
                        if let Some(v) = p.by_name(&format!("vvol-{id}")) {
                            v.set_property("volume", self.volume());
                            v.set_property("mute", self.deafened.load(Ordering::SeqCst) || self.muted.lock().unwrap().contains(&id));
                        }
                        *self.recv.lock().unwrap() = Some((chain, pad));
                    }
                    Err(e) => {
                        eprintln!("voice: cannot play {id}: {e}");
                        let _ = p.remove(&src);
                        return;
                    }
                }
                let _ = src.sync_state_with_parent();
                *slot = Some(src.clone());
                src
            }
        };
        let rtp = sample.buffer().and_then(|b| gst_rtp::RTPBuffer::from_buffer_readable(b).ok().map(|r| (r.timestamp(), r.seq())));
        let ts = rtp.map(|(t, _)| t);
        let pts = match (ts, src.current_running_time()) {
            (Some(ts), Some(now)) => Some(self.times.lock().unwrap().pts(ts, RATE, now)),
            _ => None,
        };
        let _ = crate::link::push_at(&src, sample, pts);
    }
}

/// What sends our sound to one peer, after the fan-out: a small leaky queue, the payloader,
/// and (tests) a queue that holds packets back now and then.
fn send_chain() -> Result<(gst::Element, gst::Element, Option<gst::Element>), String> {
    let queue = gst::ElementFactory::make("queue")
        .property("max-size-buffers", 5u32)
        .property("max-size-bytes", 0u32)
        .property("max-size-time", 0u64)
        .property_from_str("leaky", "downstream")
        .build()
        .unwrap();
    // Tests only: STREAMER_DEBUG_VOICE_SEND_JITTER_MS=<n>: each packet to a peer leaves
    // 0..n ms late (a jittery network; below 20 on average it keeps up).
    if let Some(j) = std::env::var("STREAMER_DEBUG_VOICE_SEND_JITTER_MS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|j| *j > 0) {
        let seed = std::sync::atomic::AtomicU64::new(0x2545_f491_4f6c_dd1d);
        queue.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            let mut x = seed.load(Ordering::Relaxed);
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            seed.store(x, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(x % (j + 1)));
            gst::PadProbeReturn::Ok
        });
    }
    let pay = make("rtpopuspay")?;
    pay.set_property("pt", VOICE_PT);
    crate::fec::voice_timestamps(&pay);
    // Tests only: STREAMER_DEBUG_VOICE_SEND_HOLD="SECS MS[;SECS MS...]": that many seconds
    // after the first packet, packets to a peer are held MS ms and then go at once, in order
    // (a Wi-Fi upload that retransmits).
    let hold_q = std::env::var("STREAMER_DEBUG_VOICE_SEND_HOLD").ok().map(|spec| {
        let mut plan: Vec<(f64, u64)> = spec.split(';').filter_map(|x| {
            let mut p = x.split_whitespace();
            Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?))
        }).collect();
        plan.sort_by(|a, b| a.0.total_cmp(&b.0));
        let q = gst::ElementFactory::make("queue").property("max-size-buffers", 0u32).property("max-size-bytes", 0u32).property("max-size-time", 5_000_000_000u64).build().unwrap();
        let state = Mutex::new((None::<Instant>, plan.into_iter().collect::<std::collections::VecDeque<_>>()));
        q.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            let mut st = state.lock().unwrap();
            let t0 = *st.0.get_or_insert_with(Instant::now);
            if let Some(&(at, ms)) = st.1.front() {
                if t0.elapsed().as_secs_f64() >= at {
                    st.1.pop_front();
                    drop(st);
                    eprintln!("voice test: holding packets {ms} ms");
                    std::thread::sleep(Duration::from_millis(ms));
                }
            }
            gst::PadProbeReturn::Ok
        });
        q
    });
    Ok((queue, pay, hold_q))
}

fn mean_square_s16(b: &[u8]) -> f64 {
    let n = b.len() / 2;
    if n == 0 {
        return 0.0;
    }
    b.chunks_exact(2).map(|c| (i16::from_le_bytes([c[0], c[1]]) as f64 / 32768.0).powi(2)).sum::<f64>() / n as f64
}

/// Keeps a voice's wait before the mixer from growing. Sound that comes faster than the mixer
/// takes it (the other side's microphone clock running fast, or a pile from the start) waited
/// for good: the delay grew over a long session until joining again (2026-11-28,
/// voice-drift-gate: +10 ms a second at 1%). It now waits in a queue in front of the mixer,
/// whose level is the pile: above `HIGH_MS` pieces are dropped until it is under `LOW_MS`
/// again, pauses only (nothing heard lost), or any piece once it is over `FORCE_MS`. After a
/// drop the next piece starts from where the last one played ended and reaches its own sound
/// over 5 ms, not to click. (The jitter buffer's own drop-on-latency
/// dropped three pieces a second with nothing to catch up: a crackle.)
struct Drain {
    draining: bool,
    /// Holds seen on the way (sound that stopped coming for a while, then came at once), with
    /// when: the cushion follows them (`target`).
    holds: std::collections::VecDeque<(Instant, u64)>,
    /// The last sample of the last piece let through.
    last: i16,
    /// The quietest piece of each of the last six half seconds: the pauses' noise floor.
    floors: [f64; 6],
    block: (usize, usize),
    fade: bool,
}

impl Drain {
    /// Draining starts above HIGH_MS and stops under LOW_MS: about 100 ms stay as a cushion
    /// for an uneven network. (Drained to 20 or 50 ms, a packet late by more than the jitter
    /// buffer's 60 ms left a break the old, ever-growing pile had hidden: voice-drift-gate with
    /// -Jitter 30.)
    const HIGH_MS: u64 = 150;
    const LOW_MS: u64 = 100;
    const FORCE_MS: u64 = 300;
    /// The cushion grows up to this for a network that holds sound back often (a Wi-Fi
    /// upload: holds of 150-370 ms several times a minute, 2026-11-30), and comes back to
    /// `LOW_MS` once such holds stop for `WINDOW`.
    const CAP_MS: u64 = 300;
    /// Sound that stopped coming for longer than this was held on the way (pieces are 20 ms).
    const HOLD_MS: u64 = 60;
    /// A pause is quieter than this (mean square of S16, about -45 dBFS)...
    const QUIET: f64 = 3.2e-5;
    /// ...or than twice the pauses' noise floor, up to about -35 dBFS (a noisy microphone,
    /// noise suppression off: its pauses never got under -45 dBFS).
    const QUIET_MAX: f64 = 3.2e-4;

    fn new() -> Self {
        Self { draining: false, holds: Default::default(), last: 0, floors: [f64::MAX; 6], block: (0, 0), fade: false }
    }

    /// How long holds are remembered. STREAMER_DEBUG_VOICE_HOLD_WINDOW_SECS: another (tests).
    fn window() -> Duration {
        static W: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
        *W.get_or_init(|| Duration::from_secs(std::env::var("STREAMER_DEBUG_VOICE_HOLD_WINDOW_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(120)))
    }

    /// Sound came after `gap_ms` with none: a hold on the way, when long enough.
    fn note_gap(&mut self, gap_ms: u64) {
        if gap_ms > Self::HOLD_MS {
            self.holds.push_back((Instant::now(), gap_ms));
        }
    }

    /// The cushion to keep: the second longest hold of the last `window` (one odd hold does not
    /// raise it; two do) and 20 ms, between `LOW_MS` and `CAP_MS`. STREAMER_DEBUG_VOICE_FIXED_CUSHION:
    /// always `LOW_MS` (the old way, the spoiled variant).
    fn target(&mut self) -> u64 {
        while self.holds.front().is_some_and(|(t, _)| t.elapsed() > Self::window()) {
            self.holds.pop_front();
        }
        static FIXED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *FIXED.get_or_init(|| std::env::var_os("STREAMER_DEBUG_VOICE_FIXED_CUSHION").is_some()) {
            return Self::LOW_MS;
        }
        let mut v: Vec<u64> = self.holds.iter().map(|h| h.1).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v.get(1).map_or(Self::LOW_MS, |h| (h + 20).clamp(Self::LOW_MS, Self::CAP_MS))
    }

    /// Whether a piece this loud counts as a pause.
    fn quiet(&self, ms2: f64) -> bool {
        let floor = self.floors.iter().cloned().fold(f64::MAX, f64::min);
        ms2 < Self::QUIET.max((floor * 2.0).min(Self::QUIET_MAX))
    }

    /// Whether to drop this piece, and whether it counted as a pause: `level_ms` is how much
    /// waits in the queue, `ms2` the piece's mean square (0..1).
    fn should_drop(&mut self, level_ms: u64, ms2: f64) -> (bool, bool) {
        let (b, n) = self.block;
        self.floors[b] = if n == 0 { ms2 } else { self.floors[b].min(ms2) };
        self.block = if n + 1 >= 25 { ((b + 1) % 6, 0) } else { (b, n + 1) };
        let low = self.target();
        let (high, force) = (low + (Self::HIGH_MS - Self::LOW_MS), Self::FORCE_MS.max(low + 200));
        if level_ms > high {
            self.draining = true;
        } else if level_ms < low {
            self.draining = false;
        }
        let quiet = self.quiet(ms2);
        let forced = level_ms > force;
        let drop = self.draining && (quiet || forced);
        if drop {
            self.fade = true;
        }
        (drop, quiet)
    }
}

/// A peer's audio: depay -> decode -> the wait queue -> its volume -> the shared mixer (same
/// pipeline).
fn receive(pipeline: &gst::Pipeline, mixer: &gst::Element, pad: &gst::Pad, id: PeerId, level: &Arc<Level>, volume: f64, deaf: bool) -> Result<(Vec<gst::Element>, gst::Pad), String> {
    let dec = make("opusdec")?;
    dec.set_property("plc", true);
    crate::diag::watch_ts(&dec.static_pad("src").unwrap(), format!("voice {id} decoded"));
    // No in-band FEC: to use it the decoder waits for the next packet and reports 120 ms for
    // that (measured: 60 ms after the jitter buffer, 180 after the decoder), and in the shared
    // output every input waits for the slowest: a watched stream's sound came 170 ms later
    // while anyone was in voice. Loss concealment (plc) stays, as for a stream's sound.
    dec.set_property("use-inband-fec", false);
    let vol = gst::ElementFactory::make("volume").name(format!("vvol-{id}")).property("volume", volume).property("mute", deaf).build().unwrap();
    let to_mix = gst::ElementFactory::make("capsfilter").property("caps", crate::playback::caps()).build().unwrap();
    // What the mixer does not take yet waits here (not in the jitter buffer), so the pile is
    // known: the queue's level (see `Drain`).
    let wait_q = gst::ElementFactory::make("queue")
        .name(format!("vwait-{id}"))
        .property("max-size-time", 3_000_000_000u64)
        .property("max-size-buffers", 0u32)
        .property("max-size-bytes", 0u32)
        .build()
        .unwrap();
    // The queue before the volume: what is a pause is judged on the sound as it came, not as
    // turned down here (at 5%, speech looked like a pause and could be cut).
    let depay = make("rtpopusdepay")?;
    crate::fec::watch_lost(&depay, format!("voice {id}"));
    crate::platform::pro_audio_pad(&depay.static_pad("sink").unwrap(), "voice decoder");
    crate::platform::pro_audio_pad(&wait_q.static_pad("src").unwrap(), "voice to the mixer");
    let chain = vec![depay, dec, make("audioconvert")?, make("audioresample")?, mono_caps(), wait_q.clone(), vol.clone(), make("audioconvert")?, to_mix.clone()];
    pipeline.add_many(&chain).map_err(|e| e.to_string())?;
    gst::Element::link_many(&chain).map_err(|e| e.to_string())?;
    level.watch(&vol.static_pad("src").unwrap());
    // Into the mixer as it comes, stamped then, with no latency of its own: the mixer waits
    // for its slowest input, and with the voice's jitter buffer (60 ms) as that, a watched
    // stream's sound came that much later while anyone was in voice. The jitter buffer still evens
    // out the network before this point.
    let out = wait_q.static_pad("src").unwrap();
    let (pw, qw) = (pipeline.downgrade(), wait_q.downgrade());
    // How much sound waited in front of the mixer, logged once a minute: it grew when a
    // voice's sound came faster than the mixer took it (a microphone's clock running fast;
    // the delay grew until joining again, 2026-11-28). STREAMER_DEBUG_VOICE_WAIT_SECS:
    // another period (tests).
    let period = Duration::from_secs(std::env::var("STREAMER_DEBUG_VOICE_WAIT_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60));
    // (least wait, most wait, since, quiet pieces dropped, loud pieces dropped)
    let wait = Mutex::new((u64::MAX, 0u64, Instant::now(), 0u64, 0u64));
    let drain = Arc::new(Mutex::new(Drain::new()));
    // Holds on the way: sound arriving at the queue after a while with none.
    {
        let d = drain.clone();
        let last_in: Mutex<Option<Instant>> = Mutex::new(None);
        wait_q.static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            let now = Instant::now();
            if let Some(prev) = last_in.lock().unwrap().replace(now) {
                d.lock().unwrap().note_gap(now.duration_since(prev).as_millis() as u64);
            }
            gst::PadProbeReturn::Ok
        });
    }
    // What the mixer missed: sound that went into it later than the last piece ended (the
    // queue ran dry), its gaps and their sum, logged with the wait.
    let missing: Mutex<(Option<gst::ClockTime>, u64, u64)> = Mutex::new((None, 0, 0));
    // Tests only: STREAMER_DEBUG_VOICE_ONSETS: logs when a sound starts after a pause on its
    // way into the mixer (system clock), to measure mouth-to-mixer delay against the
    // sender's "tone starts" lines.
    let onsets = std::env::var_os("STREAMER_DEBUG_VOICE_ONSETS").is_some().then(|| std::sync::atomic::AtomicBool::new(false));
    out.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        let Some(p) = pw.upgrade() else { return gst::PadProbeReturn::Ok };
        let (Some(clock), Some(base)) = (p.clock(), p.base_time()) else { return gst::PadProbeReturn::Ok };
        if let Some(gst::PadProbeData::Buffer(ref mut b)) = info.data {
            if let Some(now) = clock.time().checked_sub(base) {
                // The pile: the queue's span of timestamps, but no more than its pieces hold
                // (a jump in the timestamps alone read as seconds).
                let piece = b.duration().map(|d| d.mseconds()).unwrap_or(20);
                let ms = qw
                    .upgrade()
                    .map(|q| (q.property::<u64>("current-level-time") / 1_000_000).min(q.property::<u32>("current-level-buffers") as u64 * piece))
                    .unwrap_or(0);
                let ms2 = b.map_readable().map(|m| mean_square_s16(m.as_slice())).unwrap_or(1.0);
                let cushion = drain.lock().unwrap().target();
                let (dropped, quiet, fade) = {
                    let mut d = drain.lock().unwrap();
                    let (dropped, quiet) = d.should_drop(ms, ms2);
                    let fade = (!dropped && std::mem::take(&mut d.fade)).then_some(d.last);
                    if !dropped {
                        d.last = b.map_readable().ok().and_then(|m| m.as_slice().rchunks_exact(2).next().map(|c| i16::from_le_bytes([c[0], c[1]]))).unwrap_or(0);
                    }
                    (dropped, quiet, fade)
                };
                {
                    let mut w = wait.lock().unwrap();
                    w.0 = w.0.min(ms);
                    w.1 = w.1.max(ms);
                    if dropped {
                        if quiet {
                            w.3 += 1;
                        } else {
                            w.4 += 1;
                        }
                    }
                    if w.2.elapsed() >= period {
                        let (n, gone) = {
                            let mut m = missing.lock().unwrap();
                            let r = (m.1, m.2);
                            m.1 = 0;
                            m.2 = 0;
                            r
                        };
                        crate::diag::cpu_minute();
                        eprintln!("voice {id}: waited {}..{} ms before the mixer over the last {} s, {} pieces dropped to catch up ({} of them not quiet); {gone} ms of sound missing in {n} gaps; cushion {cushion} ms", w.0, w.1, period.as_secs(), w.3 + w.4, w.4);
                        *w = (u64::MAX, 0, Instant::now(), 0, 0);
                    }
                }
                if dropped {
                    return gst::PadProbeReturn::Drop;
                }
                {
                    let mut m = missing.lock().unwrap();
                    if let Some(end) = m.0 {
                        let late = now.saturating_sub(end).mseconds();
                        if late > 10 {
                            m.1 += 1;
                            m.2 += late;
                        }
                    }
                    // Pieces can go in back to back: the sound supplied ends after the last
                    // end, not after this piece alone.
                    m.0 = Some(m.0.map_or(now, |e| e.max(now)) + b.duration().unwrap_or(gst::ClockTime::from_mseconds(20)));
                }
                if let Some(was_loud) = &onsets {
                    let loud = ms2 > 1e-3;
                    if loud && !was_loud.swap(true, Ordering::Relaxed) {
                        eprintln!("voice {id} test: sound heard at {} ns", gst::SystemClock::obtain().time().nseconds());
                    } else if ms2 < 3e-4 {
                        was_loud.store(false, Ordering::Relaxed);
                    }
                }
                let b = b.make_mut();
                if let Some(last) = fade {
                    // Mono at 48 kHz: 240 samples are 5 ms.
                    if let Ok(mut m) = b.map_writable() {
                        let n = (m.len() / 2).min(240);
                        for (i, c) in m.as_mut_slice().chunks_exact_mut(2).take(n).enumerate() {
                            let x = i16::from_le_bytes([c[0], c[1]]) as f32;
                            let v = last as f32 + (x - last as f32) * i as f32 / n as f32;
                            c.copy_from_slice(&(v as i16).to_le_bytes());
                        }
                    }
                }
                // Stamped "now": pieces that leave back to back (a pile) get about the same
                // time and the mixer lays them end to end, taking a pile at once and then
                // nothing while it plays (clumps every ~480 ms with a steady tone, own
                // connections, 2026-12-03; the level meter read them as silence). Stamping
                // each no earlier than the last one's end removed the clumps but put speech
                // 18 ms later (as mixed, 151 against 133 ms, 5 pairs): not taken.
                b.set_pts(now);
                b.set_dts(gst::ClockTime::NONE);
            }
        }
        gst::PadProbeReturn::Ok
    });
    to_mix.static_pad("src").unwrap().add_probe(gst::PadProbeType::QUERY_UPSTREAM | gst::PadProbeType::PULL, |_, info| {
        if let Some(gst::PadProbeData::Query(ref mut q)) = info.data {
            if let gst::QueryViewMut::Latency(l) = q.view_mut() {
                let (live, _min, max) = l.result();
                l.set(live, gst::ClockTime::ZERO, max);
            }
        }
        gst::PadProbeReturn::Ok
    });
    let mix_pad = mixer.request_pad_simple("sink_%u").ok_or("no mixer pad")?;
    to_mix.static_pad("src").unwrap().link(&mix_pad).map_err(|e| format!("{e:?}"))?;
    pad.link(&chain[0].static_pad("sink").unwrap()).map_err(|e| format!("{e:?}"))?;
    for e in chain.iter().rev() {
        e.sync_state_with_parent().map_err(|e| e.to_string())?;
    }
    if let Ok(out) = crate::playback::get() {
        out.watch_level(&mix_pad, format!("voice {id}"));
    }
    eprintln!("voice: hearing {id}");
    Ok((chain, mix_pad))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A noise choice webrtcdsp does not know (another version's, in the shared settings)
    /// turns its noise suppression off instead of panicking in the setter.
    #[test]
    fn unknown_noise_level_is_ignored() {
        crate::init();
        let dsp = gst::ElementFactory::make("webrtcdsp").build().expect("webrtcdsp");
        let cfg = super::DspConfig { noise: Some("deepfilter".into()), ..Default::default() };
        cfg.apply(&dsp, false);
        assert!(!dsp.property::<bool>("noise-suppression"));
        let known = super::DspConfig { noise: Some("high".into()), ..Default::default() };
        known.apply(&dsp, false);
        assert!(dsp.property::<bool>("noise-suppression"));
    }

    struct Quiet;
    impl crate::signal::Outbox for Quiet {
        fn send(&self, _: &str, _: &str) {}
    }

    /// While a peer's connection is built (800 ms more by STREAMER_DEBUG_VOICE_ADD_SLOW_MS),
    /// the UI's readers of every peer do not wait for it; a second add of the same id, a
    /// removal of it and the voice's stop do, and end with one peer, none, none. One test: the
    /// voices share the process's output.
    #[test]
    fn peers_readable_while_a_peer_is_built() {
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        // Not the machine's Wi-Fi mode (`platform::WifiGuard`), nothing heard.
        std::env::set_var("STREAMER_NO_WIFI_STREAMING_MODE", "1");
        if std::env::var_os("STREAMER_DEBUG_VOICE_ADD_SLOW_MS").is_none() {
            std::env::set_var("STREAMER_DEBUG_VOICE_ADD_SLOW_MS", "800");
        }
        crate::init();
        let cfg = super::VoiceConfig {
            test_tone: Some(440.0),
            silent: true,
            dsp: super::DspConfig { echo_cancel: false, deepfilter: false, ..Default::default() },
            mic_off: true,
            ..Default::default()
        };
        let v = super::Voice::new(cfg).unwrap();
        assert!(!v.transmitting() && v.mute.property::<bool>("mute"), "a microphone that starts off sends");
        let add = |id: u64| {
            let v = v.clone();
            std::thread::spawn(move || v.add_peer(id, Arc::new(Quiet), Default::default()))
        };

        // Readers during a build.
        let first = add(7);
        std::thread::sleep(Duration::from_millis(150));
        let t = Instant::now();
        let _ = (v.links(), v.peer_db(), v.peer_latency(7), v.peer_ids());
        let read = t.elapsed();
        // A second add of the same id meanwhile: one connection.
        let second = add(7);
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();
        eprintln!("readers during a peer's build: {read:?}");
        // One that waits takes about 650 ms.
        assert!(read < Duration::from_millis(350), "the readers waited {read:?} for the build");
        assert!(v.has(7));
        assert_eq!(v.peer_ids(), vec![7]);

        // Removed while it is built: gone after.
        let third = add(8);
        std::thread::sleep(Duration::from_millis(150));
        let t = Instant::now();
        v.remove_peer(8);
        eprintln!("removal during a build returned in {:?}", t.elapsed());
        third.join().unwrap().unwrap();
        assert!(!v.has(8), "a peer removed while built stayed");

        // Stopped while one is built: none left, none added after.
        let fourth = add(9);
        std::thread::sleep(Duration::from_millis(150));
        let t = Instant::now();
        v.stop();
        fourth.join().unwrap().unwrap();
        eprintln!("stop with two peers (one being built) took {:?}", t.elapsed());
        assert!(v.peer_ids().is_empty(), "{:?}", v.peer_ids());
        v.add_peer(10, Arc::new(Quiet), Default::default()).unwrap();
        assert!(v.peer_ids().is_empty());
    }

    /// webrtcbin's stats with one source's round trip (s) and the report that told it.
    fn stats(rtt: f64, (lsr, dlsr): (u32, u32)) -> gst::Structure {
        gst::init().unwrap();
        let source = gst::Structure::builder("application/x-rtp-source-stats").field("rb-lsr", lsr).field("rb-dlsr", dlsr).build();
        let inbound = gst::Structure::builder("remote-inbound-rtp").field("round-trip-time", rtt).field("gst-rtpsource-stats", source).build();
        gst::Structure::builder("application/x-webrtc-stats").field("timestamp", 1.0f64).field("rtp-remote-inbound-stream-stats_1", inbound).build()
    }

    /// A round trip too short to measure is 0, not unknown: on a home network the menu lost a
    /// delay it had for some seconds (member-gate, 1 of 28).
    #[test]
    fn a_round_trip_of_zero_is_known() {
        let ms = |rtt, report| round_trip_in(&stats(rtt, report)).map(|r| r.ms);
        assert_eq!(ms(0.0, (0x1234_5678, 9)), Some(0.0));
        assert_eq!(ms(0.0, (0, 0)), None, "no report answered ours yet");
        assert_eq!(ms(0.01, (0x1234_5678, 9)), Some(10.0));
    }

    /// Stats that come late take nothing away, but the last report's number does not stay when no
    /// report follows it: the connection goes on repeating it after the other side is gone.
    #[test]
    fn an_old_delay_is_not_shown_for_good() {
        let (mut l, t) = (LatNow::default(), Instant::now());
        let said = |ms, dlsr| Some(round_trip_in(&stats(ms / 1000.0, (7, dlsr))));
        l.round_trip(None, t);
        assert_eq!(l.network_at(t), None);
        l.round_trip(said(10.0, 1), t);
        l.round_trip(None, t + LAT_EVERY);
        assert_eq!(l.network_at(t + LAT_EVERY), Some(5.0));
        // The next report, of the same length.
        let t = t + LAT_EVERY * 4;
        l.round_trip(said(10.0, 2), t);
        for again in 1..=REPORT_STALE.as_secs() / LAT_EVERY.as_secs() {
            let now = t + LAT_EVERY * again as u32;
            l.round_trip(said(10.0, 2), now);
            assert_eq!(l.network_at(now), (now - t < REPORT_STALE).then_some(5.0), "{:?} after it", now - t);
        }
        l.round_trip(said(10.0, 3), t);
        assert_eq!(l.network_at(t), Some(5.0));
        l.round_trip(Some(None), t);
        assert_eq!(l.network_at(t), None, "a new connection knows nothing yet");
    }
}
