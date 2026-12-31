//! The pair's one connection with each other member of a room (`crate::link`): "chat" for text
//! and control, "files" for file data, and every media transceiver from the start (voice and
//! streams). The lower id offers. Kept up while both are in the room: a link that stops hearing
//! the other side (a keepalive every 2 s) or never comes up is made again; one that never came up
//! first punches a hole (`crate::punch`, slot "chat") when the NATs need it.
//!
//! Its messages go through the session as "m/<kind>": "v" (our version, `link::VERSION`, first),
//! "hi" (I have chat; "join": I made my link with you anew, make yours anew too; "again": mine
//! with you broke, the offering side makes it anew), "bye" (I left), "offer", "answer", "ice".
//!
//! Versions before 0.5 are not talked to (`Age`): 0.4 says a lower version, 0.3 says none and
//! uses "t/<kind>" messages; the UI asks to update them.
//!
//! Over a relay when nothing direct works, and back from it: `relay`.

mod relay;
pub use relay::nobody_to_stream;

use crate::config::IceConfig;
use crate::punch::{Pinned, Punched, Puncher};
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
/// The one connection's watchdog (`link::Peer::stuck`): media went in, nothing left this long.
const STUCK_AFTER: Duration = Duration::from_secs(5);

/// STREAMER_DEBUG_LINK_NO_WATCHDOG: no watchdog (the spoiled variant).
fn watchdog_on() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    !*OFF.get_or_init(|| std::env::var_os("STREAMER_DEBUG_LINK_NO_WATCHDOG").is_some())
}
/// A link is not made again sooner than this after it was made (two "again"s crossing).
const AGAIN_AFTER: Duration = Duration::from_secs(3);
/// A link being made when a server's break took some of its messages is made anew this long after
/// the server is back (`settle`), and not before it is OPENS_IN old: one that has all of them
/// opens meanwhile.
const SETTLE_AFTER: Duration = Duration::from_secs(1);
const OPENS_IN: Duration = Duration::from_millis(2500);
/// Two that greet each other say "hi" within a round trip; one this long after our link was made
/// comes from a member back on the server (a client takes 0.7 s at least for that).
const HI_AGAIN: Duration = Duration::from_millis(600);
/// STREAMER_DEBUG_LINK_NO_SETTLE: what a break of the server took is not made up for: such a link
/// waits out its OPEN_WITHIN (the spoiled variant).
fn settle_on() -> bool {
    std::env::var_os("STREAMER_DEBUG_LINK_NO_SETTLE").is_none()
}
/// A link whose chat channel is not open by then failed.
const OPEN_WITHIN: Duration = Duration::from_secs(20);
/// A link open this lately is tried again without waits when it breaks (`failed`).
const RECENT_UP: Duration = Duration::from_secs(300);
/// The direct try's time to open when the last open link with that member needed a punched
/// hole (`ChatLinks::needs_hole`): such a pair's direct try fails (a NAT that keeps ports and
/// one that changes them), and each of its 20 s was a 20 s longer break (2026-12-04: every
/// join and break of the user and the friend took 20 s before the punch, 57 s in all once).
const HOLE_PAIR_DIRECT_WITHIN: Duration = Duration::from_secs(6);

/// STREAMER_DEBUG_LINK_NO_HOLE_FIRST: a link that needed a hole is tried directly first again
/// when it breaks, with the full 20 s (the 0.4.0-beta.3 way, the spoiled variant).
fn hole_first() -> bool {
    std::env::var_os("STREAMER_DEBUG_LINK_NO_HOLE_FIRST").is_none()
}

/// STREAMER_DEBUG_LINK_NO_EARLY: the pair's first link has its direct try alone, as before
/// (the spoiled variant; STREAMER_DEBUG_PUNCH_NO_EARLY turns off every early punch).
fn early_on() -> bool {
    std::env::var_os("STREAMER_DEBUG_LINK_NO_EARLY").is_none()
}
/// A link on a hole made this long ago is taken as broken when the other side punches anew.
const ONE_WAY_AFTER: Duration = Duration::from_secs(10);
/// Punches in a row the other side did not answer before the offering side makes a direct try.
const UNANSWERED_MAX: u32 = 5;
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
    /// Its media ways in (`crate::link`).
    media: crate::link::Media,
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
    /// Both DTLS certificates' SHA-256, in order, once checked (`ice::check_dtls`; `binding`).
    bind: Arc<Mutex<Option<String>>>,
    /// Its media may go: the other side proved who it is on this link, or no chat here asks for
    /// proofs (`require_proof`); read by the media (`link::Peer::proven`).
    proven: Arc<AtomicBool>,
    /// Still the link with its member: cleared as it closes, so its chat frames still queued
    /// are dropped, never handled as the next link's (round 5 of the review).
    alive: Arc<AtomicBool>,
    /// It goes over the relay, ours or the other side's (`relay`).
    relayed: Arc<AtomicBool>,
    /// Made beside the one in use and not taken yet (`relay::Trial`): it opens and its chat
    /// frames are handed on only once it is.
    trial: Arc<AtomicBool>,
    /// Tests only: the relay the media of this link goes through (`crate::netsim`).
    relay: Option<Arc<crate::netsim::LossRelay>>,
}

impl Link {
    /// It opened, and is not closed.
    fn is_up(&self) -> bool {
        self.was_open.load(Ordering::SeqCst) && self.alive.load(Ordering::SeqCst)
    }

    fn chat_open(&self) -> bool {
        self.chat.lock().unwrap().as_ref().is_some_and(|c| c.ready_state() == WebRTCDataChannelState::Open)
    }

    fn stop(&self) {
        stop_pipeline(&self.pipeline);
    }

    /// Lets go of its data channels: a channel's own "on-open" handler holds the hooks that
    /// hold the channel, so a closed link's channels (and their transport) were never freed
    /// (review 2026-12-01).
    fn forget(&self) {
        self.chat.lock().unwrap().take();
        self.files.lock().unwrap().take();
    }
}

/// How long a link's pipeline is waited for to stop (`stop_pipeline`).
const STOP_WAIT: Duration = Duration::from_secs(3);

/// Sets a link's pipeline to Null, waiting for it at most STOP_WAIT. GStreamer's dtlsenc can
/// stop for good in PAUSED->READY while data goes on the link (KNOWLEDGE/one-connection.md;
/// 0.3.1 too): the link made anew, the room left, the test break must not stop with it. A
/// pipeline that did not stop in time is left to its own thread.
fn stop_pipeline(p: &gst::Pipeline) {
    stop_pipelines(std::slice::from_ref(p));
}

/// Nothing more comes into the SCTP of a link that closes. A message still on its
/// way in when the association was closed had nowhere to go, and gstsctpdec ends the whole
/// program for that (an assertion in `on_receive`).
/// STREAMER_DEBUG_CLOSE_WITH_DATA: it still comes (the spoiled variant).
pub(crate) fn drop_data(p: &gst::Pipeline) {
    if std::env::var_os("STREAMER_DEBUG_CLOSE_WITH_DATA").is_some() {
        return;
    }
    let mut all = p.iterate_all_by_element_factory_name("sctpdec");
    loop {
        let e = match all.next() {
            Ok(Some(e)) => e,
            // Something was added meanwhile: from the start (a second probe does no harm).
            Err(gst::IteratorError::Resync) => {
                all.resync();
                continue;
            }
            _ => break,
        };
        let Some(sink) = e.static_pad("sink") else { continue };
        sink.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, |_, _| gst::PadProbeReturn::Drop);
        // The one on its way in is through.
        drop(sink.stream_lock());
    }
}

/// Ends the webrtcbin's own thread before the elements under it stop. A data channel the other
/// side had just closed was still being closed there, on an SCTP socket that the stopping
/// pipeline had freed: the program crashed (0xc0000005). "close" waits for that thread, and
/// what is still queued in it is dropped.
fn end_webrtc(p: &gst::Pipeline) {
    drop_data(p);
    for e in p.children() {
        // Not started, it has no thread to wait for.
        if e.factory().is_some_and(|f| f.name() == "webrtcbin") && e.current_state() != gst::State::Null {
            e.emit_by_name::<()>("close", &[&None::<gst::Promise>]);
        }
    }
}

/// `stop_pipeline` for several at once: all stop side by side, waited for at most STOP_WAIT
/// in all (one after another, leaving a room with N members waited up to N x 3 s).
fn stop_pipelines(ps: &[gst::Pipeline]) {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut waiting = std::collections::BTreeSet::new();
    for (i, p) in ps.iter().enumerate() {
        let (q, tx) = (p.clone(), tx.clone());
        let spawned = std::thread::Builder::new().name("link-stop".into()).spawn(move || {
            end_webrtc(&q);
            let _ = q.set_state(gst::State::Null);
            let _ = tx.send(i);
        });
        if spawned.is_err() {
            let _ = p.set_state(gst::State::Null);
        } else {
            waiting.insert(i);
        }
    }
    drop(tx);
    let until = Instant::now() + STOP_WAIT;
    while !waiting.is_empty() {
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(i) => {
                waiting.remove(&i);
            }
            Err(_) => break,
        }
    }
    for i in waiting {
        eprintln!("chat: link pipeline {} did not stop in {} s (GStreamer); left behind", ps[i].name(), STOP_WAIT.as_secs());
    }
}

/// Chat holes punched in this process (all rooms), with when: punching is costly for the
/// routers on the way (256 sockets on one side, up to 3000 probes from the other), and every
/// room shared with a person has a link of its own. A link that broke on a lossy network
/// punched again each time, once per room (2026-12-01). At most one such punch a minute here.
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
/// A clock ping or pong on the chat channel (`CLOCK_PING`, `CLOCK_PONG`), handled apart from the
/// chat: returns what to send back on the same channel, if anything.
type OnClock = Arc<dyn Fn(PeerId, &str) -> Option<String> + Send + Sync>;

/// Clock sync for a watched stream's latency over the pair's own link, beside the signaling
/// server's (whose round trip was ~400 ms: the offset's error is up to half of it). Plain text,
/// no chat frame: earlier versions' chat drops what it cannot parse.
pub const CLOCK_PING: &str = "clk? ";
pub const CLOCK_PONG: &str = "clk! ";
/// Our part of the voice's delay ("clk! lat 23", ms), every 2 s to everyone in voice: too much for the
/// signaling server. It passes for a pong that says nothing, which every version drops in silence.
pub const VOICE_DELAY: &str = "clk! lat ";

/// A data channel message's most bytes (128 KB and more are dropped without a word: zond
/// 2026-11-28).
pub const MAX_DATA: usize = 64 * 1024;

/// What we know of a member's version.
enum Kind {
    /// Asked ("m/v"), no answer yet; `old_chat`: since when it uses 0.3's messages ("t/": a 0.5
    /// one also does, until our version reaches it).
    Unknown { since: Instant, old_chat: Option<Instant> },
    /// Before 0.5: no link with it.
    Old,
    /// 0.5 or later.
    Known,
}

/// A member we have no link with because of its version (`ChatLinks::outdated`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Age {
    /// It runs a version before 0.5.
    Old,
    /// It never said its version: before 0.4, or its messages do not come through.
    Silent,
}

/// How the punching for a broken link ended (`ChatLinks::punch_until_through`).
enum Through {
    /// A new link is made or on its way, or this is over.
    Done,
    /// None yet: the relay is due, or (without one) the offering side had no answer
    /// UNANSWERED_MAX times and tries directly after all.
    Not,
    /// No hole can be made between the two any more.
    NoWay,
}

/// Why a link is made anew (`ChatLinks::failed`).
#[derive(Clone, Copy, PartialEq)]
enum Why {
    /// It did not open in its time (kept if it opens after all).
    NotOpen,
    /// It was open and broke.
    Broke,
    /// Someone is in between: made anew though it is open, with the waits of one that failed.
    InBetween,
}

