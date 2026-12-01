//! The chat link: a WebRTC connection with only data channels to each other member of a room,
//! its own (not the one that carries voice or a stream, so chat never waits behind them):
//! "chat" for text and control, "files" for file data. The lower id offers. Kept up while
//! both are in the room: a link that stops hearing the other side (a keepalive every 2 s) or
//! never comes up is made again; one that never came up first punches a hole (`crate::punch`,
//! slot "chat") when the NATs need it.
//!
//! Its messages go through the session as "t/<kind>": "hi" (I have chat; "join": I made my
//! link with you anew, make yours anew too; "again": mine with you broke, the offering side
//! makes it anew), "bye" (I left), "offer", "answer", "ice". Older versions drop them.

use crate::config::IceConfig;
use crate::punch::{Pinned, Puncher};
use crate::signal::Outbox;
use gst::prelude::*;
use gst_webrtc::{WebRTCDataChannel, WebRTCDataChannelState, WebRTCSDPType, WebRTCSessionDescription};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

pub type PeerId = u64;

/// A keepalive goes out on an open link that sent nothing for this long.
const KEEPALIVE: Duration = Duration::from_secs(2);
/// An open link that heard nothing for this long is taken as broken.
const DEAD_AFTER: Duration = Duration::from_secs(6);
/// A link is not made again sooner than this after it was made (two "again"s crossing).
const AGAIN_AFTER: Duration = Duration::from_secs(3);
/// A link whose chat channel is not open by then failed.
const OPEN_WITHIN: Duration = Duration::from_secs(20);
/// What a keepalive is, on the chat channel (application messages never take this form).
const KA: &str = "ka";

/// How a link with a member stands, for the UI and the gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Connecting,
    Punching,
    /// Its chat channel is open and the other side was heard lately.
    Open,
}

struct Link {
    pipeline: gst::Pipeline,
    webrtc: gst::Element,
    offerer: bool,
    hole: Option<Pinned>,
    made: Instant,
    chat: Arc<Mutex<Option<WebRTCDataChannel>>>,
    files: Arc<Mutex<Option<WebRTCDataChannel>>>,
    heard: Arc<Mutex<Instant>>,
    sent: Arc<Mutex<Instant>>,
    /// Its failure is being handled (once per link).
    handled: Arc<AtomicBool>,
    /// The chat channel opened at least once.
    was_open: Arc<AtomicBool>,
}

impl Link {
    fn chat_open(&self) -> bool {
        self.chat.lock().unwrap().as_ref().is_some_and(|c| c.ready_state() == WebRTCDataChannelState::Open)
    }

    fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }

    /// Lets go of its data channels: a channel's own "on-open" handler holds the hooks that
    /// hold the channel, so a closed link's channels (and their transport) were never freed
    /// (review 2026-12-01).
    fn forget(&self) {
        self.chat.lock().unwrap().take();
        self.files.lock().unwrap().take();
    }
}

/// Chat holes punched in this process (all rooms), with when: punching is costly for the
/// routers on the way (256 sockets on one side, up to 3000 probes from the other), and every
/// room shared with a person has a chat link of its own. A link that broke on a lossy network
/// punched again each time, once per room (2026-12-01). At most one chat punch a minute here;
/// the voice and the stream punch as before. STREAMER_DEBUG_CHAT_PUNCH_ANY: no such limit
/// (the spoiled variant).
static CHAT_PUNCHED: Mutex<Option<Instant>> = Mutex::new(None);
const CHAT_PUNCH_EVERY: Duration = Duration::from_secs(60);

/// How long to wait before the next chat punch (zero: now, and it is taken).
fn chat_punch_wait(now: Instant, last: &mut Option<Instant>, every: Duration) -> Duration {
    match *last {
        Some(t) if now.duration_since(t) < every => every - now.duration_since(t),
        _ => {
            *last = Some(now);
            Duration::ZERO
        }
    }
}

/// The wait before making a link anew after `tries` links in a row did not open: none for the
/// first, then 15 s doubling up to 5 minutes (a link that cannot open was made anew every 20 s
/// for good, a new connection each time).
fn retry_wait(tries: u32) -> Duration {
    if tries <= 1 {
        return Duration::ZERO;
    }
    Duration::from_secs((15u64 << (tries - 2).min(5)).min(300))
}

