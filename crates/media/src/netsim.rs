//! Test-only network impairment for one viewer: a UDP relay inside the viewer process that
//! drops a share of the host's RTP packets and can squeeze everything from the host through
//! a slow link with a deep buffer, like a weak mobile connection. STUN, DTLS and RTCP are
//! never dropped, so the session stays up while media suffers. ICE candidates are rewritten
//! so both peers only see the relay. It can also hold traffic for a while and then release it
//! at once, in order (STREAMER_DEBUG_NET_HOLD), as a Wi-Fi link that retransmits does.

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Tests only: the impairment for this process's one connections (`crate::chat`), as the
/// viewer's own connection has with `--debug-loss` and the like; set before the links are made.
static LINK_IMPAIR: std::sync::OnceLock<Impairment> = std::sync::OnceLock::new();
/// The relay of the latest one connection made with it (for the viewer's report).
static LINK_RELAY: Mutex<Option<Arc<LossRelay>>> = Mutex::new(None);

pub fn set_link_impairment(imp: Impairment) {
    if imp.active() {
        let _ = LINK_IMPAIR.set(imp);
    }
}

/// A relay for a one connection just being made, when tests asked for one.
pub fn link_relay_new() -> Option<Arc<LossRelay>> {
    // Holds and blackouts count from the first one connection's relay: a link made anew after
    // a blackout is still in it until it ends, as a network that stopped would be.
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let imp = *LINK_IMPAIR.get()?;
    let r = LossRelay::start_at(imp, *T0.get_or_init(Instant::now));
    *LINK_RELAY.lock().unwrap() = Some(r.clone());
    let w = Arc::downgrade(&r);
    let _ = std::thread::Builder::new().name("link-relay-log".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(10));
        let Some(r) = w.upgrade() else { return };
        let (d, f) = (r.dropped.load(Ordering::Relaxed), r.forwarded.load(Ordering::Relaxed));
        eprintln!(
            "test: link relay dropped {d} of {} RTP packets from the other side, overflow {}, most queued so far {} ms",
            d + f,
            r.overflow.load(Ordering::Relaxed),
            r.max_queue_us.load(Ordering::Relaxed) / 1000
        );
    });
    Some(r)
}

pub fn link_relay() -> Option<Arc<LossRelay>> {
    LINK_RELAY.lock().unwrap().clone()
}

/// What the relay does to traffic from the host.
#[derive(Debug, Clone, Copy, Default)]
pub struct Impairment {
    /// Share of RTP packets dropped, in percent.
    pub loss_pct: f64,
    /// Link rate in kbit/s; 0 means unlimited. Excess waits in a queue, as in a modem buffer.
    pub cap_kbit: u64,
    /// Fixed one-way delay added to every packet, in ms.
    pub delay_ms: u64,
}

impl Impairment {
    pub fn active(&self) -> bool {
        self.loss_pct > 0.0 || self.cap_kbit > 0 || self.delay_ms > 0 || blackout().is_some() || !holds().is_empty()
    }
}

/// Longest the slow link may queue before it drops, like a finite modem buffer.
const MAX_QUEUE: Duration = Duration::from_secs(4);

pub struct LossRelay {
    /// Receives from the host, sends to it.
    host_side: UdpSocket,
    /// Receives from the local webrtcbin, sends to it.
    viewer_side: UdpSocket,
    host_addr: Mutex<Option<SocketAddr>>,
    viewer_addr: Mutex<Option<SocketAddr>>,
    imp: Impairment,
    /// Packets waiting for the slow link: (time to deliver, bytes).
    queue: Mutex<VecDeque<(Instant, Vec<u8>)>>,
    /// When the slow link is free again (`enqueue`), shared by the pump and a hold's release.
    link_free: Mutex<Instant>,
    queued: Condvar,
    pub dropped: AtomicU64,
    pub forwarded: AtomicU64,
    /// Packets dropped because the slow link's queue was full.
    pub overflow: AtomicU64,
    /// Largest queueing delay seen, in microseconds.
    pub max_queue_us: AtomicU64,
    /// When the relay started: holds and blackouts count from here.
    started: Instant,
    /// Packets kept back by a hold, host to viewer and viewer to host.
    held_h2v: Mutex<VecDeque<Vec<u8>>>,
    held_v2h: Mutex<VecDeque<Vec<u8>>>,
}

