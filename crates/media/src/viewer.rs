//! Viewer: webrtcbin, hardware decode, presentation, audio playback, latency measurement.

use crate::clock::HostClock;
use crate::config::ViewerConfig;
use crate::host::add_ice;
use crate::platform;
use crate::signal::Outbox;
use crate::stats::Series;
use gst::prelude::*;
use gst_webrtc::{WebRTCSDPType, WebRTCSessionDescription};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Default)]
pub struct ViewerStats {
    pub frame_interval: Series,
    /// Encoder input to decoder output, video.
    pub video_latency: Series,
    /// Encoder input to depayloader output: network and jitterbuffer only.
    pub video_before_decoder: Series,
    /// Encoder input to decoder output, audio.
    pub audio_latency: Series,
    pub frames: Arc<AtomicU64>,
    /// Packet transit per received stream: local arrival minus RTP time, offset by
    /// TRANSIT_BIAS. Only its spread means anything: how unevenly packets arrive.
    pub transit: Arc<Mutex<Vec<Series>>>,
    /// The decoded video's size (the stream's own, before fitting to the window).
    pub video_size: Arc<Mutex<Option<(u32, u32)>>>,
    /// How long the picture waits now on top of its usual way (ms): its reserve against
    /// holds on the network (VideoDelay).
    pub video_reserve_ms: Arc<AtomicU64>,
    /// Holds on the way (frames over 20 ms late, a run is one) so far, and of them those the
    /// reserve did not cover (the picture stood).
    pub video_holds: Arc<AtomicU64>,
    pub video_stalls: Arc<AtomicU64>,
}

/// Keeps transit values positive for `Series`.
pub const TRANSIT_BIAS: u64 = 1 << 62;

/// Jitterbuffer counters since start, summed over all streams.
#[derive(Debug, Default, Clone, Copy)]
pub struct JitterReport {
    pub pushed: u64,
    pub lost: u64,
    /// Packets that arrived after their deadline and were thrown away.
    pub late: u64,
    /// Of `lost`, the video's on the one connection (0 on a stream's own connection).
    pub lost_video: u64,
}

/// Told when the connection `w` with the streamer fails (`was_up`: it had worked).
pub type FailHook = Arc<dyn Fn(gst::Element, bool) + Send + Sync>;

/// How the connection with the streamer stands, for the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Punching,
    Direct,
    Punched,
    /// No connection could be made (or it broke for good).
    Failed,
}

pub struct Viewer {
    pub pipeline: gst::Pipeline,
    /// Wi-Fi's low-latency mode while watching (`platform::WifiGuard`).
    _wifi: crate::platform::WifiGuard,
    /// The connection with the streamer: replaced by `rebuild` (on a punched hole) while no
    /// media has come through it yet; the window, decoder and sound stay.
    webrtc: Mutex<gst::Element>,
    /// Sets up a new webrtcbin as the first one was (signals, jitter buffers, ICE).
    setup: Arc<dyn Fn(&gst::Element, &crate::config::IceConfig) + Send + Sync>,
    /// The punched hole the connection uses, if any (told to ICE once the offer is in).
    hole: Mutex<Option<crate::punch::Pinned>>,
    /// The current connection's failure is being (or was) handled.
    handled: std::sync::atomic::AtomicBool,
    /// A failure of the current connection told while an early punch held `handled`.
    missed: Mutex<Option<bool>>,
    on_failed: Arc<Mutex<Option<FailHook>>>,
    /// The ICE settings the watch started with.
    ice: crate::config::IceConfig,
    /// Media came through the connection (its branches are built): it is not replaced then.
    media_came: Arc<std::sync::atomic::AtomicBool>,
    /// A punch for this connection is running (set by whoever punches).
    pub punching: std::sync::atomic::AtomicBool,
    pub stats: ViewerStats,
    #[cfg(windows)]
    pub window_closed: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(windows)]
    render: Arc<crate::present::RenderStats>,
    /// The video window, unless headless.
    #[cfg(windows)]
    pub window: Option<crate::videoproc::VideoWindow>,
    /// The video process crashed too often and gave up.
    #[cfg(windows)]
    pub video_failed: Arc<std::sync::atomic::AtomicBool>,
    /// Test-only loss on the path from the host.
    pub relay: Option<Arc<crate::netsim::LossRelay>>,
    /// Set when no direct connection could be made.
    pub ice_failed: Arc<std::sync::atomic::AtomicBool>,
    /// The streamer's offer arrived. Failed without it: the streamer never answered the
    /// request to watch, so the network was never tried.
    pub offered: Arc<std::sync::atomic::AtomicBool>,
    /// Sound off for this stream (the stream itself keeps coming).
    audio: Arc<Audio>,
    /// The video codec and the decoder in use ("AV1", "dav1ddec"), once video arrives.
    pub video_codec: Arc<Mutex<Option<(String, String)>>>,
    jitterbuffers: Arc<Mutex<Vec<gst::Element>>>,
    /// Of them, the video's on the one connection (`LinkIn` knows their route).
    video_jbs: Arc<Mutex<Vec<gst::Element>>>,
    /// Video RTP bytes and packets out of webrtcbin, counted here: webrtcbin's own statistics
    /// lose the stream after a network stall of a few seconds (the session drops its sources).
    video_rtp: Arc<(AtomicU64, AtomicU64)>,
    /// How far behind the video is, and catch-up requests sent.
    pub lag: Arc<crate::catchup::LagWatch>,
    /// The stream as it comes over the pair's one connection (0.4, `crate::link`).
    link_in: Arc<LinkIn>,
    /// The pair's one connection carries this stream: its own connection is not used.
    via_link: Mutex<Option<Arc<crate::link::Peer>>>,
    /// Set with `via_link`: the own connection is not used, its failure is not told.
    own_unused: Arc<std::sync::atomic::AtomicBool>,
    never_answer: bool,
    no_ice: bool,
}

/// Receive-side RTP counters for video, since the session started.
#[derive(Debug, Default, Clone, Copy)]
pub struct Inbound {
    pub received: i64,
    pub lost: i64,
    pub repaired: i64,
    pub nack: i64,
    pub pli: i64,
    /// Video payload bytes received.
    pub bytes: i64,
}

/// Receive counters since the watch started, from the viewer's own counting (see
/// [`Viewer::net`]).
#[derive(Debug, Default, Clone, Copy)]
pub struct NetCounters {
    /// Video RTP bytes received.
    pub bytes: u64,
    /// RTP packets that came out of the jitter buffers, all streams.
    pub received: u64,
    /// RTP packets the jitter buffers gave up on, all streams.
    pub lost: u64,
}

impl NetCounters {
    /// Mbit/s and loss in percent between `before` and now, `secs` apart.
    pub fn rate(&self, before: &NetCounters, secs: f64) -> (f64, f64) {
        let (dr, dl) = (self.received.saturating_sub(before.received) as f64, self.lost.saturating_sub(before.lost) as f64);
        (self.bytes.saturating_sub(before.bytes) as f64 * 8.0 / secs.max(0.001) / 1e6, if dr + dl > 0.0 { dl * 100.0 / (dr + dl) } else { 0.0 })
    }
}

/// Presentation counters since start, and the longest Present and lock hold since last call.
pub struct RenderReport {
    pub presented: u64,
    pub skipped: u64,
    pub still_drawing: u64,
    pub pulled: u64,
    pub max_present_ms: f64,
    pub max_lock_ms: f64,
}

impl Viewer {
    pub fn new(cfg: ViewerConfig, clock: HostClock, link: Arc<dyn Outbox>) -> Result<Self, String> {
        let pipeline = gst::Pipeline::with_name("viewer");
        crate::drain_bus(&pipeline, "viewer");
        let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let offered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let on_failed: Arc<Mutex<Option<FailHook>>> = Arc::default();
        let own_unused: Arc<std::sync::atomic::AtomicBool> = Arc::default();
        // What each connection (webrtcbin) gets, the first one and any made later.
        type Part = Box<dyn Fn(&gst::Element) + Send + Sync>;
        let mut parts: Vec<Part> = vec![];
        {
            let (f, o, h, turn, latency, unused) = (failed.clone(), offered.clone(), on_failed.clone(), cfg.ice.turn.is_some(), cfg.latency_ms, own_unused.clone());
            parts.push(Box::new(move |webrtc: &gst::Element| {
                let (f, o, h, w) = (f.clone(), o.clone(), h.clone(), webrtc.downgrade());
                let _ = crate::ice::watch_unless(webrtc, "the streamer".into(), turn, unused.clone(), move |was_up| {
                    if !o.load(Ordering::SeqCst) {
                        eprintln!("viewer: the streamer never answered the request to watch; the network was not tried");
                    }
                    // Whoever listens (the session) says when it gives up (`give_up`): it may
                    // punch a hole and connect again first.
                    let hook = h.lock().unwrap().clone();
                    match (hook, w.upgrade()) {
                        (Some(hook), Some(w)) => hook(w, was_up),
                        (None, Some(_)) => f.store(true, Ordering::SeqCst),
                        // Gone: it was replaced (`rebuild`), and this is its late timer. Not
                        // the new connection's failure.
                        (_, None) => {}
                    }
                });
                webrtc.set_property("latency", latency);
                crate::fec::watch_video_fec(webrtc);
                webrtc.connect("on-new-transceiver", false, |v| {
                    if let Ok(t) = v[1].get::<gst_webrtc::WebRTCRTPTransceiver>() {
                        t.set_property("do-nack", true);
                        // RED for the sound where the streamer offers it (`crate::fec`).
                        crate::fec::accept(&t);
                    }
                    None
                });
            }));
        }
        let relay = cfg.impair.active().then(|| crate::netsim::LossRelay::start(cfg.impair));
        // STREAMER_DEBUG_ICE_NO_CANDIDATES (tests): our candidates are not sent.
        let (l, r, no_ice) = (link.clone(), relay.clone(), cfg.debug_no_ice || std::env::var_os("STREAMER_DEBUG_ICE_NO_CANDIDATES").is_some());
        parts.push(Box::new(move |webrtc: &gst::Element| {
        let (l, r) = (l.clone(), r.clone());
        webrtc.connect("on-ice-candidate", false, move |v| {
            let mline = v[1].get::<u32>().unwrap();
            let mut cand = v[2].get::<String>().unwrap();
            if no_ice {
                return None;
            }
            if let Some(r) = &r {
                match r.rewrite_local(&cand) {
                    Some(c) => cand = c,
                    None => return None,
                }
            }
            l.send("ice", &format!("{mline} {cand}"));
            None
        });
        }));
        let stats = ViewerStats::default();
        let jitterbuffers = Arc::new(Mutex::new(Vec::new()));
        let video_jbs: Arc<Mutex<Vec<gst::Element>>> = Arc::default();
        let lag = Arc::new(crate::catchup::LagWatch::default());
        let ask: Arc<dyn Fn(std::time::Duration) + Send + Sync> = {
            let link = link.clone();
            // Spoiled control for the catch-up gate: measure, never ask.
            let off = std::env::var_os("STREAMER_DEBUG_NO_CATCHUP").is_some();
            let log = std::env::var_os("STREAMER_DEBUG_CATCHUP").is_some();
            let t0 = Instant::now();
            Arc::new(move |d| {
                if log {
                    eprintln!("catchup {:>8.3} s: ask, lag {} ms", t0.elapsed().as_secs_f64(), d.as_millis());
                } else {
                    // Always: a picture pause the user sees is ours when this comes with it.
                    eprintln!("viewer: catch-up: asked the streamer to pause my video, lag {} ms", d.as_millis());
                }
                if !off {
                    link.send(crate::catchup::MSG, &d.as_millis().to_string());
                }
            })
        };
        {
            let (transit, jbs, lag, ask) = (stats.transit.clone(), jitterbuffers.clone(), lag.clone(), ask.clone());
            parts.push(Box::new(move |webrtc: &gst::Element| {
                tune_jitterbuffer(webrtc, transit.clone(), jbs.clone(), (lag.clone(), ask.clone()));
                crate::diag::watch_jitterbuffers(webrtc, "stream".into());
            }));
        }

        // The video in a process of its own (decoder and window): a fault in the GPU driver
        // ends only that process. STREAMER_VIDEO_IN_PROCESS: here, as before.
        #[cfg(windows)]
        let remote = (!cfg.headless && crate::videoproc::use_process()).then(|| {
            crate::videoproc::Remote::start(
                crate::present::default_parent(),
                "",
                crate::videoproc::StatsSink {
                    frames: stats.frames.clone(),
                    frame_interval: stats.frame_interval.clone(),
                    video_latency: stats.video_latency.clone(),
                    video_size: stats.video_size.clone(),
                },
            )
        });
        #[cfg(windows)]
        // Headless (tests only): no window, no D3D device, no decoding.
        let renderer = (!cfg.headless && remote.is_none()).then(|| {
            let r = crate::present::start();
            pipeline.set_context(&r.context);
            r
        });

        let started = Instant::now();
        let pipeline_weak = pipeline.downgrade();
        let (stats2, cfg2) = (stats.clone(), cfg.clone());
        let audio = Arc::new(Audio::default());
        let audio2 = audio.clone();
        let video_codec: Arc<Mutex<Option<(String, String)>>> = Arc::default();
        let video_codec2 = video_codec.clone();
        let video_rtp: Arc<(AtomicU64, AtomicU64)> = Arc::default();
        let video_rtp2 = video_rtp.clone();
        #[cfg(windows)]
        let frames_tx = renderer.as_ref().map(|r| r.frames.clone());
        #[cfg(windows)]
        let window = match &remote {
            Some(r) => Some(crate::videoproc::VideoWindow::Remote(r.clone())),
            None => renderer.as_ref().map(|r| crate::videoproc::VideoWindow::Local(r.window)),
        };
        #[cfg(windows)]
        let remote2 = remote.clone();
        #[cfg(windows)]
        if let Some(w) = &window {
            // The video window's own sound controls (fullscreen, popped out) act here.
            let (a, p) = (audio.clone(), pipeline.downgrade());
            w.set_audio_handler(Arc::new(move |muted, volume| {
                if let Some(m) = muted {
                    a.muted.store(m, Ordering::SeqCst);
                }
                if let Some(v) = volume {
                    a.volume.store((v.clamp(0.0, MAX_VOLUME) * 100.0).round() as u32, Ordering::SeqCst);
                }
                if let Some(p) = p.upgrade() {
                    a.apply(&p);
                }
                if muted.is_some() || volume.is_some() {
                    eprintln!("viewer: sound {} at {}%", if a.muted.load(Ordering::SeqCst) { "muted" } else { "on" }, a.volume.load(Ordering::SeqCst));
                    sound_changed(a.muted.load(Ordering::SeqCst), a.volume.load(Ordering::SeqCst));
                }
                (a.muted.load(Ordering::SeqCst), a.volume.load(Ordering::SeqCst) as f32 / 100.0)
            }));
            // Its controls start as the saved sound, not at full volume.
            w.sync_audio(audio.muted.load(Ordering::SeqCst), audio.volume.load(Ordering::SeqCst) as f32 / 100.0);
        }
        let media_came: Arc<std::sync::atomic::AtomicBool> = Arc::default();
        let mc = media_came.clone();
        // A stream that came: a pad of the connection, or of an appsrc fed from the pair's one
        // connection (`LinkIn`), whose caps are told (it has none before data flows).
        let pad_added: PadAdded = Arc::new(move |pad: &gst::Pad, caps: Option<gst::Caps>| {
            if pad.direction() != gst::PadDirection::Src {
                return;
            }
            mc.store(true, Ordering::SeqCst);
            let Some(pipeline) = pipeline_weak.upgrade() else { return };
            let Some(caps) = caps.or_else(|| pad.current_caps()) else { return };
            let s = caps.structure(0).unwrap();
            let media = s.get::<&str>("media").unwrap_or("");
            let encoding = s.get::<&str>("encoding-name").unwrap_or("").to_ascii_lowercase();
            if media == "video" {
                let n = video_rtp2.clone();
                pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, info| {
                    let (bytes, packets) = match &info.data {
                        Some(gst::PadProbeData::Buffer(b)) => (b.size() as u64, 1),
                        Some(gst::PadProbeData::BufferList(l)) => (l.iter().map(|b| b.size() as u64).sum(), l.len() as u64),
                        _ => (0, 0),
                    };
                    n.0.fetch_add(bytes, Ordering::Relaxed);
                    n.1.fetch_add(packets, Ordering::Relaxed);
                    gst::PadProbeReturn::Ok
                });
            }
            let result = match media {
                "video" if cfg2.headless => add_headless_video(&pipeline, pad, &encoding, &stats2),
                #[cfg(windows)]
                "video" if remote2.is_some() => {
                    let c = crate::config::Codec::parse(&encoding);
                    let dec = c.as_ref().map(|c| cfg2.decoder.clone().unwrap_or_else(|| platform::video_decoder(*c))).unwrap_or_default();
                    if let Ok(c) = &c {
                        *video_codec2.lock().unwrap() = Some((c.rtp_name().to_string(), dec.clone()));
                    }
                    add_remote_video(&pipeline, pad, &encoding, &cfg2, &clock, &stats2, started, remote2.as_ref().unwrap(), &dec, audio2.video_wait.clone())
                }
                "video" => {
                    #[cfg(windows)]
                    let tail = video_tail(frames_tx.clone());
                    #[cfg(not(windows))]
                    let tail = video_tail();
                    if let Ok(c) = crate::config::Codec::parse(&encoding) {
                        let dec = cfg2.decoder.clone().unwrap_or_else(|| platform::video_decoder(c));
                        *video_codec2.lock().unwrap() = Some((c.rtp_name().to_string(), dec));
                    }
                    add_video(&pipeline, pad, &encoding, &cfg2, &clock, &stats2, started, tail)
                }
                "audio" if cfg2.audio => add_audio(&pipeline, pad, &clock, &stats2, started, cfg2.audio_sync, cfg2.shared_audio, &audio2),
                _ => add_fakesink(&pipeline, pad),
            };
            if let Err(e) = result {
                eprintln!("viewer: cannot build {media} branch: {e}");
            }
        });
        let link_in = {
            let (transit, jbs, lag, ask) = (stats.transit.clone(), jitterbuffers.clone(), lag.clone(), ask.clone());
            let latency = cfg.latency_ms;
            Arc::new(LinkIn {
                pipeline: pipeline.downgrade(),
                pad_added: pad_added.clone(),
                srcs: Mutex::default(),
                from: Mutex::default(),
                backs: Arc::default(),
                times: Mutex::default(),
                smooth: Mutex::default(),
                adopt: Box::new(move |jb: &gst::Element| {
                    jb.set_property("latency", latency);
                    adopt_jitterbuffer(jb, &transit, &jbs, (lag.clone(), ask.clone()), true)
                }),
                probes: Mutex::default(),
                video_jbs: video_jbs.clone(),
            })
        };
        parts.push(Box::new(move |webrtc: &gst::Element| {
            let h = pad_added.clone();
            webrtc.connect_pad_added(move |_, pad| h(pad, None));
        }));
        let setup: Arc<dyn Fn(&gst::Element, &crate::config::IceConfig) + Send + Sync> = Arc::new(move |webrtc, ice| {
            webrtc.set_property_from_str("bundle-policy", "max-bundle");
            crate::ice::configure(webrtc, ice);
            for p in &parts {
                p(webrtc);
            }
        });
        let webrtc = gst::ElementFactory::make("webrtcbin").build().map_err(|e| e.to_string())?;
        crate::netsim::dark_all(&webrtc);
        setup(&webrtc, &cfg.ice);
        pipeline.add(&webrtc).unwrap();