type OnText = Arc<dyn Fn(PeerId, String) + Send + Sync>;
/// A link opened (true: its chat channel) or closed (false).
type OnLink = Arc<dyn Fn(PeerId, bool) + Send + Sync>;
/// Binary data on a link's files channel.
type OnData = Arc<dyn Fn(PeerId, Vec<u8>) + Send + Sync>;
/// A data channel message's most bytes (128 KB and more are dropped without a word: zond
/// 2026-11-28).
pub const MAX_DATA: usize = 64 * 1024;

pub struct ChatLinks {
    me: PeerId,
    ice: IceConfig,
    /// The outbox to a member ("t/" is added by it).
    out: Box<dyn Fn(PeerId) -> Arc<dyn Outbox> + Send + Sync>,
    puncher: Arc<Puncher>,
    links: Mutex<HashMap<PeerId, Link>>,
    /// Holes punched for a member's next link, with when.
    pinned: Mutex<HashMap<PeerId, (Pinned, Instant)>>,
    on_text: Arc<Mutex<Option<OnText>>>,
    on_link: Arc<Mutex<Option<OnLink>>>,
    on_data: Arc<Mutex<Option<OnData>>>,
    stopped: AtomicBool,
    me_weak: std::sync::OnceLock<Weak<ChatLinks>>,
    /// Links with a member in a row that did not open (reset when one was up): `retry_wait`.
    tries: Mutex<HashMap<PeerId, u32>>,
}

/// Tests only: STREAMER_DEBUG_CHAT_KILL_AT=<s>: that many seconds after the links started,
/// every link of ours stops dead without a word (a network change under open links): the
/// other sides must notice and the links come back.
fn kill_at() -> Option<Duration> {
    static K: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    *K.get_or_init(|| std::env::var("STREAMER_DEBUG_CHAT_KILL_AT").ok().and_then(|v| v.parse::<f64>().ok()).map(Duration::from_secs_f64))
}

fn epoch() -> Instant {
    static E: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *E.get_or_init(Instant::now)
}

/// Tests only: STREAMER_DEBUG_CHAT_NO_RECONNECT: a broken link is not made again (the
/// spoiled variant for the gate).
fn no_reconnect() -> bool {
    std::env::var_os("STREAMER_DEBUG_CHAT_NO_RECONNECT").is_some()
}

