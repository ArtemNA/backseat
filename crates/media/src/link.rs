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
//!
//! Which members have it: "m/v" (`VERSION`) to each member; only 0.4 answers. One that does
//! not answer in `DECIDE_AFTER` is an older version, and the chat link with it is the old one
//! (`crate::chat`). STREAMER_DEBUG_NO_UNIFIED: as 0.3.1 (never says it, ignores "m/"): the
//! spoiled variant for the gate, and a stand-in for an old peer.

use gst::prelude::*;
use gst_webrtc::{WebRTCRTPTransceiver, WebRTCRTPTransceiverDirection as Dir};
use std::time::Duration;

/// The version of this connection told to others ("m/v").
pub const VERSION: &str = "1";
/// A member that has not told its version by then is an older one.
pub const DECIDE_AFTER: Duration = Duration::from_secs(2);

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

/// Which stream a received payload type belongs to.
pub fn route_of(pt: i32) -> Option<Route> {
    match pt {
        VOICE_PT => Some(Route::Voice),
        H264_PT | H265_PT | AV1_PT => Some(Route::Video),
        SOUND_PT => Some(Route::Sound),
        _ => None,
    }
}

/// No one connection: behave as 0.3.1 (tests).
pub fn off() -> bool {
    std::env::var_os("STREAMER_DEBUG_NO_UNIFIED").is_some()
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
        let mut srcs = vec![];
        for r in ROUTES {
            let src = gst_app::AppSrc::builder().name(format!("link-{r:?}").to_lowercase()).is_live(true).format(gst::Format::Time).do_timestamp(true).build();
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
            if *r == Route::Video {
                t.set_property("do-nack", true);
            }
            crate::fec::accept(&t);
            let pad = webrtc.request_pad_simple(&format!("sink_{i}")).ok_or_else(|| format!("no sink pad for m-line {i}"))?;
            src.static_pad("src").unwrap().link(&pad).map_err(|e| format!("{r:?}: {e:?}"))?;
        }
        Ok(())
    }
}

/// Streams that come in while nothing takes them yet go nowhere (a later step gives them to
/// voice and the viewer).
pub fn sink_unclaimed(pipeline: &gst::Pipeline, webrtc: &gst::Element, who: u64) {
    let p = pipeline.downgrade();
    webrtc.connect_pad_added(move |_, pad| {
        if pad.direction() != gst::PadDirection::Src {
            return;
        }
        let Some(p) = p.upgrade() else { return };
        let pt = pad.current_caps().and_then(|c| c.structure(0).and_then(|s| s.get::<i32>("payload").ok())).unwrap_or(-1);
        eprintln!("link: {who} sends {:?} (payload type {pt}); nothing takes it yet", route_of(pt));
        let Ok(sink) = gst::ElementFactory::make("fakesink").property("sync", false).property("async", false).build() else { return };
        if p.add(&sink).is_ok() {
            let _ = sink.sync_state_with_parent();
            let _ = pad.link(&sink.static_pad("sink").unwrap());
        }
    });
}

/// The m-lines of an SDP, for the log ("audio video audio application").
pub fn mlines(sdp: &str) -> String {
    sdp.lines().filter_map(|l| l.strip_prefix("m=")).filter_map(|l| l.split(' ').next()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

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