        Ok(Self {
            pipeline,
            _wifi: crate::platform::WifiGuard::hold(),
            webrtc: Mutex::new(webrtc),
            setup,
            hole: Mutex::default(),
            handled: Default::default(),
            missed: Mutex::default(),
            on_failed,
            ice: cfg.ice.clone(),
            media_came,
            punching: Default::default(),
            stats,
            #[cfg(windows)]
            window_closed: match &remote {
                Some(r) => r.closed.clone(),
                None => renderer.as_ref().map(|r| r.closed.clone()).unwrap_or_default(),
            },
            #[cfg(windows)]
            video_failed: remote.as_ref().map(|r| r.failed.clone()).unwrap_or_default(),
            #[cfg(windows)]
            render: match &remote {
                Some(r) => r.render.clone(),
                None => renderer.map(|r| r.stats).unwrap_or_default(),
            },
            #[cfg(windows)]
            window,
            relay,
            ice_failed: failed,
            offered,
            audio,
            video_codec,
            jitterbuffers,
            video_jbs,
            video_rtp,
            lag,
            link_in,
            via_link: Default::default(),
            own_unused,
            never_answer: cfg.debug_never_answer,
            no_ice: cfg.debug_no_ice,
        })
    }

    /// Transit since the last call for the busiest stream, which is the video.
    pub fn take_video_transit(&self) -> crate::stats::Summary {
        let all: Vec<_> = self.stats.transit.lock().unwrap().iter().map(|s| s.take()).collect();
        all.into_iter().max_by_key(|s| s.len()).unwrap_or_else(|| Series::default().take())
    }

    pub fn jitter_report(&self) -> JitterReport {
        let mut r = JitterReport::default();
        for jb in self.video_jbs.lock().unwrap().iter() {
            r.lost_video += jb.property::<gst::Structure>("stats").get::<u64>("num-lost").unwrap_or(0);
        }
        for jb in self.jitterbuffers.lock().unwrap().iter() {
            let s = jb.property::<gst::Structure>("stats");
            r.pushed += s.get::<u64>("num-pushed").unwrap_or(0);
            r.lost += s.get::<u64>("num-lost").unwrap_or(0);
            r.late += s.get::<u64>("num-late").unwrap_or(0);
        }
        r
    }

    /// Receive counters that survive a network stall: video bytes counted on webrtcbin's
    /// output, packets and losses from the jitter buffers (a new one per source comes along).
    /// STREAMER_DEBUG_NET_FROM_STATS: from webrtcbin's statistics, as before (the spoiled
    /// variant: after a stall of a few seconds they show nothing, the badge 0 Mbit/s).
    pub fn net(&self) -> Option<NetCounters> {
        if std::env::var_os("STREAMER_DEBUG_NET_FROM_STATS").is_some() {
            return self.inbound().map(|i| NetCounters { bytes: i.bytes.max(0) as u64, received: i.received.max(0) as u64, lost: i.lost.max(0) as u64 });
        }
        let j = self.jitter_report();
        let bytes = self.video_rtp.0.load(Ordering::Relaxed);
        (bytes > 0).then_some(NetCounters { bytes, received: j.pushed, lost: j.lost })
    }

    /// Video receive counters from webrtcbin, or None before the stream starts.
    pub fn inbound(&self) -> Option<Inbound> {
        let promise = gst::Promise::new();
        let w = self.via_link.lock().unwrap().as_ref().and_then(|p| p.webrtc()).unwrap_or_else(|| self.webrtc());
        w.emit_by_name::<()>("get-stats", &[&None::<gst::Pad>, &promise]);
        if promise.wait() != gst::PromiseResult::Replied {
            return None;
        }
        let reply = promise.get_reply()?;
        if std::env::var_os("STREAMER_DEBUG_STATS").is_some() {
            eprintln!("stats reply {reply}");
        }
        let num = |s: &gst::StructureRef, f: &str| {
            s.get::<u64>(f)
                .map(|v| v as i64)
                .or_else(|_| s.get::<i64>(f))
                .or_else(|_| s.get::<u32>(f).map(i64::from))
                .or_else(|_| s.get::<i32>(f).map(i64::from))
                .unwrap_or(0)
        };
        reply.iter().filter_map(|(_, v)| v.get::<gst::Structure>().ok()).find_map(|s| {
            let video = s.get::<&str>("kind").map(|k| k == "video").unwrap_or(true);
            (video && s.has_field("packets-received") && s.has_field("packets-lost") && s.has_field("nack-count")).then(|| Inbound {
                received: num(&s, "packets-received"),
                lost: num(&s, "packets-lost"),
                repaired: num(&s, "packets-repaired"),
                nack: num(&s, "nack-count"),
                pli: num(&s, "pli-count"),
                bytes: num(&s, "bytes-received"),
            })
        })
    }

    pub fn render_report(&self) -> Option<RenderReport> {
        #[cfg(windows)]
        {
            let r = &self.render;
            Some(RenderReport {
                presented: r.presented.load(Ordering::Relaxed),
                skipped: r.skipped.load(Ordering::Relaxed),
                still_drawing: r.still_drawing.load(Ordering::Relaxed),
                pulled: r.pulled.load(Ordering::Relaxed),
                max_present_ms: r.max_present_us.swap(0, Ordering::Relaxed) as f64 / 1000.0,
                max_lock_ms: r.max_lock_us.swap(0, Ordering::Relaxed) as f64 / 1000.0,
            })
        }
        #[cfg(not(windows))]
        None
    }

    /// Takes the stream from the pair's one connection with the streamer (`crate::link`):
    /// whatever comes there goes to this watch from now on, before the streamer says it
    /// sends it there (`via_link`).
    pub fn receive_from(&self, peer: &Arc<crate::link::Peer>) {
        peer.set_receiver(crate::link::Route::Video, self.link_in.clone() as Arc<dyn crate::link::Receiver>);
    }

    /// The streamer sends this stream over the one connection (it said "via"): its own
    /// connection is not used (no offer comes to it), and how the connection stands is the
    /// one connection's.
    pub fn via_link(&self, peer: Arc<crate::link::Peer>) {
        *self.via_link.lock().unwrap() = Some(peer);
        self.own_unused.store(true, Ordering::SeqCst);
    }

    /// Whether the stream comes over the one connection.
    pub fn on_link(&self) -> bool {
        self.via_link.lock().unwrap().is_some()
    }

    /// Stops taking the stream from the one connection (the watch ended).
    pub fn leave_link(&self, peer: &Arc<crate::link::Peer>) {
        peer.clear_receiver(&(self.link_in.clone() as Arc<dyn crate::link::Receiver>));
        self.link_in.release();
    }

    /// The connection with the streamer now.
    pub fn webrtc(&self) -> gst::Element {
        self.webrtc.lock().unwrap().clone()
    }

    /// `f(connection, was_up)` when a connection with the streamer fails.
    pub fn on_failed(&self, f: FailHook) {
        *self.on_failed.lock().unwrap() = Some(f);
    }

    /// No connection with the streamer could be made (`ice_failed`).
    pub fn give_up(&self) {
        self.ice_failed.store(true, Ordering::SeqCst);
    }

    /// Takes the failure of connection `w` to handle: false when it is no longer the
    /// connection, or its failure is handled already.
    pub fn claim(&self, w: &gst::Element) -> bool {
        let cur = self.webrtc.lock().unwrap();
        *cur == *w && !self.handled.swap(true, Ordering::SeqCst)
    }

    /// The failure of the current connection is not handled after all (it came up meanwhile):
    /// a later failure of it is handled again.
    pub fn unclaim(&self) {
        self.handled.store(false, Ordering::SeqCst);
    }

    /// Media came through a connection of this watch (its decoding branches are built).
    pub fn media_came(&self) -> bool {
        self.media_came.load(Ordering::SeqCst)
    }

    /// A failure of connection `w` came while its failure was held (an early punch): kept
    /// for `take_missed`.
    pub fn note_missed(&self, w: &gst::Element, was_up: bool) {
        let cur = self.webrtc.lock().unwrap();
        if *cur == *w {
            *self.missed.lock().unwrap() = Some(was_up);
        }
    }

    /// `claim`, or when another holds it, `note_missed` with `note` (its `was_up`) in the same
    /// step: an early punch giving the claim back (`unclaim_taking_missed`, same lock) always
    /// sees the note.
    pub fn claim_or_note(&self, w: &gst::Element, note: Option<bool>) -> bool {
        let cur = self.webrtc.lock().unwrap();
        if *cur != *w {
            return false;
        }
        if self.handled.swap(true, Ordering::SeqCst) {
            if let Some(was_up) = note {
                *self.missed.lock().unwrap() = Some(was_up);
            }
            return false;
        }
        true
    }

    /// Whether a failure of the current connection was noted while held.
    pub fn missed_noted(&self) -> bool {
        self.missed.lock().unwrap().is_some()
    }

    /// Gives back the claim and returns a failure noted meanwhile (its `was_up`).
    pub fn unclaim_taking_missed(&self) -> Option<bool> {
        let _cur = self.webrtc.lock().unwrap();
        self.handled.store(false, Ordering::SeqCst);
        self.missed.lock().unwrap().take()
    }

    /// The current connection is on a punched hole.
    pub fn on_hole(&self) -> bool {
        self.hole.lock().unwrap().is_some()
    }

    /// Whether the connection is up now.
    pub fn connected(&self) -> bool {
        use gst_webrtc::WebRTCICEConnectionState as State;
        let w = match self.via_link.lock().unwrap().as_ref() {
            Some(p) => match p.webrtc() {
                Some(w) => w,
                None => return false,
            },
            None => self.webrtc(),
        };
        matches!(w.property::<State>("ice-connection-state"), State::Connected | State::Completed)
    }

    /// How the connection stands. STREAMER_DEBUG_LINK_NO_HOLE: a hole is not told (tests).
    pub fn link(&self) -> Link {
        if self.connected() {
            let hole = match self.via_link.lock().unwrap().as_ref() {
                Some(p) => p.on_hole(),
                None => self.hole.lock().unwrap().is_some(),
            } && std::env::var_os("STREAMER_DEBUG_LINK_NO_HOLE").is_none();
            if hole { Link::Punched } else { Link::Direct }
        } else if self.ice_failed.load(Ordering::SeqCst) {
            Link::Failed
        } else if self.punching.load(Ordering::SeqCst) {
            Link::Punching
        } else {
            Link::Connecting
        }
    }

    /// Replaces the connection with a new one on the punched `hole`, for a connection that
    /// never came up: no media came through it, so nothing else changes. The streamer is
    /// asked to start over afterwards (its offer comes to the new one).
    pub fn rebuild(&self, hole: crate::punch::Pinned) -> Result<(), String> {
        let mut ice = self.ice.clone();
        ice.pinned = Some(hole);
        let ice = &ice;
        let new = gst::ElementFactory::make("webrtcbin").build().map_err(|e| e.to_string())?;
        crate::netsim::dark_all(&new);
        (self.setup)(&new, ice);
        self.pipeline.add(&new).map_err(|e| e.to_string())?;
        let old = {
            let mut cur = self.webrtc.lock().unwrap();
            *self.hole.lock().unwrap() = ice.pinned;
            self.handled.store(false, Ordering::SeqCst);
            *self.missed.lock().unwrap() = None;
            self.ice_failed.store(false, Ordering::SeqCst);
            self.offered.store(false, Ordering::SeqCst);
            std::mem::replace(&mut *cur, new.clone())
        };
        let _ = old.set_state(gst::State::Null);
        let _ = self.pipeline.remove(&old);
        new.sync_state_with_parent().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn start(&self) -> Result<(), String> {
        self.pipeline
            .set_state(gst::State::Playing)
            .map(|_| ())
            .map_err(|e| format!("cannot start viewer pipeline: {e}"))
    }

    /// Turns this stream's sound off or on, now and for an audio branch made later.
    pub fn set_muted(&self, on: bool) {
        // Logged only when it changes (whether a viewer heard the stream at all).
        if self.audio.muted.swap(on, Ordering::SeqCst) != on {
            eprintln!("viewer: stream sound {} (app)", if on { "muted" } else { "on" });
        }
        sound_changed(on, self.audio.volume.load(Ordering::SeqCst));
        match self.pipeline.by_name(AUDIO_VOLUME) {
            Some(v) => v.set_property("mute", on || std::env::var_os("STREAMER_DEBUG_AUDIO_SINK_PROBE").is_some()),
            None => eprintln!("viewer: no audio branch to mute yet"),
        }
        // The video window's own controls show it (in a video process, they keep a copy).
        #[cfg(windows)]
        if let Some(w) = &self.window {
            w.sync_audio(on, self.volume());
        }
    }

    /// The video process crashed too often and gave up.
    pub fn video_failed(&self) -> bool {
        #[cfg(windows)]
        return self.video_failed.load(Ordering::Relaxed);
        #[cfg(not(windows))]
        return false;
    }

    /// This stream's sound level, 0..1 (1: as received), as the video window's slider sets it.
    pub fn set_volume(&self, v: f32) {
        let new = (v.clamp(0.0, MAX_VOLUME) * 100.0).round() as u32;
        if self.audio.volume.swap(new, Ordering::SeqCst) == new {
            return;
        }
        self.audio.apply(&self.pipeline);
        sound_changed(self.muted(), self.audio.volume.load(Ordering::SeqCst));
        eprintln!("viewer: sound {} at {}%", if self.muted() { "muted" } else { "on" }, self.audio.volume.load(Ordering::SeqCst));
        #[cfg(windows)]
        if let Some(w) = &self.window {
            w.sync_audio(self.muted(), self.volume());
        }
    }

    pub fn muted(&self) -> bool {
        self.audio.muted.load(Ordering::SeqCst)
    }

    /// Sound level, 0..1 (1: as received).
    pub fn volume(&self) -> f32 {
        self.audio.volume.load(Ordering::SeqCst) as f32 / 100.0
    }

    /// Clicks on the picture in the app's window so far (the app highlights that stream).
    pub fn clicks(&self) -> u64 {
        #[cfg(windows)]
        return self.render.clicks.load(Ordering::Relaxed);
        #[cfg(not(windows))]
        0
    }

    /// Mouse moves over the picture, and T pressed in it, so far (the app's theater mode).
    pub fn moves_and_keys(&self) -> (u64, u64) {
        #[cfg(windows)]
        return (self.render.moves.load(Ordering::Relaxed), self.render.theater_keys.load(Ordering::Relaxed));
        #[cfg(not(windows))]
        (0, 0)
    }

    /// Presses of L in the picture so far (the app's offer of a longer delay).
    pub fn offer_keys(&self) -> u64 {
        #[cfg(windows)]
        return self.render.offer_keys.load(Ordering::Relaxed);
        #[cfg(not(windows))]
        0
    }

    /// Quieter while another watched stream is the highlighted one (DUCKED), without
    /// touching the user's own volume (kept for new watches).
    pub fn set_ducked(&self, on: bool) {
        if self.audio.ducked.swap(on, Ordering::SeqCst) != on {
            self.audio.apply(&self.pipeline);
            eprintln!("viewer: stream sound {}", if on { "quieter (another stream highlighted)" } else { "back to its volume" });
        }
    }

    pub fn window_closed(&self) -> bool {
        #[cfg(windows)]
        return self.window_closed.load(Ordering::Relaxed);
        #[cfg(not(windows))]
        return false;
    }

    /// Applies one signaling message from the host.
    pub fn on_message(&self, link: &Arc<dyn Outbox>, clock: &HostClock, kind: &str, payload: &str) {
        // A watch over the pair's link takes no connection of the stream's own (round 6 of the
        // review: a server could offer one in the streamer's name).
        let on_link = self.via_link.lock().unwrap().is_some() && std::env::var_os("STREAMER_DEBUG_MEDIA_UNPROVEN").is_none();
        if (self.never_answer && kind == "offer") || (self.no_ice && kind == "ice") || (on_link && matches!(kind, "offer" | "ice")) {
            return;
        }
        match kind {
            "offer" => {
                self.offered.store(true, Ordering::SeqCst);
                let Ok(sdp) = gst_sdp::SDPMessage::parse_buffer(payload.as_bytes()) else { return };
                let offer = WebRTCSessionDescription::new(WebRTCSDPType::Offer, sdp);
                let webrtc = self.webrtc();
                webrtc.emit_by_name::<()>("set-remote-description", &[&offer, &None::<gst::Promise>]);
                // A punched hole: its address as a candidate (ICE knows no other way there).
                crate::ice::add_pinned(&webrtc, *self.hole.lock().unwrap());
                let (w, l) = (webrtc.clone(), link.clone());
                let promise = gst::Promise::with_change_func(move |reply| {
                    let Ok(Some(reply)) = reply else { return };
                    let Ok(answer) = reply.get::<WebRTCSessionDescription>("answer") else { return };
                    w.emit_by_name::<()>("set-local-description", &[&answer, &None::<gst::Promise>]);
                    l.send("answer", &crate::ice::sdp_out(answer.sdp().as_text().unwrap()));
                });
                webrtc.emit_by_name::<()>("create-answer", &[&None::<gst::Structure>, &promise]);
            }
            "ice" => match &self.relay {
                None => add_ice(&self.webrtc(), payload),
                Some(r) => {
                    if let Some((mline, cand)) = payload.split_once(' ') {
                        if let Some(c) = r.rewrite_remote(cand) {
                            add_ice(&self.webrtc(), &format!("{mline} {c}"));
                        }
                    }
                }
            },
            "pong" => {
                // Through the signaling server: its round trip, for the stream's details.
                if let Some(rtt) = clock.on_pong(payload) {
                    clock.note_server_rtt(rtt);
                }
            }
            _ => {}
        }
    }
}