impl ChatLinks {
    pub fn new(me: PeerId, ice: IceConfig, puncher: Arc<Puncher>, out: impl Fn(PeerId) -> Arc<dyn Outbox> + Send + Sync + 'static) -> Arc<Self> {
        let _ = epoch();
        let c = Arc::new(Self { me, ice, out: Box::new(out), puncher, links: Mutex::default(), pinned: Mutex::default(), on_text: Arc::default(), on_link: Arc::default(), on_data: Arc::default(), stopped: AtomicBool::new(false), me_weak: Default::default(), tries: Mutex::default() });
        let _ = c.me_weak.set(Arc::downgrade(&c));
        // The other side started punching for our link (its failure came first): join in.
        let weak = Arc::downgrade(&c);
        c.puncher.on_info("chat", move |id, _| {
            let Some(c) = weak.upgrade() else { return };
            let found = c.links.lock().unwrap().get(&id).filter(|l| !l.was_open.load(Ordering::SeqCst)).map(|l| l.webrtc.clone());
            if let Some(w) = found {
                eprintln!("chat: {id} started punching; joining in");
                c.failed(id, w, false);
            }
        });
        let weak = Arc::downgrade(&c);
        std::thread::Builder::new()
            .name("chat-keepalive".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_millis(500));
                let Some(c) = weak.upgrade() else { return };
                if c.stopped.load(Ordering::SeqCst) {
                    return;
                }
                c.tick();
            })
            .ok();
        c
    }

    /// Application text from members (not keepalives).
    pub fn on_text(&self, f: impl Fn(PeerId, String) + Send + Sync + 'static) {
        *self.on_text.lock().unwrap() = Some(Arc::new(f));
    }

    /// Binary data from members' files channels.
    pub fn on_data(&self, f: impl Fn(PeerId, Vec<u8>) + Send + Sync + 'static) {
        *self.on_data.lock().unwrap() = Some(Arc::new(f));
    }

    fn files_channel(&self, id: PeerId) -> Option<WebRTCDataChannel> {
        let links = self.links.lock().unwrap();
        let l = links.get(&id)?;
        let ch = l.files.lock().unwrap().clone()?;
        (ch.ready_state() == WebRTCDataChannelState::Open).then_some(ch)
    }

    /// Sends `data` (at most `MAX_DATA` bytes) on the files channel with `id`; false when it is
    /// not open.
    pub fn send_data(&self, id: PeerId, data: Vec<u8>) -> bool {
        if data.len() > MAX_DATA {
            return false;
        }
        let Some(ch) = self.files_channel(id) else { return false };
        ch.emit_by_name::<()>("send-data", &[&Some(gst::glib::Bytes::from_owned(data))]);
        true
    }

    /// How many bytes wait to go out on the files channel with `id`; None when it is not open.
    pub fn buffered(&self, id: PeerId) -> Option<u64> {
        self.files_channel(id).map(|ch| ch.property::<u64>("buffered-amount"))
    }

    /// Links opening (their chat channel) and closing.
    pub fn on_link(&self, f: impl Fn(PeerId, bool) + Send + Sync + 'static) {
        *self.on_link.lock().unwrap() = Some(Arc::new(f));
    }

    fn closed(&self, id: PeerId, l: &Link) {
        if l.was_open.load(Ordering::SeqCst) {
            if let Some(f) = self.on_link.lock().unwrap().clone() {
                f(id, false);
            }
        }
    }

    fn out(&self, id: PeerId) -> Arc<dyn Outbox> {
        (self.out)(id)
    }

    /// Tells `id` we have chat (they connect with us; see the module's comment).
    pub fn hello(&self, id: PeerId) {
        if id != self.me && !self.stopped.load(Ordering::SeqCst) {
            self.out(id).send("hi", "");
        }
    }

    /// Each member's link, as it stands.
    pub fn states(&self) -> Vec<(PeerId, LinkState)> {
        let links = self.links.lock().unwrap();
        let mut v: Vec<_> = links
            .iter()
            .map(|(id, l)| {
                let s = if l.chat_open() && l.heard.lock().unwrap().elapsed() < DEAD_AFTER {
                    LinkState::Open
                } else if self.puncher.probing(*id, "chat") {
                    LinkState::Punching
                } else {
                    LinkState::Connecting
                };
                (*id, s)
            })
            .collect();
        v.sort_by_key(|(id, _)| *id);
        v
    }

    /// Sends `text` on the link with `id`; false when it is not open.
    pub fn send_text(&self, id: PeerId, text: &str) -> bool {
        if text == KA {
            return false;
        }
        let links = self.links.lock().unwrap();
        let Some(l) = links.get(&id) else { return false };
        let Some(ch) = l.chat.lock().unwrap().clone().filter(|c| c.ready_state() == WebRTCDataChannelState::Open) else { return false };
        *l.sent.lock().unwrap() = Instant::now();
        drop(links);
        ch.emit_by_name::<()>("send-string", &[&Some(text)]);
        true
    }

    /// Keepalives out; links that went quiet are taken as broken.
    fn tick(&self) {
        static KILLED: AtomicBool = AtomicBool::new(false);
        if kill_at().is_some_and(|k| epoch().elapsed() >= k) && !KILLED.swap(true, Ordering::SeqCst) {
            eprintln!("chat: (test) every link stops dead now");
            for l in self.links.lock().unwrap().values() {
                l.stop();
            }
        }
        let mut dead = vec![];
        let mut up = vec![];
        {
            let links = self.links.lock().unwrap();
            for (id, l) in links.iter() {
                if !l.chat_open() {
                    // Open once and its channel closed since (an abort from the other side, ICE
                    // gone) with no "bye" or "again": nothing else remakes it (review 2026-12-02).
                    if l.was_open.load(Ordering::SeqCst) && l.heard.lock().unwrap().elapsed() >= DEAD_AFTER && !l.handled.load(Ordering::SeqCst) {
                        dead.push((*id, l.webrtc.clone()));
                    }
                    continue;
                }
                up.push(*id);
                if l.sent.lock().unwrap().elapsed() >= KEEPALIVE {
                    if let Some(ch) = l.chat.lock().unwrap().clone() {
                        *l.sent.lock().unwrap() = Instant::now();
                        ch.emit_by_name::<()>("send-string", &[&Some(KA)]);
                    }
                }
                if l.heard.lock().unwrap().elapsed() >= DEAD_AFTER && !l.handled.load(Ordering::SeqCst) {
                    dead.push((*id, l.webrtc.clone()));
                }
            }
        }
        // A link that opened starts the count of failed tries over (it was reset only when a
        // link broke after being up: one that came back later waited up to 5 minutes, review
        // 2026-12-02).
        if !up.is_empty() {
            let mut t = self.tries.lock().unwrap();
            for id in up {
                t.remove(&id);
            }
        }
        for (id, w) in dead {
            eprintln!("chat: nothing heard from {id} for {} s; the link is broken", DEAD_AFTER.as_secs());
            self.failed(id, w, true);
        }
    }

    /// One "t/" message from `from`.
    pub fn on_message(&self, from: PeerId, kind: &str, payload: &str) {
        if self.stopped.load(Ordering::SeqCst) || from == self.me {
            return;
        }
        match kind {
            "hi" => {
                let (has, age, offerer) = {
                    let links = self.links.lock().unwrap();
                    let l = links.get(&from);
                    (l.is_some(), l.map(|l| l.made.elapsed()), l.is_some_and(|l| l.offerer))
                };
                match payload {
                    // They made theirs anew: ours goes too (theirs offers or answers anew).
                    "join" if has => {
                        self.remove(from);
                        self.connect(from);
                    }
                    // Theirs broke: the offering side makes it anew (not one just made).
                    "again" if has => {
                        if offerer && age.is_some_and(|a| a >= AGAIN_AFTER) {
                            self.reconnect(from);
                        }
                    }
                    _ if !has => {
                        // Our answer first, so it reaches them before our offer does.
                        self.out(from).send("hi", "");
                        self.connect(from);
                    }
                    _ => {}
                }
            }
            "bye" => self.remove(from),
            "offer" => {
                // An offer before their "hi" was handled here: answer it on a new link.
                if !self.links.lock().unwrap().contains_key(&from) {
                    self.connect(from);
                }
                let Some((w, hole)) = self.links.lock().unwrap().get(&from).map(|l| (l.webrtc.clone(), l.hole)) else { return };
                let Ok(sdp) = gst_sdp::SDPMessage::parse_buffer(payload.as_bytes()) else { return };
                w.emit_by_name::<()>("set-remote-description", &[&WebRTCSessionDescription::new(WebRTCSDPType::Offer, sdp), &None::<gst::Promise>]);
                crate::ice::add_pinned(&w, hole);
                let (w2, out) = (w.clone(), self.out(from));
                let promise = gst::Promise::with_change_func(move |reply| {
                    let Ok(Some(reply)) = reply else { return };
                    let Ok(answer) = reply.get::<WebRTCSessionDescription>("answer") else { return };
                    w2.emit_by_name::<()>("set-local-description", &[&answer, &None::<gst::Promise>]);
                    out.send("answer", &crate::ice::sdp_out(answer.sdp().as_text().unwrap_or_default()));
                });
                w.emit_by_name::<()>("create-answer", &[&None::<gst::Structure>, &promise]);
            }
            "answer" => {
                let Some((w, hole)) = self.links.lock().unwrap().get(&from).map(|l| (l.webrtc.clone(), l.hole)) else { return };
                if let Ok(sdp) = gst_sdp::SDPMessage::parse_buffer(payload.as_bytes()) {
                    w.emit_by_name::<()>("set-remote-description", &[&WebRTCSessionDescription::new(WebRTCSDPType::Answer, sdp), &None::<gst::Promise>]);
                    crate::ice::add_pinned(&w, hole);
                }
            }
            "ice" => {
                let w = self.links.lock().unwrap().get(&from).map(|l| l.webrtc.clone());
                if let Some(w) = w {
                    crate::host::add_ice(&w, payload);
                }
            }
            _ => {}
        }
    }

    /// Makes the link with `id` (the lower id offers), unless there is one.
    fn connect(&self, id: PeerId) {
        if let Err(e) = self.add(id) {
            eprintln!("chat: cannot make the link with {id}: {e}");
        }
    }

    fn add(&self, id: PeerId) -> Result<(), String> {
        let mut links = self.links.lock().unwrap();
        if self.stopped.load(Ordering::SeqCst) || links.contains_key(&id) {
            return Ok(());
        }
        let offerer = self.me < id;
        let pipeline = gst::Pipeline::with_name(&format!("chat-{id}"));
        let webrtc = gst::ElementFactory::make("webrtcbin").build().map_err(|e| format!("webrtcbin: {e}"))?;
        webrtc.set_property_from_str("bundle-policy", "max-bundle");
        let mut ice = self.ice.clone();
        // A hole is good for a moment only (the NAT drops it when nothing uses it).
        ice.pinned = self.pinned.lock().unwrap().remove(&id).filter(|(_, at)| at.elapsed() < Duration::from_secs(15)).map(|(p, _)| p);
        if let Some(p) = ice.pinned {
            eprintln!("chat: connecting with {id} through a punched hole (local port {})", p.port);
        }
        crate::ice::configure(&webrtc, &ice);
        pipeline.add(&webrtc).map_err(|e| e.to_string())?;
        let link = Link {
            pipeline: pipeline.clone(),
            webrtc: webrtc.clone(),
            offerer,
            hole: ice.pinned,
            made: Instant::now(),
            chat: Arc::default(),
            files: Arc::default(),
            heard: Arc::new(Mutex::new(Instant::now())),
            sent: Arc::new(Mutex::new(Instant::now())),
            handled: Arc::default(),
            was_open: Arc::default(),
        };
        let out = self.out(id);
        let send_candidates = std::env::var_os("STREAMER_DEBUG_ICE_NO_CANDIDATES").is_none();
        {
            let out = out.clone();
            webrtc.connect("on-ice-candidate", false, move |v| {
                let (Ok(m), Ok(c)) = (v[1].get::<u32>(), v[2].get::<String>()) else { return None };
                if send_candidates {
                    out.send("ice", &format!("{m} {c}"));
                }
                None
            });
        }
        // Not `ice::watch`: webrtcbin with data channels only never says its ICE connected.
        // A chat channel not open in time is the failure (the offerer's channel opens on
        // the answerer's side too).
        {
            let (me, this, was_open) = (self.me_weak.get().cloned().unwrap_or_default(), webrtc.downgrade(), link.was_open.clone());
            let wait = std::env::var("STREAMER_DEBUG_ICE_TIMEOUT_SECS").ok().and_then(|v| v.parse().ok()).map(Duration::from_secs).unwrap_or(OPEN_WITHIN);
            std::thread::spawn(move || {
                std::thread::sleep(wait);
                if let (false, Some(c), Some(w)) = (was_open.load(Ordering::SeqCst), me.upgrade(), this.upgrade()) {
                    eprintln!("chat: the link with {id} did not open in {} s", wait.as_secs());
                    c.failed(id, w, false);
                }
            });
        }
        let hooks = Hooks { id, chat: link.chat.clone(), files: link.files.clone(), heard: link.heard.clone(), was_open: link.was_open.clone(), on_text: self.on_text.clone(), on_link: self.on_link.clone(), on_data: self.on_data.clone() };
        {
            let h = hooks.clone();
            webrtc.connect("on-data-channel", false, move |v| {
                if let Ok(ch) = v[1].get::<WebRTCDataChannel>() {
                    h.attach(ch);
                }
                None
            });
        }
        crate::drain_bus(&pipeline, "chat");
        pipeline.set_state(gst::State::Playing).map_err(|e| format!("chat link: {e}"))?;
        if offerer {
            for label in ["chat", "files"] {
                if let Some(ch) = webrtc.emit_by_name::<Option<WebRTCDataChannel>>("create-data-channel", &[&label, &None::<gst::Structure>]) {
                    hooks.attach(ch);
                }
            }
            let (w, out) = (webrtc.clone(), out.clone());
            let promise = gst::Promise::with_change_func(move |reply| {
                let Ok(Some(reply)) = reply else { return };
                let Ok(offer) = reply.get::<WebRTCSessionDescription>("offer") else { return };
                w.emit_by_name::<()>("set-local-description", &[&offer, &None::<gst::Promise>]);
                out.send("offer", &crate::ice::sdp_out(offer.sdp().as_text().unwrap_or_default()));
            });
            webrtc.emit_by_name::<()>("create-offer", &[&None::<gst::Structure>, &promise]);
        }
        links.insert(id, link);
        eprintln!("chat: connecting with {id} ({})", if offerer { "offering" } else { "answering" });
        Ok(())
    }

    /// The link `w` with `id` failed: never came up (`was_up` false: a hole is punched first
    /// when the NATs need it) or broke. The offering side makes it anew; the other asks it
    /// to ("again"). Once per link; nothing for a link replaced meanwhile.
    fn failed(&self, id: PeerId, w: gst::Element, was_up: bool) {
        let Some(me) = self.me_weak.get().cloned() else { return };
        std::thread::spawn(move || {
            let Some(c) = me.upgrade() else { return };
            let found = c.links.lock().unwrap().get(&id).filter(|l| l.webrtc == w).map(|l| (l.handled.clone(), l.offerer));
            let Some((handled, offerer)) = found else { return };
            if handled.swap(true, Ordering::SeqCst) || no_reconnect() {
                return;
            }
            let current = |c: &ChatLinks| c.links.lock().unwrap().get(&id).is_some_and(|l| l.webrtc == w);
            // A link that never opened: waits longer each time in a row.
            let tries = {
                let mut t = c.tries.lock().unwrap();
                let n = t.entry(id).or_default();
                *n = if was_up { 0 } else { *n + 1 };
                *n
            };
            let wait = retry_wait(tries);
            if !wait.is_zero() {
                eprintln!("chat: link with {id} did not open {tries} times in a row; next try in {} s", wait.as_secs());
                drop(c);
                let until = Instant::now() + wait;
                while Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(500));
                    let Some(c) = me.upgrade() else { return };
                    if !current(&c) || c.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                }
            }
            let Some(c) = me.upgrade() else { return };
            let punch = !was_up && std::env::var_os("STREAMER_DEBUG_PUNCH_OFF").is_none();
            if punch {
                // One chat punch a minute in the whole process (see CHAT_PUNCHED).
                if std::env::var_os("STREAMER_DEBUG_CHAT_PUNCH_ANY").is_none() {
                    drop(c);
                    loop {
                        let w = chat_punch_wait(Instant::now(), &mut CHAT_PUNCHED.lock().unwrap(), CHAT_PUNCH_EVERY);
                        if w.is_zero() {
                            break;
                        }
                        eprintln!("chat: another chat hole was punched lately; punching for {id} in {} s", w.as_secs());
                        std::thread::sleep(w.min(Duration::from_secs(5)));
                        let Some(c) = me.upgrade() else { return };
                        if !current(&c) || c.stopped.load(Ordering::SeqCst) {
                            return;
                        }
                    }
                } else {
                    drop(c);
                }
                let Some(c) = me.upgrade() else { return };
                let puncher = c.puncher.clone();
                let started = Instant::now();
                drop(c);
                let hole = puncher.punch_waiting(id, "chat", || me.upgrade().is_some_and(|c| current(&c)));
                let Some(c) = me.upgrade() else { return };
                if !current(&c) {
                    return;
                }
                if let Some(hole) = hole {
                    c.pinned.lock().unwrap().insert(id, (hole, Instant::now()));
                    if offerer {
                        // Their hole kept first, or their new link would not sit on it.
                        drop(c);
                        if !puncher.wait_done(id, "chat", started, Duration::from_secs(8)) {
                            eprintln!("chat: {id} did not say its hole is ready; making the link anew anyway");
                        }
                    } else {
                        puncher.send_done(id, "chat");
                        // The offering side makes the link anew ("hi join").
                        return;
                    }
                }
            }
            let Some(c) = me.upgrade() else { return };
            if !current(&c) {
                return;
            }
            if offerer {
                c.reconnect(id);
            } else {
                // Ours broke and theirs may not have noticed: ask them, and listen for their
                // new offer. Asked again if nothing comes (their "again" rule: once per 3 s).
                c.out(id).send("hi", "again");
                let started = Instant::now();
                drop(c);
                while started.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_secs(4));
                    let Some(c) = me.upgrade() else { return };
                    if !current(&c) || c.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    c.out(id).send("hi", "again");
                }
            }
        });
    }

    /// Makes the link with `id` anew, as the offering side, and tells them ("hi join").
    fn reconnect(&self, id: PeerId) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        eprintln!("chat: making the link with {id} anew");
        self.remove(id);
        self.out(id).send("hi", "join");
        self.connect(id);
    }

    /// Closes the link with `id` (they left, or it is made anew).
    pub fn remove(&self, id: PeerId) {
        let l = self.links.lock().unwrap().remove(&id);
        if let Some(l) = l {
            l.stop();
            self.closed(id, &l);
            l.forget();
            eprintln!("chat: link with {id} closed");
        }
    }

    /// Closes every link and tells the members (we leave the room).
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let links: Vec<(PeerId, Link)> = self.links.lock().unwrap().drain().collect();
        for (id, l) in links {
            self.out(id).send("bye", "");
            l.stop();
            self.closed(id, &l);
            l.forget();
        }
    }
}