/// A hold: from `start` for `len`, every packet one way (or both) waits; at its end they all go
/// at once, in the order they came.
#[derive(Debug, Clone, Copy)]
struct Hold {
    start: Duration,
    len: Duration,
    both: bool,
}

/// Test only: STREAMER_DEBUG_NET_HOLD="START MS [both][;START MS [both]...]" holds every packet
/// from the host (with "both", to it too: RTP, RTCP, STUN, DTLS) from START s after the relay
/// starts, for MS ms, then releases them back to back in order, as a Wi-Fi link does after a
/// retransmission. Each hold is logged (GStreamer category "netsim", same clock as GST_DEBUG).
fn holds() -> Vec<Hold> {
    let Ok(v) = std::env::var("STREAMER_DEBUG_NET_HOLD") else { return Vec::new() };
    let mut out: Vec<Hold> = v
        .split(';')
        .filter_map(|w| {
            let mut it = w.split_whitespace();
            let start = it.next()?.parse::<f64>().ok()?;
            let ms = it.next()?.parse::<f64>().ok()?;
            let both = it.next().is_some_and(|d| d.eq_ignore_ascii_case("both"));
            Some(Hold { start: Duration::from_secs_f64(start), len: Duration::from_secs_f64(ms / 1000.0), both })
        })
        .collect();
    out.sort_by_key(|h| h.start);
    out
}

fn held_now(started: Instant, holds: &[Hold], from_viewer: bool) -> bool {
    let t = started.elapsed();
    holds.iter().any(|h| (!from_viewer || h.both) && (h.start..h.start + h.len).contains(&t))
}

static CAT: std::sync::LazyLock<gst::DebugCategory> =
    std::sync::LazyLock::new(|| gst::DebugCategory::new("netsim", gst::DebugColorFlags::empty(), Some("Test network relay")));

/// Test only: STREAMER_DEBUG_NET_BLACKOUT="START SECS[;START SECS...]" drops every packet both
/// ways (RTP, RTCP, STUN, DTLS) from START s after the relay starts, for SECS s: a network
/// that stops.
fn blackout() -> Option<Vec<(Duration, Duration)>> {
    let v = std::env::var("STREAMER_DEBUG_NET_BLACKOUT").ok()?;
    let w: Vec<_> = v
        .split(';')
        .filter_map(|w| {
            let mut it = w.split_whitespace().filter_map(|x| x.parse::<f64>().ok());
            let (a, b) = (it.next()?, it.next()?);
            Some((Duration::from_secs_f64(a), Duration::from_secs_f64(a + b)))
        })
        .collect();
    (!w.is_empty()).then_some(w)
}

fn blacked_out(started: Instant, windows: &Option<Vec<(Duration, Duration)>>) -> bool {
    windows.as_ref().is_some_and(|w| w.iter().any(|(a, b)| (*a..*b).contains(&started.elapsed())))
}

fn is_rtp(b: &[u8]) -> bool {
    b.len() > 1 && (128..192).contains(&b[0]) && !(200..=204).contains(&b[1])
}

impl LossRelay {
    pub fn start(imp: Impairment) -> Arc<Self> {
        Self::start_at(imp, Instant::now())
    }