/// The receiving RTP session does not know the stream's bitrate, so its RTCP budget was tiny
/// and retransmission requests waited past their deadline: only 72-87% of 5% losses were
/// repaired. A session bandwidth at the top of our range (a cap, not traffic) fixed it.
const SESSION_DEFAULTS: &str = "bandwidth=50000000,rtcp-fraction=0.05";

/// By default the jitterbuffer also requests a packet that is merely later than the packet
/// spacing predicts. On a link slower than the stream every packet is late, so a viewer sent
/// ~16000 needless requests in 40 s and the resends filled its link further. Requesting only
/// real gaps gave 0 there and still recovered all of 5% random loss.
const JB_DEFAULTS: &str = "rtx-next-seqnum=false";

/// Defaults above, plus experiment overrides: STREAMER_JB_PROPS for rtpjitterbuffer
/// and STREAMER_SESSION_PROPS for RTPSession, both as "name=value,...".
type LagHook = (Arc<crate::catchup::LagWatch>, Arc<dyn Fn(std::time::Duration) + Send + Sync>);

fn tune_jitterbuffer(webrtc: &gst::Element, transit: Arc<Mutex<Vec<Series>>>, jbs: Arc<Mutex<Vec<gst::Element>>>, lag: LagHook) {
    let Some(rtpbin) = webrtc.downcast_ref::<gst::Bin>().and_then(|b| b.by_name("rtpbin")) else {
        eprintln!("viewer: no rtpbin inside webrtcbin, tuning ignored");
        return;
    };
    rtpbin.connect("new-jitterbuffer", false, move |v| {
        let rtpbin = v[0].get::<gst::Element>().unwrap();
        let jb = v[1].get::<gst::Element>().unwrap();
        let session = v[2].get::<u32>().unwrap();
        let _ = adopt_jitterbuffer(&jb, &transit, &jbs, lag.clone(), false);
        if let Some(s) = rtpbin.emit_by_name::<Option<gst::glib::Object>>("get-internal-session", &[&session]) {
            tune_session(&s);
        }
        None
    });
}

fn apply_props(obj: &gst::glib::Object, props: &str) {
    for kv in props.split(',').filter(|s| !s.is_empty()) {
        if let Some((k, val)) = kv.split_once('=') {
            obj.set_property_from_str(k.trim(), val.trim());
        }
    }
}

/// The receive budget of an RTP session (`SESSION_DEFAULTS`, STREAMER_SESSION_PROPS): a
/// viewer's own connection, and the pair's one connection (`crate::link`).
pub(crate) fn tune_session(session: &gst::glib::Object) {
    apply_props(session, &format!("{SESSION_DEFAULTS},{}", std::env::var("STREAMER_SESSION_PROPS").unwrap_or_default()));
}

/// A jitter buffer of the stream: its settings (`JB_DEFAULTS`, STREAMER_JB_PROPS), its
/// counters, and its transit and lag watch.
fn adopt_jitterbuffer(jb: &gst::Element, transit: &Arc<Mutex<Vec<Series>>>, jbs: &Arc<Mutex<Vec<gst::Element>>>, lag: LagHook, link: bool) -> Option<(gst::Pad, gst::PadProbeId)> {
    apply_props(jb.upcast_ref(), &format!("{JB_DEFAULTS},{}", std::env::var("STREAMER_JB_PROPS").unwrap_or_default()));
    jbs.lock().unwrap().push(jb.clone());
    let series = Series::default();
    transit.lock().unwrap().push(series.clone());
    watch_transit(jb, series, lag, link)
}

type PadAdded = Arc<dyn Fn(&gst::Pad, Option<gst::Caps>) + Send + Sync>;

/// The stream over the pair's one connection (`crate::link::Receiver`): each source that comes
/// gets an appsrc here (timed by arrival, as the connection's own pads are), linked as a pad of
/// the viewer's own connection would be (`pad_added`).
struct LinkIn {
    pipeline: gst::glib::WeakRef<gst::Pipeline>,
    pad_added: PadAdded,
    /// One appsrc per route for the watch's life: a link made anew (its streams numbered anew)
    /// feeds the same one, else a second branch was built beside the first (the sound's failed:
    /// "Failed to add elements", and the stream went on without sound).
    srcs: Mutex<std::collections::HashMap<crate::link::Route, gst_app::AppSrc>>,
    /// The stream each route last came from (a new one: the link was made anew).
    from: Mutex<std::collections::HashMap<crate::link::Route, u64>>,
    /// Where each route's key frame requests go now: the appsink of the stream it last came
    /// from. The appsrc stays for the watch's life, but a link made anew brings new streams
    /// with new appsinks (the old one is taken away with its pad), so its probe looks it up
    /// here (review 2026-12-04: the requests went to the first link's sink, gone, and the
    /// host never heard one after a remake).
    backs: Arc<Mutex<std::collections::HashMap<crate::link::Route, gst::glib::WeakRef<gst::Element>>>>,
    /// Each stream's last RTP time and the time its first packet came: the packets of one
    /// frame share it, as out of a jitter buffer (by arrival each, a decoder gave the frame
    /// another time than it got, and the latency to the screen found no match: NaN).
    times: Mutex<std::collections::HashMap<u64, (u32, gst::ClockTime)>>,
    /// The stream sound's times (`SoundTimes`).
    smooth: Mutex<std::collections::HashMap<u64, crate::link::SoundTimes>>,
    /// Sets a jitter buffer of the pair up for this stream (its wait, counters, watches).
    adopt: Box<dyn Fn(&gst::Element) -> Option<(gst::Pad, gst::PadProbeId)> + Send + Sync>,
    /// What `adopt` put on the pair's jitter buffers: they serve the next watch too
    /// (`crate::link::Continuous`), so it comes off when this one ends (`release`).
    probes: Mutex<Vec<(gst::Pad, gst::PadProbeId)>>,
    /// The viewer's list of the video's jitter buffers (`Viewer::jitter_report`).
    video_jbs: Arc<Mutex<Vec<gst::Element>>>,
}

