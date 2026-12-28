//! The one connection with each other member (0.4.0): one webrtcbin per pair (max-bundle, one
//! ICE, one DTLS, one punched hole) that carries the chat's data channels and has every media
//! transceiver made up front, so starting or stopping a stream or voice later is feeding or
//! not feeding an already negotiated transceiver, never a new offer.
//!
//! m-lines, in this order: 0 voice (Opus), 1 stream video (H.264, H.265, AV1), 2 stream sound
//! (Opus), 3 data channels ("chat", "files"). Payload types are unique over the whole pair:
//! webrtcbin's src pads in a bundle all claim m-line 0, so what a stream is comes from its
//! payload type (`route_of`). Probe: `.scratch/onepc` (2026-12-02).
//!
//! Rules from the probe (`KNOWLEDGE/one-connection.md`):
//! - a new payloader is a new random SSRC: one SSRC again with lower sequence numbers stops
//!   the pair's one SRTP encoder ("replay"), and everything in that direction with it;
//! - the answering side sets each transceiver from the offer to sendrecv before asking for
//!   its sink pad (`sink_N` binds to m-line N), else webrtcbin refuses the pad.

use crate::config::Codec;
use gst::prelude::*;
use gst_webrtc::{WebRTCRTPTransceiver, WebRTCRTPTransceiverDirection as Dir};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Our version as told to members ("m/v"): "2" from 0.5 (its media only over a link it proved
/// itself on); 0.4 said "1", and is not talked to.
pub const VERSION: &str = "2";

pub const VOICE_PT: i32 = 111;
pub const SOUND_PT: i32 = 110;
pub const H264_PT: i32 = 96;
pub const H265_PT: i32 = 98;
pub const AV1_PT: i32 = 100;

/// What a media m-line carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Route {
    Voice,
    Video,
    Sound,
}

/// The media m-lines, in order.
pub const ROUTES: [Route; 3] = [Route::Voice, Route::Video, Route::Sound];

/// The stream video's payload type for a codec ("h264", "h265", "av1").
pub fn video_pt(codec: &str) -> u32 {
    match codec {
        "h265" => H265_PT as u32,
        "av1" => AV1_PT as u32,
        _ => H264_PT as u32,
    }
}

/// The stream formats both descriptions of a connection name. A program names all three; a
/// browser only those it shows (Safari on an iPhone 13: no AV1).
fn video_codecs(ours: &str, theirs: &str) -> Vec<Codec> {
    let names = |sdp: &str, c: Codec| {
        let map = format!("a=rtpmap:{} {}/", video_pt(c.short()), c.rtp_name()).to_ascii_lowercase();
        sdp.lines().any(|l| l.trim().to_ascii_lowercase().starts_with(&map))
    };
    [Codec::Av1, Codec::H265, Codec::H264].into_iter().filter(|c| names(ours, *c) && names(theirs, *c)).collect()
}

/// Which stream a received payload type belongs to.
pub fn route_of(pt: i32) -> Option<Route> {
    match pt {
        VOICE_PT => Some(Route::Voice),
        H264_PT | H265_PT | AV1_PT => Some(Route::Video),
        SOUND_PT => Some(Route::Sound),
        _ => None,
    }
}

/// The (payload type, its RTX payload type) pairs a description names: "a=fmtp:X apt=Y".
fn rtx_pairs(sdp: &str) -> Vec<(u32, u32)> {
    sdp.lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("a=fmtp:")?;
            let (rtx, params) = rest.split_once(' ')?;
            let apt = params.split(';').find_map(|p| p.trim().strip_prefix("apt="))?;
            Some((apt.trim().parse().ok()?, rtx.parse().ok()?))
        })
        .collect()
}

/// `map` (an "application/x-rtp-pt-map": payload type to its RTX one) with what it lacks of
/// `pairs`, or None when it lacks nothing.
fn completed_map(map: Option<&gst::StructureRef>, pairs: &[(u32, u32)]) -> Option<gst::Structure> {
    let mut out = map.map(|m| m.to_owned()).unwrap_or_else(|| gst::Structure::new_empty("application/x-rtp-pt-map"));
    let mut added = false;
    for (pt, rtx) in pairs {
        if !out.has_field(pt.to_string().as_str()) {
            out.set(pt.to_string().as_str(), *rtx);
            added = true;
        }
    }
    added.then_some(out)
}