    /// As start, with holds and blackouts counted from 	0.
    pub fn start_at(imp: Impairment, t0: Instant) -> Arc<Self> {
        let open = || {
            let s = UdpSocket::bind("0.0.0.0:0").expect("relay socket");
            s.set_read_timeout(Some(Duration::from_millis(100))).ok();
            s
        };
        let r = Arc::new(Self {
            host_side: open(),
            viewer_side: open(),
            host_addr: Mutex::new(None),
            viewer_addr: Mutex::new(None),
            imp,
            queue: Mutex::new(VecDeque::new()),
            link_free: Mutex::new(Instant::now()),
            queued: Condvar::new(),
            dropped: AtomicU64::new(0),
            forwarded: AtomicU64::new(0),
            overflow: AtomicU64::new(0),
            max_queue_us: AtomicU64::new(0),
            started: t0,
            held_h2v: Mutex::new(VecDeque::new()),
            held_v2h: Mutex::new(VecDeque::new()),
        });
        let a = r.clone();
        std::thread::spawn(move || a.pump_from_host());
        let b = r.clone();
        std::thread::spawn(move || b.pump_from_viewer());
        if imp.cap_kbit > 0 || imp.delay_ms > 0 {
            let c = r.clone();
            std::thread::spawn(move || c.deliver_queued());
        }
        let hs = holds();
        if !hs.is_empty() {
            let d = r.clone();
            std::thread::spawn(move || d.release_holds(hs));
        }
        r
    }

    /// At the end of each hold, everything kept back goes at once, in order. A packet that
    /// comes after the end and finds others still held sends them first (`pump_*`).
    fn release_holds(&self, holds: Vec<Hold>) {
        for h in holds {
            let end = self.started + h.start + h.len;
            gst::warning!(CAT, "hold start {} ms{}", h.len.as_millis(), if h.both { " both ways" } else { "" });
            let now = Instant::now();
            if end > now {
                std::thread::sleep(end - now);
            }
            let (a, b) = (self.flush_h2v(), self.flush_v2h());
            gst::warning!(CAT, "hold end {} ms: released {a} packets to the viewer, {b} to the host", h.len.as_millis());
        }
    }

    /// On a slow link (`cap_kbit`, `delay_ms`) what a hold kept back goes through that link,
    /// so it drains at the link's rate (a hold on a Wi-Fi upload near the stream's rate drains
    /// for seconds, 2026-12-07); otherwise at once.
    fn flush_h2v(&self) -> usize {
        let mut q = self.held_h2v.lock().unwrap();
        let n = q.len();
        let shaped = self.imp.cap_kbit > 0 || self.imp.delay_ms > 0;
        for b in q.drain(..) {
            // RTP and RTCP through the slow link, as on the way in; STUN and DTLS straight.
            if shaped && b.len() > 1 && (128..192).contains(&b[0]) {
                self.enqueue(&b);
            } else {
                self.to_viewer(&b);
            }
        }
        n
    }

    fn flush_v2h(&self) -> usize {
        let mut q = self.held_v2h.lock().unwrap();
        let n = q.len();
        let to = *self.host_addr.lock().unwrap();
        for b in q.drain(..) {
            if let Some(to) = to {
                let _ = self.host_side.send_to(&b, to);
            }
        }
        n
    }

    fn to_viewer(&self, b: &[u8]) {
        if let Some(to) = *self.viewer_addr.lock().unwrap() {
            let _ = self.viewer_side.send_to(b, to);
        }
    }