/// A member that uses 0.3's messages and has not told its version by then runs 0.3.
const OLD_CHAT_AFTER: Duration = Duration::from_secs(5);
/// A member that told nothing by then is `Age::Silent`.
const SILENT_AFTER: Duration = Duration::from_secs(20);
/// Our version is told again this often to a member that has not told its own (one lost with a
/// server's break is not told anew by itself).
const TELL_EVERY: Duration = Duration::from_secs(10);

/// Not told sooner than this after the last time (their messages may cross ours).
const TELL_AGAIN: Duration = Duration::from_secs(2);

impl Kind {
    fn asked() -> Self {
        Kind::Unknown { since: Instant::now(), old_chat: None }
    }

    fn age(&self) -> Option<Age> {
        match self {
            Kind::Known => None,
            Kind::Old => Some(Age::Old),
            Kind::Unknown { old_chat: Some(t), .. } if t.elapsed() >= OLD_CHAT_AFTER => Some(Age::Old),
            Kind::Unknown { since, .. } => (since.elapsed() >= SILENT_AFTER).then_some(Age::Silent),
        }
    }
}

/// Adds "m/" to each kind sent.
struct Prefixed(Arc<dyn Outbox>);

impl Outbox for Prefixed {
    fn send(&self, kind: &str, payload: &str) {
        self.0.send(&format!("m/{kind}"), payload);
    }
}

pub struct ChatLinks {
    me: PeerId,
    ice: IceConfig,
    /// The outbox to a member, as it is ("m/" is added here).
    out: Box<dyn Fn(PeerId) -> Arc<dyn Outbox> + Send + Sync>,
    /// Each member's version, as far as known.
    kinds: Mutex<HashMap<PeerId, Kind>>,
    /// When we last told a member our version ("m/v").
    told: Mutex<HashMap<PeerId, Instant>>,
    /// The link's media with each member (`crate::link::Peer`).
    peers: Mutex<HashMap<PeerId, Arc<crate::link::Peer>>>,
    puncher: Arc<Puncher>,
    links: Mutex<HashMap<PeerId, Link>>,
    /// Holes punched for a member's next link, with when.
    pinned: Mutex<HashMap<PeerId, (Pinned, Instant)>>,
    on_text: Arc<Mutex<Option<OnText>>>,
    on_link: Arc<Mutex<Option<OnLink>>>,
    on_data: Arc<Mutex<Option<OnData>>>,
    on_clock: Arc<Mutex<Option<OnClock>>>,
    stopped: AtomicBool,
    /// A chat proves who is on each link (`require_proof`): its media waits for that.
    need_proof: AtomicBool,
    me_weak: std::sync::OnceLock<Weak<ChatLinks>>,
    /// Links with a member in a row that did not open (reset when one was up): `retry_wait`.
    tries: Mutex<HashMap<PeerId, u32>>,
    /// When the link with a member was last seen open (each keepalive round): `recently_up`.
    last_up: Mutex<HashMap<PeerId, Instant>>,
    /// Since when there has been no link with a member that broke or did not open (until one is
    /// open again): `relay_due`.
    down: Mutex<HashMap<PeerId, Instant>>,
    /// Members whose link `reconnect` is making anew (between taking the old one out and
    /// putting the new one in): their "hi" makes no link of its own meanwhile.
    remaking: Mutex<std::collections::HashSet<PeerId>>,
    /// Members whose last open link went through a punched hole: when it breaks, a hole is
    /// punched at once (no direct try first), and a new link's direct try gets
    /// HOLE_PAIR_DIRECT_WITHIN.
    needs_hole: Mutex<std::collections::HashSet<PeerId>>,
    /// Members `settle` looks after now.
    settling: Mutex<std::collections::HashSet<PeerId>>,
    /// Members whose link `add` is making now, out of the `links` lock (a webrtcbin made,
    /// set to Playing, its offer asked for): sending, the keepalives and the other members'
    /// links wait for none of it. What needs that member's link (its messages, `remove`, a
    /// second `add`) waits for it here instead (`wait_made`), as it waited for the lock.
    making: Mutex<std::collections::HashSet<PeerId>>,
    made: std::sync::Condvar,
    /// The relay, and who goes over it.
    relay: Mutex<relay::Relay>,
    /// Direct links being tried beside the relay's (locked before `links` where both are), and
    /// holes punched for them.
    trials: Mutex<HashMap<PeerId, relay::Trial>>,
    trial_holes: Mutex<HashMap<PeerId, (Pinned, Instant)>>,
}

/// A link's texts wait this long at most, from its start, for someone to take them (`on_text`).
const HOOK_WAIT: Duration = Duration::from_secs(30);

