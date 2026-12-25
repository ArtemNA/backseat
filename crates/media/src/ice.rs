//! ICE setup and connection monitoring shared by host and viewer.

use crate::config::IceConfig;
use gst::prelude::*;
use gst_webrtc::WebRTCICEConnectionState as State;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub fn configure(webrtc: &gst::Element, ice: &IceConfig) {
    // A punched hole: the agent takes exactly its port (the NAT keeps the hole on it).
    if let Some(p) = ice.pinned {
        let agent = webrtc.property::<gst::glib::Object>("ice-agent");
        agent.set_property("min-rtp-port", p.port as u32);
        agent.set_property("max-rtp-port", p.port as u32);
        // UDP only, as the hole is: the agent also opens this port for TCP on every network card,
        // and with one of those taken by another program it gave up all its addresses, so the link
        // stood still for 20 s (2026-12-25).
        agent.set_property("ice-tcp", false);
    }
    if let Some(stun) = &ice.stun {
        webrtc.set_property("stun-server", stun);
    }
    if !ice.turn.is_empty() {
        for url in &ice.turn {
            if !webrtc.emit_by_name::<bool>("add-turn-server", &[url]) {
                eprintln!("ice: a relay address was not taken");
            }
        }
        // Nothing direct beside it: such a link is made when that failed, and what may go through
        // depends on knowing which way it goes.
        webrtc.set_property_from_str("ice-transport-policy", "relay");
    }
}