/// Tests (STREAMER_DEBUG_SOUND_GAPS): logs each gap of 80 ms or more between buffers on `pad`,
/// with the time since the process started and the RTP sequence numbers around it.
fn gap_probe(pad: &gst::Pad, label: &'static str) {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let t0 = *T0.get_or_init(Instant::now);
    let last = Mutex::new(None::<(Instant, Option<u16>)>);
    pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        if let Some(ev) = info.event() {
            if ev.structure().is_some_and(|s| s.name() == "GstRTPPacketLost") {
                eprintln!("sound gaps: {label}: at {} ms a packet lost: {:?}", t0.elapsed().as_millis(), ev.structure().map(|s| s.to_string()));
            }
            return gst::PadProbeReturn::Ok;
        }
        let Some(b) = info.buffer() else { return gst::PadProbeReturn::Ok };
        let seq = gst_rtp::RTPBuffer::from_buffer_readable(b).ok().map(|r| r.seq());
        let now = Instant::now();
        if let Some((t, s)) = last.lock().unwrap().replace((now, seq)) {
            let gap = now.duration_since(t).as_millis();
            if gap >= 80 {
                eprintln!("sound gaps: {label}: at {} ms nothing for {gap} ms (seq {s:?} then {seq:?})", t0.elapsed().as_millis());
            }
        }
        gst::PadProbeReturn::Ok
    });
}

/// STREAMER_DEBUG_LINK_SOUND_BY_ARRIVAL: the stream sound timed by arrival, as before (tests).
fn sound_by_arrival() -> bool {
    std::env::var_os("STREAMER_DEBUG_LINK_SOUND_BY_ARRIVAL").is_some()
}

impl LinkIn {
    fn release(&self) {
        for (pad, id) in self.probes.lock().unwrap().drain(..) {
            pad.remove_probe(id);
        }
    }
}

impl crate::link::Receiver for LinkIn {
    fn jitterbuffer(&self, route: crate::link::Route, jb: &gst::Element) {
        eprintln!("viewer: the stream's {route:?} jitter buffer on the one connection");
        if route == crate::link::Route::Sound {
            crate::platform::pro_audio_pad(&jb.static_pad("src").unwrap(), "stream sound jitter buffer");
        }
        // NACK for the video, as the stream's own connection has it (webrtcbin sets it there from
        // the transceiver; in the bundle it cannot tell this source's transceiver). Not for the
        // sound: nothing resends it (no RTX for it in the description; RED rebuilds a lost
        // packet), so a request would only be waited for.
        jb.set_property("do-retransmission", route == crate::link::Route::Video);
        if route == crate::link::Route::Sound && std::env::var_os("STREAMER_DEBUG_SOUND_GAPS").is_some() {
            gap_probe(&jb.static_pad("sink").unwrap(), "jitter buffer in");
            gap_probe(&jb.static_pad("src").unwrap(), "jitter buffer out");
        }
        if let Some(p) = (self.adopt)(jb) {
            self.probes.lock().unwrap().push(p);
        }
        // The sound's jitter buffer keeps no clock of its own ("none": its times from the RTP
        // times alone). Its times are not used here (`SoundTimes` gives the sound its own, and
        // nothing after it waits for them), but in "slave" mode, the connection's default, a
        // packet lost among those a network hold let through at once was waited for 150-190 ms
        // (its 40 ms counted from where its clock put that packet), and all the sound behind it
        // with it: the queue before the speakers ran dry and ~400 ms were cut after (a friend's
        // stream, 2026-12-11; with "none" the sound stopped only as long as the holds).
        // STREAMER_DEBUG_LINK_SOUND_SLAVE: "slave" as before (the spoiled variant).
        // STREAMER_DEBUG_SOUND_JB_PROPS: other settings for it (experiments).
        if route == crate::link::Route::Sound {
            if std::env::var_os("STREAMER_DEBUG_LINK_SOUND_SLAVE").is_none() {
                jb.set_property_from_str("mode", "none");
            }
            if let Ok(props) = std::env::var("STREAMER_DEBUG_SOUND_JB_PROPS") {
                apply_props(jb.upcast_ref(), &props);
            }
        }
        if route == crate::link::Route::Video {
            let mut v = self.video_jbs.lock().unwrap();
            if !v.contains(jb) {
                v.push(jb.clone());
            }
        }
    }

    fn sample(&self, stream: u64, route: crate::link::Route, sample: &gst::Sample, back: &gst::Element) {
        if route == crate::link::Route::Voice {
            return;
        }
        // STREAMER_DEBUG_LINK_IN_PER_STREAM: an appsrc per stream, as before (the spoiled variant).
        let per_stream = std::env::var_os("STREAMER_DEBUG_LINK_IN_PER_STREAM").is_some();
        let known = self.srcs.lock().unwrap().get(&route).cloned().filter(|s| !per_stream || s.name() == format!("link-in-{stream}"));
        let src = match known {
            Some(s) => {
                // Only a newer stream takes over (streams are numbered up, `link::receive`): a
                // packet the old link still gives during a remake neither turns the key frame
                // requests back to its sink for good nor logs every packet (review 2026-12-04).
                // `backs` under `from`'s lock, so the two never disagree; the probe takes only
                // `backs`.
                let mut from = self.from.lock().unwrap();
                if from.get(&route).is_some_and(|was| *was < stream) {
                    from.insert(route, stream);
                    eprintln!("viewer: {route:?} goes on from stream {stream} over the one connection made anew");
                    // STREAMER_DEBUG_LINK_KEY_FIRST_BACK: the first stream's sink kept, as
                    // before (the spoiled variant).
                    if std::env::var_os("STREAMER_DEBUG_LINK_KEY_FIRST_BACK").is_none() {
                        self.backs.lock().unwrap().insert(route, back.downgrade());
                    }
                }
                drop(from);
                s
            }
            None => {
                let (Some(pipeline), Some(caps)) = (self.pipeline.upgrade(), sample.caps_owned()) else { return };
                self.from.lock().unwrap().insert(route, stream);
                let src = gst_app::AppSrc::builder()
                    .name(format!("link-in-{stream}"))
                    .is_live(true)
                    .format(gst::Format::Time)
                    .do_timestamp(true)
                    .caps(&caps)
                    .max_bytes(4_000_000)
                    .build();
                src.set_property_from_str("leaky-type", "downstream");
                if pipeline.add(&src).is_err() {
                    return;
                }
                eprintln!("viewer: {route:?} over the one connection (stream {stream})");
                // Key frame requests (a depayloader's after a loss) go on to the connection,
                // which asks the sender (PLI); here they would end at the appsrc.
                // The stream's sink now (`backs`): a link made anew has another.
                self.backs.lock().unwrap().insert(route, back.downgrade());
                let (backs, bridge) = (self.backs.clone(), crate::link::key_bridge());
                src.static_pad("src").unwrap().add_probe(gst::PadProbeType::EVENT_UPSTREAM, move |_, info| {
                    let Some(ev) = info.event() else { return gst::PadProbeReturn::Ok };
                    if bridge && crate::link::is_key_request(ev) {
                        let to = backs.lock().unwrap().get(&route).and_then(|w| w.upgrade());
                        if let Some(to) = to {
                            to.send_event(ev.clone());
                        }
                    }
                    gst::PadProbeReturn::Ok
                });
                if route == crate::link::Route::Sound && std::env::var_os("STREAMER_DEBUG_SOUND_GAPS").is_some() {
                    gap_probe(&src.static_pad("src").unwrap(), "into the viewer");
                }
                (self.pad_added)(&src.static_pad("src").unwrap(), Some(caps));
                // Playing whatever the pipeline is in: the branch just added waits in PAUSED for
                // its first buffer, which a live source in PAUSED never gives (synced to the
                // pipeline, it stood there).
                let _ = src.set_state(gst::State::Playing);
                self.srcs.lock().unwrap().insert(route, src.clone());
                src
            }
        };
        let rtp_ts = sample.buffer().and_then(|b| gst_rtp::RTPBuffer::from_buffer_readable(b).ok().map(|r| r.timestamp()));
        let pts = match (rtp_ts, src.current_running_time()) {
            (Some(ts), Some(now)) if route == crate::link::Route::Sound && !sound_by_arrival() => {
                let rate = sample.caps().and_then(|c| c.structure(0).and_then(|s| s.get::<i32>("clock-rate").ok())).unwrap_or(48000);
                Some(self.smooth.lock().unwrap().entry(stream).or_default().pts(ts, rate, now))
            }
            (Some(ts), Some(now)) => {
                let mut times = self.times.lock().unwrap();
                let t = times.entry(stream).or_insert((ts, now));
                if t.0 != ts {
                    *t = (ts, now);
                }
                Some(t.1)
            }
            _ => None,
        };
        let _ = crate::link::push_at(&src, sample, pts);
    }
}

/// Records each packet's transit (arrival on our clock minus its RTP time) at the
/// jitterbuffer input, which is right after the network. A constant clock offset cancels out
/// in the spread.
/// Returns its probe (taken off when a jitter buffer of the pair outlives the watch).
fn watch_transit(jb: &gst::Element, transit: Series, (lag, ask): LagHook, link: bool) -> Option<(gst::Pad, gst::PadProbeId)> {
    let pad = jb.static_pad("sink")?;
    let epoch = Instant::now();
    // (last RTP timestamp, unwrapped high bits); None until the first video packet.
    let state = Mutex::new(None::<(u32, i64)>);
    let id = pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        let Some(buf) = info.buffer() else { return gst::PadProbeReturn::Ok };
        let Ok(rtp) = gst_rtp::RTPBuffer::from_buffer_readable(buf) else { return gst::PadProbeReturn::Ok };
        let ts = rtp.timestamp();
        // Its own connection's video is always 96; the one connection's is the codec's.
        let pt = rtp.payload_type();
        // Not the codec's on its own: its FEC may take 98 or 100 there (review 2026-12-03).
        let video = if link { crate::link::route_of(pt as i32) == Some(crate::link::Route::Video) } else { pt as u32 == crate::host::VIDEO_PT };
        let mut st = state.lock().unwrap();
        let (last, wraps) = st.get_or_insert((ts, 0));
        // Packets may arrive out of order; only a big jump counts as a wrap.
        if ts < *last && *last - ts > u32::MAX / 2 {
            *wraps += 1;
        } else if ts > *last && ts - *last > u32::MAX / 2 {
            *wraps -= 1;
        }
        *last = ts;
        // 90 kHz is the video clock; audio comes out wrong but is never reported.
        let rtp_ns = ((*wraps << 32) + ts as i64) as i128 * 1_000_000_000 / 90_000;
        let local_ns = epoch.elapsed().as_nanos() as i128;
        transit.push((local_ns - rtp_ns + TRANSIT_BIAS as i128) as u64);
        if video {
            if let Some(d) = lag.packet(Instant::now(), local_ns - rtp_ns) {
                drop(st);
                ask(d);
            }
        }
        gst::PadProbeReturn::Ok
    })?;
    Some((pad, id))
}

/// Test-only video branch: depayloads and asks for keyframes on loss, like a decoder would,
/// but never touches the GPU.
fn add_headless_video(pipeline: &gst::Pipeline, pad: &gst::Pad, encoding: &str, stats: &ViewerStats) -> Result<(), String> {
    let codec = crate::config::Codec::parse(encoding)?;
    let depay = make(&format!("rtp{}depay", codec.short()))?;
    depay.set_property("request-keyframe", true);
    // Whole frames out of the depayloader count as frames (nothing is decoded here), so the
    // sound watch sees the picture going on.
    let frames = stats.frames.clone();
    depay.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, _| {
        frames.fetch_add(1, Ordering::Relaxed);
        gst::PadProbeReturn::Ok
    });
    link_branch(pipeline, pad, &[depay, make("fakesink")?])
}

pub(crate) fn make(factory: &str) -> Result<gst::Element, String> {
    gst::ElementFactory::make(factory)
        .build()
        .map_err(|e| format!("{factory}: {e}"))
}

/// Elements after the decoder, ending in a sink. Windows: our own swapchain.
#[cfg(windows)]
pub(crate) fn video_tail(frames: Option<std::sync::mpsc::Sender<(gst_app::AppSink, gst::Element)>>) -> Result<Vec<gst::Element>, String> {
    let caps = gst::Caps::builder("video/x-raw")
        .features(["memory:D3D11Memory"])
        .field("format", "BGRA")
        .build();
    let sink = gst_app::AppSink::builder().caps(&caps).max_buffers(1).drop(true).sync(false).build();
    // The renderer sets the frame size to its window's here; the converter then scales on
    // the GPU and adds borders to keep the aspect ratio.
    let fit = gst::ElementFactory::make("capsfilter").property("caps", &caps).build().map_err(|e| e.to_string())?;
    if let Some(tx) = frames {
        tx.send((sink.clone(), fit.clone())).map_err(|_| "renderer gone".to_string())?;
    }
    // NV12 to BGRA on the GPU.
    Ok(vec![make("d3d11convert")?, fit, sink.upcast()])
}

#[cfg(not(windows))]
fn video_tail() -> Result<Vec<gst::Element>, String> {
    let name = if cfg!(target_os = "macos") { "glimagesink" } else { "autovideosink" };
    let sink = make(name)?;
    sink.set_property("sync", false);
    Ok(vec![sink])
}