/// The one connection's video m-line carries three formats, each with its own RED and RTX
/// payload types, but webrtcbin gives its retransmission elements a map with one RED of them
/// (109, AV1's), while the video's RED encoder sends 101 (H.264's) whatever the format: the
/// sender kept no video packet to resend and answered no NACK (0 of 144 asked, against 56 of
/// 56 on a connection with one format). Every loss of the pair's video went
/// unrepaired (a friend's 0.1-0.3%, broken frames until a key frame, 2026-12-11). Here each
/// retransmission element's map gets every pair the descriptions name. Read off the thread
/// that set the map: webrtcbin may hold its own lock there, and reading its descriptions takes
/// it. STREAMER_DEBUG_LINK_RTX_MAP_AS_IS: the maps as webrtcbin made them (the spoiled variant).
fn complete_rtx_maps(webrtc: &gst::Element) {
    if std::env::var_os("STREAMER_DEBUG_LINK_RTX_MAP_AS_IS").is_some() {
        return;
    }
    let Some(bin) = webrtc.downcast_ref::<gst::Bin>() else { return };
    let w = webrtc.downgrade();
    bin.connect_deep_element_added(move |_, _, e| {
        if !e.factory().is_some_and(|f| f.name() == "rtprtxsend" || f.name() == "rtprtxreceive") {
            return;
        }
        // Each time webrtcbin sets the map; and from now on, as it may have set it before the
        // element came in (then no notify comes), until both descriptions are there.
        let w2 = w.clone();
        e.connect_notify(Some("payload-type-map"), move |e, _| {
            let (w, e) = (w2.clone(), e.downgrade());
            let _ = std::thread::Builder::new().name("link-rtx-map".into()).spawn(move || {
                fill_rtx_map(&w, &e);
            });
        });
        let (w, e) = (w.clone(), e.downgrade());
        let _ = std::thread::Builder::new().name("link-rtx-map".into()).spawn(move || {
            for _ in 0..150 {
                match fill_rtx_map(&w, &e) {
                    None => return,
                    Some(true) => return,
                    Some(false) => std::thread::sleep(std::time::Duration::from_millis(200)),
                }
            }
        });
    });
}

/// Adds to `e`'s map what the connection's descriptions name and it lacks. None: either is
/// gone; Some(true): both descriptions were there (whether anything lacked or not); Some(false):
/// not yet.
fn fill_rtx_map(w: &gst::glib::WeakRef<gst::Element>, e: &gst::glib::WeakRef<gst::Element>) -> Option<bool> {
    let (webrtc, e) = (w.upgrade()?, e.upgrade()?);
    let mut pairs = vec![];
    let mut sides = (false, false);
    for (p, local) in [("current-local-description", true), ("pending-local-description", true), ("current-remote-description", false), ("pending-remote-description", false)] {
        if let Some(d) = webrtc.property::<Option<gst_webrtc::WebRTCSessionDescription>>(p) {
            pairs.extend(rtx_pairs(&d.sdp().as_text().unwrap_or_default()));
            if local {
                sides.0 = true;
            } else {
                sides.1 = true;
            }
        }
    }
    let map = e.property::<Option<gst::Structure>>("payload-type-map");
    // Only onto a map webrtcbin made (an empty one: nothing agreed to resend yet).
    if map.as_ref().is_some_and(|m| m.n_fields() > 0) {
        if let Some(full) = completed_map(map.as_deref(), &pairs) {
            eprintln!("link: {} resends for {full} (webrtcbin's map: {})", e.name(), map.map(|m| m.to_string()).unwrap_or_default());
            // Its notify comes again: by then nothing lacks, and it stops.
            e.set_property("payload-type-map", &full);
        }
    } else {
        return Some(false);
    }
    Some(sides.0 && sides.1)
}

fn rtp(media: &str, enc: &str, rate: i32, pt: i32) -> gst::Structure {
    let mut s = gst::Structure::builder("application/x-rtp").field("media", media).field("encoding-name", enc).field("clock-rate", rate).field("payload", pt).build();
    if enc == "H264" {
        s.set("packetization-mode", "1");
    }
    s
}

fn formats(r: Route) -> gst::Caps {
    match r {
        Route::Voice => gst::Caps::builder_full().structure(rtp("audio", "OPUS", 48000, VOICE_PT)).build(),
        Route::Sound => gst::Caps::builder_full().structure(rtp("audio", "OPUS", 48000, SOUND_PT)).build(),
        Route::Video => gst::Caps::builder_full()
            .structure(rtp("video", "H264", 90000, H264_PT))
            .structure(rtp("video", "H265", 90000, H265_PT))
            .structure(rtp("video", "AV1", 90000, AV1_PT))
            .build(),
    }
}

/// A connection's way in for each media m-line: an appsrc linked to webrtcbin from the start,
/// that sends nothing until something feeds it.
#[derive(Clone)]
pub struct Media {
    pub srcs: Vec<(Route, gst_app::AppSrc)>,
}

impl Media {
    /// Makes the appsrcs in `pipeline` (not linked yet). Before anything negotiates: sound's
    /// RED encoders get their copy (`fec::copies`) as webrtcbin makes them.
    pub fn new(pipeline: &gst::Pipeline, webrtc: &gst::Element) -> Result<Self, String> {
        crate::fec::copies(webrtc);
        complete_rtx_maps(webrtc);
        let mut srcs = vec![];
        for r in ROUTES {
            let src = gst_app::AppSrc::builder().name(format!("link-{r:?}").to_lowercase()).is_live(true).format(gst::Format::Time).do_timestamp(true)
                // Never grows without end while the connection cannot send (not up yet).
                .max_bytes(4_000_000)
                .build();
            src.set_property_from_str("leaky-type", "downstream");
            pipeline.add(&src).map_err(|e| e.to_string())?;
            srcs.push((r, src));
        }
        Ok(Self { srcs })
    }

    /// The offering side: a sink pad per m-line with its formats and FEC, before the offer.
    pub fn offer(&self, webrtc: &gst::Element) -> Result<(), String> {
        for (r, src) in &self.srcs {
            let pad = webrtc.request_pad_simple("sink_%u").ok_or("webrtcbin gave no sink pad")?;
            src.static_pad("src").unwrap().link(&pad).map_err(|e| format!("{r:?}: {e:?}"))?;
            let t = pad.property::<Option<WebRTCRTPTransceiver>>("transceiver").ok_or("no transceiver")?;
            t.set_property("direction", Dir::Sendrecv);
            t.set_property("codec-preferences", formats(*r));
            match r {
                Route::Video => {
                    t.set_property("do-nack", true);
                    crate::fec::video(&t);
                }
                _ => crate::fec::sound(&t),
            }
        }
        Ok(())
    }