impl Drop for ChatLinks {
    fn drop(&mut self) {
        for (_, l) in self.links.get_mut().unwrap().drain() {
            l.stop();
            l.forget();
        }
    }
}

/// What a link's data channels report into.
#[derive(Clone)]
struct Hooks {
    id: PeerId,
    chat: Arc<Mutex<Option<WebRTCDataChannel>>>,
    files: Arc<Mutex<Option<WebRTCDataChannel>>>,
    heard: Arc<Mutex<Instant>>,
    was_open: Arc<AtomicBool>,
    on_text: Arc<Mutex<Option<OnText>>>,
    on_link: Arc<Mutex<Option<OnLink>>>,
    on_data: Arc<Mutex<Option<OnData>>>,
}

impl Hooks {
    fn opened(&self) {
        *self.heard.lock().unwrap() = Instant::now();
        if !self.was_open.swap(true, Ordering::SeqCst) {
            eprintln!("chat: link with {} open", self.id);
            if let Some(f) = self.on_link.lock().unwrap().clone() {
                f(self.id, true);
            }
        }
    }

    fn attach(&self, ch: WebRTCDataChannel) {
        match ch.label().as_deref() {
            Some("chat") => {
                let (heard, on_text, id) = (self.heard.clone(), self.on_text.clone(), self.id);
                ch.connect("on-message-string", false, move |v| {
                    *heard.lock().unwrap() = Instant::now();
                    if let Ok(Some(t)) = v[1].get::<Option<String>>() {
                        if t != KA {
                            if let Some(f) = on_text.lock().unwrap().clone() {
                                f(id, t);
                            }
                        }
                    }
                    None
                });
                // The channel first, so the opened hook can already send on it.
                *self.chat.lock().unwrap() = Some(ch.clone());
                let h = self.clone();
                ch.connect("on-open", false, move |_| {
                    h.opened();
                    None
                });
                if ch.ready_state() == WebRTCDataChannelState::Open {
                    self.opened();
                }
            }
            Some("files") => {
                let (heard, on_data, id) = (self.heard.clone(), self.on_data.clone(), self.id);
                ch.connect("on-message-data", false, move |v| {
                    // Data counts as hearing the other side too (a big download keeps it busy).
                    *heard.lock().unwrap() = Instant::now();
                    if let Ok(Some(b)) = v[1].get::<Option<gst::glib::Bytes>>() {
                        if let Some(f) = on_data.lock().unwrap().clone() {
                            f(id, b.to_vec());
                        }
                    }
                    None
                });
                *self.files.lock().unwrap() = Some(ch);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One chat punch a minute: the second asks to wait out the rest of the minute; after it,
    /// it may go.
    #[test]
    fn chat_punches_spaced() {
        let t = Instant::now();
        let mut last = None;
        let every = Duration::from_secs(60);
        assert_eq!(chat_punch_wait(t, &mut last, every), Duration::ZERO);
        assert_eq!(chat_punch_wait(t + Duration::from_secs(20), &mut last, every), Duration::from_secs(40));
        assert_eq!(chat_punch_wait(t + Duration::from_secs(61), &mut last, every), Duration::ZERO);
        assert_eq!(last, Some(t + Duration::from_secs(61)));
    }

    /// A link that keeps not opening waits longer each time, at most 5 minutes.
    #[test]
    fn retries_back_off() {
        let w: Vec<u64> = (1..=9).map(|n| retry_wait(n).as_secs()).collect();
        assert_eq!(w, vec![0, 15, 30, 60, 120, 240, 300, 300, 300]);
    }
}