#[allow(clippy::too_many_arguments)]
fn add_video(
    pipeline: &gst::Pipeline,
    pad: &gst::Pad,
    encoding: &str,
    cfg: &ViewerConfig,
    clock: &HostClock,
    stats: &ViewerStats,
    started: Instant,
    tail: Result<Vec<gst::Element>, String>,
) -> Result<(), String> {
    let codec = crate::config::Codec::parse(encoding)?;
    let depay = make(&format!("rtp{}depay", codec.short()))?;
    if cfg.wait_keyframe {
        depay.set_property("wait-for-keyframe", true);
    }
    let parse = make(&format!("{}parse", codec.short()))?;
    let decoder_name = cfg.decoder.clone().unwrap_or_else(|| platform::video_decoder(codec));
    let decoder = make(&decoder_name)?;
    let mut chain = vec![depay.clone(), parse, decoder.clone()];
    if decoder_name == "dav1ddec" {
        // Software AV1: no frames held back (one frame of delay), all in-loop filters (a
        // correct picture whatever the plugin's default), then one copy up to the GPU for the
        // D3D11 presenter.
        decoder.set_property_from_str("max-frame-delay", "1");
        decoder.set_property_from_str("inloop-filters", "deblock+cdef+restoration");
        #[cfg(windows)]
        chain.push(make("d3d11upload")?);
    }
    let debug = std::env::var_os("STREAMER_DEBUG_DECODER").is_some();
    if debug {
        eprintln!("viewer: video decoder {decoder_name}");
    }
    let video_size = stats.video_size.clone();
    decoder.static_pad("src").unwrap().add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        if let Some(gst::EventView::Caps(c)) = info.event().map(|e| e.view()) {
            if let Some(s) = c.caps().structure(0) {
                let (w, h) = (s.get::<i32>("width").unwrap_or(0), s.get::<i32>("height").unwrap_or(0));
                if debug {
                    eprintln!("viewer: decoded frames {w}x{h}");
                }
                if w > 0 && h > 0 {
                    *video_size.lock().unwrap() = Some((w as u32, h as u32));
                }
            }
        }
        gst::PadProbeReturn::Ok
    });
    chain.extend(tail?);
    link_branch(pipeline, pad, &chain)?;

    measure(&depay, &decoder, 90_000, clock, started, Some(stats.video_before_decoder.clone()), stats.video_latency.clone());
    let (interval, frames) = (stats.frame_interval.clone(), stats.frames.clone());
    let last = Mutex::new(None::<Instant>);
    decoder.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, _| {
        let now = Instant::now();
        frames.fetch_add(1, Ordering::Relaxed);
        if let Some(prev) = last.lock().unwrap().replace(now) {
            if now.duration_since(started).as_secs() >= 3 {
                interval.push(now.duration_since(prev).as_nanos() as u64);
            }
        }
        gst::PadProbeReturn::Ok
    });
    Ok(())
}

/// The video branch when a video process decodes and shows it: depayloader and parser here,
/// each whole frame (compressed) to the process with the host time it was captured at. The
/// process asks for keyframes through `remote`; they go to the streamer as from a decoder.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn add_remote_video(
    pipeline: &gst::Pipeline,
    pad: &gst::Pad,
    encoding: &str,
    cfg: &ViewerConfig,
    clock: &HostClock,
    stats: &ViewerStats,
    started: Instant,
    remote: &Arc<crate::videoproc::Remote>,
    decoder: &str,
    video_wait: Arc<AtomicU64>,
) -> Result<(), String> {
    let codec = crate::config::Codec::parse(encoding)?;
    let depay = make(&format!("rtp{}depay", codec.short()))?;
    if cfg.wait_keyframe {
        depay.set_property("wait-for-keyframe", true);
    }
    depay.set_property("request-keyframe", true);
    // Frames go to the video process straight from the depayloader; its own parser runs
    // there. A parser here held each frame until the next one began (one frame, 16.7 ms at
    // 60 fps: 34.3 ms from capture to sent against 17.5 ms out of the depayloader,
    // 2026-11-22). STREAMER_DEBUG_VP_PARSE_HERE: the parser here (the spoiled variant).
    let sink = gst_app::AppSink::builder().sync(false).max_buffers(30).drop(false).build();
    let mut chain = vec![depay.clone()];
    if std::env::var_os("STREAMER_DEBUG_VP_PARSE_HERE").is_some() {
        chain.push(make(&format!("{}parse", codec.short()))?);
    }
    chain.push(sink.clone().upcast());
    link_branch(pipeline, pad, &chain)?;
    let by_pts = measure_in(&depay, 90_000, clock, started, Some(stats.video_before_decoder.clone()));
    // A keyframe for the video process: the same ask a decoder makes, up to the streamer.
    let sink_pad = sink.static_pad("sink").unwrap().downgrade();
    remote.set_keyframe_request(Arc::new(move || {
        if let Some(p) = sink_pad.upgrade() {
            let s = gst::Structure::builder("GstForceKeyUnit").field("all-headers", true).build();
            p.push_event(gst::event::CustomUpstream::new(s));
        }
    }));
    let (r, clock, decoder) = (Arc::downgrade(remote), clock.clone(), decoder.to_string());
    let is_av1 = codec.short() == "av1";
    // Test switches, read once (not per frame).
    let pause = std::env::var("STREAMER_DEBUG_VP_PAUSE").ok().and_then(|v| { let p: Vec<f64> = v.split_whitespace().filter_map(|x| x.parse().ok()).collect(); (p.len() == 2).then(|| (p[0], p[1])) });
    let drop_keys = std::env::var("STREAMER_DEBUG_VP_DROP_KEYS_SECS").ok().and_then(|v| v.parse::<u64>().ok());
    let (dbg_timing, dbg_delta, av1_by_flag) = (std::env::var_os("STREAMER_DEBUG_VP_TIMING").is_some(), std::env::var_os("STREAMER_DEBUG_VP_DELTA").is_some(), std::env::var_os("STREAMER_DEBUG_VP_AV1_FLAGS").is_some());
    let caps_sent = Mutex::new(String::new());
    let delay = VideoDelay::new(Arc::downgrade(remote), video_wait, stats);
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |s| {
                let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let Some(remote) = r.upgrade() else { return Err(gst::FlowError::Flushing) };
                if let Some(c) = sample.caps().map(|c| c.to_string()) {
                    let mut sent = caps_sent.lock().unwrap();
                    if *sent != c {
                        remote.set_stream(&c, &decoder);
                        *sent = c;
                    }
                }
                let Some(b) = sample.buffer() else { return Ok(gst::FlowSuccess::Ok) };
                let pts = b.pts().map(|p| p.nseconds());
                let sent_host = pts.and_then(|p| by_pts.lock().unwrap().iter().rev().find(|(k, _)| *k == p).map(|(_, v)| *v));
                let host_minus_qpc = clock.host_now().map(|h| h as i64 - crate::videolink::qpc_ns() as i64);
                // STREAMER_DEBUG_VP_TIMING: capture to sent to the video process, each 2 s.
                if dbg_timing {
                    static ACC: Mutex<Vec<f64>> = Mutex::new(Vec::new());
                    if let (Some(s), Some(h)) = (sent_host, clock.host_now()) {
                        let mut a = ACC.lock().unwrap();
                        a.push(h.saturating_sub(s) as f64 / 1e6);
                        if a.len() >= 120 {
                            a.sort_by(|x, y| x.partial_cmp(y).unwrap());
                            eprintln!("video timing: capture to sent median {:.2} ms", a[a.len() / 2]);
                            a.clear();
                        }
                    }
                }
                let data = b.map_readable().map(|m| m.to_vec()).unwrap_or_default();
                // Tests only: STREAMER_DEBUG_VP_DROP_KEYS_SECS=N loses every keyframe for the first N s
                // of the watch, as a bad network can.
                // Tests only: STREAMER_DEBUG_VP_PAUSE="FROM TO" (s): no frame at all meanwhile, as a
                // stream that stops for a while.
                if let Some((a, z)) = pause {
                    let t = started.elapsed().as_secs_f64();
                    if t >= a && t < z {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                }
                if let Some(n) = drop_keys {
                    let key = if is_av1 { crate::videolink::av1_has_sequence_header(&data) } else { !b.flags().contains(gst::BufferFlags::DELTA_UNIT) };
                    if key && started.elapsed().as_secs() < n {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                }
                // STREAMER_DEBUG_VP_DELTA: each 120 frames, how many the depayloader marked
                // as not keyframes, and the sizes of those it did not (keyframes are big).
                if dbg_delta {
                    static ACC: Mutex<(u32, Vec<usize>)> = Mutex::new((0, Vec::new()));
                    let mut a = ACC.lock().unwrap();
                    let d = if is_av1 { !crate::videolink::av1_has_sequence_header(&data) } else { b.flags().contains(gst::BufferFlags::DELTA_UNIT) };
                    if d {
                        a.0 += 1;
                    } else {
                        a.1.push(data.len());
                    }
                    if a.0 as usize + a.1.len() >= 120 {
                        eprintln!("video delta: {} marked delta, {} not, their sizes {:?}", a.0, a.1.len(), a.1);
                        *a = (0, Vec::new());
                    }
                }
                delay.push(&remote, crate::videolink::Frame {
                    pts,
                    dts: b.dts().map(|p| p.nseconds()),
                    duration: b.duration().map(|p| p.nseconds()),
                    // rtpav1depay marks nothing as delta: AV1 keyframes are told by their
                    // sequence header. STREAMER_DEBUG_VP_AV1_FLAGS: by the flag (the spoiled variant).
                    delta: if is_av1 && !av1_by_flag { !crate::videolink::av1_has_sequence_header(&data) } else { b.flags().contains(gst::BufferFlags::DELTA_UNIT) },
                    discont: b.flags().contains(gst::BufferFlags::DISCONT),
                    sent_host,
                    host_minus_qpc,
                    data,
                });
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    Ok(())
}

/// How late a frame came, against the quickest the path gave lately: (arrival here - its time at
/// the host), the least over the last `PATH_WINDOW`, in buckets. Both clocks are only compared
/// with themselves, so no clock sync is needed; a slow drift between them is followed by the
/// window. A frame time that goes back or jumps over a second (a link made anew, another layer,
/// the RTP clock's wrap) starts the path anew.
#[cfg_attr(not(windows), allow(dead_code))]
struct FramePath {
    epoch: Instant,
    /// (bucket start, least arrival - frame time in the bucket, ns).
    least: std::collections::VecDeque<(Instant, i64)>,
    last: Option<u64>,
    /// How late the last frame with a time was (ms): a frame without one is taken as that late.
    last_late: f64,
}

#[cfg_attr(not(windows), allow(dead_code))]
const PATH_WINDOW: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg_attr(not(windows), allow(dead_code))]
const PATH_BUCKET: std::time::Duration = std::time::Duration::from_millis(500);

#[cfg_attr(not(windows), allow(dead_code))]
impl FramePath {
    fn new(epoch: Instant) -> Self {
        Self { epoch, least: Default::default(), last: None, last_late: 0.0 }
    }

    /// A frame with host time `t` (ns) came `now`: how late it is (ms, 0 or more).
    fn late_ms(&mut self, now: Instant, t: u64) -> f64 {
        // Back by over a second: another time base. A jump forward needs nothing (the least
        // follows it down at once), nor does a frame a little older than the last.
        if self.last.is_some_and(|l| t.saturating_add(1_000_000_000) < l) {
            self.least.clear();
        }
        self.last = Some(t);
        let d = now.saturating_duration_since(self.epoch).as_nanos() as i64 - t as i64;
        while self.least.front().is_some_and(|(b, _)| now.saturating_duration_since(*b) > PATH_WINDOW) {
            self.least.pop_front();
        }
        match self.least.back_mut() {
            Some((b, m)) if now.saturating_duration_since(*b) < PATH_BUCKET => *m = (*m).min(d),
            _ => self.least.push_back((now, d)),
        }
        let base = self.least.iter().map(|(_, m)| *m).min().unwrap_or(d);
        self.last_late = (d - base).max(0) as f64 / 1e6;
        self.last_late
    }
}

/// Holds the compressed frames for the video process as long as the sound waits more than
/// usual (`Audio::video_wait`), so picture and sound stay together while the sound keeps a
/// reserve for a network that holds it back (2026-12-01, the user's: "video with the sound").
/// A longer wait applies at once (the network held both just then: the picture stood anyway);
/// a shorter one comes down by at most a tenth of the time passed, as the sound plays its
/// surplus out faster, not in one jump of frames. Frames keep their order.
/// STREAMER_DEBUG_VIDEO_NO_WAIT: frames never wait (the spoiled variant).
#[cfg(windows)]
struct VideoDelay {
    want: Arc<AtomicU64>,
    off: bool,
    /// Frames timed by arrival (STREAMER_DEBUG_VIDEO_ARRIVAL_PACE), not by their own time.
    arrival: bool,
    path: Mutex<FramePath>,
    /// (the wait applied, when, the last frame's due time), and the frames waiting.
    state: Mutex<(f64, Instant, Instant)>,
    pending: Arc<std::sync::atomic::AtomicUsize>,
    tx: Mutex<Option<std::sync::mpsc::Sender<(Instant, crate::videolink::Frame)>>>,
    remote: std::sync::Weak<crate::videoproc::Remote>,
    /// The most the frames waited over the last second (ms), logged.
    most: Arc<AtomicU64>,
    /// Frames that came over 20 ms later than the wait covers (a stall seen), and the latest of
    /// them (ms past the wait), logged: whether the reserve is enough.
    uncovered: Arc<(AtomicU64, AtomicU64, AtomicU64)>,
    /// The last frame was one of those: a run of them is one stall.
    in_stall: std::sync::atomic::AtomicBool,
    /// With no sound (none shared, or it stopped): the picture's own reserve, from its frames'
    /// lateness by the sound's rule (`playout::Reserve`); the most late frame of the hold now
    /// passing (ms) and since when frames are late. STREAMER_DEBUG_VIDEO_NO_OWN_RESERVE: none
    /// (the spoiled variant).
    own: Mutex<(crate::playout::Reserve, f64, Option<Instant>)>,
    no_own: bool,
    /// The wait applied now (ms), and the holds and stalls so far, for the stream's details.
    reserve_now: Arc<AtomicU64>,
    holds: Arc<AtomicU64>,
    stalls: Arc<AtomicU64>,
    /// The last frame was over 20 ms late: a run of them is one hold.
    in_hold: std::sync::atomic::AtomicBool,
    /// This stall was counted as a noticeable one already.
    big_counted: std::sync::atomic::AtomicBool,
}

/// When noticeable stalls (100 ms or more over the reserve) were seen, on any stream watched.
static BIG_STALLS: Mutex<std::collections::VecDeque<Instant>> = Mutex::new(std::collections::VecDeque::new());

fn note_big_stall() {
    let mut v = BIG_STALLS.lock().unwrap();
    v.push_back(Instant::now());
    while v.len() > 64 {
        v.pop_front();
    }
}

/// Noticeable stalls of the pictures watched over the last `within`.
pub fn big_stalls(within: std::time::Duration) -> usize {
    let now = Instant::now();
    BIG_STALLS.lock().unwrap().iter().filter(|t| now.duration_since(**t) <= within).count()
}

#[cfg(windows)]
impl VideoDelay {
    fn new(remote: std::sync::Weak<crate::videoproc::Remote>, want: Arc<AtomicU64>, stats: &ViewerStats) -> Self {
        let now = Instant::now();
        let off = std::env::var_os("STREAMER_DEBUG_VIDEO_NO_WAIT").is_some();
        let most = Arc::new(AtomicU64::new(0));
        // Tests: STREAMER_DEBUG_STREAM_WAIT_SECS, the period of the line below (and the sound's).
        let period = std::env::var("STREAMER_DEBUG_STREAM_WAIT_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60u64);
        let uncovered: Arc<(AtomicU64, AtomicU64, AtomicU64)> = Arc::default();
        let (m, w, u) = (most.clone(), Arc::downgrade(&want), uncovered.clone());
        let _ = std::thread::Builder::new().name("video-wait-log".into()).spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(period));
            if w.upgrade().is_none() {
                return;
            }
            eprintln!(
                "viewer: video waited up to {} ms for the sound over the last {period} s; {} stalls it did not cover ({} frames, by up to {} ms)",
                m.swap(0, Ordering::Relaxed),
                u.2.swap(0, Ordering::Relaxed),
                u.0.swap(0, Ordering::Relaxed),
                u.1.swap(0, Ordering::Relaxed)
            );
        });
        let arrival = std::env::var_os("STREAMER_DEBUG_VIDEO_ARRIVAL_PACE").is_some();
        Self { want, off, arrival, path: Mutex::new(FramePath::new(now)), state: Mutex::new((0.0, now, now)), pending: Arc::default(), tx: Mutex::new(None), remote, most, uncovered, in_stall: Default::default(), own: Default::default(), no_own: std::env::var_os("STREAMER_DEBUG_VIDEO_NO_OWN_RESERVE").is_some(), reserve_now: stats.video_reserve_ms.clone(), holds: stats.video_holds.clone(), stalls: stats.video_stalls.clone(), in_hold: Default::default(), big_counted: Default::default() }
    }

    fn push(&self, remote: &crate::videoproc::Remote, f: crate::videolink::Frame) {
        let now = Instant::now();
        // By the frame's own time, not its arrival: a frame held on the way waits that much
        // less, so a burst after a hold goes out spaced as it was captured (a hold shorter than
        // the wait is not seen). By arrival, every hold froze the picture and then jumped,
        // whatever the wait (2026-12-05). STREAMER_DEBUG_VIDEO_ARRIVAL_PACE: by arrival, as
        // before (the spoiled variant).
        let late_ms = match (self.arrival, f.sent_host) {
            (true, _) => 0.0,
            (false, Some(c)) => self.path.lock().unwrap().late_ms(now, c),
            (false, None) => self.path.lock().unwrap().last_late,
        };
        let raw = self.want.load(Ordering::Relaxed);
        // With the sound: exactly its wait (picture and sound together). Without: the picture's
        // own reserve, learnt from the holds its frames show (the latest frame of each).
        let want = if self.off || raw == crate::playout::SOUND_UNPACED {
            0.0
        } else if crate::playout::sound_alive(raw) || self.arrival || self.no_own {
            // What it learnt with no sound goes (the start's frames, a stop long ago).
            if !self.no_own {
                *self.own.lock().unwrap() = Default::default();
            }
            crate::playout::fresh_wait(raw) as f64
        } else {
            // A hold: frames late by over 20 ms, then on time again; how long it held is the
            // most late of them (the first one captured in it waited it all, as the sound's gap
            // does). A run over a second is the path itself getting slower, not a hold.
            let mut o = self.own.lock().unwrap();
            if late_ms > 20.0 {
                o.1 = o.1.max(late_ms);
                o.2.get_or_insert(now);
            } else if let Some(since) = o.2.take() {
                let hold = std::mem::take(&mut o.1) as u64;
                if now.duration_since(since) <= std::time::Duration::from_secs(1) {
                    o.0.note_gap(hold, now);
                }
            }
            o.0.target(crate::playout::TARGET_MS, now).saturating_sub(crate::playout::TARGET_MS) as f64
        };
        let due = {
            let mut s = self.state.lock().unwrap();
            let passed = now.duration_since(s.1).as_secs_f64() * 1000.0;
            s.0 = if want >= s.0 { want } else { want.max(s.0 - passed / 10.0) };
            s.1 = now;
            let uncovered = !self.arrival && late_ms > s.0 + 20.0;
            if uncovered {
                self.uncovered.0.fetch_add(1, Ordering::Relaxed);
                self.uncovered.1.fetch_max((late_ms - s.0) as u64, Ordering::Relaxed);
            }
            if uncovered && !self.in_stall.swap(true, Ordering::Relaxed) {
                self.uncovered.2.fetch_add(1, Ordering::Relaxed);
                self.stalls.fetch_add(1, Ordering::Relaxed);
            } else if !uncovered {
                self.in_stall.store(false, Ordering::Relaxed);
            }
            // A noticeable stall (100 ms or more over the reserve), once per stall: the app offers
            // the longer delay mode when they come often (`big_stalls`).
            if uncovered && late_ms - s.0 >= 100.0 && !self.big_counted.swap(true, Ordering::Relaxed) {
                note_big_stall();
            } else if !uncovered {
                self.big_counted.store(false, Ordering::Relaxed);
            }
            let held = !self.arrival && late_ms > 20.0;
            if self.in_hold.swap(held, Ordering::Relaxed) != held && held {
                self.holds.fetch_add(1, Ordering::Relaxed);
            }
            self.reserve_now.store(s.0.round() as u64, Ordering::Relaxed);
            let wait = (s.0 - late_ms).max(0.0);
            let due = (now + std::time::Duration::from_micros((wait * 1000.0) as u64)).max(s.2);
            s.2 = due;
            due
        };
        self.most.fetch_max(due.saturating_duration_since(now).as_millis() as u64, Ordering::Relaxed);
        // Nothing to wait for and nothing waiting: straight on, as before.
        if due <= now && self.pending.load(Ordering::SeqCst) == 0 {
            remote.push(f);
            return;
        }
        let mut tx = self.tx.lock().unwrap();
        let tx = tx.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::channel::<(Instant, crate::videolink::Frame)>();
            let (pending, r) = (self.pending.clone(), self.remote.clone());
            let _ = std::thread::Builder::new().name("video-wait".into()).spawn(move || {
                for (due, f) in rx {
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    let Some(r) = r.upgrade() else { return };
                    r.push(f);
                    pending.fetch_sub(1, Ordering::SeqCst);
                }
            });
            tx
        });
        self.pending.fetch_add(1, Ordering::SeqCst);
        if tx.send((due, f)).is_err() {
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// The element that mutes a viewer's sound and sets its level.
const AUDIO_VOLUME: &str = "avolume";

/// A viewer's sound: muted and level in percent, kept for an audio branch made later.
struct Audio {
    muted: std::sync::atomic::AtomicBool,
    volume: std::sync::atomic::AtomicU32,
    /// Another watched stream is the highlighted one: this one plays at DUCKED.
    ducked: std::sync::atomic::AtomicBool,
    /// The stream's input of the shared output (Windows), kept while the branch lives.
    output: Mutex<Option<Arc<crate::playback::Input>>>,
    /// How much longer than usual the sound waits before the speakers now (ms, its reserve
    /// for a network that holds it back: `crate::playout`): the picture waits as much, so the
    /// two stay together.
    video_wait: Arc<AtomicU64>,
}

impl Default for Audio {
    /// As the user last left a stream's sound (kept between runs by the app).
    fn default() -> Self {
        let (muted, volume) = *SOUND.lock().unwrap();
        Self { muted: muted.into(), volume: volume.into(), ducked: false.into(), output: Mutex::new(None), video_wait: Arc::default() }
    }
}

/// The share of its volume a watched stream plays at while another is highlighted.
const DUCKED: f64 = 0.25;

/// A new watch's sound: muted, volume in percent. The last change on any stream (2026-11-23:
/// muted once, every stream should stay muted, also after a restart).
static SOUND: Mutex<(bool, u32)> = Mutex::new((false, 100));
static ON_SOUND: std::sync::OnceLock<Box<dyn Fn(bool, u32) + Send + Sync>> = std::sync::OnceLock::new();

/// The sound new watches start with (the app sets what it saved).
pub fn set_sound_default(muted: bool, volume: u32) {
    *SOUND.lock().unwrap() = (muted, volume.min(200));
}

/// Called after every change of a stream's sound, to save it. Set once.
pub fn on_sound_change(f: Box<dyn Fn(bool, u32) + Send + Sync>) {
    let _ = ON_SOUND.set(f);
}

fn sound_changed(muted: bool, volume: u32) {
    *SOUND.lock().unwrap() = (muted, volume);
    if let Some(f) = ON_SOUND.get() {
        f(muted, volume);
    }
}

impl Audio {
    fn apply(&self, pipeline: &gst::Pipeline) {
        if let Some(v) = pipeline.by_name(AUDIO_VOLUME) {
            v.set_property("mute", self.muted.load(Ordering::SeqCst) || std::env::var_os("STREAMER_DEBUG_AUDIO_SINK_PROBE").is_some());
            let duck = if self.ducked.load(Ordering::SeqCst) { DUCKED } else { 1.0 };
            v.set_property("volume", self.volume.load(Ordering::SeqCst) as f64 / 100.0 * duck);
        }
    }
}

/// A stream's loudest volume: 200 % (the user's ask 2026-12-08; it was 100 %).
pub const MAX_VOLUME: f32 = 2.0;

/// The stream's volume element with float samples before it and a limiter after it: over
/// 100 % (up to 200 %, 2026-12-08) the louder parts are bent down softly instead of clipped.
/// STREAMER_DEBUG_NO_LIMITER: none (the spoiled variant: what is over full scale is cut off).
fn float_volume(volume: gst::Element) -> Result<Vec<gst::Element>, String> {
    let f32caps = make("capsfilter")?;
    f32caps.set_property("caps", gst::Caps::builder("audio/x-raw").field("format", "F32LE").build());
    if std::env::var_os("STREAMER_DEBUG_NO_LIMITER").is_none() {
        volume.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, |_, info| {
            if let Some(gst::PadProbeData::Buffer(b)) = &mut info.data {
                let over = b.map_readable().is_ok_and(|m| m.as_slice().as_chunks::<4>().0.iter().any(|c| f32::from_le_bytes(*c).abs() > LIMIT_KNEE));
                if over {
                    if let Ok(mut m) = b.make_mut().map_writable() {
                        for c in m.as_mut_slice().as_chunks_mut::<4>().0 {
                            *c = soft_limit(f32::from_le_bytes(*c)).to_le_bytes();
                        }
                    }
                }
            }
            gst::PadProbeReturn::Ok
        });
    }
    Ok(vec![make("audioconvert")?, f32caps, volume])
}