    /// The answering side, after the offer is set and before the answer: each transceiver
    /// from the offer may send, and gets its appsrc.
    pub fn answer(&self, webrtc: &gst::Element) -> Result<(), String> {
        for (i, (r, src)) in self.srcs.iter().enumerate() {
            let t = webrtc.emit_by_name::<Option<WebRTCRTPTransceiver>>("get-transceiver", &[&(i as i32)]).ok_or_else(|| format!("the offer has no m-line {i} ({r:?})"))?;
            t.set_property("direction", Dir::Sendrecv);
            // What this side sends gets its FEC as the offering side's does.
            match r {
                Route::Video => {
                    t.set_property("do-nack", true);
                    crate::fec::video(&t);
                }
                _ => crate::fec::sound(&t),
            }
            let pad = webrtc.request_pad_simple(&format!("sink_{i}")).ok_or_else(|| format!("no sink pad for m-line {i}"))?;
            src.static_pad("src").unwrap().link(&pad).map_err(|e| format!("{r:?}: {e:?}"))?;
        }
        Ok(())
    }
}

/// A key frame request going up (GstForceKeyUnit, as webrtcbin and depayloaders send it).
pub fn is_key_request(ev: &gst::EventRef) -> bool {
    ev.type_() == gst::EventType::CustomUpstream && ev.structure().is_some_and(|s| s.name() == "GstForceKeyUnit")
}

/// Pushes a packet from another pipeline into `src`: its caps when they change, never its
/// segment or times (`push_sample` takes the segment too, and the host's encoders start theirs
/// at 1000 hours: the connection's video stood after its first packet, 2026-12-02).
pub fn push(src: &gst_app::AppSrc, sample: &gst::Sample) -> Result<gst::FlowSuccess, gst::FlowError> {
    push_at(src, sample, None)
}

/// As `push`, at time `pts` when given (the buffer's own time on `src`'s pipeline), else by
/// arrival (`do-timestamp`). Never a DTS.
pub fn push_at(src: &gst_app::AppSrc, sample: &gst::Sample, pts: Option<gst::ClockTime>) -> Result<gst::FlowSuccess, gst::FlowError> {
    if let Some(caps) = sample.caps_owned() {
        if src.caps().is_none_or(|c| c.as_ptr() != caps.as_ptr() && c != caps) {
            src.set_caps(Some(&caps));
        }
    }
    let Some(mut buf) = sample.buffer_owned() else { return Ok(gst::FlowSuccess::Ok) };
    // Timed here by arrival (`do-timestamp` keeps a time a buffer already has).
    {
        let b = buf.make_mut();
        b.set_pts(pts);
        b.set_dts(gst::ClockTime::NONE);
        b.set_duration(gst::ClockTime::NONE);
    }
    src.push_buffer(buf)
}

/// Takes what comes from one member over the one connection (a watch takes the stream).
pub trait Receiver: Send + Sync {
    /// A new jitter buffer of the pair carries `route` (told at its first packet).
    fn jitterbuffer(&self, route: Route, jb: &gst::Element);
    /// One RTP packet out of the jitter buffer; `stream` tells one source (pad) from another.
    /// `back`: where the stream comes out of the connection; key frame requests go up from it
    /// (to the jitter buffer, which asks the sender: PLI).
    fn sample(&self, stream: u64, route: Route, sample: &gst::Sample, back: &gst::Element);
}

/// One member's side of the one connection, kept while they are in the room, across the
/// connection being made anew: where our media for them goes now, and who takes theirs.
#[derive(Default)]
pub struct Peer {
    /// The current connection and its ways in.
    now: Mutex<Option<(gst::Element, Media)>>,
    /// Who takes what comes: one for the stream (video and sound), one for the voice.
    receivers: Mutex<Vec<(Route, Arc<dyn Receiver>)>>,
    /// Packets that came with nothing to take them (logged once in a while).
    unclaimed: AtomicU64,
    sent: [std::sync::atomic::AtomicBool; 3],
    failed: [std::sync::atomic::AtomicBool; 3],
    /// Where each route's packets come from in our other pipeline (the host's branch): key
    /// frame requests from the other side go up to it.
    senders: Mutex<Vec<(Route, gst::glib::WeakRef<gst::Element>)>>,
    /// The current connection sits on a punched hole.
    hole: std::sync::atomic::AtomicBool,
    /// Whether a hole is being punched for the pair now (`crate::chat` sets it).
    pub(crate) probing: std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
    /// The current connection is up right now (`crate::ice::ready`): read often (the UI), no
    /// property read of webrtcbin.
    live: Mutex<Option<Arc<std::sync::atomic::AtomicBool>>>,
    /// The current connection's other side proved who it is on it (the chat's link proof,
    /// `ChatLinks::proven`): no media goes before (the user's call 2026-12-10, round 4 of the
    /// review: a server in between the connection got the voice and the stream).
    proven: Mutex<Option<Arc<std::sync::atomic::AtomicBool>>>,
    /// The stream's routes as one source each for the pair (`Continuous`).
    continuous: Mutex<[Option<Continuous>; 3]>,
    /// The connection's jitter buffers and their routes: each watch sets up those there
    /// already (`set_receiver`), not only those made for it.
    jbs: Mutex<Vec<(Route, gst::glib::WeakRef<gst::Element>)>>,
    /// What may go through while the current connection is on the relay (`crate::chat`'s
    /// `on_path`); None: a direct one.
    relay: Mutex<Option<protocol::relay::Allow>>,
    /// When media was last taken in by the current connection (`ms`): the watchdog's half.
    pushed: AtomicU64,
    /// Since when it has gone in with no second's pause.
    pushing_since: AtomicU64,
    /// When an RTP or RTCP packet last left the current connection's socket (`crate::ice::rtp_out`).
    rtp_out: Mutex<Option<Arc<AtomicU64>>>,
}

