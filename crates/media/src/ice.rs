//! ICE setup and connection monitoring shared by host and viewer.

use crate::config::IceConfig;
use gst::prelude::*;
use gst_webrtc::WebRTCICEConnectionState as State;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How long a peer may stay unconnected before we call the attempt failed.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

pub fn configure(webrtc: &gst::Element, ice: &IceConfig) {
    // A punched hole: the agent takes exactly its port (the NAT keeps the hole on it).
    if let Some(p) = ice.pinned {
        let agent = webrtc.property::<gst::glib::Object>("ice-agent");
        agent.set_property("min-rtp-port", p.port as u32);
        agent.set_property("max-rtp-port", p.port as u32);
    }
    if let Some(stun) = &ice.stun {
        webrtc.set_property("stun-server", stun);
    }
    if let Some(turn) = &ice.turn {
        let ok = webrtc.emit_by_name::<bool>("add-turn-server", &[turn]);
        if !ok {
            eprintln!("ice: the TURN server address was rejected (check its format: turn://user:pass@host:port)");
        }
    }
}

/// After the remote description: the other side's punched address as one more candidate
/// (theirs through the hole), when this connection has one.
pub fn add_pinned(webrtc: &gst::Element, hole: Option<crate::punch::Pinned>) {
    if let Some(p) = hole {
        let cand = format!("candidate:9 1 UDP 1694498815 {} {} typ srflx raddr 0.0.0.0 rport 9", p.peer.ip(), p.peer.port());
        webrtc.emit_by_name::<()>("add-ice-candidate", &[&0u32, &cand]);
    }
}

/// Reports connection progress for one peer. `label` names the other side in messages.
/// Calls `on_failed` once if ICE fails or does not connect in time, telling whether the
/// connection had been up before. A connection that comes up after that (late, while the
/// failure is being handled) is watched again: its next failure is told too. Returns
/// whether it is (or was) up, as it goes.
pub fn watch(webrtc: &gst::Element, label: String, has_turn: bool, on_failed: impl Fn(bool) + Send + Sync + 'static) -> Arc<AtomicBool> {
    watch_unless(webrtc, label, has_turn, Arc::default(), on_failed)
}

/// `watch`, silent (no message, no `on_failed`) once `unused` is set: a connection made but
/// not used (a viewer's own one while the stream comes over the pair's one connection).
pub fn watch_unless(webrtc: &gst::Element, label: String, has_turn: bool, unused: Arc<AtomicBool>, on_failed: impl Fn(bool) + Send + Sync + 'static) -> Arc<AtomicBool> {
    let connected = Arc::new(AtomicBool::new(false));
    let failed = Arc::new(AtomicBool::new(false));
    let on_failed = Arc::new(on_failed);
    let hint = if has_turn {
        "the TURN server did not help either; check its address and credentials"
    } else {
        "both networks probably block direct connections (run natcheck on both sides); \
         another network on one side, or your own TURN server (--turn), can help"
    };
    let report = {
        let (failed, on_failed, label, was_up) = (failed.clone(), on_failed.clone(), label.clone(), connected.clone());
        move |why: &str| {
            if unused.load(Ordering::SeqCst) {
                return;
            }
            if !failed.swap(true, Ordering::SeqCst) {
                eprintln!("ice: no direct connection with {label}: {why}; {hint}");
                on_failed(was_up.load(Ordering::SeqCst));
            }
        }
    };
    let (c, r, l, f) = (connected.clone(), report.clone(), label.clone(), failed.clone());
    webrtc.connect_notify(Some("ice-connection-state"), move |w, _| {
        let state = w.property::<State>("ice-connection-state");
        match state {
            State::Connected | State::Completed => {
                if !c.swap(true, Ordering::SeqCst) {
                    println!("ice: connected with {l}");
                    f.store(false, Ordering::SeqCst);
                }
            }
            State::Failed => r("ICE failed"),
            State::Disconnected => eprintln!("ice: connection with {l} interrupted, waiting for it to recover"),
            _ => {}
        }
    });
    let up = connected.clone();
    // Tests only: STREAMER_DEBUG_ICE_TIMEOUT_SECS: another wait (two sides that notice a
    // failure far apart).
    let wait = std::env::var("STREAMER_DEBUG_ICE_TIMEOUT_SECS").ok().and_then(|v| v.parse().ok()).map(Duration::from_secs).unwrap_or(CONNECT_TIMEOUT);
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        if !connected.load(Ordering::SeqCst) {
            report(&format!("not connected after {} s", wait.as_secs()));
        }
    });
    up
}

/// Whether the connection is up right now: set on Connected or Completed, cleared on
/// Disconnected, Failed or Closed (unlike `watch`'s flag, which stays set once it connected).
/// For indicators read often: no property read of `webrtc` (it waits on webrtcbin's lock).
pub fn live(webrtc: &gst::Element) -> Arc<AtomicBool> {
    let live = Arc::new(AtomicBool::new(false));
    let l = live.clone();
    webrtc.connect_notify(Some("ice-connection-state"), move |w, _| match w.property::<State>("ice-connection-state") {
        State::Connected | State::Completed => l.store(true, Ordering::SeqCst),
        State::Disconnected | State::Failed | State::Closed => l.store(false, Ordering::SeqCst),
        _ => {}
    });
    live
}