/// Where the limiter starts to bend (full scale is 1.0).
const LIMIT_KNEE: f32 = 0.8;

/// Below the knee as it is; above it bent towards full scale, never past it.
fn soft_limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= LIMIT_KNEE {
        return x;
    }
    let room = 1.0 - LIMIT_KNEE;
    (LIMIT_KNEE + room * ((a - LIMIT_KNEE) / room).tanh()).copysign(x)
}

fn add_audio(
    pipeline: &gst::Pipeline,
    pad: &gst::Pad,
    clock: &HostClock,
    stats: &ViewerStats,
    started: Instant,
    audio_sync: bool,
    shared_audio: bool,
    audio: &Audio,
) -> Result<(), String> {
    let depay = make("rtpopusdepay")?;
    crate::fec::watch_lost(&depay, "stream sound".into());
    let decoder = make("opusdec")?;
    decoder.set_property("plc", true);
    // Tests: STREAMER_DEBUG_SILENT_PLAYBACK plays nothing here either (a viewer of its own,
    // not through the shared output).
    let sink = make(if std::env::var_os("STREAMER_DEBUG_SILENT_PLAYBACK").is_some() { "fakesink" } else { platform::audio_sink() })?;
    // Mute by zeroing samples before the device, not by the sink's own mute: wasapi2sink's
    // mute acts on the Windows session, which a check through process loopback could not
    // see change. The stream keeps coming, so unmuting is instant and stays in sync.
    let volume = make("volume")?;
    volume.set_property("name", AUDIO_VOLUME);
    // Muted, the volume element marks its zeroed buffers as gaps; the speakers then took them
    // faster than their time, the wait before them ran dry and cut ~85 % of the sound
    // (2026-12-05), and after unmuting the sound came ~60 ms late for seconds. Plain silence
    // instead. STREAMER_DEBUG_STREAM_MUTE_GAP: gaps, as before.
    if std::env::var_os("STREAMER_DEBUG_STREAM_MUTE_GAP").is_none() {
        // Only the volume's own zeroed buffers (muted or at 0); a gap from upstream passes as one.
        let vw = volume.downgrade();
        volume.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(gst::PadProbeData::Buffer(b)) = &mut info.data {
                let silenced = || vw.upgrade().is_some_and(|v| v.property::<bool>("mute") || v.property::<f64>("volume") == 0.0);
                if b.flags().contains(gst::BufferFlags::GAP) && silenced() {
                    b.make_mut().unset_flags(gst::BufferFlags::GAP);
                }
            }
            gst::PadProbeReturn::Ok
        });
    }
    // The stream's sound threads in Windows' Pro Audio class, as the voice's: the jitter
    // buffer's (it pushes into the depayloader) with the decoder, and what waits before the
    // speakers. Not the video's: its work is heavy and must not get ahead of a game.
    crate::platform::pro_audio_pad(&depay.static_pad("sink").unwrap(), "stream sound decoder");
    crate::platform::pro_audio_pad(&volume.static_pad("sink").unwrap(), "stream sound to the speakers");
    // STREAMER_DEBUG_AUDIO_SINK_PROBE: muted from the first sample, nothing is heard.
    volume.set_property("mute", audio.muted.load(Ordering::SeqCst) || std::env::var_os("STREAMER_DEBUG_AUDIO_SINK_PROBE").is_some());
    volume.set_property("volume", audio.volume.load(Ordering::SeqCst) as f64 / 100.0 * if audio.ducked.load(Ordering::SeqCst) { DUCKED } else { 1.0 });
    // With sync the sink follows the stream timing and corrects clock drift between the
    // machines; without it audio piles up in front of the device (stage 1 on macOS: ~300 ms).
    sink.set_property("sync", audio_sync);
    // The device's default period, not its shortest (`playback::low_latency`: a 2 ms period on a
    // listener's device cost ~2 ms of every 10 ms).
    if sink.has_property("low-latency") {
        sink.set_property("low-latency", crate::playback::low_latency());
    }
    // Tests only: STREAMER_DEBUG_SINK_SESSION_MUTE mutes the device session, not the samples:
    // the sink still times and aligns every buffer as when heard (a muted volume element sends
    // gap buffers, which the sink never resyncs on), and nothing is heard.
    if std::env::var_os("STREAMER_DEBUG_SINK_SESSION_MUTE").is_some() && sink.has_property("mute") {
        sink.set_property("mute", true);
        if sink.has_property("volume") {
            sink.set_property("volume", 0.0f64);
        }
        eprintln!("viewer: test: speakers session muted {} at volume {}", sink.property::<bool>("mute"), sink.property::<f64>("volume"));
    }
    // Speakers unplugged: the stream goes on without its sound instead of stopping.
    if sink.has_property("continue-on-error") {
        sink.set_property("continue-on-error", true);
    }
    // On the speakers chosen for voice, and moved with them. STREAMER_DEBUG_STREAM_DEFAULT_SPEAKERS:
    // always the system's default, as before (the spoiled variant).
    if sink.has_property("buffer-time") {
        // Microseconds: a small device buffer, as latency matters more than gap-free audio.
        sink.set_property("buffer-time", 40_000i64);
        sink.set_property("latency-time", 10_000i64);
    }
    // Test only: STREAMER_DEBUG_AUDIO_LEVEL prints the received level once a second and plays
    // nothing, to check what the host captured without recording it.
    let debug_level = std::env::var_os("STREAMER_DEBUG_AUDIO_LEVEL").is_some();
    let sink = if debug_level { make("fakesink")? } else { sink };
    crate::diag::watch_ts(&decoder.static_pad("src").unwrap(), "stream sound decoded".into());
    crate::diag::watch_ts(&sink.static_pad("sink").unwrap(), "stream sound to its speakers".into());
    crate::diag::watch_sink_margin(&sink, "stream sound to its speakers");
    if debug_level {
        let acc = std::sync::Mutex::new((0f64, 0u64, Instant::now()));
        decoder.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            let Some(map) = info.buffer().and_then(|b| b.map_readable().ok()) else { return gst::PadProbeReturn::Ok };
            // opusdec gives interleaved S16LE.
            let mut a = acc.lock().unwrap();
            for s in map.as_slice().as_chunks::<2>().0 {
                let v = i16::from_le_bytes(*s) as f64 / 32768.0;
                a.0 += v * v;
                a.1 += 1;
            }
            if a.2.elapsed() >= std::time::Duration::from_secs(1) && a.1 > 0 {
                let rms = (a.0 / a.1 as f64).sqrt();
                eprintln!("audio level: {:.1} dB", 20.0 * rms.max(1e-9).log10());
                *a = (0.0, 0, Instant::now());
            }
            gst::PadProbeReturn::Ok
        });
    }
    // Only when asked (`ViewerConfig::shared_audio`, Windows): to the speakers through the
    // process's shared output, so a voice chat's echo canceller hears the stream too, at
    // ~20 ms more delay. Otherwise the stream's own sink, exactly as before voice chat.
    let shared = shared_audio && cfg!(windows) && !debug_level;
    // If the shared output cannot start (a missing plugin, no device), the stream keeps its
    // sound through its own sink, as before.
    let shared_tail = if shared {
        crate::playback::tail("stream").inspect_err(|e| eprintln!("viewer: shared sound output unavailable ({e}); own sink")).ok()
    } else {
        None
    };
    let own_sink = shared_tail.is_none().then(|| sink.clone());
    // Its own output on the speakers chosen for voice (through the shared output it is there
    // already), and moved with them once in the pipeline. STREAMER_DEBUG_STREAM_DEFAULT_SPEAKERS:
    // always the system's default, as before (the spoiled variant).
    let follow = own_sink.as_ref().is_some_and(crate::playback::device_by_id) && std::env::var_os("STREAMER_DEBUG_STREAM_DEFAULT_SPEAKERS").is_none();
    let mut set_to: Option<String> = None;
    if let (Some(s), true) = (&own_sink, follow) {
        set_to = crate::playback::present_device(crate::playback::device());
        if let Some(d) = &set_to {
            s.set_property("device", d);
        }
    }
    // A sound with no wait before the speakers: the picture waits for nothing and keeps no
    // reserve of its own (see `playout::SOUND_UNPACED`), once its branch is linked (a branch that
    // failed to build leaves the picture its own reserve). `wait_queue` sets the wait otherwise.
    let paced = shared_tail.is_none() && audio_sync && !debug_level && crate::playout::on();
    if paced {
        audio.video_wait.store(0, Ordering::Relaxed);
    }
    let chain = if let Some((tail, input)) = shared_tail {
        *audio.output.lock().unwrap() = Some(input);
        let mut c = vec![depay.clone(), decoder.clone(), make("audioconvert")?];
        c.extend(float_volume(volume)?);
        c.extend(tail);
        c
    } else {
        let mut c = vec![depay.clone(), decoder.clone(), make("audioconvert")?];
        // Waits before the speakers, stamped as it leaves (crate::playout), when played in
        // time (with `audio_sync`, as on Windows) and not only measured.
        if paced {
            c.push(crate::playout::wait_queue(pipeline, audio.video_wait.clone()));
        }
        c.extend(float_volume(volume)?);
        c.push(make("audioconvert")?);
        // Tests only: STREAMER_DEBUG_STREAM_SINK_RATE=44100 resamples to that rate first, as
        // for speakers that run at it (the resampler's own timestamp tolerance then applies);
        // a shared-mode device takes only its own rate, so a second resampler goes back to it.
        if let Some(rate) = std::env::var("STREAMER_DEBUG_STREAM_SINK_RATE").ok().and_then(|r| r.parse::<i32>().ok()) {
            let caps = make("capsfilter")?;
            caps.set_property("caps", gst::Caps::builder("audio/x-raw").field("rate", rate).build());
            c.extend([make("audioresample")?, caps]);
        }
        c.extend([make("audioresample")?, sink]);
        c
    };
    link_branch(pipeline, pad, &chain)?;
    if !paced {
        audio.video_wait.store(crate::playout::SOUND_UNPACED, Ordering::Relaxed);
    }
    if let (Some(s), true) = (&own_sink, follow) {
        crate::playback::follow_new(s, &set_to);
    }
    if let Some(s) = &own_sink {
        crate::diag::watch_output_format(s, "viewer: stream sound");
        // Tests only: STREAMER_DEBUG_STREAM_LEAD_SECS=<n>: every n s, how far the timestamps of
        // what reaches the speakers ran ahead of the pipeline's clock at most and at least (the
        // sink plays a buffer at its timestamp plus the pipeline's latency): with the old path
        // and with crate::playout alike, to compare the delay after the network.
        if let Some(n) = std::env::var("STREAMER_DEBUG_STREAM_LEAD_SECS").ok().and_then(|v| v.parse::<u64>().ok()) {
            let acc = Arc::new(Mutex::new((i64::MIN, i64::MAX)));
            let (a2, pw) = (acc.clone(), pipeline.downgrade());
            s.static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                let (Some(p), Some(b)) = (pw.upgrade(), info.buffer()) else { return gst::PadProbeReturn::Ok };
                if let (Some(c), Some(base), Some(pts)) = (p.clock(), p.base_time(), b.pts()) {
                    if let Some(now) = c.time().checked_sub(base) {
                        let lead = (pts.nseconds() as i64 - now.nseconds() as i64) / 1_000_000;
                        let mut a = a2.lock().unwrap();
                        *a = (a.0.max(lead), a.1.min(lead));
                    }
                }
                gst::PadProbeReturn::Ok
            });
            let (sw, pl) = (s.downgrade(), pipeline.downgrade());
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(n));
                if sw.upgrade().is_none() {
                    return;
                }
                let lat = pl.upgrade().and_then(|p| p.latency()).map(|l| l.mseconds()).unwrap_or(0);
                let a = std::mem::replace(&mut *acc.lock().unwrap(), (i64::MIN, i64::MAX));
                if a.0 != i64::MIN {
                    eprintln!("viewer: test: at the speakers, stamps ahead of the clock {}..{} ms, pipeline latency {lat} ms", a.1, a.0);
                }
            });
        }
    }
    if let (Some(s), true) = (&own_sink, std::env::var_os("STREAMER_DEBUG_AUDIO_SINK_PROBE").is_some()) {
        debug_sink_probe(pipeline, &decoder, s);
    }
    // Tests only: STREAMER_DEBUG_STREAM_MUTE_AT="<a>,<b>": the stream's volume muted at a s and
    // unmuted at b s after its sound branch is made, as the mute button does.
    if let Some((a, b)) = std::env::var("STREAMER_DEBUG_STREAM_MUTE_AT").ok().and_then(|v| {
        let (a, b) = v.split_once(',')?;
        Some((a.trim().parse::<u64>().ok()?, b.trim().parse::<u64>().ok()?))
    }) {
        // The loudest sample after the volume, once a second (0 while muted).
        let peak = Arc::new(std::sync::atomic::AtomicI32::new(-1));
        let p2 = peak.clone();
        if let Some(v) = pipeline.by_name(AUDIO_VOLUME) {
            v.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                if let Some(m) = info.buffer().and_then(|b| b.map_readable().ok()) {
                    let max = m.as_slice().as_chunks::<2>().0.iter().map(|s| (i16::from_le_bytes(*s) as i32).abs()).max().unwrap_or(0);
                    p2.fetch_max(max, Ordering::Relaxed);
                }
                gst::PadProbeReturn::Ok
            });
        }
        let pw2 = pipeline.downgrade();
        let _ = std::thread::Builder::new().name("test-peak".into()).spawn(move || {
            while pw2.upgrade().is_some() {
                std::thread::sleep(std::time::Duration::from_secs(1));
                eprintln!("viewer: test: peak after the volume {}", peak.swap(-1, Ordering::Relaxed));
            }
        });
        let pw = pipeline.downgrade();
        let _ = std::thread::Builder::new().name("test-mute".into()).spawn(move || {
            for (at, on) in [(a, true), (b.saturating_sub(a), false)] {
                std::thread::sleep(std::time::Duration::from_secs(at));
                let Some(v) = pw.upgrade().and_then(|p| p.by_name(AUDIO_VOLUME)) else { return };
                v.set_property("mute", on);
                eprintln!("viewer: test: stream sound muted {on}");
            }
        });
    }
    // Once more, now that the volume is in the pipeline: a mute, a volume or the stage's
    // quieter set while the branch was made found no element to act on.
    audio.apply(pipeline);
    measure(&depay, &decoder, 48_000, clock, started, None, stats.audio_latency.clone());
    eprintln!(
        "viewer: sound branch ready ({}, sync {audio_sync}, {} at {}%{})",
        if own_sink.is_some() { "own output" } else { "shared output" },
        if audio.muted.load(Ordering::SeqCst) { "muted" } else { "on" },
        audio.volume.load(Ordering::SeqCst),
        if follow { if set_to.is_some() { ", on the speakers chosen for voice" } else { ", on the default speakers" } } else { "" }
    );
    // Tests only: STREAMER_DEBUG_SOUND_GONE_AFTER=N drops the decoded sound after N s (the
    // sound watch must notice).
    if let Some(n) = std::env::var("STREAMER_DEBUG_SOUND_GONE_AFTER").ok().and_then(|v| v.parse::<u64>().ok()) {
        let t0 = Instant::now();
        decoder.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, _| if t0.elapsed().as_secs() >= n { gst::PadProbeReturn::Drop } else { gst::PadProbeReturn::Ok });
    }
    watch_sound(&depay, &decoder, own_sink, stats.frames.clone());
    Ok(())
}