/// Milliseconds since the first call: one clock for `Peer::pushed` and `crate::ice::rtp_out`.
pub(crate) fn ms() -> u64 {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// One route's packets as one RTP source for the pair's whole connection: each watch's
/// stream (a new payloader: its own SSRC, numbers and times) goes on where the one before
/// ended, in the same SSRC, numbers one after another and times by the clock. The other
/// side's state for a source (jitter buffer, FEC decoder, packet storage, pad) is made once
/// and used by every watch; with an SSRC per watch each one left its own behind for the
/// connection's life (+0.45 MB a watch, KNOWLEDGE/one-connection.md).
struct Continuous {
    ssrc: u32,
    /// The SSRC of the stream now in, and what is added to its numbers and times.
    from: u32,
    seq_add: u16,
    ts_add: u32,
    /// The last packet out: its number, time, and when it went.
    seq: u16,
    ts: u32,
    at: std::time::Instant,
}

/// Routes taken by one receiver: the stream's two, the voice alone.
fn group(r: Route) -> u8 {
    match r {
        Route::Voice => 0,
        Route::Video | Route::Sound => 1,
    }
}

/// `sample` as packet of `c`'s source (`Continuous`); a new one for the route when `c` is None.
fn continue_source(c: &mut Option<Continuous>, sample: &gst::Sample) -> Option<gst::Sample> {
    let caps = sample.caps_owned()?;
    let rate = caps.structure(0).and_then(|s| s.get::<i32>("clock-rate").ok()).unwrap_or(90000).max(1) as u64;
    let mut buf = sample.buffer_owned()?;
    {
        let b = buf.make_mut();
        let mut rtp = gst_rtp::RTPBuffer::from_buffer_writable(b).ok()?;
        let (ssrc, seq, ts) = (rtp.ssrc(), rtp.seq(), rtp.timestamp());
        let now = std::time::Instant::now();
        let s = c.get_or_insert_with(|| Continuous { ssrc: rand_ssrc(), from: ssrc, seq_add: 0, ts_add: 0, seq: seq.wrapping_sub(1), ts, at: now });
        if s.from != ssrc {
            // A new stream: its first packet right after the last one, its time as much later
            // as the clock went on meanwhile.
            let ticks = (now.duration_since(s.at).as_micros() as u64 * rate / 1_000_000) as u32;
            s.from = ssrc;
            s.seq_add = s.seq.wrapping_add(1).wrapping_sub(seq);
            s.ts_add = s.ts.wrapping_add(ticks.max(1)).wrapping_sub(ts);
        }
        let (out_seq, out_ts) = (seq.wrapping_add(s.seq_add), ts.wrapping_add(s.ts_add));
        rtp.set_ssrc(s.ssrc);
        rtp.set_seq(out_seq);
        rtp.set_timestamp(out_ts);
        // Numbers and times as they go on (a packet sent again goes back: not a step back).
        if out_seq.wrapping_sub(s.seq) < 0x8000 {
            s.seq = out_seq;
            s.ts = out_ts;
            s.at = now;
        }
    }
    // The caps tell the source too: the pair's one, and no offsets of a single stream.
    let mut caps = caps;
    {
        let st = caps.make_mut().structure_mut(0)?;
        st.set("ssrc", c.as_ref()?.ssrc);
        st.remove_fields(["seqnum-offset", "timestamp-offset"]);
    }
    Some(gst::Sample::builder().buffer(&buf).caps(&caps).build())
}

fn rand_ssrc() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    (h.finish() as u32).max(1)
}

impl Peer {
    /// Sends one RTP packet of `route` on the current connection; false without one.
    pub fn send(&self, route: Route, sample: &gst::Sample) -> bool {
        // Not before the connection is up: before its descriptions its pads are not linked
        // inside, and the first packet in stopped our appsrc for good (not-linked): the voice,
        // which starts with the join, never went (the stream starts on one already up). `live` read
        // under the `now` lock: attach sets `live` before `now`, so a send that holds the old `now`
        // sees the new connection's (not yet live) flag and drops one packet, never pushes into an
        // unnegotiated connection (review 2026-12-03).
        let now = self.now.lock().unwrap();
        if !self.live() {
            return false;
        }
        // Not to someone not proven on this connection.
        if !self.proven() || !self.allows(route) {
            return false;
        }
        let Some(src) = now.as_ref().and_then(|(_, m)| m.srcs.iter().find(|(r, _)| *r == route).map(|(_, s)| s)) else { return false };
        let i = ROUTES.iter().position(|x| *x == route).unwrap_or(0);
        let r = match continue_source(&mut self.continuous.lock().unwrap()[i], sample) {
            Some(s) => push(src, &s),
            None => push(src, sample),
        };
        if r.is_ok() {
            let now = ms();
            // The start first: `stuck` between the two would see media going in since long ago.
            if now.saturating_sub(self.pushed.load(Ordering::Acquire)) >= 1000 {
                self.pushing_since.store(now, Ordering::Relaxed);
            }
            self.pushed.store(now, Ordering::Release);
        }
        // The first packet of each route, and each failure while it goes on, said once.
        if !self.sent[i].swap(true, Ordering::Relaxed) || (r.is_err() && !self.failed[i].swap(true, Ordering::Relaxed)) {
            eprintln!("link: {route:?} sent ({:?}, caps {:?})", r, sample.caps().map(|c| c.to_string()));
        }
        r.is_ok()
    }

