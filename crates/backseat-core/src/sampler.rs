//! Once a second: frame rates, latency and upload for the UI. Counters are read here only,
//! so the UI never takes a series that another reader also drains.

use media::marker::Marker;
use media::session::Session;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, Serialize)]
pub struct WatchStats {
    pub streamer: u64,
    /// Frames decoded per second.
    pub received_fps: f64,
    /// Frames presented per second; below `received_fps` means the window is throttled.
    pub shown_fps: f64,
    /// Decoded frames not shown, per second, by why (for the log, not the API): replaced by a
    /// newer one before the video loop took it (the loop was late: slow Presents, a frame-rate
    /// limit on the window), the swapchain's queue full (the compositor or the driver had not
    /// taken the frames before), the GPU still drawing (busy with something else).
    #[serde(skip)]
    pub drop_late: f64,
    #[serde(skip)]
    pub drop_queue: f64,
    #[serde(skip)]
    pub drop_busy: f64,
    pub latency_ms: f64,
    pub window_closed: bool,
    /// What we asked for ("720p30 2000"), None for the streamer's own quality.
    pub quality: Option<String>,
    pub fullscreen: bool,
    pub topmost: bool,
    /// Time between decoded frames in the last second, ms.
    pub gap_p99_ms: f64,
    pub gap_max_ms: f64,
    /// Video received, Mbit/s.
    pub mbit: f64,
    /// Video packets lost in the last second, percent.
    pub loss_pct: f64,
    /// The quickest round trip of the clock ping over the last ~10 s (over the pair's own link,
    /// where it is up; else through the signaling server), ms; 0 before the first.
    pub ping_ms: f64,
    pub overlay: bool,
    /// The small badge in the video's corner (F3); the overlay is the detailed stats.
    pub badge: bool,
    /// Shown inside the main window (else popped out into its own).
    pub embedded: bool,
    /// The video window exists and is out on its own. False before the window is made
    /// (then `embedded` is false too, but nothing is popped out yet).
    pub popped: bool,
    pub muted: bool,
    /// "AV1 · GPU", "AV1 · CPU (dav1d)", "H265 · GPU"; empty before video arrives.
    pub codec: String,
    /// The connection with the streamer: "connecting", "punching" (through the NAT),
    /// "punched" (up through a punched hole) or "direct".
    pub link: &'static str,
}

