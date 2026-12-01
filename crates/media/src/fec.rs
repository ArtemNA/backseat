//! Redundancy for sound (RED, RFC 2198): each packet also carries the one before it, so one
//! lost packet is rebuilt from the next, 10-20 ms later, inside the wait the sound keeps anyway
//! (a stream's: 20-200 ms). Nothing waits longer for it: the RED decoder
//! sits before the jitter buffer (unlike Opus's own in-band FEC, which made the decoder report
//! 120 ms more and the shared output wait for it: see `voice::receive`).
//!
//! Measured on the test relay (2026-12-01, stream sound, 10% random loss, 10 ms pieces):
//! 10.3% of the pieces lost without it, 1.0% with it (two lost in a row). "distance 2" carries
//! the packet before the previous one instead (still one copy): 1.1%. webrtcbin adds ULPFEC
//! with RED; at 10% for sound it left 8.5% lost, so it gets 0% here (no packets).
//! Cost: the stream's sound about twice its 128 kbit/s.
//!
//! Voice has none: GStreamer's RED decoder finds where a rebuilt packet goes by an even step of
//! timestamps, and voice's come from the capture and vary (it rebuilt 11 of 108 lost packets).
//!
//! A peer of an older version answers without RED, and plain Opus goes as before.
//! STREAMER_DEBUG_NO_RED: none offered nor accepted (the spoiled variant).

use gst::prelude::*;
use gst_webrtc::{WebRTCFECType, WebRTCRTPTransceiver};

/// No RED (tests: the spoiled variant).
pub fn off() -> bool {
    std::env::var_os("STREAMER_DEBUG_NO_RED").is_some()
}

/// Offers (or, answering, accepts) RED on a transceiver: before the offer or answer is made.
/// Only sound's transceivers: `copies` gives every RED encoder of a connection one copy.
pub fn sound(t: &WebRTCRTPTransceiver) {
    if off() {
        return;
    }
    t.set_property("fec-type", WebRTCFECType::UlpRed);
    t.set_property("fec-percentage", 0u32);
}

/// Accepts what the other side offers on a transceiver it made from an offer (a viewer's): RED
/// where offered, nothing more where not.
pub fn accept(t: &WebRTCRTPTransceiver) {
    if off() {
        return;
    }
    t.set_property("fec-type", WebRTCFECType::UlpRed);
}

/// The share of video packets sent again as ULPFEC packets (`video`).
pub const VIDEO_FEC_PERCENT: u32 = 10;

/// Offers ULPFEC (inside RED) on the video transceiver: every ~10 video packets one more lets
/// the viewer rebuild one of them lost, with no request back (NACK needs a round trip, which
/// on a link of 80 ms one way comes too late for the jitter buffer). Measured on the test relay
/// (2026-12-01, 720p30 4 Mbit/s, whole frames a second of 30): 5% loss, 80 ms: ~14 without, ~25
/// with 10%; 30 ms: ~27 without, ~30 with. Cost: 10% more packets than the encoder's rate.
/// The user's choice (2026-12-02): ULPFEC for video at 10%.
/// STREAMER_DEBUG_NO_VIDEO_FEC: none (the spoiled variant).
pub fn video(t: &WebRTCRTPTransceiver) {
    if off() || std::env::var_os("STREAMER_DEBUG_NO_VIDEO_FEC").is_some() {
        return;
    }
    t.set_property("fec-type", WebRTCFECType::UlpRed);
    t.set_property("fec-percentage", VIDEO_FEC_PERCENT);
}

/// The RED encoders webrtcbin makes for sound carry the packet before each (by default they
/// carry none: "distance" 0). webrtcbin makes one for every transceiver: where RED was not
/// agreed it has no payload type and passes packets on as they are, and a distance there
/// stopped the stream (sound and picture: 3 frames a second, 2026-12-02); the video's (RED
/// with ULPFEC: `video`) must keep 0 too, or each video packet would go twice. So only an
/// encoder with a RED payload type and sound coming in. Call once per webrtcbin, before it
/// negotiates.
pub fn copies(webrtc: &gst::Element) {
    let Some(bin) = webrtc.downcast_ref::<gst::Bin>() else { return };
    bin.connect_deep_element_added(|_, _, e| {
        if !e.factory().is_some_and(|f| f.name() == "rtpredenc") {
            return;
        }
        // The payload type and the format both come after the element is added.
        let set = |e: &gst::Element| {
            let sound = e.static_pad("sink").and_then(|p| p.current_caps()).and_then(|c| c.structure(0).and_then(|s| s.get::<String>("media").ok())).is_some_and(|m| m == "audio");
            if sound && (96..=127).contains(&e.property::<i32>("pt")) && e.property::<u32>("distance") != 1 {
                e.set_property("distance", 1u32);
                eprintln!("fec: sound carries a copy of the packet before (RED payload type {})", e.property::<i32>("pt"));
            }
        };
        set(e);
        e.connect_notify(Some("pt"), move |e, _| set(e));
        if let Some(pad) = e.static_pad("sink") {
            let w = e.downgrade();
            pad.connect_notify(Some("caps"), move |_, _| {
                if let Some(e) = w.upgrade() {
                    set(&e);
                }
            });
        }
    });
}