    /// The current connection is on the relay, and what may go through it.
    pub fn relay(&self) -> Option<protocol::relay::Allow> {
        *self.relay.lock().unwrap()
    }

    pub(crate) fn set_relay(&self, allow: Option<protocol::relay::Allow>) {
        *self.relay.lock().unwrap() = allow;
    }

    /// The most kbit/s of our stream that may go now; None: any (`Allow::phone_kbit`).
    pub fn stream_most(&self) -> Option<u32> {
        self.relay().map(|a| a.phone_kbit).filter(|k| *k > 0)
    }

    /// Whether `route`'s media may go now: a relay takes what the server allows on it.
    pub fn allows(&self, route: Route) -> bool {
        self.relay().is_none_or(|a| match route {
            Route::Voice => a.voice,
            Route::Video | Route::Sound => a.stream,
        })
    }

    /// The current connection, if any.
    pub fn webrtc(&self) -> Option<gst::Element> {
        self.now.lock().unwrap().as_ref().map(|(w, _)| w.clone())
    }

    /// The stream formats agreed with the other side; None before both descriptions are there.
    pub fn video_codecs(&self) -> Option<Vec<Codec>> {
        let w = self.webrtc()?;
        let sdp = |p: &str| w.property::<Option<gst_webrtc::WebRTCSessionDescription>>(p).and_then(|d| d.sdp().as_text().ok());
        Some(video_codecs(&sdp("current-local-description")?, &sdp("current-remote-description")?))
    }

    /// The other side proved who it is on the current connection (the chat's link proof); no
    /// media goes to it or is taken from it before (rounds 4 and 5 of the review, the user's
    /// call), where proofs are asked for (`ChatLinks::require_proof`).
    pub fn proven(&self) -> bool {
        self.proven.lock().unwrap().as_ref().is_some_and(|p| p.load(Ordering::SeqCst))
    }

    /// The current connection is up right now, from a flag (for the UI, read often).
    pub fn live(&self) -> bool {
        self.live.lock().unwrap().as_ref().is_some_and(|l| l.load(Ordering::SeqCst))
    }

    /// The current connection is up (ICE connected).
    pub fn up(&self) -> bool {
        use gst_webrtc::WebRTCICEConnectionState as State;
        self.webrtc().is_some_and(|w| matches!(w.property::<State>("ice-connection-state"), State::Connected | State::Completed))
    }

    /// The current connection sits on a punched hole.
    pub fn on_hole(&self) -> bool {
        self.hole.load(Ordering::Relaxed)
    }

    /// A hole is being punched for the pair now.
    pub fn punching(&self) -> bool {
        self.probing.get().is_some_and(|f| f())
    }

    /// `r` takes what comes on `route` and the routes with it (the stream: video and sound;
    /// the voice alone), until `clear_receiver` with it.
    pub fn set_receiver(&self, route: Route, r: Arc<dyn Receiver>) {
        {
            let mut rs = self.receivers.lock().unwrap();
            rs.retain(|(x, _)| group(*x) != group(route));
            rs.push((route, r.clone()));
        }
        let jbs: Vec<(Route, gst::Element)> = {
            let mut jbs = self.jbs.lock().unwrap();
            jbs.retain(|(_, j)| j.upgrade().is_some());
            jbs.iter().filter_map(|(x, j)| Some((*x, j.upgrade()?))).collect()
        };
        for (x, jb) in jbs {
            if self.receiver_for(x).is_some_and(|y| Arc::ptr_eq(&y, &r)) {
                r.jitterbuffer(x, &jb);
            }
        }
    }

    pub fn clear_receiver(&self, r: &Arc<dyn Receiver>) {
        self.receivers.lock().unwrap().retain(|(_, x)| !Arc::ptr_eq(x, r));
    }

    fn receiver_for(&self, route: Route) -> Option<Arc<dyn Receiver>> {
        self.receivers.lock().unwrap().iter().find(|(r, _)| group(*r) == group(route)).map(|(_, x)| x.clone())
    }

    /// `el` (an appsink feeding `send`) takes what goes up against `route`: key frame requests.
    pub fn set_sender(&self, route: Route, el: &gst::Element) {
        let mut s = self.senders.lock().unwrap();
        s.retain(|(r, _)| *r != route);
        s.push((route, el.downgrade()));
    }

    pub fn clear_sender(&self, route: Route, el: &gst::Element) {
        self.senders.lock().unwrap().retain(|(r, w)| !(*r == route && w.upgrade().as_ref() == Some(el)));
    }