/// A connection's state as the UI and the local API name it.
pub fn link_name(l: media::viewer::Link) -> &'static str {
    use media::viewer::Link;
    match l {
        Link::Connecting => "connecting",
        Link::Punching => "punching",
        Link::Punched => "punched",
        Link::Direct => "direct",
        Link::Failed => "failed",
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ViewerRow {
    pub id: u64,
    pub name: String,
    pub quality: String,
    pub rtt_ms: f64,
    pub loss_pct: f64,
    pub catchups: u64,
    /// Short codes the UI translates: "loss:4.7", "queue:1748".
    pub problems: Vec<String>,
    /// The connection with this viewer (as `WatchStats::link`).
    pub link: &'static str,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LayerRow {
    pub quality: String,
    pub viewers: usize,
    pub fps: f64,
    pub mbit: f64,
    pub parked: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LiveStats {
    pub ceiling: String,
    pub encoder: String,
    pub viewers: Vec<ViewerRow>,
    pub layers: Vec<LayerRow>,
    /// Measured: what is actually sent to all viewers, video and audio, per second.
    pub upload_mbit: f64,
    /// The bitrate of the host's own layer: what one more viewer at full quality adds.
    pub ceiling_mbit: f64,
    pub since_secs: u64,
}

#[derive(Default)]
struct Inner {
    session: Option<Weak<Session>>,
    watches: Vec<WatchStats>,
    live: Option<LiveStats>,
    live_since: Option<Instant>,
    /// Per watch: frames decoded and presented at the last sample.
    last: HashMap<u64, (u64, u64, Instant)>,
    /// Per watch: frames taken by the video loop, dropped with the queue full, dropped while
    /// the GPU was drawing, at the last sample.
    drops: HashMap<u64, (u64, u64, u64)>,
    /// Per watch: video bytes, packets received and lost at the last sample.
    net: HashMap<u64, media::viewer::NetCounters>,
    /// Per watch: the last latency measured and the seconds since with no frame shown.
    latency: HashMap<u64, (f64, u32)>,
    /// Per viewer of our stream: bytes sent at the last sample.
    sent: HashMap<u64, (u64, Instant)>,
    marker: Marker,
    /// For the log, once a minute: each viewer's round trip (lowest, highest) and our upload
    /// (highest), since `minute`. A round trip far above its lowest while the upload is high
    /// is our upload's queue filling (a router's buffer), which delays voice too.
    rtt: HashMap<u64, (f64, f64)>,
    upload_max: f64,
    minute: Option<Instant>,
}

#[derive(Default)]
pub struct Sampler(Arc<Mutex<Inner>>);

impl Sampler {
    pub fn attach(&self, s: Arc<Session>) {
        let mut i = self.0.lock().unwrap();
        *i = Inner { session: Some(Arc::downgrade(&s)), ..Default::default() };
    }

    /// The last sample, with the window's own state (stats, badge, fullscreen, popped out,
    /// sound) read now: a button reflects a click at once, not up to a second later.
    pub fn watches(&self) -> Vec<WatchStats> {
        let (mut watches, session) = {
            let i = self.0.lock().unwrap();
            (i.watches.clone(), i.session.as_ref().and_then(|w| w.upgrade()))
        };
        if let Some(s) = session {
            for w in s.watching() {
                let Some(x) = watches.iter_mut().find(|x| x.streamer == w.streamer) else { continue };
                if let Some(win) = &w.viewer.window {
                    let st = win.state();
                    x.overlay = st.overlay;
                    x.badge = st.badge;
                    x.fullscreen = st.fullscreen;
                    x.topmost = st.topmost;
                    x.embedded = st.embedded;
                    x.popped = !st.embedded;
                }
                x.muted = w.viewer.muted();
            }
        }
        watches
    }

    pub fn live(&self) -> Option<LiveStats> {
        self.0.lock().unwrap().live.clone()
    }

    pub fn start(&self) {
        let inner = self.0.clone();
        std::thread::Builder::new()
            .name("sampler".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                sample(&inner);
            })
            .expect("sampler thread");
    }
}

/// The video window's diagnostic overlay, in English like other technical readouts.
fn overlay_text(w: &WatchStats) -> String {
    let quality = w.quality.as_deref().unwrap_or("streamer's quality");
    let codec = if w.codec.is_empty() { String::new() } else { format!(" · {}", w.codec) };
    format!(
        "{quality}{codec}\n{:.0} fps shown / {:.0} received\n{:.1} Mbit/s   loss {:.1}%\nlatency {:.0} ms   ping {:.0} ms\nframe gap p99 {:.1} ms   Shift+F3 hides",
        w.shown_fps, w.received_fps, w.mbit, w.loss_pct, w.latency_ms, w.ping_ms, w.gap_p99_ms
    )
}

/// The badge's line, "1080p60 · 12.4 Mbit/s · AV1", and whether all is well (the dot).
/// Modes are 30 or 60 fps: within a few frames of one (58 of 60 is normal) the mode is named;
/// further off, the frames shown are ("1080p · 48 fps") and the dot turns amber, as it does
/// at 2% packets lost or more. Empty before the first frame.
fn badge_line(size: Option<(u32, u32)>, w: &WatchStats, codec: &str) -> (String, bool) {
    let Some((_, h)) = size else { return (String::new(), true) };
    if w.received_fps <= 0.0 {
        return (String::new(), true);
    }
    let sep = media::present::badge_separator();
    let fps = w.shown_fps;
    let mode = if (fps - 60.0).abs() <= 4.0 {
        Some(60)
    } else if (fps - 30.0).abs() <= 3.0 {
        Some(30)
    } else {
        None
    };
    let lang = UI_LANG.lock().unwrap().clone();
    let unit = match lang.as_str() {
        "uk" => "Мбіт/с",
        "ru" => "Мбит/с",
        _ => "Mbit/s",
    };
    let quality = match mode {
        Some(m) => format!("{h}p{m}"),
        None => format!("{h}p{sep}{fps:.0} fps"),
    };
    let mut text = format!("{quality}{sep}{:.1} {unit}", w.mbit);
    if !codec.is_empty() {
        text.push_str(sep);
        text.push_str(codec);
    }
    (text, mode.is_some() && w.loss_pct < 2.0)
}

/// The UI language ("en", "uk", "ru"), set by the webview; for text drawn natively.
pub static UI_LANG: Mutex<String> = Mutex::new(String::new());

/// The video window's line before the first frame.
/// What went wrong before the first frame.
#[derive(Clone, Copy)]
enum Pending {
    Connecting,
    /// The streamer never sent its offer.
    NoAnswer,
    /// Offer and answer went through, the direct connection did not.
    Network,
    /// The direct connection failed; a hole in the NAT is being punched.
    Punching,
}

fn window_status(name: &str, p: Pending) -> String {
    let lang = UI_LANG.lock().unwrap().clone();
    match (lang.as_str(), p) {
        ("uk", Pending::Connecting) => format!("З'єднання з {name}…"),
        ("uk", Pending::Punching) => format!("Прямого з'єднання з {name} немає: пробиваю NAT…"),
        ("ru", Pending::Punching) => format!("Прямого соединения с {name} нет: пробиваю NAT…"),
        (_, Pending::Punching) => format!("No direct connection to {name}: punching through the NAT…"),
        ("uk", Pending::NoAnswer) => format!("{name} не відповів на запит. Спробуйте ще раз; якщо не допоможе, хай {name} перезапустить стрім."),
        ("uk", Pending::Network) => format!("Немає прямого з'єднання з {name}. Мережа однієї зі сторін його блокує; допомогти може сервер TURN."),
        ("ru", Pending::Connecting) => format!("Соединение с {name}…"),
        ("ru", Pending::NoAnswer) => format!("{name} не ответил на запрос. Попробуйте ещё раз; если не поможет, пусть {name} перезапустит стрим."),
        ("ru", Pending::Network) => format!("Нет прямого соединения с {name}. Сеть одной из сторон его блокирует; помочь может сервер TURN."),
        (_, Pending::Connecting) => format!("Connecting to {name}…"),
        (_, Pending::NoAnswer) => format!("{name} did not answer. Try again; if that does not help, {name} should restart the stream."),
        (_, Pending::Network) => format!("No direct connection to {name}. A network on one side blocks it; a TURN server can help."),
    }
}

fn sample(inner: &Mutex<Inner>) {
    let session = inner.lock().unwrap().session.as_ref().and_then(|w| w.upgrade());
    let Some(s) = session else { return };
    let now = Instant::now();

    let mut watches = Vec::new();
    let mut seen = Vec::new();
    for w in s.watching() {
        let frames = w.viewer.stats.frames.load(Ordering::Relaxed);
        let report = w.viewer.render_report();
        let shown = report.as_ref().map(|r| r.presented).unwrap_or(0);
        let drops = report.as_ref().map(|r| (r.pulled, r.skipped.saturating_sub(r.still_drawing), r.still_drawing)).unwrap_or_default();
        let lat = w.viewer.stats.video_latency.take();
        let gaps = w.viewer.stats.frame_interval.take();
        let net = w.viewer.net();
        let mut i = inner.lock().unwrap();
        let (f0, p0, t0) = i.last.get(&w.streamer).copied().unwrap_or((frames, shown, now));
        let dt = now.duration_since(t0).as_secs_f64().max(0.001);
        i.last.insert(w.streamer, (frames, shown, now));
        let d0 = i.drops.insert(w.streamer, drops).unwrap_or(drops);
        let pulled = drops.0.saturating_sub(d0.0);
        let (mbit, loss_pct) = match (net, i.net.get(&w.streamer)) {
            (Some(n), Some(n0)) => n.rate(n0, dt),
            _ => (0.0, 0.0),
        };
        if let Some(n) = net {
            i.net.insert(w.streamer, n);
        }
        seen.push(w.streamer);
        // A second or two with no frame shown keeps the last value; longer, 0 (the picture stands).
        let (latency_ms, empty) = match (lat.is_empty(), i.latency.get(&w.streamer).copied()) {
            (false, _) => (lat.ms(0.5), 0),
            (true, Some((v, n))) if n < 3 => (v, n + 1),
            (true, _) => (0.0, 3),
        };
        i.latency.insert(w.streamer, (latency_ms, empty));
        let st = w.viewer.window.as_ref().map(|x| x.state()).unwrap_or_default();
        watches.push(WatchStats {
            mbit,
            loss_pct,
            ping_ms: w.clock.best_rtt_ns().map(|n| n as f64 / 1e6).unwrap_or(0.0),
            overlay: st.overlay,
            badge: st.badge,
            embedded: st.embedded,
            popped: w.viewer.window.is_some() && !st.embedded,
            muted: w.viewer.muted(),
            link: link_name(w.viewer.link()),
            codec: w
                .viewer
                .video_codec
                .lock()
                .unwrap()
                .as_ref()
                .map(|(c, dec)| if dec == "dav1ddec" { format!("{c} · CPU (dav1d)") } else { format!("{c} · GPU") })
                .unwrap_or_default(),
            streamer: w.streamer,
            received_fps: (frames - f0) as f64 / dt,
            shown_fps: (shown.saturating_sub(p0)) as f64 / dt,
            drop_late: (frames - f0).saturating_sub(pulled) as f64 / dt,
            drop_queue: drops.1.saturating_sub(d0.1) as f64 / dt,
            drop_busy: drops.2.saturating_sub(d0.2) as f64 / dt,
            latency_ms,
            window_closed: w.viewer.window_closed(),
            quality: w.quality.lock().unwrap().clone(),
            fullscreen: w.viewer.window.as_ref().map(|x| x.state().fullscreen).unwrap_or(false),
            topmost: w.viewer.window.as_ref().map(|x| x.state().topmost).unwrap_or(false),
            gap_p99_ms: if gaps.is_empty() { 0.0 } else { gaps.ms(0.99) },
            gap_max_ms: if gaps.is_empty() { 0.0 } else { gaps.ms(1.0) },
        });
    }
    {
        let mut i = inner.lock().unwrap();
        i.last.retain(|k, _| seen.contains(k));
        i.drops.retain(|k, _| seen.contains(k));
        i.net.retain(|k, _| seen.contains(k));
        i.latency.retain(|k, _| seen.contains(k));
    }
    let names: HashMap<u64, String> = s.peers().into_iter().map(|p| (p.id, p.name)).collect();
    for w in s.watching() {
        if let Some(win) = &w.viewer.window {
            if w.viewer.stats.frames.load(Ordering::Relaxed) == 0 {
                let name = names.get(&w.streamer).cloned().unwrap_or_default();
                let p = match (w.viewer.ice_failed.load(Ordering::Relaxed), w.viewer.offered.load(Ordering::Relaxed)) {
                    (false, _) if w.viewer.punching.load(Ordering::Relaxed) => Pending::Punching,
                    (false, _) => Pending::Connecting,
                    (true, false) => Pending::NoAnswer,
                    (true, true) => Pending::Network,
                };
                win.set_status(&window_status(&name, p));
            } else {
                win.set_status("");
            }
        }
        let Some(st) = watches.iter().find(|x| x.streamer == w.streamer) else { continue };
        if let (Some(win), true) = (&w.viewer.window, st.overlay) {
            win.set_overlay_text(&overlay_text(st));
        }
        if let (Some(win), true) = (&w.viewer.window, st.badge) {
            let codec = w.viewer.video_codec.lock().unwrap().as_ref().map(|(c, _)| c.clone()).unwrap_or_default();
            let size = *w.viewer.stats.video_size.lock().unwrap();
            let (text, ok) = badge_line(size, st, &codec);
            win.set_badge_info(&text, ok);
        }
    }
    // A video window that shows fewer frames than come (or none: a black window, 2026-11-24):
    // in the log at most every 60 s per stream while it lasts, and once when it has shown
    // them all again for 5 s in a row. Per stream: (last line, good seconds in a row, told).
    {
        static TOLD: std::sync::Mutex<Option<HashMap<String, (std::time::Instant, u32, bool)>>> = std::sync::Mutex::new(None);
        let mut told = TOLD.lock().unwrap();
        let told = told.get_or_insert_with(HashMap::new);
        told.retain(|k, _| watches.iter().any(|w| w.streamer.to_string() == *k));
        for w in &watches {
            let key = w.streamer.to_string();
            let short = w.received_fps > 20.0 && w.shown_fps < w.received_fps * 0.8;
            match (told.get_mut(&key), short) {
                (None, true) => {
                    told.insert(key, (std::time::Instant::now(), 0, true));
                }
                (Some(e), true) => {
                    e.1 = 0;
                    // Short again soon after a line: its recovery is still told.
                    e.2 = true;
                    if e.0.elapsed() < std::time::Duration::from_secs(60) {
                        continue;
                    }
                    *e = (std::time::Instant::now(), 0, true);
                }
                (Some(e), false) => {
                    e.1 += 1;
                    if e.1 == 5 && e.2 {
                        e.2 = false;
                        eprintln!("video: the window of {} shows {:.0} of {:.0} fps again", w.streamer, w.shown_fps, w.received_fps);
                    }
                    continue;
                }
                (None, false) => continue,
            }
            eprintln!(
                "video: the window of {} shows {:.0} of {:.0} fps received (fullscreen {}, topmost {}, frame gap max {:.0} ms; not shown per s: late {:.0}, queue full {:.0}, GPU busy {:.0})",
                w.streamer, w.shown_fps, w.received_fps, w.fullscreen, w.topmost, w.gap_max_ms, w.drop_late, w.drop_queue, w.drop_busy
            );
        }
    }
    if std::env::var_os("STREAMER_APP_DEBUG_STATS").is_some() {
        for w in &watches {
            eprintln!(
                "stats: watch {} received {:.1} shown {:.1} fps, gap p99 {:.1} max {:.1} ms, fullscreen {} topmost {}, not shown late {:.1} queue {:.1} busy {:.1}",
                w.streamer, w.received_fps, w.shown_fps, w.gap_p99_ms, w.gap_max_ms, w.fullscreen, w.topmost, w.drop_late, w.drop_queue, w.drop_busy
            );
        }
    }

    let live = s.host().map(|h| {
        let names: HashMap<u64, String> = s.peers().into_iter().map(|p| (p.id, p.name)).collect();
        let dt = 1.0;
        let layers: Vec<LayerRow> = h
            .layers()
            .into_iter()
            .map(|l| {
                let st = &l.stats;
                LayerRow {
                    quality: l.quality.to_string(),
                    viewers: l.viewers,
                    fps: st.frames.swap(0, Ordering::Relaxed) as f64 / dt,
                    mbit: st.bytes.swap(0, Ordering::Relaxed) as f64 * 8.0 / dt / 1e6,
                    parked: l.parked,
                }
            })
            .collect();
        let rate: HashMap<String, f64> = layers.iter().map(|l| (l.quality.clone(), l.mbit)).collect();
        let layer_of: HashMap<u64, String> = h.viewer_layers().into_iter().map(|(id, q)| (id, q.to_string())).collect();
        let mut i = inner.lock().unwrap();
        let links = h.viewer_links();
        let viewers: Vec<ViewerRow> = h
            .viewer_quality()
            .iter()
            .map(|q| ViewerRow {
                link: links.iter().find(|(id, _)| *id == q.id).map(|(_, l)| link_name(*l)).unwrap_or("connecting"),
                id: q.id,
                name: names.get(&q.id).cloned().unwrap_or_else(|| format!("#{}", q.id)),
                quality: layer_of.get(&q.id).cloned().unwrap_or_default(),
                rtt_ms: q.rtt_ms,
                loss_pct: q.fraction_lost * 100.0,
                catchups: q.catchups,
                problems: i
                    .marker
                    .assess(q)
                    .iter()
                    .map(|p| match p {
                        media::marker::Problem::Loss { pct } => format!("loss:{pct:.1}"),
                        media::marker::Problem::Queue { ms } => format!("queue:{ms:.0}"),
                    })
                    .collect(),
            })
            .collect();
        // STREAMER_DEBUG_UPLOAD_PER_LAYER counts each layer once however many watch it: the
        // spoiled variant for the upload gate.
        let upload_mbit = if std::env::var_os("STREAMER_DEBUG_UPLOAD_PER_LAYER").is_some() {
            rate.values().sum()
        } else {
            let qs = h.viewer_quality();
            let mut total = 0.0;
            for q in &qs {
                let (b0, t0) = i.sent.get(&q.id).copied().unwrap_or((q.bytes_sent, now));
                let dt = now.duration_since(t0).as_secs_f64();
                if dt > 0.0 && q.bytes_sent >= b0 {
                    total += (q.bytes_sent - b0) as f64 * 8.0 / dt / 1e6;
                }
                i.sent.insert(q.id, (q.bytes_sent, now));
            }
            i.sent.retain(|k, _| qs.iter().any(|q| q.id == *k));
            total
        };
        for v in &viewers {
            if v.rtt_ms > 0.0 {
                let e = i.rtt.entry(v.id).or_insert((f64::MAX, 0.0));
                e.0 = e.0.min(v.rtt_ms);
                e.1 = e.1.max(v.rtt_ms);
            }
        }
        i.upload_max = i.upload_max.max(upload_mbit);
        let minute = *i.minute.get_or_insert(now);
        if now.duration_since(minute) >= Duration::from_secs(60) {
            let names: HashMap<u64, String> = viewers.iter().map(|v| (v.id, v.name.clone())).collect();
            let mut rows: Vec<_> = i.rtt.drain().collect();
            rows.sort_by_key(|(id, _)| *id);
            for (id, (lo, hi)) in rows {
                eprintln!("diag rtt viewer {id} ({}): last minute {lo:.0}..{hi:.0} ms; our upload up to {:.1} Mbit/s", names.get(&id).map(String::as_str).unwrap_or("?"), i.upload_max);
            }
            i.upload_max = 0.0;
            i.minute = Some(now);
        }
        let since = *i.live_since.get_or_insert(now);
        h.housekeeping();
        if std::env::var_os("STREAMER_APP_DEBUG_STATS").is_some() {
            eprintln!(
                "stats: live encoder {} viewers {} upload {:.2} Mbit/s layers {}",
                h.encoder,
                viewers.len(),
                upload_mbit,
                layers.iter().map(|l| format!("{}={:.2}x{}", l.quality, l.mbit, l.viewers)).collect::<Vec<_>>().join(", ")
            );
        }
        LiveStats {
            ceiling_mbit: h.ceiling().kbit as f64 / 1000.0,
            ceiling: h.ceiling().to_string(),
            encoder: h.encoder.clone(),
            viewers,
            layers,
            upload_mbit,
            since_secs: now.duration_since(since).as_secs(),
        }
    });
    let mut i = inner.lock().unwrap();
    if live.is_none() {
        i.live_since = None;
        i.minute = None;
        i.rtt.clear();
        i.upload_max = 0.0;
    }
    i.watches = watches;
    i.live = live;
}