/// `login`'s addresses as webrtcbin takes them: one each over UDP, TCP and TLS (every one more
/// is one more place kept on the relay and more pairs for ICE to try).
pub fn turn_urls(login: &protocol::relay::Login) -> Vec<String> {
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    let (user, pass) = (enc(&login.username), enc(&login.credential));
    let mut ways = std::collections::HashSet::new();
    login
        .urls
        .iter()
        .filter_map(|u| {
            let (scheme, rest) = u.split_once(':').filter(|(s, _)| matches!(*s, "turn" | "turns"))?;
            let tcp = rest.contains("transport=tcp");
            // Only what an address holds: a server's text goes into a URL.
            if !rest.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:[]?=".contains(&b)) || !ways.insert((scheme.to_string(), tcp)) {
                return None;
            }
            Some(format!("{scheme}://{user}:{pass}@{rest}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn relay_addresses_carry_the_login() {
        let urls = ["turn:t.example:3478?transport=udp", "turn:t.example:3478?transport=tcp", "turn:t.example:80?transport=tcp", "turns:t.example:443?transport=tcp", "stun:t.example:3478", "turn:evil/x@y"];
        let l = protocol::relay::Login { urls: urls.map(String::from).to_vec(), username: "1:a".into(), credential: "p/w@".into(), ends: None };
        assert_eq!(
            super::turn_urls(&l),
            ["turn://1%3Aa:p%2Fw%40@t.example:3478?transport=udp", "turn://1%3Aa:p%2Fw%40@t.example:3478?transport=tcp", "turns://1%3Aa:p%2Fw%40@t.example:443?transport=tcp"]
        );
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

/// The DTLS certificates this connection really uses, as SHA-256 of each (upper-case hex):
/// (ours, theirs). From its data channels' transport, else its first media transceiver's.
/// None until DTLS is up. webrtcbin itself never checks theirs against the fingerprint their
/// offer or answer said (round 3 of the 0.5 review): `dtls_verified` does.
pub fn dtls_certs(webrtc: &gst::Element) -> Option<(String, String)> {
    let dtls = webrtc
        .property::<Option<gst::glib::Object>>("sctp-transport")
        .and_then(|s| s.property::<Option<gst::glib::Object>>("transport"))
        .or_else(|| {
            // The first media transceiver's (bundled: one DTLS for all). "get-transceivers"
            // gives a GArray the bindings do not take (a panic in round 3's check thread).
            let t = webrtc.emit_by_name::<Option<gst_webrtc::WebRTCRTPTransceiver>>("get-transceiver", &[&0i32])?;
            t.property::<Option<gst::glib::Object>>("receiver")?.property::<Option<gst::glib::Object>>("transport")
        })?;
    let mine = dtls.property::<Option<String>>("certificate")?;
    let theirs = dtls.property::<Option<String>>("remote-certificate")?;
    Some((pem_sha256(&mine)?, pem_sha256(&theirs)?))
}

/// A PEM certificate's SHA-256 (of its DER), upper-case hex.
fn pem_sha256(pem: &str) -> Option<String> {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let body: String = pem.lines().skip_while(|l| !l.starts_with("-----BEGIN CERTIFICATE")).skip(1).take_while(|l| !l.starts_with("-----END")).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(body.trim()).ok()?;
    (!der.is_empty()).then(|| Sha256::digest(&der).iter().map(|b| format!("{b:02X}")).collect())
}

/// Whether the other side's DTLS certificate is one their description named (`a=fingerprint`,
/// sha-256): Ok((ours, theirs)); None until DTLS is up. Err: someone in between (a signaling
/// server answering with its own) holds the connection. STREAMER_DEBUG_DTLS_ANY: always Ok (the
/// spoiled variant).
pub fn dtls_verified(webrtc: &gst::Element) -> Option<Result<(String, String), ()>> {
    let (mine, theirs) = dtls_certs(webrtc)?;
    if std::env::var_os("STREAMER_DEBUG_DTLS_ANY").is_some() {
        return Some(Ok((mine, theirs)));
    }
    let d = webrtc.property::<Option<gst_webrtc::WebRTCSessionDescription>>("remote-description")?;
    let text = d.sdp().as_text().ok()?;
    let named: Vec<String> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("a=fingerprint:"))
        .filter_map(|v| v.trim().split_once(' ').filter(|(alg, _)| alg.eq_ignore_ascii_case("sha-256")).map(|(_, h)| h.replace(':', "").to_ascii_uppercase()))
        .collect();
    Some(if named.contains(&theirs) { Ok((mine, theirs)) } else { Err(()) })
}

/// Once the connection is up (ICE and DTLS), checks the other side's certificate (`dtls_verified`)
/// on a thread of its own (never on webrtcbin's or a data channel's: reading webrtcbin's
/// properties there waits on its lock, held by whoever waits for that thread); `on_good` with
/// both certificates' SHA-256 (ours, theirs) when it is the one they named, `on_bad` when not.
/// Waits up to 5 s for the certificate to show.
pub fn check_dtls(webrtc: &gst::Element, label: String, on_good: impl Fn(String, String) + Send + Sync + 'static, on_bad: impl Fn() + Send + Sync + 'static) {
    use gst_webrtc::WebRTCPeerConnectionState as Pc;
    let (on_good, on_bad) = (Arc::new(on_good), Arc::new(on_bad));
    let done = Arc::new(AtomicBool::new(false));
    // Started by whichever says it first: the peer connection Connected, or ICE connected (a
    // connection with media only never reached that peer state in 1.28: its check never ran).
    let start = move |w: &gst::Element| {
        if done.swap(true, Ordering::SeqCst) {
            return;
        }
        let (w, on_good, on_bad, label) = (w.downgrade(), on_good.clone(), on_bad.clone(), label.clone());
        std::thread::spawn(move || {
            // Up to 30 s from ICE connected: DTLS itself may take some seconds on a lossy or
            // relayed path (round 5 of the review: 5 s closed slow but honest links).
            for _ in 0..300 {
                let Some(w) = w.upgrade() else { return };
                // A check that breaks closes the connection, never leaves it unchecked (a panic
                // here once left every media-only connection unchecked, round 4 of the review).
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dtls_verified(&w)));
                let r = match r {
                    Ok(r) => r,
                    Err(_) => {
                        eprintln!("dtls: {label}: the certificate check broke; closing");
                        on_bad();
                        return;
                    }
                };
                match r {
                    Some(Ok((mine, theirs))) => {
                        eprintln!("dtls: {label}: their certificate checked");
                        on_good(mine, theirs);
                        return;
                    }
                    Some(Err(())) => {
                        eprintln!("dtls: {label}: their certificate is not the one their offer named; someone is in between: closing");
                        on_bad();
                        return;
                    }
                    None => std::thread::sleep(Duration::from_millis(100)),
                }
            }
            // None to check: not taken unchecked (fail closed, round 4 of the review).
            eprintln!("dtls: {label}: no certificate to check after 30 s; closing");
            on_bad();
        });
    };
    let start = Arc::new(start);
    let s2 = start.clone();
    webrtc.connect_notify(Some("connection-state"), move |w, _| {
        if w.property::<Pc>("connection-state") == Pc::Connected {
            s2(w);
        }
    });
    webrtc.connect_notify(Some("ice-connection-state"), move |w, _| {
        if matches!(w.property::<State>("ice-connection-state"), State::Connected | State::Completed) {
            start(w);
        }
    });
}

/// Whether ICE is connected right now: set on Connected or Completed, cleared on Disconnected,
/// Failed or Closed.
fn live(webrtc: &gst::Element) -> Arc<AtomicBool> {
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
    // One taken into use after it came up (the direct link found beside the relay).
    if webrtc.property::<Pc>("connection-state") == Pc::Connected {
        ready.store(true, Ordering::SeqCst);
    }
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
    // Tests only: STREAMER_DEBUG_SDP_FORGE_FINGERPRINT: our fingerprint said as another one's
    // (as someone in between would write it): the other side must not take the connection.
    let sdp = if std::env::var_os("STREAMER_DEBUG_SDP_FORGE_FINGERPRINT").is_some() {
        sdp.split_inclusive('\n')
            .map(|l| match l.strip_prefix("a=fingerprint:sha-256 ") {
                Some(v) => format!("a=fingerprint:sha-256 {}{}", v.trim_end().chars().map(|c| if c.is_ascii_hexdigit() { 'A' } else { c }).collect::<String>(), if l.ends_with("\r\n") { "\r\n" } else { "\n" }),
                None => l.to_string(),
            })
            .collect()
    } else {
        sdp
    };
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