    /// The connection `webrtc` (just made, playing) is the one now.
    pub(crate) fn attach(self: &Arc<Self>, webrtc: &gst::Element, media: &Media, hole: bool, proven: Arc<std::sync::atomic::AtomicBool>) {
        *self.proven.lock().unwrap() = Some(proven);
        // Key frame requests (the other side's PLI, which webrtcbin sends up as
        // GstForceKeyUnit) end at our appsrc: on to the sender's pipeline. Without this the
        // host never heard one over the one connection (0 against 136 on its own, 5% loss).
        for (route, src) in &media.srcs {
            let (me, route) = (Arc::downgrade(self), *route);
            src.static_pad("src").unwrap().add_probe(gst::PadProbeType::EVENT_UPSTREAM, move |_, info| {
                let Some(ev) = info.event() else { return gst::PadProbeReturn::Ok };
                if is_key_request(ev) {
                    let to = me.upgrade().and_then(|p| p.senders.lock().unwrap().iter().find(|(r, _)| *r == route).and_then(|(_, w)| w.upgrade()));
                    if let Some(to) = to {
                        to.send_event(ev.clone());
                    }
                }
                gst::PadProbeReturn::Ok
            });
        }
        // Its own "live" first: with `now` first, a send between the two saw the old
        // connection's (still true) and pushed into this one before it was negotiated (review
        // 2026-12-03; the appsrc stops for good then).
        *self.live.lock().unwrap() = Some(crate::ice::ready(webrtc));
        *self.rtp_out.lock().unwrap() = Some(crate::ice::rtp_out(webrtc));
        self.hole.store(hole, Ordering::Relaxed);
        *self.now.lock().unwrap() = Some((webrtc.clone(), media.clone()));
    }

    /// The watchdog (pitfall 1, KNOWLEDGE/one-connection.md: the pair's SRTP encoder stopped
    /// and nothing went out in that direction, voice included, while the data channels went
    /// on): the connection is live, media went into it within the last second, yet no RTP or
    /// RTCP left its socket for `after`. The link is then made anew.
    pub fn stuck(&self, after: Duration) -> bool {
        if !self.live() || crate::netsim::dark_within(after) {
            return false;
        }
        let now = ms();
        let pushed = self.pushed.load(Ordering::Acquire);
        let Some(out) = self.rtp_out.lock().unwrap().as_ref().map(|o| o.load(Ordering::Relaxed)) else { return false };
        // As long as media has gone in: at a start after a pause the last one out is old while
        // the first packet is still on its way, and a good link was made anew.
        let since = self.pushing_since.load(Ordering::Relaxed);
        nothing_leaves(now, pushed, since, out, after.as_millis() as u64)
    }

    /// The connection `webrtc` closed: nothing goes to it any more (unless a newer one is in).
    pub(crate) fn detach(&self, webrtc: &gst::Element) {
        let mut now = self.now.lock().unwrap();
        if now.as_ref().is_some_and(|(w, _)| w == webrtc) {
            *now = None;
        }
    }