/// Test only (STREAMER_DEBUG_AUDIO_SINK_PROBE): the real sink with the stream muted at the
/// volume element (nothing heard), printing once a second the decoded level, how late each
/// buffer reaches the sink against the pipeline clock (min/max ms; positive = late) and the
/// sink's rendered/dropped counters, to see whether the device takes the sound in time.
fn debug_sink_probe(pipeline: &gst::Pipeline, decoder: &gst::Element, sink: &gst::Element) {
    let level = Arc::new(Mutex::new((0f64, 0u64)));
    let l = level.clone();
    decoder.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(map) = info.buffer().and_then(|b| b.map_readable().ok()) {
            let mut a = l.lock().unwrap();
            for s in map.as_slice().as_chunks::<2>().0 {
                let v = i16::from_le_bytes(*s) as f64 / 32768.0;
                a.0 += v * v;
                a.1 += 1;
            }
        }
        gst::PadProbeReturn::Ok
    });
    let late = Arc::new(Mutex::new((i64::MAX, i64::MIN, 0u64)));
    let lt = late.clone();
    let el = sink.downgrade();
    sink.static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        let (Some(b), Some(e)) = (info.buffer(), el.upgrade()) else { return gst::PadProbeReturn::Ok };
        let seg = pad.sticky_event::<gst::event::Segment>(0);
        let rt = seg.and_then(|s| s.segment().downcast_ref::<gst::ClockTime>().and_then(|s| b.pts().and_then(|p| s.to_running_time(p))));
        if let (Some(rt), Some(now)) = (rt, e.current_running_time()) {
            let d = (now.nseconds() as i64 - rt.nseconds() as i64) / 1_000_000;
            let mut a = lt.lock().unwrap();
            a.0 = a.0.min(d);
            a.1 = a.1.max(d);
            a.2 += 1;
        }
        gst::PadProbeReturn::Ok
    });
    // The sink in use now (it is replaced when the speakers change), by its factory.
    let (pw, factory) = (pipeline.downgrade(), sink.factory().map(|f| f.name().to_string()).unwrap_or_default());
    let _ = std::thread::Builder::new().name("sink-probe".into()).spawn(move || {
        let mut last = (0u64, 0u64);
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let Some(p) = pw.upgrade() else { return };
            let Some(s) = p.iterate_recurse().into_iter().flatten().find(|e| e.factory().is_some_and(|f| f.name() == factory.as_str())) else { continue };
            let st = s.property::<gst::Structure>("stats");
            let (r, d) = (st.get::<u64>("rendered").unwrap_or(0), st.get::<u64>("dropped").unwrap_or(0));
            let (sum, n) = std::mem::take(&mut *level.lock().unwrap());
            let db = if n > 0 { 20.0 * (sum / n as f64).sqrt().max(1e-9).log10() } else { f64::NAN };
            let (lo, hi, k) = std::mem::replace(&mut *late.lock().unwrap(), (i64::MAX, i64::MIN, 0));
            eprintln!("audio sink: level {db:.1} dB, {k} buffers late {lo}..{hi} ms, rendered {}/s dropped {}/s", r.saturating_sub(last.0), d.saturating_sub(last.1));
            last = (r, d);
        }
    });
}