    /// Puts a packet on the slow link. `link_free` is when the link finishes sending what is
    /// already queued; the packet leaves after it, plus its own transmission time.
    fn enqueue(&self, b: &[u8]) {
        let mut link_free = self.link_free.lock().unwrap();
        let link_free = &mut *link_free;
        let now = Instant::now();
        let start = (*link_free).max(now);
        if start - now > MAX_QUEUE {
            self.overflow.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let tx = Duration::from_nanos((b.len() as u64 * 8 * 1_000_000).checked_div(self.imp.cap_kbit).unwrap_or(0));
        *link_free = start + tx;
        self.max_queue_us.fetch_max((start - now).as_micros() as u64, Ordering::Relaxed);
        let due = *link_free + Duration::from_millis(self.imp.delay_ms);
        self.queue.lock().unwrap().push_back((due, b.to_vec()));
        self.queued.notify_one();
    }

    fn deliver_queued(&self) {
        loop {
            let mut q = self.queue.lock().unwrap();
            while q.is_empty() {
                q = self.queued.wait(q).unwrap();
            }
            let due = q.front().unwrap().0;
            let now = Instant::now();
            if due > now {
                drop(q);
                std::thread::sleep(due - now);
                continue;
            }
            let (_, b) = q.pop_front().unwrap();
            drop(q);
            self.to_viewer(&b);
        }
    }

    fn pump_from_host(&self) {
        let mut buf = vec![0u8; 2048];
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        // Experiment knob: never drop the last packet of a frame (RTP marker bit).
        let spare_marker = std::env::var_os("STREAMER_DEBUG_LOSS_SPARE_MARKER").is_some();
        // Experiment knob: log every dropped packet (pt, seq, marker, rtp time) to a file.
        let mut log = std::env::var_os("STREAMER_DEBUG_LOSS_LOG").and_then(|p| std::fs::File::create(p).ok());
        let started = self.started;
        let shaped = self.imp.cap_kbit > 0 || self.imp.delay_ms > 0;
        let dark = blackout();
        let hs = holds();
        // Test only: STREAMER_DEBUG_NET_HOLD_DROP=PCT: this share of the RTP packets a hold keeps
        // back is dropped instead, as a modem's queue that is full drops what comes (a friend's
        // 250 ms holds came with 0.1-0.3% of the video lost, 2026-12-11).
        let hold_drop = std::env::var("STREAMER_DEBUG_NET_HOLD_DROP").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        // STREAMER_DEBUG_NET_HOLD_DROP_PT=N[,M]: only packets of these payload types (whose loss
        // does what).
        let drop_pts: Vec<u8> = std::env::var("STREAMER_DEBUG_NET_HOLD_DROP_PT").unwrap_or_default().split(',').filter_map(|p| p.trim().parse().ok()).collect();
        loop {
            let Ok(n) = self.host_side.recv(&mut buf) else { continue };
            if blacked_out(started, &dark) {
                continue;
            }
            if !hs.is_empty() {
                let mut q = self.held_h2v.lock().unwrap();
                if held_now(started, &hs, false) {
                    if hold_drop > 0.0 && is_rtp(&buf[..n]) && (drop_pts.is_empty() || drop_pts.contains(&(buf[1] & 0x7f))) {
                        rng ^= rng << 13;
                        rng ^= rng >> 7;
                        rng ^= rng << 17;
                        if ((rng % 100_000) as f64) < hold_drop * 1000.0 {
                            self.dropped.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                    q.push_back(buf[..n].to_vec());
                    continue;
                }
                // Behind the ones a hold kept back, never ahead of them.
                if !q.is_empty() {
                    drop(q);
                    self.flush_h2v();
                }
            }
            let marker = n > 1 && buf[1] & 0x80 != 0;
            if is_rtp(&buf[..n]) && !(spare_marker && marker) {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                if ((rng % 100_000) as f64) < self.imp.loss_pct * 1000.0 {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    if let (Some(f), true) = (log.as_mut(), n >= 12) {
                        use std::io::Write;
                        let seq = u16::from_be_bytes([buf[2], buf[3]]);
                        let ts = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
                        let _ = writeln!(
                            f,
                            "{:.3} pt={} seq={} marker={} ts={}",
                            started.elapsed().as_secs_f64(),
                            buf[1] & 0x7f,
                            seq,
                            marker as u8,
                            ts
                        );
                    }
                    continue;
                }
                self.forwarded.fetch_add(1, Ordering::Relaxed);
            }
            // STUN and DTLS go straight through, so connectivity checks and the handshake
            // are not starved; RTP and RTCP share the slow link like on a real network.
            if shaped && n > 1 && (128..192).contains(&buf[0]) {
                self.enqueue(&buf[..n]);
            } else {
                self.to_viewer(&buf[..n]);
            }
        }
    }

    fn pump_from_viewer(&self) {
        let mut buf = vec![0u8; 2048];
        let (started, dark, hs) = (self.started, blackout(), holds());
        loop {
            let Ok(n) = self.viewer_side.recv(&mut buf) else { continue };
            if blacked_out(started, &dark) {
                continue;
            }
            if hs.iter().any(|h| h.both) {
                let mut q = self.held_v2h.lock().unwrap();
                if held_now(started, &hs, true) {
                    q.push_back(buf[..n].to_vec());
                    continue;
                }
                if !q.is_empty() {
                    drop(q);
                    self.flush_v2h();
                }
            }
            if let Some(to) = *self.host_addr.lock().unwrap() {
                let _ = self.host_side.send_to(&buf[..n], to);
            }
        }
    }

    /// Splits an ICE candidate line into its fields, for the first IPv4 UDP candidate only.
    fn udp4(candidate: &str) -> Option<(Vec<String>, SocketAddr)> {
        let parts: Vec<String> = candidate.split(' ').map(str::to_string).collect();
        if parts.len() < 6 || !parts[2].eq_ignore_ascii_case("udp") || !parts[4].contains('.') {
            return None;
        }
        let addr = format!("{}:{}", parts[4], parts[5]).parse().ok()?;
        Some((parts, addr))
    }

    /// Our own candidate, before it goes to the host: the host must send to the relay.
    /// Returns None to withhold the candidate.
    pub fn rewrite_local(&self, candidate: &str) -> Option<String> {
        if candidate.is_empty() {
            return Some(String::new());
        }
        let (mut parts, addr) = Self::udp4(candidate)?;
        let mut slot = self.viewer_addr.lock().unwrap();
        if slot.is_some() {
            return None;
        }
        *slot = Some(addr);
        parts[5] = self.host_side.local_addr().unwrap().port().to_string();
        Some(parts.join(" "))
    }

    /// The host's candidate, before our webrtcbin sees it: we must send to the relay.
    pub fn rewrite_remote(&self, candidate: &str) -> Option<String> {
        if candidate.is_empty() {
            return Some(String::new());
        }
        let (mut parts, addr) = Self::udp4(candidate)?;
        let mut slot = self.host_addr.lock().unwrap();
        if slot.is_some() {
            return None;
        }
        *slot = Some(addr);
        parts[4] = local_ip_towards(addr.ip()).to_string();
        parts[5] = self.viewer_side.local_addr().unwrap().port().to_string();
        Some(parts.join(" "))
    }
}

/// The local address the OS would use to reach `remote`, where the relay is reachable.
fn local_ip_towards(remote: IpAddr) -> IpAddr {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect((remote, 9)).map(|_| s))
        .and_then(|s| s.local_addr())
        .map(|a| a.ip())
        .unwrap_or(remote)
}

/// Tests only: STREAMER_DEBUG_NET_BLACKOUT_ALL="START SECS[;...]": every connection of this
/// process (`webrtc`) sends and gets nothing (RTP, RTCP, STUN, DTLS) in those windows, counted
/// from the first connection made: a network that stops for all of them, as the test relay
/// does for the one connection only. Call it on each webrtcbin as it is made.
/// When (`crate::link::ms`, 0: never) `dark_all` last dropped a packet.
static DARK_LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Tests only: `dark_all` dropped a packet within `d` (it drops at the socket, before the
/// watchdog sees a packet leave; on a real network they leave and are lost on the way, so the
/// watchdog keeps out of it).
pub fn dark_within(d: Duration) -> bool {
    let last = DARK_LAST.load(std::sync::atomic::Ordering::Relaxed);
    last > 0 && crate::link::ms().saturating_sub(last) < d.as_millis() as u64
}

pub fn dark_all(webrtc: &gst::Element) {
    use gst::prelude::*;
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let Some(windows) = std::env::var("STREAMER_DEBUG_NET_BLACKOUT_ALL").ok().and_then(|v| {
        let w: Vec<(Duration, Duration)> = v
            .split(';')
            .filter_map(|w| {
                let mut it = w.split_whitespace().filter_map(|x| x.parse::<f64>().ok());
                let (a, b) = (it.next()?, it.next()?);
                Some((Duration::from_secs_f64(a), Duration::from_secs_f64(a + b)))
            })
            .collect();
        (!w.is_empty()).then_some(w)
    }) else {
        return;
    };
    let t0 = *T0.get_or_init(Instant::now);
    let windows = Arc::new(windows);
    let Some(bin) = webrtc.downcast_ref::<gst::Bin>() else { return };
    bin.connect_deep_element_added(move |_, _, e| {
        let pad = match e.factory().map(|f| f.name()) {
            Some(n) if n == "nicesink" => e.static_pad("sink"),
            Some(n) if n == "nicesrc" => e.static_pad("src"),
            _ => None,
        };
        let Some(pad) = pad else { return };
        let w = windows.clone();
        pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, _| {
            let t = t0.elapsed();
            if w.iter().any(|(a, b)| (*a..*b).contains(&t)) {
                DARK_LAST.store(crate::link::ms(), std::sync::atomic::Ordering::Relaxed);
                gst::PadProbeReturn::Drop
            } else {
                gst::PadProbeReturn::Ok
            }
        });
    });
}

/// Tests only: drops `pct` % of the RTP packets `webrtc` sends, at its socket (after RED and
/// encryption, as a lossy network would; RTCP, STUN and DTLS pass). For a connection without the
/// test relay (voice: STREAMER_DEBUG_VOICE_SEND_LOSS).
pub fn drop_sent(webrtc: &gst::Element, pct: f64) {
    drop_sent_of(webrtc, pct, None)
}

/// `drop_sent`, only for RTP of the payload types `only` (the voice's on the pair's one
/// connection, where the stream and the chat go too).
pub fn drop_sent_of(webrtc: &gst::Element, pct: f64, only: Option<&'static [u8]>) {
    use gst::prelude::*;
    let Some(bin) = webrtc.downcast_ref::<gst::Bin>() else { return };
    bin.connect_deep_element_added(move |_, _, e| {
        if !e.factory().is_some_and(|f| f.name() == "nicesink") {
            return;
        }
        let Some(pad) = e.static_pad("sink") else { return };
        let rng = std::sync::atomic::AtomicU64::new(0x9e37_79b9_7f4a_7c15);
        // (sent, dropped), logged every 10 s.
        let count = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
        let (c, weak) = (count.clone(), e.downgrade());
        let _ = std::thread::Builder::new().name("test-drop".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_secs(10));
            if weak.upgrade().is_none() {
                return;
            }
            eprintln!("test: dropped {} of {} RTP packets sent", c.1.load(Ordering::Relaxed), c.0.load(Ordering::Relaxed));
        });
        let drop_one = move |b: &gst::BufferRef| -> bool {
            let Ok(m) = b.map_readable() else { return false };
            if !is_rtp(&m) || only.is_some_and(|o| !o.contains(&(m[1] & 0x7f))) {
                return false;
            }
            let mut x = rng.load(Ordering::Relaxed);
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            rng.store(x, Ordering::Relaxed);
            count.0.fetch_add(1, Ordering::Relaxed);
            let drop = ((x % 100_000) as f64) < pct * 1000.0;
            count.1.fetch_add(u64::from(drop), Ordering::Relaxed);
            drop
        };
        pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, info| {
            match &mut info.data {
                Some(gst::PadProbeData::Buffer(b)) if drop_one(b) => gst::PadProbeReturn::Drop,
                Some(gst::PadProbeData::BufferList(l)) => {
                    let keep: Vec<gst::Buffer> = l.iter_owned().filter(|b| !drop_one(b)).collect();
                    let mut nl = gst::BufferList::new_sized(keep.len());
                    {
                        let nl = nl.get_mut().unwrap();
                        for b in keep {
                            nl.add(b);
                        }
                    }
                    *l = nl;
                    gst::PadProbeReturn::Ok
                }
                _ => gst::PadProbeReturn::Ok,
            }
        });
    });
}