/// Whether the connection can carry media right now: its peer connection state (ICE and DTLS)
/// Connected; cleared on Disconnected, Failed or Closed. ICE alone connects before DTLS is
/// done (and, in the tests' blackout, while DTLS cannot get through): what was sent then
/// waited and came all at once later (16 s of voice in one second after a link was made anew).
/// STREAMER_DEBUG_LINK_LIVE_ON_ICE: `live` (ICE alone), as before (the spoiled variant).
pub fn ready(webrtc: &gst::Element) -> Arc<AtomicBool> {
    if std::env::var_os("STREAMER_DEBUG_LINK_LIVE_ON_ICE").is_some() {
        return live(webrtc);
    }
    use gst_webrtc::WebRTCPeerConnectionState as Pc;
    let ready = Arc::new(AtomicBool::new(false));
    let r = ready.clone();
    webrtc.connect_notify(Some("connection-state"), move |w, _| match w.property::<Pc>("connection-state") {
        Pc::Connected => r.store(true, Ordering::SeqCst),
        Pc::Disconnected | Pc::Failed | Pc::Closed => r.store(false, Ordering::SeqCst),
        _ => {}
    });
    ready
}

/// When (`crate::link::ms`) an RTP or RTCP packet last left `webrtc`'s socket (first byte
/// 128..=191; STUN and DTLS start lower), starting at now. For the watchdog
/// (`link::Peer::stuck`). Tests only: STREAMER_DEBUG_LINK_RTP_DEAD_AT=SECS: from SECS after the
/// first connection watched, that connection sends no RTP or RTCP any more (as with pitfall 1,
/// a stopped SRTP encoder: DTLS and the data channels go on); connections made after it send.
pub fn rtp_out(webrtc: &gst::Element) -> Arc<std::sync::atomic::AtomicU64> {
    use std::sync::atomic::AtomicU64;
    static FIRST: AtomicBool = AtomicBool::new(true);
    let last = Arc::new(AtomicU64::new(crate::link::ms()));
    let dead_at = std::env::var("STREAMER_DEBUG_LINK_RTP_DEAD_AT").ok().and_then(|v| v.parse::<u64>().ok()).filter(|_| FIRST.swap(false, Ordering::SeqCst)).map(|s| crate::link::ms() + s * 1000);
    if dead_at.is_some() {
        eprintln!("link: (test) this connection's RTP and RTCP stop going out in {} s", std::env::var("STREAMER_DEBUG_LINK_RTP_DEAD_AT").unwrap_or_default());
    }
    let watch = {
        let last = last.clone();
        move |e: &gst::Element| {
            if e.factory().is_none_or(|f| f.name() != "nicesink") {
                return;
            }
            let Some(pad) = e.static_pad("sink") else { return };
            let last = last.clone();
            let told = Arc::new(AtomicBool::new(false));
            pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, info| {
                let is_rtp = |b: &gst::BufferRef| {
                    let mut x = [0u8; 1];
                    b.copy_to_slice(0, &mut x).is_ok() && (128..=191).contains(&x[0])
                };
                let rtp = match &info.data {
                    Some(gst::PadProbeData::Buffer(b)) => is_rtp(b),
                    Some(gst::PadProbeData::BufferList(l)) => l.iter().any(is_rtp),
                    _ => false,
                };
                if !rtp {
                    return gst::PadProbeReturn::Ok;
                }
                if dead_at.is_some_and(|d| crate::link::ms() >= d) {
                    if !told.swap(true, Ordering::SeqCst) {
                        eprintln!("link: (test) RTP and RTCP stop going out now");
                    }
                    return gst::PadProbeReturn::Drop;
                }
                last.store(crate::link::ms(), Ordering::Relaxed);
                gst::PadProbeReturn::Ok
            });
        }
    };
    if let Some(bin) = webrtc.downcast_ref::<gst::Bin>() {
        for e in bin.iterate_recurse().into_iter().flatten() {
            watch(&e);
        }
        bin.connect_deep_element_added(move |_, _, e| watch(e));
    }
    last
}

/// An SDP as sent to the other side. Tests only: STREAMER_DEBUG_ICE_NO_CANDIDATES: without
/// its candidates (gathered before the description was made, they go inside it, not only
/// one by one), so the connection fails as between two NATs that block each other.
pub fn sdp_out(sdp: String) -> String {
    if std::env::var_os("STREAMER_DEBUG_ICE_NO_CANDIDATES").is_none() {
        return sdp;
    }
    let mut out: String = sdp.split_inclusive(10 as char).filter(|l| !l.starts_with("a=candidate") && !l.starts_with("a=end-of-candidates")).collect();
    // STREAMER_DEBUG_ICE_BOGUS_CANDIDATE: one unreachable candidate instead, so ICE checks it,
    // fails and says so (Failed), as a real failed try does.
    if std::env::var_os("STREAMER_DEBUG_ICE_BOGUS_CANDIDATE").is_some() {
        out.push_str("a=candidate:1 1 UDP 2122260223 192.0.2.1 9 typ host\r\n");
    }
    out
}