    /// Takes what comes on `webrtc` (the connection with `who`): each stream to whoever
    /// takes its route (`Receiver`), else nowhere; each jitter buffer told its route.
    pub(crate) fn receive(self: &Arc<Self>, pipeline: &gst::Pipeline, webrtc: &gst::Element, who: u64, proven: Arc<std::sync::atomic::AtomicBool>) {
        static STREAMS: AtomicU64 = AtomicU64::new(1);
        let (p, me) = (pipeline.downgrade(), Arc::downgrade(self));
        // Each stream's sink here, by its pad: taken away with the pad (the pair's connection
        // outlives many watches; every watch's streams are new ones).
        let sinks: Arc<Mutex<std::collections::HashMap<String, gst::Element>>> = Arc::default();
        {
            let (p, sinks) = (pipeline.downgrade(), sinks.clone());
            webrtc.connect_pad_removed(move |_, pad| {
                let Some(sink) = sinks.lock().unwrap().remove(pad.name().as_str()) else { return };
                if let Some(p) = p.upgrade() {
                    let _ = sink.set_state(gst::State::Null);
                    let _ = p.remove(&sink);
                }
            });
        }
        let added = sinks.clone();
        webrtc.connect_pad_added(move |_, pad| {
            if pad.direction() != gst::PadDirection::Src {
                return;
            }
            let Some(p) = p.upgrade() else { return };
            let pt = pad.current_caps().and_then(|c| c.structure(0).and_then(|s| s.get::<i32>("payload").ok())).unwrap_or(-1);
            let Some(route) = route_of(pt) else {
                // Left unlinked, its first packet stops the connection's whole way in
                // (not-linked up to nicesrc): dropped instead.
                let caps = pad.current_caps().map(|c| c.to_string()).unwrap_or_default();
                eprintln!("link: {who} sends payload type {pt}, which is nothing of ours; dropped ({caps})");
                let sink = gst::ElementFactory::make("fakesink").property("sync", false).property("async", false).build();
                if let Ok(sink) = sink {
                    if p.add(&sink).is_ok() {
                        let _ = sink.sync_state_with_parent();
                        let _ = pad.link(&sink.static_pad("sink").unwrap());
                        added.lock().unwrap().insert(pad.name().to_string(), sink);
                    }
                }
                return;
            };
            let stream = STREAMS.fetch_add(1, Ordering::Relaxed);
            eprintln!("link: {who} sends {route:?} (payload type {pt}, stream {stream})");
            let sink = gst_app::AppSink::builder().sync(false).async_(false).enable_last_sample(false).qos(false).build();
            let (me, proven) = (me.clone(), proven.clone());
            sink.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |s| {
                        let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        let Some(peer) = me.upgrade() else { return Ok(gst::FlowSuccess::Ok) };
                        // Nothing taken from someone not proven on this connection: someone in
                        // between could send its own voice or video under their name.
                        // This connection's own word: two are up while the pair moves (`crate::chat`'s relay).
                        if !proven.load(Ordering::SeqCst) || !peer.allows(route) {
                            return Ok(gst::FlowSuccess::Ok);
                        }
                        match peer.receiver_for(route) {
                            Some(r) => r.sample(stream, route, &sample, s.upcast_ref()),
                            None => {
                                let n = peer.unclaimed.fetch_add(1, Ordering::Relaxed);
                                if n.is_power_of_two() {
                                    eprintln!("link: {who} sends {route:?} that nothing takes ({} packets)", n + 1);
                                }
                            }
                        }
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
            if p.add(&sink).is_ok() {
                added.lock().unwrap().insert(pad.name().to_string(), sink.clone().upcast());
                let _ = sink.sync_state_with_parent();
                if let Err(e) = pad.link(&sink.static_pad("sink").unwrap()) {
                    eprintln!("link: {who}: {route:?} not taken: {e:?}");
                }
            }
        });
        // Each jitter buffer is told the route of its first packet: a watch sets its wait and
        // counters on it (`Receiver::jitterbuffer`). The session's receive budget as a
        // viewer's own connection had it (`viewer::SESSION_DEFAULTS`).
        let Some(rtpbin) = webrtc.downcast_ref::<gst::Bin>().and_then(|b| b.by_name("rtpbin")) else {
            eprintln!("link: no rtpbin inside webrtcbin");
            return;
        };
        let me = Arc::downgrade(self);
        rtpbin.connect("new-jitterbuffer", false, move |v| {
            let rtpbin = v[0].get::<gst::Element>().ok()?;
            let jb = v[1].get::<gst::Element>().ok()?;
            let session = v[2].get::<u32>().ok()?;
            if let Some(s) = rtpbin.emit_by_name::<Option<gst::glib::Object>>("get-internal-session", &[&session]) {
                crate::viewer::tune_session(&s);
            }
            let me = me.clone();
            let jb2 = jb.downgrade();
            jb.static_pad("sink")?.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                let Some(buf) = info.buffer() else { return gst::PadProbeReturn::Ok };
                let Ok(rtp) = gst_rtp::RTPBuffer::from_buffer_readable(buf) else { return gst::PadProbeReturn::Ok };
                let route = route_of(rtp.payload_type() as i32);
                drop(rtp);
                if let (Some(route), Some(peer), Some(jb)) = (route, me.upgrade(), jb2.upgrade()) {
                    peer.jbs.lock().unwrap().push((route, jb.downgrade()));
                    if let Some(r) = peer.receiver_for(route) {
                        r.jitterbuffer(route, &jb);
                    }
                }
                gst::PadProbeReturn::Remove
            });
            None
        });
    }
}

/// Sound's times over the one connection (a stream's sound, the voice), as a connection of its
/// own's jitter buffer gives them: by its RTP time, on our clock by the least delay seen over the last 2 s. By
/// arrival, a sender's uneven pace came with it (on its own connection webrtcbin's clocksync
/// paces it to its times before it goes; here it goes as encoded, in clumps of one capture
/// buffer, 21 ms with the test sound): the wait before the speakers, measured by times, went
/// up and down by that, 148-190 ms most against 118-128 (stream-drift-gate, 1% fast sender).
/// Never later than arrival: the least delay is never more than this packet's.
#[derive(Default)]
pub(crate) struct SoundTimes {
    last: Option<u32>,
    /// RTP time with its wraps, in ticks.
    ticks: i64,
    /// The least (arrival - RTP time) in each 200 ms of arrival, the last ten.
    least: std::collections::VecDeque<(u64, i64)>,
    /// The time last given: never back from it.
    given: u64,
}

impl SoundTimes {
    pub(crate) fn pts(&mut self, ts: u32, rate: i32, now: gst::ClockTime) -> gst::ClockTime {
        let step = match self.last {
            Some(l) => ts.wrapping_sub(l) as i32 as i64,
            None => 0,
        };
        self.last = Some(ts);
        self.ticks += step;
        let rtp_ns = self.ticks * 1_000_000_000 / rate.max(1) as i64;
        let d = now.nseconds() as i64 - rtp_ns;
        let slot = now.nseconds() / 200_000_000;
        match self.least.back_mut() {
            Some((s, m)) if *s == slot => *m = (*m).min(d),
            _ => self.least.push_back((slot, d)),
        }
        while self.least.front().is_some_and(|(s, _)| *s + 10 <= slot) {
            self.least.pop_front();
        }
        let least = self.least.iter().map(|(_, m)| *m).min().unwrap_or(d);
        self.given = self.given.max((rtp_ns + least).max(0) as u64);
        gst::ClockTime::from_nseconds(self.given)
    }
}