/// Logs a stream's sound going missing while its picture goes on (reported 2026-11-22: a
/// stream sometimes had no sound until watched again), with where it stops: packets in,
/// decoded, played or dropped late by the output (own output only). Once when it goes, once
/// when it comes back.
fn watch_sound(depay: &gst::Element, decoder: &gst::Element, sink: Option<gst::Element>, frames: Arc<AtomicU64>) {
    let counter = |e: &gst::Element, pad: &str| {
        let n = Arc::new(AtomicU64::new(0));
        let c = n.clone();
        e.static_pad(pad).unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            c.fetch_add(1, Ordering::Relaxed);
            gst::PadProbeReturn::Ok
        });
        n
    };
    let (packets, decoded) = (counter(depay, "sink"), counter(decoder, "src"));
    // The decoded level over each minute, for the log: a stream that sends silence shows here.
    let level = Arc::new(Mutex::new((0f64, 0u64)));
    let lv = level.clone();
    decoder.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(map) = info.buffer().and_then(|b| b.map_readable().ok()) {
            let (mut sum, mut n) = (0f64, 0u64);
            // opusdec gives interleaved S16LE.
            for s in map.as_slice().as_chunks::<2>().0 {
                let v = i16::from_le_bytes(*s) as f64 / 32768.0;
                sum += v * v;
                n += 1;
            }
            let mut a = lv.lock().unwrap();
            a.0 += sum;
            a.1 += n;
        }
        gst::PadProbeReturn::Ok
    });
    let (dw, sw) = (depay.downgrade(), sink.map(|s| s.downgrade()));
    let stats = move || -> Option<(u64, u64)> {
        let s = sw.as_ref()?.upgrade()?;
        let st = s.property::<gst::Structure>("stats");
        Some((st.get::<u64>("rendered").unwrap_or(0), st.get::<u64>("dropped").unwrap_or(0)))
    };
    let _ = std::thread::Builder::new().name("sound-watch".into()).spawn(move || {
        let mut last = (packets.load(Ordering::Relaxed), decoded.load(Ordering::Relaxed), stats(), frames.load(Ordering::Relaxed));
        let (mut quiet, mut told, mut first, mut ticks) = (0u32, false, true, 0u64);
        // Over the minute: what the own output played and dropped (buffers).
        let (mut played_min, mut dropped_min) = (0u64, 0u64);
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if dw.upgrade().is_none() {
                return;
            }
            let now = (packets.load(Ordering::Relaxed), decoded.load(Ordering::Relaxed), stats(), frames.load(Ordering::Relaxed));
            let (p, d) = (now.0 - last.0, now.1 - last.1);
            let (r, dr) = match (now.2, last.2) {
                (Some(a), Some(b)) => (Some(a.0.saturating_sub(b.0)), a.1.saturating_sub(b.1)),
                _ => (None, 0),
            };
            let video = now.3 > last.3;
            if first && d > 0 {
                eprintln!("viewer: sound coming");
                first = false;
            }
            // Played: by the own output's count, or (shared output) by what was decoded.
            let playing = r.map_or(d > 0, |r| r > 0);
            quiet = if playing || !video { 0 } else { quiet + 1 };
            if quiet == 3 && !told {
                told = true;
                eprintln!(
                    "viewer: no sound for 3 s while the picture goes on: audio packets in {p}/s, decoded {d}/s, played {}, dropped by the output {dr}/s",
                    r.map(|r| format!("{r}/s")).unwrap_or("? (shared output)".into())
                );
            }
            if playing && told {
                told = false;
                eprintln!("viewer: sound back");
            }
            last = now;
            played_min += r.unwrap_or(0);
            dropped_min += dr;
            ticks += 1;
            if ticks % 60 == 0 {
                let (sum, n) = std::mem::take(&mut *level.lock().unwrap());
                let db = if n > 0 && sum > 0.0 { format!("{:.0} dB", 10.0 * (sum / n as f64).log10()) } else if n > 0 { "silent".into() } else { "nothing decoded".into() };
                let out = if r.is_some() { format!("; the speakers played {played_min} buffers, dropped {dropped_min}") } else { String::new() };
                let breaks = crate::logfile::take_output_breaks().map(|(a, b)| format!("; sound output breaks (all outputs): resyncs {a}, resampler {b}")).unwrap_or_default();
                eprintln!("viewer: sound over the last minute: {db}, audio packets in {p}/s, decoded {d}/s{out}{breaks}");
                (played_min, dropped_min) = (0, 0);
                crate::diag::net_minute();
            }
        }
    });
}

fn add_fakesink(pipeline: &gst::Pipeline, pad: &gst::Pad) -> Result<(), String> {
    let sink = make("fakesink")?;
    link_branch(pipeline, pad, &[sink])
}

fn link_branch(pipeline: &gst::Pipeline, pad: &gst::Pad, chain: &[gst::Element]) -> Result<(), String> {
    pipeline.add_many(chain).map_err(|e| e.to_string())?;
    gst::Element::link_many(chain).map_err(|e| e.to_string())?;
    pad.link(&chain[0].static_pad("sink").unwrap()).map_err(|e| format!("{e:?}"))?;
    for e in chain.iter().rev() {
        e.sync_state_with_parent().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Latency from the host's encoder input (carried as RTP time) to the decoder output,
/// matched by PTS because decoders drop frames before the first keyframe.
fn measure(
    depay: &gst::Element,
    decoder: &gst::Element,
    clock_rate: u64,
    clock: &HostClock,
    started: Instant,
    before_decoder: Option<Series>,
    after_decoder: Series,
) {
    let by_pts = measure_in(depay, clock_rate, clock, started, before_decoder);
    let clock = clock.clone();
    decoder.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if started.elapsed().as_secs() < 3 {
            return gst::PadProbeReturn::Ok;
        }
        let Some(pts) = info.buffer().and_then(|b| b.pts()).map(|p| p.nseconds()) else {
            return gst::PadProbeReturn::Ok;
        };
        // Within 2 ms, as in the video process (`videoproc`): a decoder may give a frame back
        // a little off the time it got.
        let sent = by_pts.lock().unwrap().iter().filter(|(k, _)| k.abs_diff(pts) <= 2_000_000).min_by_key(|(k, _)| k.abs_diff(pts)).map(|(_, v)| *v);
        if let (Some(sent), Some(now)) = (sent, clock.host_now()) {
            after_decoder.push(now.saturating_sub(sent));
        }
        gst::PadProbeReturn::Ok
    });
}

/// The depayloader's side of the latency measurement: network and jitterbuffer delay, and
/// each frame's pts with the host time it was captured at.
fn measure_in(depay: &gst::Element, clock_rate: u64, clock: &HostClock, started: Instant, before_decoder: Option<Series>) -> Arc<Mutex<VecDeque<(u64, u64)>>> {
    let last_rtp = Arc::new(AtomicU64::new(0));
    let rtp_in = last_rtp.clone();
    depay.static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(b) = info.buffer() {
            if let Ok(rtp) = gst_rtp::RTPBuffer::from_buffer_readable(b) {
                rtp_in.store(rtp.timestamp() as u64 * 1_000_000_000 / clock_rate, Ordering::Relaxed);
            }
        }
        gst::PadProbeReturn::Ok
    });

    let by_pts: Arc<Mutex<VecDeque<(u64, u64)>>> = Arc::default();
    let (map_in, clock_in) = (by_pts.clone(), clock.clone());
    depay.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(pts) = info.buffer().and_then(|b| b.pts()) {
            let sent = last_rtp.load(Ordering::Relaxed);
            if let (Some(series), Some(now)) = (&before_decoder, clock_in.host_now()) {
                if started.elapsed().as_secs() >= 3 {
                    series.push(now.saturating_sub(sent));
                }
            }
            let mut q = map_in.lock().unwrap();
            q.push_back((pts.nseconds(), sent));
            if q.len() > 600 {
                q.pop_front();
            }
        }
        gst::PadProbeReturn::Ok
    });
    by_pts
}

#[cfg(test)]
mod frame_path_tests {
    use super::FramePath;
    use std::time::{Duration, Instant};

    const MS: u64 = 1_000_000;

    /// Frames 16 ms apart arrive on time, then a hold lets ten out at once, the last 150 ms late:
    /// each is as late as it was held (the first 294 ms); after a jump of the frame time (a link made anew) none is late.
    #[test]
    fn late_by_the_hold() {
        let t0 = Instant::now();
        let mut p = FramePath::new(t0);
        let base = 5_000 * MS;
        for i in 0..60u64 {
            let l = p.late_ms(t0 + Duration::from_millis(20 + i * 16), base + i * 16 * MS);
            assert!(l < 0.5, "on time: {l}");
        }
        // Frames 60..69 were captured during the hold and all arrive at its end.
        let end = t0 + Duration::from_millis(20 + 69 * 16 + 150);
        let first = p.late_ms(end, base + 60 * 16 * MS);
        let last = p.late_ms(end, base + 69 * 16 * MS);
        assert!((first - 294.0).abs() < 1.0, "the first held frame: {first}");
        assert!((last - 150.0).abs() < 1.0, "the last held frame: {last}");
        let jumped = p.late_ms(end + Duration::from_millis(16), base + 90_000 * MS);
        assert!(jumped < 0.5, "a jump forward: {jumped}");
        // Back by 10 s (another time base: the RTP clock's wrap, a stream begun anew): not late.
        let back = p.late_ms(end + Duration::from_millis(32), base + 80_000 * MS);
        assert!(back < 0.5, "a jump back: {back}");
        // A little older than the last (out of order): only as late as that, no new start.
        let older = p.late_ms(end + Duration::from_millis(48), base + 80_000 * MS - 30 * MS);
        assert!((older - 46.0).abs() < 1.0, "out of order by 30 ms, 16 ms on: {older}");
    }

    /// After more than the window with no frame, the path is learnt anew: a slower path then is no
    /// lateness.
    #[test]
    fn window_forgets() {
        let t0 = Instant::now();
        let mut p = FramePath::new(t0);
        for i in 0..30u64 {
            assert!(p.late_ms(t0 + Duration::from_millis(20 + i * 16), i * 16 * MS) < 0.5);
        }
        // 4 s with nothing, then 200 ms slower.
        let l = p.late_ms(t0 + Duration::from_millis(20 + 30 * 16 + 4000 + 200), (30 * 16 + 4000) * MS);
        assert!(l < 0.5, "a window later: {l}");
    }
}

#[cfg(test)]
mod volume_tests {
    use gst::prelude::*;

    /// A sine at 0.6 of full scale through the stream's volume at 100 % and at 200 %: at 200 %
    /// it is louder, and no sample goes past full scale (the limiter). Spoiled:
    /// STREAMER_DEBUG_NO_LIMITER (then 200 % reaches 1.2).
    fn peak_and_rms(volume: f64) -> (f32, f32) {
        crate::init();
        let p = gst::Pipeline::new();
        let src = gst::ElementFactory::make("audiotestsrc").property("num-buffers", 50i32).property("volume", 0.6f64).property("freq", 440f64).build().unwrap();
        let s16 = gst::ElementFactory::make("capsfilter").property("caps", gst::Caps::builder("audio/x-raw").field("format", "S16LE").field("channels", 2i32).field("rate", 48_000i32).build()).build().unwrap();
        let vol = gst::ElementFactory::make("volume").build().unwrap();
        vol.set_property("volume", volume);
        let mut chain = vec![src, s16];
        chain.extend(super::float_volume(vol).unwrap());
        let sink = gst_app::AppSink::builder().sync(false).build();
        let samples = std::sync::Arc::new(std::sync::Mutex::new(Vec::<f32>::new()));
        let s2 = samples.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |a| {
                    let smp = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if let Some(m) = smp.buffer().and_then(|b| b.map_readable().ok()) {
                        s2.lock().unwrap().extend(m.as_slice().as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)));
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        chain.push(sink.upcast());
        let refs: Vec<&gst::Element> = chain.iter().collect();
        p.add_many(&refs).unwrap();
        gst::Element::link_many(&refs).unwrap();
        p.set_state(gst::State::Playing).unwrap();
        let bus = p.bus().unwrap();
        let _ = bus.timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos, gst::MessageType::Error]);
        let _ = p.set_state(gst::State::Null);
        let v = samples.lock().unwrap();
        let peak = v.iter().fold(0f32, |m, x| m.max(x.abs()));
        let rms = (v.iter().map(|x| x * x).sum::<f32>() / v.len().max(1) as f32).sqrt();
        (peak, rms)
    }

    #[test]
    fn twice_as_loud_never_past_full_scale() {
        let (p1, r1) = peak_and_rms(1.0);
        let (p2, r2) = peak_and_rms(2.0);
        assert!((p1 - 0.6).abs() < 0.02, "100 %: as it came ({p1})");
        assert!(p2 <= 1.0, "200 %: never past full scale ({p2})");
        assert!(r2 > r1 * 1.3, "200 %: louder ({r1} -> {r2})");
    }
}