/// The longest `wait_made` waits for a link being made.
const MAKE_WAIT: Duration = Duration::from_secs(10);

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
        let c = Arc::new(Self { me, ice, out: Box::new(out), puncher, links: Mutex::default(), kinds: Mutex::default(), told: Mutex::default(), peers: Mutex::default(), pinned: Mutex::default(), on_text: Arc::default(), on_link: Arc::default(), on_data: Arc::default(), on_clock: Arc::default(), stopped: AtomicBool::new(false), need_proof: AtomicBool::new(false), me_weak: Default::default(), tries: Mutex::default(), last_up: Mutex::default(), down: Mutex::default(), remaking: Mutex::default(), needs_hole: Mutex::default(), settling: Mutex::default(), making: Mutex::default(), made: std::sync::Condvar::new(), relay: Mutex::default(), trials: Mutex::default(), trial_holes: Mutex::default() });
        let _ = c.me_weak.set(Arc::downgrade(&c));
        // The other side started punching for our link (its failure came first): join in. Also
        // for an open link on a punched hole that went quiet (its break, seen there first: it
        // punches at once, `failed`), not only for one that never opened.
        let weak = Arc::downgrade(&c);
        c.puncher.on_info(move |id| {
            let Some(c) = weak.upgrade() else { return };
            c.wait_made(id);
            let found = c.links.lock().unwrap().get(&id).and_then(|l| {
                // On the relay: their punch is for a try beside it, and joined there. From one that
                // knows no relay it says that this link failed for them (`relay_no_good`).
                if l.relayed.load(Ordering::SeqCst) {
                    return c.relay_no_good(id, l).then(|| (l.webrtc.clone(), false));
                }
                let open = l.was_open.load(Ordering::SeqCst);
                // The pair, not this link: one side's hole may have been too old to use for its link.
                let on_hole = l.hole.is_some() || c.needs_hole.lock().unwrap().contains(&id);
                // Quiet for us too, or a link open for a while that broke for them alone: the path
                // lost only what we send (2026-12-23; their punch had no answer, a direct try
                // followed). Not one just made: their word may be about the link before it.
                let one_way = !crate::punch::old_retry() && l.made.elapsed() >= ONE_WAY_AFTER;
                let quiet_on_hole = open && hole_first() && on_hole && (one_way || l.heard.lock().unwrap().elapsed() >= KEEPALIVE + Duration::from_secs(1));
                (!open || quiet_on_hole).then(|| (l.webrtc.clone(), open))
            });
            if let Some((w, open)) = found {
                eprintln!("chat: {id} started punching; joining in{}", if open { " (our link on a hole went quiet too)" } else { "" });
                c.failed(id, w, if open { Why::Broke } else { Why::NotOpen });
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

    /// Application text from members (not keepalives). A link's first texts wait for this
    /// (HOOK_WAIT): one may be open before the chat is there.
    pub fn on_text(&self, f: impl Fn(PeerId, String) + Send + Sync + 'static) {
        *self.on_text.lock().unwrap() = Some(Arc::new(f));
    }

    /// Clock pings and pongs from members (OnClock).
    pub fn on_clock(&self, f: impl Fn(PeerId, &str) -> Option<String> + Send + Sync + 'static) {
        *self.on_clock.lock().unwrap() = Some(Arc::new(f));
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

    /// What ties a chat proof to this very link (0.5, rounds 2 and 3 of the review): the SHA-256
    /// of both DTLS certificates the link really uses, in order. Someone passing a proof on from
    /// another link (a member in between, or a server holding the DTLS) has other ones there.
    /// None: DTLS not up yet, or their certificate not the one they named (`ice::dtls_verified`).
    pub fn binding(&self, id: PeerId) -> Option<String> {
        // As checked once the link came up (`ice::check_dtls`, on its own thread), never read
        // from webrtcbin here; the chat's frames wait for it on their own thread (`attach`).
        self.links.lock().unwrap().get(&id).and_then(|l| l.bind.lock().unwrap().clone())
    }

    /// From now on each new link's media waits until its other side proved who it is there
    /// (`proven`, told by the chat): a chat that checks proofs calls this before links open.
    /// Tests only: STREAMER_DEBUG_OLD_BY_SIGNALING: no proofs are asked for (the other side is a
    /// tool with no chat, which proves nothing).
    pub fn require_proof(&self) {
        if std::env::var_os("STREAMER_DEBUG_OLD_BY_SIGNALING").is_some() {
            return;
        }
        self.need_proof.store(true, Ordering::SeqCst);
        // Links made before (no chat yet to prove anything on them) wait too (round 5).
        for l in self.links.lock().unwrap().values() {
            l.proven.store(false, Ordering::SeqCst);
        }
    }

    /// The other side of the link `on` (`current_link`, the one its proof came on) proved who
    /// it is: its media may go. Nothing if the link with `id` is another one by now (made anew
    /// while the proof was being checked: round 11 of the review).
    pub fn proven_on(&self, id: PeerId, on: &LinkToken) {
        // Checked and set in one step under the links' lock: a remake between the two would
        // get this proof (round 12 of the review).
        let links = self.links.lock().unwrap();
        match links.get(&id).filter(|l| Arc::ptr_eq(&l.alive, &on.0) && l.alive.load(Ordering::SeqCst)) {
            Some(l) => {
                if !l.proven.swap(true, Ordering::SeqCst) {
                    eprintln!("chat: {id} proved itself on its link; media may go");
                }
            }
            None => eprintln!("chat: {id}'s proof came on a link that is gone; its media waits for the next"),
        }
    }

    /// Someone is in between on the link with `id` (its proof names other certificates): it is
    /// made anew (on a thread of its own).
    pub fn in_between(&self, id: PeerId) {
        let w = self.links.lock().unwrap().get(&id).map(|l| l.webrtc.clone());
        if let Some(w) = w {
            // As a failed try (longer waits each time), not as a link that was up (at once):
            // someone in between who stays would have it made anew again and again (round 5).
            eprintln!("chat: someone is in between on the link with {id}; it is made anew");
            self.failed(id, w, Why::InBetween);
        }
    }

    /// Links opening (their chat channel) and closing. Those open already are told at once (one
    /// that opens in that moment maybe twice): the chat says who we are only when it hears of a
    /// link, and never would on one that was quicker than its start.
    pub fn on_link(&self, f: impl Fn(PeerId, bool) + Send + Sync + 'static) {
        *self.on_link.lock().unwrap() = Some(Arc::new(f));
        // Not under the lock while it runs (it sends on the link).
        let open: Vec<_> = self.links.lock().unwrap().iter().filter(|(_, l)| l.is_up()).map(|(id, l)| (*id, l.alive.clone())).collect();
        for (id, alive) in open {
            self.tell_open(id, &alive);
        }
    }

    /// Says that the link with `id` is open. One that closes in that moment may have said so
    /// before (`closed`): it is said again, or the chat would keep a member with no link, and say
    /// nothing on the next one.
    fn tell_open(&self, id: PeerId, alive: &AtomicBool) {
        // Not under the lock while it runs (a hook may take a while: round 10).
        let f = self.on_link.lock().unwrap().clone();
        let Some(f) = f else { return };
        f(id, true);
        if !alive.load(Ordering::SeqCst) && !self.links.lock().unwrap().get(&id).is_some_and(Link::is_up) {
            f(id, false);
        }
    }

    fn closed(&self, id: PeerId, l: &Link) {
        l.alive.store(false, Ordering::SeqCst);
        if l.was_open.load(Ordering::SeqCst) {
            // Not under the lock while it runs (a hook may take a while: round 10).
            let f = self.on_link.lock().unwrap().clone();
            if let Some(f) = f {
                f(id, false);
            }
        }
    }

    /// The outbox for the link's messages with `id`.
    fn out(&self, id: PeerId) -> Arc<dyn Outbox> {
        Arc::new(Prefixed((self.out)(id)))
    }

    /// Tells `id` our version ("m/v"), unless told in the last `every` (false).
    fn tell_version(&self, id: PeerId, every: Duration) -> bool {
        {
            let mut told = self.told.lock().unwrap();
            if told.get(&id).is_some_and(|t| t.elapsed() < every) {
                return false;
            }
            told.insert(id, Instant::now());
        }
        self.out(id).send("v", crate::link::VERSION);
        true
    }

    /// Tells `id` we have chat (they connect with us; see the module's comment). To a member
    /// whose version is not known yet: our version; the rest once theirs is known.
    pub fn hello(&self, id: PeerId) {
        if id == self.me || self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let known = matches!(self.kinds.lock().unwrap().entry(id).or_insert_with(Kind::asked), Kind::Known);
        if known {
            self.out(id).send("hi", "");
        } else {
            self.tell_version(id, TELL_AGAIN);
        }
    }

    /// `id` is gone from the room: its link closes and what we knew of it goes.
    pub fn gone(&self, id: PeerId) {
        self.remove(id);
        self.relay_gone(id);
        self.kinds.lock().unwrap().remove(&id);
        self.told.lock().unwrap().remove(&id);
        self.down.lock().unwrap().remove(&id);
        self.peers.lock().unwrap().remove(&id);
    }

    /// Whoever is not in `here` is gone (left while we were away from the server).
    pub fn keep(&self, here: &[PeerId]) {
        let mut gone: Vec<PeerId> = self.kinds.lock().unwrap().keys().copied().collect();
        gone.extend(self.links.lock().unwrap().keys());
        gone.retain(|id| !here.contains(id));
        gone.sort_unstable();
        gone.dedup();
        for id in gone {
            self.gone(id);
        }
    }

    /// We and `ids` are on the server again, under the same ids, after a break: they are greeted
    /// anew, and what the break took is made up for. (Who left meanwhile: `keep`.)
    pub fn back(&self, ids: &[PeerId]) {
        if settle_on() {
            // One told just before the break may be lost with it.
            self.told.lock().unwrap().retain(|id, _| !ids.contains(id));
        }
        for id in ids.iter().copied().filter(|id| *id != self.me) {
            self.hello(id);
            if settle_on() {
                self.hi_unknown(id);
                self.settle(id);
            }
        }
    }

    /// "hi" beside our version told again, to a member whose own we do not know: 0.6.0-beta.1 that
    /// knows us (its answer was lost, or we are back in our old place) says nothing to a version,
    /// and there was no link until one of the two joined anew.
    fn hi_unknown(&self, id: PeerId) {
        if matches!(self.kinds.lock().unwrap().get(&id), Some(Kind::Unknown { .. })) {
            self.out(id).send("hi", "");
        }
    }

    /// A break of the server, ours or theirs, may have taken the offer, the answer or a "hi" of the
    /// link with `id` being made; neither side sends one again, and both waited out OPEN_WITHIN
    /// (then a punch, where the NATs need one). Unless the link opens or is made anew by itself,
    /// the offering side makes it anew; the other asks it to, as after a break. On its own thread.
    fn settle(&self, id: PeerId) {
        if !settle_on() || self.stopped.load(Ordering::SeqCst) || !self.settling.lock().unwrap().insert(id) {
            return;
        }
        let me = self.me_weak.get().cloned().unwrap_or_default();
        let first = self.links.lock().unwrap().get(&id).map(|l| l.webrtc.clone());
        std::thread::spawn(move || {
            let from = Instant::now();
            let mut asked = None::<Instant>;
            while from.elapsed() < OPEN_WITHIN {
                std::thread::sleep(Duration::from_millis(200));
                let Some(c) = me.upgrade() else { return };
                if !c.settle_step(id, first.as_ref(), from, &mut asked) {
                    break;
                }
            }
            if let Some(c) = me.upgrade() {
                c.settling.lock().unwrap().remove(&id);
            }
        });
    }

    /// One look of `settle`, which began at `from` with the link `first`; false: nothing more to do.
    fn settle_step(&self, id: PeerId, first: Option<&gst::Element>, from: Instant, asked: &mut Option<Instant>) -> bool {
        if self.stopped.load(Ordering::SeqCst) {
            return false;
        }
        match self.kinds.lock().unwrap().get(&id) {
            Some(Kind::Known) => {}
            Some(Kind::Unknown { .. }) => return true,
            Some(Kind::Old) | None => return false,
        }
        let made = {
            let links = self.links.lock().unwrap();
            match (links.get(&id), first) {
                (None, None) => from,
                // Open, or its failure is being handled (`failed`).
                (Some(l), Some(w)) if &l.webrtc == w => {
                    if l.was_open.load(Ordering::SeqCst) || l.handled.load(Ordering::SeqCst) {
                        return false;
                    }
                    l.made
                }
                // Made since: its messages came after the break.
                (Some(_), _) => return false,
                // Taken out: another one is on its way.
                (None, Some(_)) => return true,
            }
        };
        // A punch for it runs and may bring it a hole.
        if self.puncher.busy(id, "chat") || self.making.lock().unwrap().contains(&id) || self.remaking.lock().unwrap().contains(&id) {
            return true;
        }
        if self.me < id {
            if from.elapsed() < SETTLE_AFTER || (first.is_some() && made.elapsed() < OPENS_IN) {
                return true;
            }
            eprintln!("chat: the link with {id} was being made as the server's connection broke");
            match first {
                Some(w) => {
                    self.reconnect_unopened(id, w);
                }
                None => self.reconnect(id),
            }
            return false;
        }
        // Heard only once the other side's link is that old too.
        let every = AGAIN_AFTER + Duration::from_millis(300);
        if made.elapsed() >= every && asked.is_none_or(|t| t.elapsed() >= every) {
            *asked = Some(Instant::now());
            self.out(id).send("hi", "again");
        }
        true
    }

    /// The media of the link with `id`: None for a member not known to run 0.5 or later. Kept
    /// while they are in the room, across the link being made anew.
    pub fn peer(&self, id: PeerId) -> Option<Arc<crate::link::Peer>> {
        let known = matches!(self.kinds.lock().unwrap().get(&id), Some(Kind::Known));
        known.then(|| self.media_peer(id))
    }

    fn media_peer(&self, id: PeerId) -> Arc<crate::link::Peer> {
        let p = self.peers.lock().unwrap().entry(id).or_default().clone();
        let puncher = self.puncher.clone();
        let _ = p.probing.set(Box::new(move || puncher.probing(id, "chat")));
        p
    }

    /// `id` runs a version before 0.5 (its version, or its chat's hello, says so): no link with
    /// it, one made before that was known goes.
    pub fn too_old(&self, id: PeerId) {
        if matches!(self.kinds.lock().unwrap().insert(id, Kind::Old), Some(Kind::Old)) {
            return;
        }
        eprintln!("chat: {id} runs a version before 0.5: no link with it");
        // Not on this thread: it may be the link's own, which closing it waits for.
        let me = self.me_weak.get().cloned().unwrap_or_default();
        std::thread::spawn(move || {
            // Still old: come back updated under the same id meanwhile, its link is a new one.
            if let Some(c) = me.upgrade().filter(|c| c.is_old(id)) {
                c.remove(id);
            }
        });
    }

    /// `id` runs a version before 0.5 (surely: `Age::Old`).
    pub fn is_old(&self, id: PeerId) -> bool {
        self.kinds.lock().unwrap().get(&id).and_then(|k| k.age()) == Some(Age::Old)
    }

    /// Members we have no link with because of their version (or who never told it).
    pub fn outdated(&self) -> Vec<(PeerId, Age)> {
        let mut v: Vec<_> = self.kinds.lock().unwrap().iter().filter_map(|(id, k)| Some((*id, k.age()?))).collect();
        v.sort_by_key(|(id, _)| *id);
        v
    }

    /// Our version again to those who have not told theirs.
    fn tell_unknown(&self) {
        let ids: Vec<PeerId> = self.kinds.lock().unwrap().iter().filter(|(_, k)| matches!(k, Kind::Unknown { .. })).map(|(id, _)| *id).collect();
        for id in ids {
            if self.tell_version(id, TELL_EVERY) && settle_on() {
                self.hi_unknown(id);
            }
        }
    }

    /// A "t/" message from `from`: 0.3's, or a 0.5 one's that our version has not reached (it
    /// took us for 0.3): told it again.
    pub fn on_old_message(&self, from: PeerId) {
        if self.stopped.load(Ordering::SeqCst) || from == self.me {
            return;
        }
        if let Kind::Unknown { old_chat, .. } = self.kinds.lock().unwrap().entry(from).or_insert_with(Kind::asked) {
            old_chat.get_or_insert_with(Instant::now);
        }
        self.tell_version(from, TELL_AGAIN);
    }

    /// One "m/" message from `from`: its version ("v"), or the link's own.
    pub fn on_message(&self, from: PeerId, kind: &str, payload: &str) {
        if self.stopped.load(Ordering::SeqCst) || from == self.me {
            return;
        }
        let old = kind == "v" && {
            let digits: String = payload.trim().chars().take_while(|c| c.is_ascii_digit()).take(9).collect();
            digits.parse::<u32>().unwrap_or(0) < 2
        };
        // Also one taken for a newer one: 0.4's "hi" may come before its version (two threads of
        // it send them).
        if old {
            self.too_old(from);
            self.tell_version(from, TELL_AGAIN);
            return;
        }
        let new = {
            let mut kinds = self.kinds.lock().unwrap();
            let k = kinds.entry(from).or_insert_with(Kind::asked);
            match k {
                Kind::Known => false,
                // Its version said it is old: nothing more of it is taken (a newer "v" is: it
                // came back updated under the same id).
                Kind::Old if kind != "v" => return,
                // A 0.5 one's "v" may be lost with a server's break: its other messages say as much.
                _ => {
                    *k = Kind::Known;
                    true
                }
            }
        };
        if new {
            eprintln!("chat: {from} has the one connection (version {})", if kind == "v" { payload } else { "?" });
            if !self.told.lock().unwrap().contains_key(&from) {
                self.tell_version(from, TELL_AGAIN);
            }
            self.tell_back(from);
            self.out(from).send("hi", "");
        } else if kind == "v" {
            // Told again: ours may have been lost too.
            self.tell_back(from);
        }
        if kind == "v" {
            self.heard_version(from, payload);
        } else {
            self.handle(from, kind, payload);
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
        self.tell_unknown();
        self.tick_trials();
        static KILLED: AtomicBool = AtomicBool::new(false);
        if kill_at().is_some_and(|k| epoch().elapsed() >= k) && !KILLED.swap(true, Ordering::SeqCst) {
            eprintln!("chat: (test) every link stops dead now");
            // Stopped outside the `links` lock, as `stop` does: a pipeline going to Null waits
            // for its streaming threads, and one in a data channel's handler may wait for the
            // lock (B hung for good here once in the regression, 2026-12-03).
            let pipelines: Vec<gst::Pipeline> = self.links.lock().unwrap().values().map(|l| l.pipeline.clone()).collect();
            for p in pipelines {
                stop_pipeline(&p);
            }
        }
        // Tests only: STREAMER_DEBUG_CHAT_ONE_WAY_AT=<s>: that many seconds after the links
        // started, this side takes every open link as silent once, while the other sides still
        // hear us (a path that loses one side's packets, 2026-12-23).
        static ONE_WAY: AtomicBool = AtomicBool::new(false);
        let at = std::env::var("STREAMER_DEBUG_CHAT_ONE_WAY_AT").ok().and_then(|v| v.parse::<f64>().ok());
        if at.is_some_and(|k| epoch().elapsed().as_secs_f64() >= k) && !ONE_WAY.swap(true, Ordering::SeqCst) {
            eprintln!("chat: (test) nothing is heard on any link now");
            for l in self.links.lock().unwrap().values() {
                *l.heard.lock().unwrap() = Instant::now() - DEAD_AFTER;
            }
        }
        let mut dead = vec![];
        let mut stuck = vec![];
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
                // The relay says nothing about holes.
                up.push((*id, (!l.relayed.load(Ordering::SeqCst)).then_some(l.hole.is_some())));
                if l.sent.lock().unwrap().elapsed() >= KEEPALIVE {
                    if let Some(ch) = l.chat.lock().unwrap().clone() {
                        *l.sent.lock().unwrap() = Instant::now();
                        ch.emit_by_name::<()>("send-string", &[&Some(KA)]);
                    }
                }
                if l.heard.lock().unwrap().elapsed() >= DEAD_AFTER && !l.handled.load(Ordering::SeqCst) {
                    dead.push((*id, l.webrtc.clone()));
                } else if !l.handled.load(Ordering::SeqCst) && watchdog_on() && self.peers.lock().unwrap().get(id).is_some_and(|p| p.webrtc().as_ref() == Some(&l.webrtc) && p.stuck(STUCK_AFTER)) {
                    stuck.push((*id, l.webrtc.clone()));
                }
            }
        }
        for (id, w) in stuck {
            eprintln!("chat: media to {id} went in but nothing left for {} s (the data channels go on); the link is made anew", STUCK_AFTER.as_secs());
            self.failed(id, w, Why::Broke);
        }
        // A link that opened starts the count of failed tries over (it was reset only when a
        // link broke after being up: one that came back later waited up to 5 minutes, review
        // 2026-12-02).
        if !up.is_empty() {
            let (mut t, mut u, mut h) = (self.tries.lock().unwrap(), self.last_up.lock().unwrap(), self.needs_hole.lock().unwrap());
            for (id, on_hole) in up {
                t.remove(&id);
                self.down.lock().unwrap().remove(&id);
                u.insert(id, Instant::now());
                match on_hole {
                    Some(true) => {
                        h.insert(id);
                    }
                    Some(false) => {
                        h.remove(&id);
                    }
                    None => {}
                }
            }
        }
        for (id, w) in dead {
            eprintln!("chat: nothing heard from {id} for {} s; the link is broken", DEAD_AFTER.as_secs());
            self.failed(id, w, Why::Broke);
        }
    }

    /// One message of the link with `from` ("m/" taken off).
    fn handle(&self, from: PeerId, kind: &str, payload: &str) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        if self.note_back(from, kind, payload) {
            return;
        }
        // A link with them being made: its answer, candidates or "hi" are for it.
        self.wait_made(from);
        if let Some(kind) = kind.strip_prefix("x-") {
            self.handle_trial(from, kind, payload);
            return;
        }
        match kind {
            "relay" => self.relay_word(from, payload == "1"),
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
                            // A pair that needs a hole: a new hole, not a direct try (it fails, and
                            // it cut off the punch the other side had started, 2026-12-23).
                            // Nor the relay again when that did not open for them.
                            let l = self.links.lock().unwrap().get(&from).map(|l| (l.webrtc.clone(), l.was_open.load(Ordering::SeqCst), self.relay_no_good(from, l)));
                            match l {
                                Some((w, was_up, no_good)) if self.hole_only(from) && (no_good || !self.is_via(from)) => self.failed(from, w, if was_up { Why::Broke } else { Why::NotOpen }),
                                _ => self.reconnect(from),
                            }
                        }
                    }
                    // Ours is being made anew right now (`reconnect`, on another thread: the old
                    // one is stopping): that one offers. A link made here too offered twice; the
                    // other side took both offers on one link ("no sink pad for m-line 0").
                    _ if !has && self.remaking.lock().unwrap().contains(&from) && std::env::var_os("STREAMER_DEBUG_LINK_REMAKE_UNGUARDED").is_none() => {
                        eprintln!("chat: {from} said hi ({payload}) while the link is made anew; that one goes on");
                    }
                    _ if !has => {
                        eprintln!("chat: {from} said hi ({payload}); no link with them: making one");
                        // Our answer first, so it reaches them before our offer does.
                        self.out(from).send("hi", "");
                        self.connect(from);
                    }
                    // Said anew: they are back on the server, and what we sent for a link still
                    // being made may be lost.
                    "" if age.is_some_and(|a| a >= HI_AGAIN) => self.settle(from),
                    _ => {}
                }
            }
            "bye" => self.remove(from),
            "offer" => {
                // An offer before their "hi" was handled here: answer it on a new link.
                if !self.links.lock().unwrap().contains_key(&from) {
                    self.connect(from);
                }
                self.take_offer(from, payload, false);
            }
            "answer" => self.take_answer(from, payload, false),
            "ice" => {
                let w = self.links.lock().unwrap().get(&from).map(|l| (l.webrtc.clone(), l.relay.clone()));
                match w {
                    Some((w, None)) => crate::host::add_ice(&w, payload),
                    Some((w, Some(r))) => {
                        if let Some((mline, cand)) = payload.split_once(' ') {
                            if let Some(c) = r.rewrite_remote(cand) {
                                crate::host::add_ice(&w, &format!("{mline} {c}"));
                            }
                        }
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    /// Something of the link with `id`: the one in use, or the one tried beside it.
    fn of_link<T>(&self, id: PeerId, trial: bool, f: impl Fn(&Link) -> T) -> Option<T> {
        if trial {
            self.trials.lock().unwrap().get(&id).map(|t| f(&t.link))
        } else {
            self.links.lock().unwrap().get(&id).map(f)
        }
    }

    /// The other side's offer for the link with it, answered.
    fn take_offer(&self, from: PeerId, payload: &str, trial: bool) {
        let Some((w, hole, media)) = self.of_link(from, trial, |l| (l.webrtc.clone(), l.hole, l.media.clone())) else { return };
        let Ok(sdp) = gst_sdp::SDPMessage::parse_buffer(payload.as_bytes()) else { return };
        // Each transceiver of the offer gets its way in before the answer (`link::Media::answer`), off this thread (it waits on webrtcbin).
        let out = self.out(from);
        std::thread::spawn(move || {
            let p = gst::Promise::new();
            w.emit_by_name::<()>("set-remote-description", &[&WebRTCSessionDescription::new(WebRTCSDPType::Offer, sdp), &p]);
            let _ = p.wait();
            crate::ice::add_pinned(&w, hole);
            if let Err(e) = media.answer(&w) {
                eprintln!("chat: the one connection with {from}: {e}");
            }
            let p = gst::Promise::new();
            w.emit_by_name::<()>("create-answer", &[&None::<gst::Structure>, &p]);
            let _ = p.wait();
            let Some(answer) = p.get_reply().and_then(|r| r.get::<WebRTCSessionDescription>("answer").ok()) else {
                eprintln!("chat: the one connection with {from}: no answer made");
                return;
            };
            w.emit_by_name::<()>("set-local-description", &[&answer, &None::<gst::Promise>]);
            let text = answer.sdp().as_text().unwrap_or_default();
            eprintln!("link: answer to {from}: {}", crate::link::mlines(&text));
            out.send(if trial { "x-answer" } else { "answer" }, &crate::ice::sdp_out(text));
        });
    }

    fn take_answer(&self, from: PeerId, payload: &str, trial: bool) {
        let Some((w, hole)) = self.of_link(from, trial, |l| (l.webrtc.clone(), l.hole)) else { return };
        if let Ok(sdp) = gst_sdp::SDPMessage::parse_buffer(payload.as_bytes()) {
            w.emit_by_name::<()>("set-remote-description", &[&WebRTCSessionDescription::new(WebRTCSDPType::Answer, sdp), &None::<gst::Promise>]);
            crate::ice::add_pinned(&w, hole);
        }
    }

    /// Makes the link with `id` (the lower id offers), unless there is one.
    fn connect(&self, id: PeerId) {
        if let Err(e) = self.add(id) {
            eprintln!("chat: cannot make the link with {id}: {e}");
        }
    }

    /// Waits (at most MAKE_WAIT) while the link with `id` is being made (`add`).
    fn wait_made(&self, id: PeerId) {
        let until = Instant::now() + MAKE_WAIT;
        let mut m = self.making.lock().unwrap();
        while m.contains(&id) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                eprintln!("chat: the link with {id} still being made after {} s; going on", MAKE_WAIT.as_secs());
                return;
            }
            m = self.made.wait_timeout(m, left).unwrap().0;
        }
    }

    /// Makes the link with `id` out of the `links` lock (marked in `making` meanwhile: a second
    /// `add` for them waits for this one and makes none), then puts it in.
    fn add(&self, id: PeerId) -> Result<(), String> {
        {
            let links = self.links.lock().unwrap();
            if self.stopped.load(Ordering::SeqCst) || links.contains_key(&id) {
                return Ok(());
            }
            if !self.making.lock().unwrap().insert(id) {
                drop(links);
                self.wait_made(id);
                return Ok(());
            }
        }
        let built = self.build(id, None);
        let left = match built {
            Ok((link, early)) => {
                let mut links = self.links.lock().unwrap();
                // Left the room meanwhile (`stop` took what was in): stopped here, below.
                if self.stopped.load(Ordering::SeqCst) {
                    link
                } else {
                    let w = link.webrtc.clone();
                    links.insert(id, link);
                    drop(links);
                    self.done_making(id);
                    self.made_now(id, w, early);
                    return Ok(());
                }
            }
            Err(e) => {
                self.done_making(id);
                return Err(e);
            }
        };
        self.done_making(id);
        self.detach(id, &left);
        left.stop();
        left.forget();
        Ok(())
    }

    fn done_making(&self, id: PeerId) {
        self.making.lock().unwrap().remove(&id);
        self.made.notify_all();
    }

    /// The link `w` with `id` was put in: the early punch of the pair's first link (`build`).
    fn made_now(&self, id: PeerId, w: gst::Element, early: bool) {
        let offerer = self.me < id;
        eprintln!("chat: connecting with {id} ({}, the one connection)", if offerer { "offering" } else { "answering" });
        if early {
            let me = self.me_weak.get().cloned().unwrap_or_default();
            std::thread::spawn(move || {
                if let Some(c) = me.upgrade() {
                    c.early_punch(id, w, offerer);
                }
            });
        }
    }

    /// A new link with `id` (its pipeline playing, its offer asked for when it offers), and
    /// whether the pair's first link punches early. `trial`: a direct one beside the one in use,
    /// on that hole if there is one (`relay`).
    fn build(&self, id: PeerId, trial: Option<Option<Pinned>>) -> Result<(Link, bool), String> {
        let offerer = self.me < id;
        let pipeline = gst::Pipeline::with_name(&format!("link-{id}"));
        crate::keep_sctp_up();
        let webrtc = gst::ElementFactory::make("webrtcbin").build().map_err(|e| format!("webrtcbin: {e}"))?;
        crate::netsim::dark_all(&webrtc);
        webrtc.set_property_from_str("bundle-policy", "max-bundle");
        let mut ice = self.ice.clone();
        // A hole is good for a moment only (the NAT drops it when nothing uses it).
        let pinned = self.pinned.lock().unwrap().remove(&id).filter(|(_, at)| at.elapsed() < Duration::from_secs(15)).map(|(p, _)| p);
        let via = if trial.is_none() { self.relay_for(id) } else { None };
        ice.pinned = match (&trial, &via) {
            (Some(hole), _) => *hole,
            (None, Some(_)) => None,
            (None, None) => pinned,
        };
        if let Some(urls) = &via {
            eprintln!("chat: connecting with {id} over the relay ({})", if urls.is_empty() { "theirs".to_string() } else { format!("{} addresses", urls.len()) });
            // Theirs is marked so too, whatever made us take it.
            self.out(id).send("relay", "1");
            ice.turn = urls.clone();
        }
        if let Some(p) = ice.pinned {
            eprintln!("chat: connecting with {id} through a punched hole (local port {})", p.port);
        }
        crate::ice::configure(&webrtc, &ice);
        pipeline.add(&webrtc).map_err(|e| e.to_string())?;
        // Their DTLS certificate checked once it is up: someone in between, the link fails and
        // is made anew (round 3 of the 0.5 review).
        // Both certificates kept for the chat's link proofs (`binding`), made on that check's own
        // thread, never read from webrtcbin on a data channel's.
        let bind: Arc<Mutex<Option<String>>> = Arc::default();
        {
            let (me, this, keep) = (self.me_weak.get().cloned().unwrap_or_default(), webrtc.downgrade(), bind.clone());
            let good = move |a: String, b: String| *keep.lock().unwrap() = Some(if a <= b { format!("{a}|{b}") } else { format!("{b}|{a}") });
            crate::ice::check_dtls(&webrtc, format!("link {id}"), good, move || {
                if let (Some(c), Some(w)) = (me.upgrade(), this.upgrade()) {
                    c.failed(id, w, Why::Broke);
                }
            });
        }
        // Every media transceiver now, fed later (`crate::link`).
        let media = crate::link::Media::new(&pipeline, &webrtc)?;
        if offerer {
            media.offer(&webrtc)?;
        }
        let peer = self.media_peer(id);
        let proven = Arc::new(AtomicBool::new(!self.need_proof.load(Ordering::SeqCst)));
        peer.receive(&pipeline, &webrtc, id, proven.clone());
        crate::fec::watch_video_fec(&webrtc);
        crate::diag::watch_jitterbuffers(&webrtc, format!("link {id}"));
        // Tests only: STREAMER_DEBUG_VOICE_SEND_LOSS=<pct>: that share of the voice we send
        // is lost (its payload types only: plain, RED, ULPFEC).
        if let Some(pct) = std::env::var("STREAMER_DEBUG_VOICE_SEND_LOSS").ok().and_then(|v| v.parse::<f64>().ok()) {
            crate::netsim::drop_sent_of(&webrtc, pct, &[111, 97, 99]);
        }
        let relay = crate::netsim::link_relay_new();
        if relay.is_some() {
            eprintln!("chat: test: the link with {id} goes through the test relay");
        }
        let link = Link {
            pipeline: pipeline.clone(),
            webrtc: webrtc.clone(),
            offerer,
            media,
            hole: ice.pinned,
            made: Instant::now(),
            chat: Arc::default(),
            files: Arc::default(),
            heard: Arc::new(Mutex::new(Instant::now())),
            sent: Arc::new(Mutex::new(Instant::now())),
            handled: Arc::default(),
            was_open: Arc::default(),
            bind,
            proven,
            alive: Arc::new(AtomicBool::new(true)),
            relayed: Arc::new(AtomicBool::new(via.is_some())),
            trial: Arc::new(AtomicBool::new(trial.is_some())),
            relay: relay.clone(),
        };
        let out = self.out(id);
        let send_candidates = std::env::var_os("STREAMER_DEBUG_ICE_NO_CANDIDATES").is_none();
        let is_trial = trial.is_some();
        {
            let out = out.clone();
            webrtc.connect("on-ice-candidate", false, move |v| {
                let (Ok(m), Ok(mut c)) = (v[1].get::<u32>(), v[2].get::<String>()) else { return None };
                if let Some(r) = &relay {
                    match r.rewrite_local(&c) {
                        Some(x) => c = x,
                        None => return None,
                    }
                }
                if send_candidates {
                    out.send(if is_trial { "x-ice" } else { "ice" }, &format!("{m} {c}"));
                }
                None
            });
        }
        // Not `ice::watch`: webrtcbin with data channels only never says its ICE connected.
        // A chat channel not open in time is the failure (the offerer's channel opens on
        // the answerer's side too). A trial's time is its maker's (`relay::try_direct`).
        if !is_trial {
            let (me, this, was_open) = (self.me_weak.get().cloned().unwrap_or_default(), webrtc.downgrade(), link.was_open.clone());
            let full = std::env::var("STREAMER_DEBUG_ICE_TIMEOUT_SECS").ok().and_then(|v| v.parse().ok()).map(Duration::from_secs).unwrap_or(OPEN_WITHIN);
            // A direct try with a member whose last link needed a hole: short (it fails anyway).
            let hole_pair = ice.pinned.is_none() && via.is_none() && hole_first() && self.needs_hole.lock().unwrap().contains(&id);
            let wait = if hole_pair { full.min(HOLE_PAIR_DIRECT_WITHIN) } else { full };
            if hole_pair {
                eprintln!("chat: the last link with {id} needed a punched hole; this direct try gets {} s", wait.as_secs());
            }
            std::thread::spawn(move || {
                std::thread::sleep(wait);
                if let (false, Some(c), Some(w)) = (was_open.load(Ordering::SeqCst), me.upgrade(), this.upgrade()) {
                    eprintln!("chat: the link with {id} did not open in {} s", wait.as_secs());
                    c.failed(id, w, Why::NotOpen);
                }
            });
        }
        let hooks = Hooks { id, chat: link.chat.clone(), files: link.files.clone(), heard: link.heard.clone(), was_open: link.was_open.clone(), on_text: self.on_text.clone(), on_data: self.on_data.clone(), on_clock: self.on_clock.clone(), bind: link.bind.clone(), alive: link.alive.clone(), trial: link.trial.clone(), links: self.me_weak.get().cloned().unwrap_or_default() };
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
        if !is_trial {
            peer.attach(&webrtc, &link.media, link.hole.is_some(), link.proven.clone());
            // Also back from the relay: what it limits goes with it.
            if via.is_some() || peer.relay().is_some() {
                self.path(id, via.is_some());
            }
        }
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
                let text = offer.sdp().as_text().unwrap_or_default();
                eprintln!("link: offer to {id}: {}", crate::link::mlines(&text));
                out.send(if is_trial { "x-offer" } else { "offer" }, &crate::ice::sdp_out(text));
            });
            webrtc.emit_by_name::<()>("create-offer", &[&None::<gst::Structure>, &promise]);
        }
        // The pair's first link in this run: the NAT kinds are told at once
        // (`Puncher::punch_early`, about a second) and a hole is punched beside the direct try
        // only when one side keeps ports and the other changes them; other pairs keep the
        // direct try alone. Such a pair waited 20 s for its direct try at every start
        // (2026-12-04/05).
        let early = !is_trial && via.is_none() && link.hole.is_none() && early_on() && !self.last_up.lock().unwrap().contains_key(&id) && !self.needs_hole.lock().unwrap().contains(&id);
        Ok((link, early))
    }

    /// The early punch of the pair's first link `w` (see `add`): with a hole, the link is made
    /// anew on it (the offering side, once the other said its hole is ready; the other keeps its
    /// hole for that new link). Without one the direct try goes on, and its failure is handled
    /// as before (`failed`).
    fn early_punch(&self, id: PeerId, w: gst::Element, offerer: bool) {
        let started = Instant::now();
        let puncher = self.puncher.clone();
        let hole = match puncher.punch_early(id, "chat") {
            Ok(Some(h)) => h,
            _ => return,
        };
        let current = |c: &ChatLinks| c.links.lock().unwrap().get(&id).is_some_and(|l| l.webrtc == w && !l.was_open.load(Ordering::SeqCst));
        if !current(self) || self.stopped.load(Ordering::SeqCst) {
            return;
        }
        // Not the minute's chat punch (`CHAT_PUNCHED`): with it taken, a failure of this first
        // link waited up to a minute for its own punch (review 2026-12-05).
        self.pinned.lock().unwrap().insert(id, (hole, Instant::now()));
        self.needs_hole.lock().unwrap().insert(id);
        if offerer {
            // Their hole is ready, or they said they got none (their failure's punch info): no
            // longer than 8 s.
            let t = Instant::now();
            let ready = loop {
                if puncher.wait_done(id, "chat", started, Duration::from_millis(200)) {
                    break true;
                }
                if puncher.failure_info_since(id, "chat", started) || t.elapsed() >= Duration::from_secs(8) || !current(self) {
                    break false;
                }
            };
            // Only on both holes: theirs did not come through (only ours did), so a link on ours
            // alone fails as the direct try does, and each such link cost one more 20 s wait
            // (chat-punch-gate -DropEarly, review 2026-12-05). The direct try goes on, and its
            // failure punches anew on both sides.
            if !ready {
                eprintln!("chat: {id} did not say its early hole is ready; the direct try goes on");
                self.pinned.lock().unwrap().remove(&id);
            } else if !self.stopped.load(Ordering::SeqCst) && self.reconnect_unopened(id, &w) {
                eprintln!("chat: the link with {id} made anew on the early hole");
            }
        } else {
            puncher.send_done(id, "chat");
        }
    }

    /// `reconnect`, only while the link with `id` is still `w` and never opened (one that
    /// opened directly meanwhile is kept: it was torn down right after opening, review
    /// 2026-12-05). The check and the taking out are under one lock.
    fn reconnect_unopened(&self, id: PeerId, w: &gst::Element) -> bool {
        if self.stopped.load(Ordering::SeqCst) {
            return false;
        }
        self.remaking.lock().unwrap().insert(id);
        let taken = {
            let mut links = self.links.lock().unwrap();
            if links.get(&id).is_some_and(|l| &l.webrtc == w && !l.was_open.load(Ordering::SeqCst)) {
                links.remove(&id)
            } else {
                None
            }
        };
        let Some(l) = taken else {
            self.remaking.lock().unwrap().remove(&id);
            return false;
        };
        eprintln!("chat: making the link with {id} anew");
        self.drop_trial(id);
        self.detach(id, &l);
        l.stop();
        self.closed(id, &l);
        l.forget();
        eprintln!("chat: link with {id} closed");
        self.out(id).send("hi", "join");
        self.connect(id);
        self.remaking.lock().unwrap().remove(&id);
        true
    }

    /// The link `w` with `id` failed: never came up (`Why::NotOpen`: a hole is punched first
    /// when the NATs need it) or broke. The offering side makes it anew; the other asks it
    /// to ("again"). Once per link; nothing for a link replaced meanwhile.
    fn failed(&self, id: PeerId, w: gst::Element, why: Why) {
        let (was_up, never_open) = (why == Why::Broke, why == Why::NotOpen);
        let Some(me) = self.me_weak.get().cloned() else { return };
        std::thread::spawn(move || {
            let Some(c) = me.upgrade() else { return };
            let found = c.links.lock().unwrap().get(&id).filter(|l| l.webrtc == w).map(|l| (l.handled.clone(), l.offerer, l.hole.is_some(), l.was_open.clone(), l.relayed.load(Ordering::SeqCst), l.made));
            let Some((handled, offerer, on_hole, was_open, relayed, made)) = found else { return };
            if handled.swap(true, Ordering::SeqCst) || no_reconnect() {
                return;
            }
            // A link not open in its time that opened while this waited or punched is kept, and a
            // later break of it handled anew: it was torn down here, or, with `handled` left
            // set, never found broken again.
            let opened = {
                let handled = handled.clone();
                move || {
                    let o = never_open && was_open.load(Ordering::SeqCst);
                    if o && handled.swap(false, Ordering::SeqCst) {
                        eprintln!("chat: the link with {id} opened after all; kept");
                    }
                    o
                }
            };
            // Opened between the look that found it closed and this one.
            if opened() {
                return;
            }
            let current = |c: &ChatLinks| c.links.lock().unwrap().get(&id).is_some_and(|l| l.webrtc == w) && !opened();
            c.down.lock().unwrap().entry(id).or_insert(if never_open { made } else { Instant::now() });
            // Asked for early, so it is here when the punch came to nothing.
            c.ask_login();
            // One that never opened over the relay: directly again. A pair that needs a hole, with
            // one that knows no relay: a hole, as before the relay was due.
            let mut hole_again = false;
            if relayed && !was_up {
                hole_again = c.hole_only(id) && c.knows_no_relay(id);
                eprintln!("chat: the link with {id} did not open over the relay; {} next", if hole_again { "punching" } else { "a direct one" });
                c.go_via(id, false);
            }
            // One on the relay that broke (or a direct one found beside it lately): the relay again,
            // with no direct try and no punch first.
            let mut over_relay = was_up && c.relay_next(id, relayed);
            // A link that never opened: waits longer each time in a row.
            let tries = {
                let mut t = c.tries.lock().unwrap();
                let n = t.entry(id).or_default();
                *n = if was_up { 0 } else { *n + 1 };
                *n
            };
            // A link that was open lately (a call or a stream may be on it) is tried again at once,
            // each try bounded by OPEN_WITHIN: with the waits meant for links that never opened,
            // the pair came back up to ~45 s after its network did (O4 break gate).
            let recent = c.recently_up(id);
            let wait = if recent { Duration::ZERO } else { retry_wait(tries) };
            if !wait.is_zero() {
                eprintln!("chat: link with {id} did not open {tries} times in a row; next try in {} s", wait.as_secs());
                drop(c);
                let until = Instant::now() + wait;
                while Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(500));
                    let Some(c) = me.upgrade() else { return };
                    if c.hole_only(id) && c.puncher.asked_lately(id, "chat") {
                        break;
                    }
                    if !current(&c) || c.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                }
            }
            let Some(c) = me.upgrade() else { return };
            // A link on a punched hole that broke: a new hole at once (the direct try between
            // such NATs fails; the old hole closed with the break). The other side joins in
            // (its hook in `new`), or punches when it sees the break itself.
            // The pair, not this link (one side's link may have had no hole of its own).
            let anew = was_up && (on_hole || c.needs_hole.lock().unwrap().contains(&id)) && hole_first();
            if anew {
                eprintln!("chat: the link with {id} went through a punched hole; punching anew at once");
            }
            // Both sides have a hole for the next link.
            let mut got_hole = false;
            // None can be made between the two: the relay without waiting (`relay_due`).
            let mut no_way = false;
            let punch = !over_relay && (!relayed || hole_again) && (!was_up || anew) && std::env::var_os("STREAMER_DEBUG_PUNCH_OFF").is_none();
            if punch && c.hole_only(id) {
                drop(c);
                match Self::punch_until_through(&me, id, &w, offerer, never_open, &opened) {
                    Through::Done => return,
                    Through::Not => {}
                    Through::NoWay => no_way = true,
                }
            } else if punch {
                // One chat punch a minute in the whole process (see CHAT_PUNCHED).
                // The one-a-minute rule is for background links; one lately open punches now
                // (and counts as the minute's punch).
                drop(c);
                if recent {
                    *CHAT_PUNCHED.lock().unwrap() = Some(Instant::now());
                } else {
                    loop {
                        let w = chat_punch_wait(Instant::now(), &mut CHAT_PUNCHED.lock().unwrap(), CHAT_PUNCH_EVERY);
                        if w.is_zero() {
                            break;
                        }
                        // The relay needs no punch.
                        if me.upgrade().is_some_and(|c| c.relay_due(id)) {
                            break;
                        }
                        eprintln!("chat: another chat hole was punched lately; punching for {id} in {} s", w.as_secs());
                        std::thread::sleep(w.min(Duration::from_secs(5)));
                        let Some(c) = me.upgrade() else { return };
                        if !current(&c) || c.stopped.load(Ordering::SeqCst) {
                            return;
                        }
                    }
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
                no_way = hole == Some(Punched::NoWay);
                if let Some(Punched::Hole(hole)) = hole {
                    c.pinned.lock().unwrap().insert(id, (hole, Instant::now()));
                    c.not_via(id);
                    if offerer {
                        // Their hole kept first, or their new link would not sit on it.
                        drop(c);
                        let done = puncher.wait_done(id, "chat", started, Duration::from_secs(8));
                        got_hole = done;
                        if !done {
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
            // Neither directly nor through a hole.
            if !over_relay && (!relayed || hole_again) && !got_hole && (!was_up || anew) {
                let ready = c.relay_ready();
                over_relay = ready && (no_way || c.relay_due(id));
                if !ready {
                    c.no_way(id);
                }
            }
            if over_relay && current(&c) {
                c.go_via(id, true);
            }
            if offerer {
                if !never_open {
                    c.reconnect(id);
                } else if !c.reconnect_unopened(id, &w) {
                    opened();
                }
            } else {
                // Ours broke and theirs may not have noticed: ask them, and listen for their
                // new offer. Asked again if nothing comes (their "again" rule: once per 3 s).
                // Tests only: STREAMER_DEBUG_LINK_AGAIN_DELAY_MS: asked that much later (their
                // own remake comes first, so this "again" falls into it; see `reconnect`).
                if let Some(ms) = std::env::var("STREAMER_DEBUG_LINK_AGAIN_DELAY_MS").ok().and_then(|v| v.parse().ok()) {
                    drop(c);
                    std::thread::sleep(Duration::from_millis(ms));
                    let Some(c2) = me.upgrade() else { return };
                    if !current(&c2) {
                        return;
                    }
                    c2.out(id).send("hi", "again");
                } else {
                    c.out(id).send("hi", "again");
                    drop(c);
                }
                let started = Instant::now();
                let mut asked = started;
                // When we last got a hole: the punch it came of is over.
                let mut met = None;
                // One that does not know the relay (0.6.0-beta.1) punches again instead of offering:
                // its punch is met here. It had no answer, and the pair went over the relay though
                // the way was free again (2026-12-24).
                // Tests only: STREAMER_DEBUG_PUNCH_NO_JOIN: not met (the spoiled variant).
                let join = std::env::var_os("STREAMER_DEBUG_PUNCH_NO_JOIN").is_none() && std::env::var_os("STREAMER_DEBUG_PUNCH_OFF").is_none();
                while started.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(300));
                    let Some(c) = me.upgrade() else { return };
                    if !current(&c) || c.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    if join && c.puncher.asked_after(id, "chat", met) && c.puncher.pause_left(id, "chat").is_zero() {
                        eprintln!("chat: {id} punches again; meeting it");
                        let puncher = c.puncher.clone();
                        drop(c);
                        let got = puncher.punch_told(id, "chat");
                        let Some(c) = me.upgrade() else { return };
                        if !current(&c) {
                            return;
                        }
                        if let Ok(Punched::Hole(hole)) = got {
                            met = Some(Instant::now());
                            c.pinned.lock().unwrap().insert(id, (hole, Instant::now()));
                            c.not_via(id);
                            puncher.send_done(id, "chat");
                        }
                        continue;
                    }
                    if asked.elapsed() >= Duration::from_secs(4) {
                        asked = Instant::now();
                        c.out(id).send("hi", "again");
                    }
                }
                // Nothing came of it in 30 s (their signaling down, say): the link may be found
                // dead or stuck again and asked anew, not left as it is for good (it carries the
                // voice and the stream now; review 2026-12-03).
                if let Some(c) = me.upgrade() {
                    if current(&c) {
                        handled.store(false, Ordering::SeqCst);
                    }
                }
            }
        });
    }

    /// Whether the pair with `id` comes up through a hole only (its last open link did): its
    /// tries are punches.
    fn hole_only(&self, id: PeerId) -> bool {
        !crate::punch::old_retry() && hole_first() && std::env::var_os("STREAMER_DEBUG_PUNCH_OFF").is_none() && self.needs_hole.lock().unwrap().contains(&id)
    }

    /// The failed link `w` with `id`, of a pair that needs a hole: punches until both sides have
    /// one (the offering side then makes the link on it), with the puncher's pauses. No direct try
    /// in between: it cannot work for such a pair, and it replaced the link the other side was
    /// punching for (2026-12-23: 25 direct tries in 3 minutes, no punch).
    fn punch_until_through(me: &Weak<Self>, id: PeerId, w: &gst::Element, offerer: bool, never_open: bool, opened: &dyn Fn() -> bool) -> Through {
        let on = || me.upgrade().filter(|c| !c.stopped.load(Ordering::SeqCst) && c.links.lock().unwrap().get(&id).is_some_and(|l| &l.webrtc == w) && !opened());
        let step = Duration::from_millis(300);
        let mut unanswered = 0;
        let mut told = Duration::ZERO;
        loop {
            // The puncher's pause; and for a link not open lately one chat punch a minute in the
            // whole process (CHAT_PUNCHED), but for one the other side has started.
            loop {
                let Some(c) = on() else { return Through::Done };
                let mut left = c.puncher.pause_left(id, "chat");
                if left.is_zero() {
                    let mut last = CHAT_PUNCHED.lock().unwrap();
                    if c.recently_up(id) || c.puncher.asked_lately(id, "chat") {
                        *last = Some(Instant::now());
                    } else {
                        left = chat_punch_wait(Instant::now(), &mut last, CHAT_PUNCH_EVERY);
                    }
                }
                if left.is_zero() {
                    break;
                }
                if c.relay_due(id) {
                    return Through::Not;
                }
                if told.is_zero() {
                    told = left;
                    eprintln!("chat: punching for {id} again in {} s", left.as_secs_f64().ceil());
                }
                drop(c);
                std::thread::sleep(left.min(step));
            }
            told = Duration::ZERO;
            let Some(c) = on() else { return Through::Done };
            let puncher = c.puncher.clone();
            drop(c);
            let started = Instant::now();
            let got = match puncher.punch_told(id, "chat") {
                Ok(got) => got,
                // One for the link before this one still runs.
                Err(crate::punch::Busy) => {
                    std::thread::sleep(step);
                    continue;
                }
            };
            let Some(c) = on() else { return Through::Done };
            match got {
                Punched::Hole(hole) => {
                    unanswered = 0;
                    c.pinned.lock().unwrap().insert(id, (hole, Instant::now()));
                    if !offerer {
                        c.not_via(id);
                        puncher.send_done(id, "chat");
                    }
                    drop(c);
                    if offerer {
                        // Only on both holes: a link on ours alone fails.
                        if puncher.wait_done(id, "chat", started, Duration::from_secs(8)) {
                            if let Some(c) = on() {
                                c.not_via(id);
                                if !never_open {
                                    c.reconnect(id);
                                } else if !c.reconnect_unopened(id, w) {
                                    opened();
                                }
                            }
                            return Through::Done;
                        }
                    } else {
                        // Their new link replaces this one.
                        let until = Instant::now() + Duration::from_secs(10);
                        while Instant::now() < until {
                            if on().is_none() {
                                return Through::Done;
                            }
                            std::thread::sleep(step);
                        }
                    }
                    let Some(c) = on() else { return Through::Done };
                    c.pinned.lock().unwrap().remove(&id);
                    if c.relay_due(id) {
                        return Through::Not;
                    }
                    eprintln!("chat: only our side has a hole with {id}; punching again");
                }
                Punched::Nothing => {
                    unanswered = 0;
                    if c.relay_due(id) {
                        return Through::Not;
                    }
                    c.no_way(id);
                }
                Punched::NoWay => {
                    c.needs_hole.lock().unwrap().remove(&id);
                    return Through::NoWay;
                }
                Punched::Unanswered => {
                    unanswered += 1;
                    if c.relay_due(id) || (offerer && unanswered >= UNANSWERED_MAX && !c.relay_ready()) {
                        return Through::Not;
                    }
                    if unanswered >= UNANSWERED_MAX {
                        c.no_way(id);
                    }
                    if !offerer {
                        // Their link may still stand: ours broke.
                        c.out(id).send("hi", "again");
                    }
                    drop(c);
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
    }

    /// Whether the link with `id` was open within RECENT_UP (STREAMER_DEBUG_LINK_RETRY_BACKOFF:
    /// never, the old waits; the spoiled variant).
    fn recently_up(&self, id: PeerId) -> bool {
        std::env::var_os("STREAMER_DEBUG_LINK_RETRY_BACKOFF").is_none()
            && self.last_up.lock().unwrap().get(&id).is_some_and(|t| t.elapsed() < RECENT_UP)
    }

    /// Makes the link with `id` anew, as the offering side, and tells them ("hi join").
    fn reconnect(&self, id: PeerId) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        eprintln!("chat: making the link with {id} anew");
        self.remaking.lock().unwrap().insert(id);
        self.remove(id);
        // Tests only: STREAMER_DEBUG_LINK_REMAKE_GAP_MS: a longer wait between the old link gone
        // and the new one made (stopping the old one takes this long at times), so a "hi" from
        // them falls into it (with STREAMER_DEBUG_LINK_REMAKE_UNGUARDED, the spoiled variant:
        // that "hi" makes a link of its own, as before).
        if let Some(ms) = std::env::var("STREAMER_DEBUG_LINK_REMAKE_GAP_MS").ok().and_then(|v| v.parse().ok()) {
            std::thread::sleep(Duration::from_millis(ms));
        }
        self.out(id).send("hi", "join");
        self.connect(id);
        self.remaking.lock().unwrap().remove(&id);
    }

    /// Closes the link with `id` (they left, or it is made anew).
    pub fn remove(&self, id: PeerId) {
        self.wait_made(id);
        self.drop_trial(id);
        let l = self.links.lock().unwrap().remove(&id);
        if let Some(l) = l {
            self.detach(id, &l);
            l.stop();
            self.closed(id, &l);
            l.forget();
            eprintln!("chat: link with {id} closed");
        }
    }

    /// Nothing goes to the closed link `l` with `id` any more.
    fn detach(&self, id: PeerId, l: &Link) {
        if let Some(p) = self.peers.lock().unwrap().get(&id) {
            p.detach(&l.webrtc);
        }
    }

    /// Closes every link and tells the members (we leave the room).
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        // Taken out first: in the `for` itself the lock would be held through the loop, and
        // `drop_trial` takes it.
        let trials: Vec<PeerId> = self.trials.lock().unwrap().keys().copied().collect();
        for id in trials {
            self.drop_trial(id);
        }
        let links: Vec<(PeerId, Link)> = self.links.lock().unwrap().drain().collect();
        for (id, l) in &links {
            self.out(*id).send("bye", "");
            self.detach(*id, l);
        }
        // Side by side: the next room's join waits for this at most STOP_WAIT, not that per link.
        stop_pipelines(&links.iter().map(|(_, l)| l.pipeline.clone()).collect::<Vec<_>>());
        for (id, l) in links {
            self.closed(id, &l);
            l.forget();
        }
    }
}

impl Drop for ChatLinks {
    fn drop(&mut self) {
        let mut links: Vec<Link> = self.links.get_mut().unwrap().drain().map(|(_, l)| l).collect();
        links.extend(self.trials.get_mut().unwrap().drain().map(|(_, t)| t.link));
        stop_pipelines(&links.iter().map(|l| l.pipeline.clone()).collect::<Vec<_>>());
        for l in links {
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
    on_data: Arc<Mutex<Option<OnData>>>,
    on_clock: Arc<Mutex<Option<OnClock>>>,
    /// The link's checked certificates (`Link::bind`).
    bind: Arc<Mutex<Option<String>>>,
    /// `Link::alive`, `Link::trial`.
    alive: Arc<AtomicBool>,
    trial: Arc<AtomicBool>,
    links: Weak<ChatLinks>,
}

impl Hooks {
    fn opened(&self) {
        *self.heard.lock().unwrap() = Instant::now();
        if !self.was_open.swap(true, Ordering::SeqCst) {
            if self.trial.load(Ordering::SeqCst) {
                eprintln!("chat: a direct link with {} open beside the relay's", self.id);
                return;
            }
            eprintln!("chat: link with {} open", self.id);
            if let Some(c) = self.links.upgrade() {
                c.tell_open(self.id, &self.alive);
            }
        }
    }

    fn attach(&self, ch: WebRTCDataChannel) {
        match ch.label().as_deref() {
            Some("chat") => {
                let (heard, on_text, on_clock, id, wch) = (self.heard.clone(), self.on_text.clone(), self.on_clock.clone(), self.id, ch.downgrade());
                // The chat's frames go to a thread of this link's, in order: webrtcbin's own
                // thread never waits for the chat (it holds webrtcbin's lock: reading webrtcbin
                // or waiting for its certificate check there froze the link, rounds 3 and 4 of
                // the review). That thread hands them on once the link's certificates are
                // checked (`Link::bind`, what its proofs name), 10 s at most.
                // At most 512 frames wait (a member flooding them while its link is not checked
                // yet, or faster than the chat takes them: dropped, round 5 of the review).
                let (tx, rx) = std::sync::mpsc::sync_channel::<String>(512);
                let full_said = AtomicBool::new(false);
                let (trial, links) = (self.trial.clone(), self.links.clone());
                {
                    let (bind, on_text, alive, trial) = (self.bind.clone(), on_text.clone(), self.alive.clone(), self.trial.clone());
                    let spawned = std::thread::Builder::new().name(format!("chat-in-{id}")).spawn(move || {
                        let since = Instant::now();
                        let mut ready = false;
                        for t in rx {
                            // A closed link's frames are not the next link's.
                            if !alive.load(Ordering::SeqCst) {
                                continue;
                            }
                            while trial.load(Ordering::SeqCst) && alive.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            while !ready && alive.load(Ordering::SeqCst) && bind.lock().unwrap().is_none() && since.elapsed() < Duration::from_secs(30) {
                                std::thread::sleep(Duration::from_millis(20));
                            }
                            if !alive.load(Ordering::SeqCst) {
                                continue;
                            }
                            if !ready && bind.lock().unwrap().is_none() {
                                eprintln!("chat: link {id}: its certificates not checked in 30 s; its proofs will not hold");
                            }
                            ready = true;
                            // The chat is not there yet (`on_text`).
                            while on_text.lock().unwrap().is_none() && alive.load(Ordering::SeqCst) && since.elapsed() < HOOK_WAIT {
                                std::thread::sleep(Duration::from_millis(20));
                            }
                            // Not under the lock while it runs (a hook may take a while: round 10).
                            // What it proves is this link's (`current_link`), never one made
                            // after it under the same id (round 11 of the review).
                            let f = on_text.lock().unwrap().clone();
                            if let Some(f) = f {
                                CURRENT.with(|c| *c.borrow_mut() = Some(LinkToken(alive.clone())));
                                f(id, t);
                                CURRENT.with(|c| *c.borrow_mut() = None);
                            }
                        }
                    });
                    if let Err(e) = spawned {
                        eprintln!("chat: link {id}: no thread for its chat ({e}); its chat will not work");
                    }
                }
                ch.connect("on-message-string", false, move |v| {
                    *heard.lock().unwrap() = Instant::now();
                    if let Ok(Some(t)) = v[1].get::<Option<String>>() {
                        if t == relay::GO {
                            if let Some(c) = links.upgrade().filter(|_| trial.load(Ordering::SeqCst)) {
                                c.go(id);
                            }
                        } else if t.starts_with(CLOCK_PING) || t.starts_with(CLOCK_PONG) {
                            let reply = on_clock.lock().unwrap().clone().and_then(|f| f(id, &t));
                            if let (Some(r), Some(ch)) = (reply, wch.upgrade()) {
                                ch.emit_by_name::<()>("send-string", &[&Some(r)]);
                            }
                        } else if t != KA {
                            if let Err(std::sync::mpsc::TrySendError::Full(_)) = tx.try_send(t) {
                                // Said once a link (a flood would fill the log).
                                if !full_said.swap(true, Ordering::Relaxed) {
                                    eprintln!("chat: link {id}: too many frames waiting; dropped");
                                }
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
                let (heard, on_data, id, alive) = (self.heard.clone(), self.on_data.clone(), self.id, self.alive.clone());
                ch.connect("on-message-data", false, move |v| {
                    // A closed link's pieces are not the next link's (round 11).
                    if !alive.load(Ordering::SeqCst) {
                        return None;
                    }
                    // Data counts as hearing the other side too (a big download keeps it busy).
                    *heard.lock().unwrap() = Instant::now();
                    if let Ok(Some(b)) = v[1].get::<Option<gst::glib::Bytes>>() {
                        // Not under the lock while it runs (a hook may take a while: round 10).
                        let f = on_data.lock().unwrap().clone();
                        if let Some(f) = f {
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

    /// Nothing outside this machine is asked (nor for a hole: `punch::kind_of`).
    fn offline() -> IceConfig {
        IceConfig { stun: None, ..Default::default() }
    }

    /// A member's messages to it, kept.
    struct Kept(Arc<Mutex<Vec<(String, String)>>>);

    impl Outbox for Kept {
        fn send(&self, kind: &str, payload: &str) {
            self.0.lock().unwrap().push((kind.into(), payload.into()));
        }
    }

    /// Members from before 0.5: 0.4 says a lower version, 0.3 only uses its old messages. No link
    /// with either, whatever else they send; one that comes back updated gets one.
    #[test]
    fn versions_before_0_5_get_no_link() {
        let sent: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let s = sent.clone();
        let c = ChatLinks::new(1, offline(), Puncher::new(Arc::new(|_, _, _| {})), move |_| Arc::new(Kept(s.clone())));
        let take = || std::mem::take(&mut *sent.lock().unwrap());
        c.hello(4);
        assert_eq!(take(), [("m/v".to_string(), crate::link::VERSION.to_string())]);
        assert!(c.outdated().is_empty() && c.peer(4).is_none());
        c.on_message(4, "v", "1");
        assert_eq!(c.outdated(), [(4, Age::Old)]);
        take();
        c.on_message(4, "hi", "");
        c.on_message(4, "offer", "v=0");
        assert!(take().is_empty() && c.states().is_empty() && c.peer(4).is_none() && c.is_old(4));
        c.on_message(4, "v", "2");
        assert!(c.outdated().is_empty() && c.peer(4).is_some());
        assert_eq!(take(), [("m/x-can".to_string(), "punch".to_string()), ("m/hi".to_string(), String::new())]);
        // 0.3: its version never comes, its "t/" messages do.
        c.on_old_message(3);
        assert_eq!(take(), [("m/v".to_string(), crate::link::VERSION.to_string())]);
        assert!(!c.is_old(3), "a 0.5 one may have sent it before our version came");
        c.kinds.lock().unwrap().insert(3, Kind::Unknown { since: Instant::now(), old_chat: Some(Instant::now() - OLD_CHAT_AFTER) });
        // One that says nothing at all.
        c.kinds.lock().unwrap().insert(5, Kind::Unknown { since: Instant::now() - SILENT_AFTER, old_chat: None });
        assert_eq!(c.outdated(), [(3, Age::Old), (5, Age::Silent)]);
        // Gone while we were away from the server: nothing kept for whoever gets the id next.
        c.keep(&[1, 4]);
        assert!(c.outdated().is_empty() && c.peer(4).is_some());
        c.stop();
    }

    /// 0.4's "hi" before its version: the link made on it goes once the version comes.
    #[test]
    fn a_version_that_comes_late_still_counts() {
        gst::init().unwrap();
        let c = ChatLinks::new(1, offline(), Puncher::new(Arc::new(|_, _, _| {})), |_| Arc::new(Kept(Arc::default())));
        c.on_message(4, "hi", "");
        assert!(c.links.lock().unwrap().contains_key(&4));
        c.on_message(4, "v", "1");
        assert!(c.is_old(4) && c.peer(4).is_none());
        let t = Instant::now();
        while c.links.lock().unwrap().contains_key(&4) && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(c.links.lock().unwrap().is_empty(), "its link is gone");
        c.on_message(4, "hi", "");
        assert!(c.links.lock().unwrap().is_empty(), "and none is made");
        c.stop();
    }

    /// Two members' links, each with the messages of the other but those `lost` takes.
    fn pair(lost: impl Fn(PeerId, &str) -> bool + Send + Sync + 'static) -> [Arc<ChatLinks>; 2] {
        gst::init().unwrap();
        struct To(Arc<Mutex<std::sync::mpsc::Sender<(PeerId, String, String)>>>, PeerId);
        impl Outbox for To {
            fn send(&self, kind: &str, payload: &str) {
                let _ = self.0.lock().unwrap().send((self.1, kind.into(), payload.into()));
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Arc::new(Mutex::new(tx));
        let make = |me: PeerId| {
            let (t, p) = (tx.clone(), tx.clone());
            let puncher = Puncher::new(Arc::new(move |_, kind: &str, payload: &str| To(p.clone(), me).send(&format!("p/{kind}"), payload)));
            ChatLinks::new(me, offline(), puncher, move |_| Arc::new(To(t.clone(), me)))
        };
        let both = [make(1), make(2)];
        let to: Vec<Weak<ChatLinks>> = both.iter().map(Arc::downgrade).collect();
        std::thread::spawn(move || {
            while let Ok((from, kind, payload)) = rx.recv() {
                if lost(from, &kind) {
                    continue;
                }
                let Some(c) = to[if from == 1 { 1 } else { 0 }].upgrade() else { return };
                match kind.split_once('/') {
                    Some(("m", k)) => c.on_message(from, k, &payload),
                    Some((_, k)) => c.puncher.on_message(from, k, &payload),
                    None => {}
                }
            }
        });
        both
    }

    fn opens_within(both: &[Arc<ChatLinks>; 2], wait: Duration) -> bool {
        let t = Instant::now();
        loop {
            if both.iter().all(|c| c.states().iter().any(|(_, s)| *s == LinkState::Open)) {
                return true;
            }
            if t.elapsed() >= wait {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// A break of the server takes what is sent for a link being made. Whoever's break it was,
    /// the link is made anew soon after it, not when its 20 s are over; and it opens. How soon it
    /// opens is the machine's: with all its cores taken GStreamer alone was seen to take 14 s.
    #[test]
    fn a_link_being_made_in_a_break_is_made_anew() {
        for (who, what) in [(0, "m/answer"), (0, "m/offer"), (1, "m/offer"), (1, "m/hi")] {
            let broken = Arc::new(AtomicBool::new(true));
            let (b, (tx, taken)) = (broken.clone(), std::sync::mpsc::channel());
            let tx = Mutex::new(tx);
            let both = pair(move |_, kind| {
                let takes = b.load(Ordering::SeqCst) && kind == what;
                if takes {
                    let _ = tx.lock().unwrap().send(());
                }
                takes
            });
            both[1].hello(1);
            // The break lasts until it has taken it: on a busy machine that is seconds.
            taken.recv_timeout(Duration::from_secs(60)).unwrap_or_else(|_| panic!("no {what} was sent"));
            std::thread::sleep(Duration::from_millis(500));
            assert!(!opens_within(&both, Duration::ZERO), "{what} is lost");
            let link = || both[0].links.lock().unwrap().get(&2).map(|l| l.webrtc.clone());
            let lost = link();
            broken.store(false, Ordering::SeqCst);
            both[who].back(&[1, 2]);
            // 12 s, in steps and not by the clock: a machine that stands still counts as one step.
            let anew = (0..240).any(|_| {
                std::thread::sleep(Duration::from_millis(50));
                link().is_some_and(|l| Some(l) != lost)
            });
            assert!(anew, "{what} lost in the break of {}: not made anew", who + 1);
            assert!(opens_within(&both, Duration::from_secs(60)), "{what} lost in the break of {}: not open", who + 1);
            both.iter().for_each(|c| c.stop());
        }
    }

    /// A link quicker than the start of the chat: the chat hears that it is open, once it is
    /// there, and gets what the other side said meanwhile. (Lost, the two never said who they
    /// are, and their chat stood still until the next link: a loaded machine, 2026-12-27.)
    #[test]
    fn a_link_open_before_the_chat_is_heard_of() {
        let both = pair(|_, _| false);
        both[1].hello(1);
        assert!(opens_within(&both, Duration::from_secs(60)));
        assert!(both[1].send_text(1, "hello"));
        assert!(both[1].send_text(1, "again"));
        // Told as open to nobody, and time for the texts to come (dropped, when nobody took them).
        while !both[0].links.lock().unwrap().get(&2).is_some_and(|l| l.was_open.load(Ordering::SeqCst)) {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_secs(1));
        let (tx, said) = std::sync::mpsc::channel();
        let t = Mutex::new(tx.clone());
        both[0].on_link(move |id, open| {
            let _ = t.lock().unwrap().send(format!("{id} {open}"));
        });
        assert_eq!(said.try_recv().as_deref(), Ok("2 true"));
        let t = Mutex::new(tx);
        both[0].on_text(move |id, text| {
            let _ = t.lock().unwrap().send(format!("{id} {text}"));
        });
        let next = || said.recv_timeout(Duration::from_secs(60));
        assert_eq!(next().as_deref(), Ok("2 hello"));
        assert_eq!(next().as_deref(), Ok("2 again"));
        both.iter().for_each(|c| c.stop());
    }

    /// A link that closes just as it is told of is closed for the chat too, whichever comes first.
    #[test]
    fn a_link_closing_as_it_is_told_of_is_not_left_open() {
        let both = pair(|_, _| false);
        both[1].hello(1);
        assert!(opens_within(&both, Duration::from_secs(60)));
        while !both[0].links.lock().unwrap().get(&2).is_some_and(Link::is_up) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let (c, last) = (Arc::downgrade(&both[0]), Arc::new(Mutex::new(None)));
        let l = last.clone();
        both[0].on_link(move |id, open| {
            // It closes, and says so, before the chat has taken in that it is open.
            if let (true, Some(c)) = (open, c.upgrade()) {
                c.gone(id);
            }
            *l.lock().unwrap() = Some(open);
        });
        assert_eq!(*last.lock().unwrap(), Some(false));
        both.iter().for_each(|c| c.stop());
    }

    /// Nothing gets into the SCTP of a link that closes, however much the other side sends.
    #[test]
    fn no_data_comes_into_a_link_that_closes() {
        let both = pair(|_, _| false);
        both[1].hello(1);
        assert!(opens_within(&both, Duration::from_secs(60)));
        let pipeline = both[0].links.lock().unwrap().get(&2).map(|l| l.pipeline.clone()).expect("a link");
        let sctp = pipeline.iterate_all_by_element_factory_name("sctpdec").next().unwrap().expect("sctpdec");
        // Counted where the messages leave it: one pad for each channel, made with its first message.
        let came = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let c = came.clone();
        let count = move |pad: &gst::Pad| {
            let c = c.clone();
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                c.fetch_add(1, Ordering::SeqCst);
                gst::PadProbeReturn::Ok
            });
        };
        let counted = count.clone();
        sctp.connect_pad_added(move |_, pad| counted(pad));
        sctp.src_pads().iter().for_each(count);
        let send_until = |done: &dyn Fn() -> bool, most: Duration| {
            let t0 = Instant::now();
            while !done() && t0.elapsed() < most {
                both[1].send_text(1, "data");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        send_until(&|| came.load(Ordering::SeqCst) > 0, Duration::from_secs(30));
        assert!(came.load(Ordering::SeqCst) > 0, "the open link carried nothing");
        drop_data(&pipeline);
        // What was in before is through.
        std::thread::sleep(Duration::from_millis(500));
        let before = came.load(Ordering::SeqCst);
        send_until(&|| came.load(Ordering::SeqCst) > before, Duration::from_secs(1));
        assert_eq!(came.load(Ordering::SeqCst), before, "a closing link took data");
        both.iter().for_each(|c| c.stop());
    }

    /// A break that takes nothing leaves the link alone, open or not yet. (One not open in
    /// `OPENS_IN` is taken for one that lost a message, so a machine too busy for that, three
    /// times, is asked only about an open one.)
    #[test]
    fn a_break_leaves_a_whole_link_alone() {
        for n in 1..=3 {
            let both = pair(|_, _| false);
            let link = || both[0].links.lock().unwrap().get(&2).map(|l| l.webrtc.clone());
            both[1].hello(1);
            let t = Instant::now();
            while link().is_none() && t.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let (first, t) = (link().expect("a link"), Instant::now());
            both.iter().for_each(|c| c.back(&[1, 2]));
            assert!(opens_within(&both, Duration::from_secs(60)));
            let quick = t.elapsed() < OPENS_IN - Duration::from_millis(500);
            if !quick && n < 3 {
                both.iter().for_each(|c| c.stop());
                continue;
            }
            let open = link().expect("a link");
            assert!(!quick || open == first, "the same link once open");
            both.iter().for_each(|c| c.back(&[1, 2]));
            std::thread::sleep(Duration::from_secs(5));
            assert!(link() == Some(open) && opens_within(&both, Duration::ZERO), "the same link");
            both.iter().for_each(|c| c.stop());
            return;
        }
    }

    /// A member that knows us from before and whose version we do not know: 0.6.0-beta.1 is silent
    /// to a version then, so "hi" goes with it, and at once after a break.
    #[test]
    fn one_silent_to_our_version_hears_hi() {
        let sent: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let s = sent.clone();
        let c = ChatLinks::new(1, offline(), Puncher::new(Arc::new(|_, _, _| {})), move |_| Arc::new(Kept(s.clone())));
        let take = || std::mem::take(&mut *sent.lock().unwrap());
        let v = ("m/v".to_string(), crate::link::VERSION.to_string());
        let hi = ("m/hi".to_string(), String::new());
        c.hello(4);
        assert_eq!(take(), [v.clone()], "its answer is waited for first");
        c.back(&[1, 4]);
        assert_eq!(take(), [v.clone(), hi.clone()]);
        c.told.lock().unwrap().insert(4, Instant::now() - TELL_EVERY);
        c.tell_unknown();
        assert_eq!(take(), [v, hi]);
        c.stop();
    }

    /// A link not open in its time that opens while the next try is waited for is kept, and a
    /// later break of it is handled (`handled` is not left set).
    #[test]
    fn a_link_that_opens_late_is_kept() {
        gst::init().unwrap();
        let c = ChatLinks::new(1, offline(), Puncher::new(Arc::new(|_, _, _| {})), |_| Arc::new(Kept(Arc::default())));
        c.connect(4);
        let (w, handled, was_open) = c.links.lock().unwrap().get(&4).map(|l| (l.webrtc.clone(), l.handled.clone(), l.was_open.clone())).expect("a link");
        // The second in a row: the next try is 15 s away.
        c.tries.lock().unwrap().insert(4, 1);
        c.failed(4, w.clone(), Why::NotOpen);
        std::thread::sleep(Duration::from_millis(300));
        assert!(handled.load(Ordering::SeqCst));
        was_open.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!handled.load(Ordering::SeqCst), "a later break is handled anew");
        assert!(c.links.lock().unwrap().get(&4).is_some_and(|l| l.webrtc == w), "the same link");
        // Open already when the failure is looked at (the timer saw it closed just before).
        c.tries.lock().unwrap().clear();
        c.failed(4, w.clone(), Why::NotOpen);
        std::thread::sleep(Duration::from_millis(500));
        assert!(!handled.load(Ordering::SeqCst));
        assert!(c.links.lock().unwrap().get(&4).is_some_and(|l| l.webrtc == w), "still the same link");
        c.stop();
    }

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

/// Which link a chat frame being handled came on (`current_link`).
#[derive(Clone)]
pub struct LinkToken(Arc<AtomicBool>);

impl LinkToken {
    /// Whether that link is still there. Set to false before its `on_link(id, false)` is told.
    pub fn alive(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

thread_local! {
    static CURRENT: std::cell::RefCell<Option<LinkToken>> = const { std::cell::RefCell::new(None) };
}

/// The link the chat frame now being handled came on (on its `chat-in` thread; None elsewhere):
/// what a proof proves is that link's (`ChatLinks::proven_on`).
pub fn current_link() -> Option<LinkToken> {
    CURRENT.with(|c| c.borrow().clone())
}