/// The m-lines of an SDP, for the log ("audio video audio application").
pub fn mlines(sdp: &str) -> String {
    sdp.lines().filter_map(|l| l.strip_prefix("m=")).filter_map(|l| l.split(' ').next()).collect::<Vec<_>>().join(" ")
}

/// `Peer::stuck` in numbers (ms): media went in within the last second and without a pause for
/// `after`, and nothing went out for `after`.
fn nothing_leaves(now: u64, pushed: u64, since: u64, out: u64, after: u64) -> bool {
    pushed > 0 && now.saturating_sub(pushed) < 1000 && now.saturating_sub(since) >= after && now.saturating_sub(out) >= after
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Media that starts after a pause is not "stuck" while its first packet is on its way.
    #[test]
    fn a_start_after_a_pause_is_not_stuck() {
        assert!(!nothing_leaves(100_000, 100_000, 100_000, 90_000, 5000), "just started");
        assert!(nothing_leaves(105_000, 104_990, 100_000, 90_000, 5000), "5 s in, nothing out");
        assert!(!nothing_leaves(105_000, 104_990, 100_000, 104_995, 5000), "it goes out");
        assert!(!nothing_leaves(105_000, 103_000, 100_000, 90_000, 5000), "nothing goes in now");
    }

    /// A browser without AV1 leaves it out of its description; its other payload types there
    /// (RED under 101, a "100" that is something else) are not taken for a format.
    #[test]
    fn only_the_formats_both_sides_name() {
        let app = "a=rtpmap:96 H264/90000\r\na=rtpmap:98 H265/90000\r\na=rtpmap:100 AV1/90000\r\n";
        assert_eq!(video_codecs(app, app), vec![Codec::Av1, Codec::H265, Codec::H264]);
        let iphone = "a=rtpmap:96 H264/90000\r\na=rtpmap:98 h265/90000\r\na=rtpmap:100 VP8/90000\r\na=rtpmap:101 red/90000\r\n";
        assert_eq!(video_codecs(app, iphone), vec![Codec::H265, Codec::H264]);
        assert_eq!(video_codecs(iphone, app), vec![Codec::H265, Codec::H264]);
        assert_eq!(video_codecs(app, ""), vec![]);
    }

    /// The pairs of the one connection's video m-line (as webrtcbin offered it, 2026-12-11), and
    /// webrtcbin's map completed with the RED payload types it lacked.
    #[test]
    fn rtx_maps_get_every_pair() {
        let sdp = "m=video 0 UDP/TLS/RTP/SAVPF 96 98 100 101 102 103 104 105 106 107 108 109 112 113 114\r\n\
                   a=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1\r\na=rtpmap:101 red/90000\r\n\
                   a=rtpmap:103 rtx/90000\r\na=fmtp:103 apt=96\r\na=rtpmap:104 rtx/90000\r\na=fmtp:104 apt=101\r\n\
                   a=fmtp:107 apt=98\r\na=fmtp:108 apt=105\r\na=fmtp:113 apt=100\r\na=fmtp:114 apt=109\r\n";
        let pairs = rtx_pairs(sdp);
        assert_eq!(pairs, vec![(96, 103), (101, 104), (98, 107), (105, 108), (100, 113), (109, 114)]);
        gst::init().unwrap();
        let webrtcbins: gst::Structure = "application/x-rtp-pt-map, 109=(uint)114, 96=(uint)103, 98=(uint)107, 100=(uint)113".parse().unwrap();
        let full = completed_map(Some(&webrtcbins), &pairs).expect("101 and 105 lacked");
        assert_eq!(full.get::<u32>("101").unwrap(), 104);
        assert_eq!(full.get::<u32>("105").unwrap(), 108);
        assert_eq!(full.get::<u32>("109").unwrap(), 114);
        // Complete: nothing to add.
        assert!(completed_map(Some(&full), &pairs).is_none());
    }

    /// Packets of 10 ms sent in clumps (two at once every 20 ms, then late by up to 21 ms):
    /// their times come out evenly 10 ms apart, never after arrival, never back.
    #[test]
    fn sound_times_even_out_clumps() {
        let mut t = SoundTimes::default();
        let mut prev = None;
        for k in 0..600u64 {
            let ts = (1000 + k * 480) as u32;
            let jitter = [0u64, 21, 7, 14][(k / 2 % 4) as usize];
            let arrival = 5_000_000_000 + (k / 2) * 20_000_000 + jitter * 1_000_000;
            let pts = t.pts(ts, 48000, gst::ClockTime::from_nseconds(arrival)).nseconds();
            assert!(pts <= arrival, "packet {k} timed after its arrival");
            if let Some(p) = prev {
                assert!(pts >= p, "packet {k} timed back");
                if k > 100 {
                    assert_eq!(pts - p, 10_000_000, "packet {k} not 10 ms after the one before");
                }
            }
            prev = Some(pts);
        }
    }

    #[test]
    fn payload_types_route_uniquely() {
        assert_eq!(route_of(VOICE_PT), Some(Route::Voice));
        assert_eq!(route_of(SOUND_PT), Some(Route::Sound));
        for pt in [H264_PT, H265_PT, AV1_PT] {
            assert_eq!(route_of(pt), Some(Route::Video));
        }
        assert_eq!(route_of(97), None);
        assert_eq!(mlines("v=0\r\nm=audio 9 UDP\r\na=x\r\nm=application 9 UDP\r\n"), "audio application");
    }
}