/// How long an Opus packet plays, in 48 kHz ticks (RFC 6716, 3.1: the TOC byte), or None.
fn opus_ticks(p: &[u8]) -> Option<u32> {
    let toc = *p.first()?;
    let config = toc >> 3;
    // Frame length in 1/400 s (2.5 ms) units.
    let unit = match config {
        0..=11 => [4, 8, 16, 24][(config % 4) as usize],
        12..=15 => [4, 8][(config % 2) as usize],
        _ => [1, 2, 4, 8][(config % 4) as usize],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u32::from(*p.get(1)? & 0x3f),
    };
    Some(unit * frames * 120)
}

/// Counts the sound that never came into `depay` (after RED rebuilt what it could): over a
/// period the timestamps move on by how much was sent, and the packets that came play for
/// their own lengths (Opus's TOC byte); the difference was lost. Logged every minute (tests:
/// STREAMER_DEBUG_LOST_SECS) while the element lives: "diag lost <label>: N ms of M ms (P%)".
/// Not by sequence numbers: past the jitter buffer webrtcbin's ULPFEC decoder renumbers them
/// (gaps of 10% at the RED decoder, none at the depayloader, 2026-12-02); and not by steps of
/// timestamps alone: voice's vary (663, 1945 ticks for 20 ms pieces), but they add up.
pub fn watch_lost(depay: &gst::Element, label: String) {
    let Some(pad) = depay.static_pad("sink") else { return };
    // (where the last packet ended, ticks the timestamps moved on, ticks that came) this period.
    let st = std::sync::Arc::new(std::sync::Mutex::new((None::<u32>, 0i64, 0i64)));
    let st2 = st.clone();
    pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, info| {
        let mut one = |b: &gst::BufferRef| {
            let Ok(r) = gst_rtp::RTPBuffer::from_buffer_readable(b) else { return };
            let Some(len) = r.payload().ok().and_then(opus_ticks) else { return };
            let ts = r.timestamp();
            let mut s = st.lock().unwrap();
            if let Some(end) = s.0 {
                let d = ts.wrapping_sub(end) as i32;
                // Under a second either way (a restart is not a loss).
                if d.abs() < 48_000 {
                    s.1 += i64::from(d) + i64::from(len);
                    s.2 += i64::from(len);
                }
            }
            s.0 = Some(ts.wrapping_add(len));
        };
        match &info.data {
            Some(gst::PadProbeData::Buffer(b)) => one(b),
            Some(gst::PadProbeData::BufferList(l)) => l.iter().for_each(&mut one),
            _ => {}
        }
        gst::PadProbeReturn::Ok
    });
    let period = std::env::var("STREAMER_DEBUG_LOST_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60u64);
    let weak = depay.downgrade();
    let _ = std::thread::Builder::new().name("diag-lost".into()).spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(period));
        if weak.upgrade().is_none() {
            return;
        }
        let (span, came) = {
            let mut s = st2.lock().unwrap();
            let r = (s.1, s.2);
            (s.1, s.2) = (0, 0);
            r
        };
        if span > 0 {
            let lost = (span - came).max(0);
            eprintln!("diag lost {label}: {} ms of {} ms ({:.1}%) over the last {period} s{}", lost / 48, span / 48, lost as f64 * 100.0 / span as f64, if off() { ", no RED" } else { "" });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_lengths() {
        // CELT 10 ms (config 30), one frame: the stream's sound.
        assert_eq!(opus_ticks(&[30 << 3]), Some(480));
        // SILK wideband 20 ms (config 9): voice.
        assert_eq!(opus_ticks(&[9 << 3]), Some(960));
        // Hybrid 20 ms, two frames.
        assert_eq!(opus_ticks(&[(13 << 3) | 1]), Some(1920));
        // Code 3: three 20 ms CELT frames.
        assert_eq!(opus_ticks(&[(31 << 3) | 3, 3]), Some(2880));
        assert_eq!(opus_ticks(&[]), None);
    }
}
